use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;
use presenton_server::config::Config;
use tracing_subscriber::EnvFilter;

/// Gives freed memory back to the OS at once, without environment variables
/// (docs/resources.md); `_RJEM_MALLOC_CONF` still overrides the built-in options.
#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
/// A build that misses `.cargo/config.toml` would silently use jemalloc's defaults.
#[cfg(target_os = "linux")]
const _: &str = env!("JEMALLOC_SYS_WITH_MALLOC_CONF", "jemalloc options missing: build inside the workspace (.cargo/config.toml)");

fn main() -> Result<ExitCode> {
    // The child process Smart slides' scripts run in (`export::smart`); not a public command.
    if std::env::args_os().nth(1).is_some_and(|a| a == presenton_smart::child::ARGUMENT) {
        return Ok(presenton_smart::child::main());
    }
    serve()?;
    Ok(ExitCode::SUCCESS)
}

#[tokio::main]
async fn serve() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_env("LOG_LEVEL").unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let config = Config::parse();
    let listen = config.listen.clone();
    let user_config_path = config.user_config_path.clone().unwrap_or_else(|| config.app_data_dir.join("userConfig.json"));
    presenton_server::bootstrap::run(&config.app_data_dir, &user_config_path, &|k| std::env::var(k).ok())?;
    let state = presenton_server::build_state(config).await?;
    let app = presenton_server::routes::app(state);
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    presenton_server::ui_proxy::init_from_env(listener.local_addr()?);
    tracing::info!(%listen, "presenton listening");
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(shutdown())
        .await?;
    presenton_server::ui_proxy::shutdown().await;
    Ok(())
}

/// Ctrl-C, or SIGTERM (`docker stop`; as PID 1 nothing else would end the process).
async fn shutdown() {
    #[cfg(unix)]
    {
        let term = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = term => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
