use anyhow::Context as _;
use narwhal_server::{AppState, Config, Store, router};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("MAIL_SERVER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let config = Config::from_env()?;
    let store = Store::open(&config.data_dir)?;
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("listen on {}", config.bind))?;
    tracing::info!(
        bind = %config.bind,
        public_url = config.public_url.as_deref().unwrap_or("(unset: OAuth off)"),
        data_dir = %config.data_dir.display(),
        dev_routes = config.dev,
        "narwhal-server listening"
    );
    let state = AppState::new(config, store)?;
    if let Some(upstream) = &state.upstream {
        tracing::info!(client_id = %upstream.client_id(), "OAuth client");
    }
    if let Some(registrar) = &state.registrar {
        registrar.spawn();
    }
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
