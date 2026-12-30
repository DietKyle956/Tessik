//! `tessik-hub` foreground entrypoint.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tessik_core::keychain::Keychain;
use tessik_core::secret::Secret;
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::config;
use tessik_hub::effects::{
    HostEffectExecutor, HostEffectHandler, UnavailableHostEffectExecutor,
    UnavailableHostEffectHandler,
};
use tessik_hub::error::HubError;
use tessik_hub::home;
use tessik_hub::keychain::OsKeychain;
use tessik_hub::logging::HubLogger;
use tessik_hub::provider_keys::HttpsVerificationTransport;
use tessik_hub::runtime::{self, RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server;
use tessik_hub::session_roles::SessionRoleRegistry;
use tessik_hub::token;

fn main() -> ExitCode {
    // The OS keychain backend constructs a blocking D-Bus client whose internals
    // drive their own Tokio runtime. Build it before the Hub's runtime exists so
    // the nested `block_on` does not panic.
    let keychain = initialize_keychain();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let err = HubError::io("building async runtime", err);
            eprintln!("{err}");
            return ExitCode::from(err.exit_code() as u8);
        }
    };
    match runtime.block_on(run(keychain)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(err.exit_code() as u8)
        }
    }
}

async fn run(keychain: Arc<dyn Keychain + Send + Sync>) -> Result<(), HubError> {
    home::restrict_process_umask();
    let (home, lock) = home::prepare_and_lock()?;
    let inner = run_locked(&home, keychain).await;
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

async fn run_locked(
    home: &std::path::Path,
    keychain: Arc<dyn Keychain + Send + Sync>,
) -> Result<(), HubError> {
    home::enforce_home_permissions(home)?;
    let logger = Arc::new(HubLogger::open(home)?);
    config::ensure_config_file(home)?;
    let boot = config::load_boot_config(home)?;

    let hub_db = home::prepare_hub_db(home)?;
    let store = tessik_store::Store::open(&hub_db).map_err(map_store_open_error)?;
    home::enforce_hub_db_modes(home)?;
    // Seed the single personal Project exactly once (ADR 0002 startup
    // order, ADR 0012): the row and its host `project_created` event share
    // one writer transaction, and restarts replay as a no-op.
    store
        .ensure_personal_project(now_epoch_ms())
        .map_err(|err| HubError::Store(format!("seeding personal project: {err}")))?;

    let artifacts = ArtifactStore::new(home.to_path_buf(), store.clone());
    artifacts.cleanup_orphan_temp_files()?;
    artifacts.collect_garbage(now_epoch_ms())?;

    let runtime = initialize_hub_runtime(home);

    let (listener, actual_port) = server::bind_loopback(boot.port)
        .await
        .map_err(|err| HubError::io("binding loopback listener", err))?;
    let bootstrap_token = token::generate_bootstrap_token()?;
    logger.register_secret(Secret::new(bootstrap_token.clone()));
    let base_url = format!("http://127.0.0.1:{actual_port}");
    home::write_hub_json(home, &base_url, &bootstrap_token)?;

    let provider_keys = Arc::new(HttpsVerificationTransport::new());

    let gc_task = spawn_periodic_gc(artifacts.clone());
    let effect_handler: Arc<dyn HostEffectHandler> = Arc::new(UnavailableHostEffectHandler);
    let effect_executor: Arc<dyn HostEffectExecutor> = Arc::new(UnavailableHostEffectExecutor);
    let result = server::serve(
        listener,
        server::ServeParams {
            port: actual_port,
            hub_name: boot.hub_name,
            token: bootstrap_token,
            dev_origin: boot.dev_origin,
            store: store.clone(),
            home: home.to_path_buf(),
            artifacts,
            logger,
            effect_handler,
            effect_executor,
            runtime,
            keychain,
            provider_keys,
            session_roles: Arc::new(SessionRoleRegistry::new()),
            turn_retry_control: None,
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

/// Initialize the keychain seam for provider presence projection.
///
/// Must be called before entering the Hub's Tokio runtime: on Linux the
/// Secret Service store connects through a blocking client that drives its own
/// runtime, which panics if nested inside an active runtime context.
fn initialize_keychain() -> Arc<dyn Keychain + Send + Sync> {
    #[cfg(debug_assertions)]
    if std::env::var_os("TESSIK_TEST_KEYCHAIN_UNAVAILABLE").is_some() {
        return Arc::new(OsKeychain::unavailable());
    }
    Arc::new(OsKeychain::init())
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
