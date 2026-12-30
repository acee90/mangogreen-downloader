mod auth;
mod cli;
mod downloader;
mod firefox;
mod models;
mod native_host;
mod net;
mod server;

use std::io::IsTerminal;
use std::net::SocketAddr;

use models::{AppState, Config};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    if native_host::is_native_host_call(std::env::args().nth(1).as_deref()) {
        // stdout carries the protocol here, so logging stays off.
        if native_host::run().await.is_err() {
            std::process::exit(1);
        }
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::run(&args).await {
        std::process::exit(code);
    }

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    let config = Config::from_env();
    if config.password.is_too_short() {
        tracing::error!(
            "MANGOGREEN_PASSWORD는 {}자 이상이어야 합니다. 고친 뒤 다시 켜세요.",
            auth::MIN_PASSWORD_CHARS
        );
        std::process::exit(1);
    }
    if let Err(e) = tokio::fs::create_dir_all(&config.download_dir).await {
        tracing::error!("Failed to create DOWNLOAD_DIR: {e}");
    }
    if let Err(e) = tokio::fs::create_dir_all(&config.state_dir).await {
        tracing::error!("Failed to create STATE_DIR: {e}");
    }

    let bind_addr = format!("{}:{}", config.host, config.port);
    tracing::info!(
        "Starting mangogreen-engine on http://{} (DOWNLOAD_DIR={}, HLS_CONCURRENCY={})",
        bind_addr,
        config.download_dir.display(),
        config.hls_concurrency
    );

    let state = AppState::new(config);
    let app = server::build_router(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .expect("failed to bind address");
    // The login needs to know the device, to slow down guessing.
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server error");
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        // Sent by `docker stop` and systemd. As the first process of a container, the engine
        // would otherwise ignore it.
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            tracing::info!("Shutting down mangogreen-engine");
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("Shutting down mangogreen-engine");
}
