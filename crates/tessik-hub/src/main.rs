//! `tessik-hub` foreground entrypoint.

use std::process::ExitCode;

use tessik_hub::config;
use tessik_hub::error::HubError;
use tessik_hub::home;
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
    home::prepare_owned_dirs(home)?;
    config::ensure_config_file(home)?;
    let boot = config::load_boot_config(home)?;

    let hub_db = home::prepare_hub_db(home)?;
    let store = tessik_store::Store::open(&hub_db)
        .map_err(|err| HubError::Store(format!("opening hub store: {err}")))?;
    home::enforce_hub_db_modes(home)?;

    let (listener, actual_port) = server::bind_loopback(boot.port)
        .await
        .map_err(|err| HubError::io("binding loopback listener", err))?;
    let bootstrap_token = token::generate_bootstrap_token()?;
    let base_url = format!("http://127.0.0.1:{actual_port}");
    home::write_hub_json(home, &base_url, &bootstrap_token)?;

    let result = server::serve(
        listener,
        actual_port,
        boot.hub_name,
        bootstrap_token,
        boot.dev_origin,
        store.clone(),
        shutdown_signal(),
    )
    .await
    .map_err(|err| HubError::io("serving HTTP API", err));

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
