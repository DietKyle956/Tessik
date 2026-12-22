//! `tessik-hub` foreground entrypoint.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tessik_core::secret::Secret;
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::config;
use tessik_hub::effects::UnavailableHostEffectHandler;
use tessik_hub::error::HubError;
use tessik_hub::home;
use tessik_hub::logging::HubLogger;
use tessik_hub::runtime::{self, RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server;
use tessik_hub::token;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(err.exit_code() as u8)
        }
    }
}

async fn run() -> Result<(), HubError> {
    home::restrict_process_umask();
    let (home, lock) = home::prepare_and_lock()?;
    let inner = run_locked(&home).await;
    let cleanup = home::remove_hub_json(&home);
    drop(lock);

    match inner {
        Ok(()) => cleanup,
        Err(err) => {
            let _ = cleanup;
            Err(err)
        }
    }
}

async fn run_locked(home: &std::path::Path) -> Result<(), HubError> {
    home::enforce_home_permissions(home)?;
    let logger = Arc::new(HubLogger::open(home)?);
    config::ensure_config_file(home)?;
    let boot = config::load_boot_config(home)?;

    let hub_db = home::prepare_hub_db(home)?;
    let store = tessik_store::Store::open(&hub_db).map_err(map_store_open_error)?;
    home::enforce_hub_db_modes(home)?;

    let artifacts = ArtifactStore::new(home.to_path_buf(), store.clone());
    artifacts.cleanup_orphan_temp_files()?;
    artifacts.collect_garbage(now_epoch_ms())?;

    let runtime = initialize_hub_runtime(home);
    logger.log_runtime_probe(&runtime)?;

    let (listener, actual_port) = server::bind_loopback(boot.port)
        .await
        .map_err(|err| HubError::io("binding loopback listener", err))?;
    let bootstrap_token = token::generate_bootstrap_token()?;
    logger.register_secret(Secret::new(bootstrap_token.clone()));
    let base_url = format!("http://127.0.0.1:{actual_port}");
    home::write_hub_json(home, &base_url, &bootstrap_token)?;

    let gc_task = spawn_periodic_gc(artifacts.clone());
    let result = server::serve(
        listener,
        server::ServeParams {
            port: actual_port,
            hub_name: boot.hub_name,
            token: bootstrap_token,
            dev_origin: boot.dev_origin,
            store: store.clone(),
            artifacts,
            logger,
            effect_handler: Arc::new(UnavailableHostEffectHandler),
            runtime,
        },
        shutdown_signal(),
    )
    .await
    .map_err(|err| HubError::io("serving HTTP API", err));
    gc_task.abort();
    let _ = gc_task.await;

    match result {
        Ok(()) => {
            store
                .close_clean()
                .map_err(|err| HubError::Store(format!("closing hub store: {err}")))?;
            home::enforce_hub_db_modes(home)?;
            Ok(())
        }
        Err(err) => Err(err),
    }
}

/// Resolve the OMP runtime state without ever failing Hub startup.
fn initialize_hub_runtime(home: &std::path::Path) -> RuntimeState {
    match std::env::current_exe() {
        Ok(hub_exe) => runtime::initialize_runtime(home, &hub_exe),
        Err(_) => RuntimeState::Unavailable(RuntimeUnavailable {
            reason: RuntimeUnavailableReason::HubExecutableUnavailable,
        }),
    }
}

fn map_store_open_error(error: tessik_store::StoreError) -> HubError {
    match error {
        tessik_store::StoreError::Corrupt => HubError::StoreCorrupt,
        tessik_store::StoreError::NewerSchema { found, supported } => {
            HubError::SchemaTooNew { found, supported }
        }
        tessik_store::StoreError::MigrationFailed { version } => {
            HubError::MigrationFailed { version }
        }
        other => HubError::Store(format!("opening hub store: {other}")),
    }
}

fn now_epoch_ms() -> i64 {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Debug-build-only GC period override used by the real-binary smoke suite.
/// Production always uses [`tessik_core::ARTIFACT_GC_PERIOD_MS`].
fn gc_period() -> Duration {
    #[cfg(debug_assertions)]
    {
        if let Ok(raw) = std::env::var("TESSIK_TEST_ARTIFACT_GC_PERIOD_MS")
            && let Ok(millis) = raw.parse::<u64>()
            && millis > 0
        {
            return Duration::from_millis(millis);
        }
    }
    Duration::from_millis(tessik_core::ARTIFACT_GC_PERIOD_MS)
}

fn spawn_periodic_gc(artifacts: ArtifactStore) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(gc_period());
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick resolves immediately; consume it so the first GC pass
        // runs after a full period instead of delaying startup.
        interval.tick().await;
        loop {
            interval.tick().await;
            let worker = artifacts.clone();
            let now_ms = now_epoch_ms();
            match tokio::task::spawn_blocking(move || worker.collect_garbage(now_ms)).await {
                Ok(Ok(_report)) => {}
                Ok(Err(err)) => eprintln!("artifact garbage collection failed: {err}"),
                Err(_) => eprintln!("artifact garbage collection task failed"),
            }
        }
    })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {},
                    _ = terminate.recv() => {},
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
