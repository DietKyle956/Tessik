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
    home::prepare_owned_dirs(&home)?;
    config::ensure_config_file(&home)?;
    let boot = config::load_boot_config(&home)?;

    let (listener, actual_port) = server::bind_loopback(boot.port)
        .await
        .map_err(|err| HubError::io("binding loopback listener", err))?;
    let bootstrap_token = token::generate_bootstrap_token()?;
    let base_url = format!("http://127.0.0.1:{actual_port}");
    home::write_hub_json(&home, &base_url, &bootstrap_token)?;

    let serve_result = server::serve(listener, actual_port, boot.hub_name, shutdown_signal()).await;
    let cleanup_result = home::remove_hub_json(&home);
    drop(lock);

    serve_result.map_err(|err| HubError::io("serving HTTP API", err))?;
    cleanup_result?;
    Ok(())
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
