use std::sync::Arc;

use chrono::Utc;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;
use vellum_render::Renderer;
use vellum_server::cache::PngCache;
use vellum_server::config::ServerConfig;
use vellum_server::metrics::{Metrics, metrics_router};
use vellum_server::routes::app_router;
use vellum_server::state::AppState;
use vellum_server::weather::spawn_weather_poller;
use vellum_store::Store;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,vellum_server=info")),
        )
        .init();

    let config = ServerConfig::from_env()?;
    let store = Store::open(config.db_path())?;
    let cache = PngCache::new(config.screens_dir())?;
    let renderer = Renderer::new();
    let metrics = Arc::new(Metrics::new());

    let weather_cfg = config.weather.clone();
    let bind_addr = config.bind_addr;
    let metrics_addr = config.metrics_bind_addr;

    let state = Arc::new(AppState::new(
        config,
        store,
        renderer,
        cache,
        Arc::clone(&metrics),
    ));
    state.seed_default_screens_if_empty(Utc::now())?;
    state.refresh_active_alert_metrics(Utc::now());

    if let Some(wcfg) = weather_cfg {
        tracing::info!(
            location = %wcfg.location_name,
            poll_minutes = wcfg.poll_minutes,
            "starting Open-Meteo weather poller"
        );
        let _poller = spawn_weather_poller(Arc::clone(&state), wcfg);
    }

    let app_listener = TcpListener::bind(bind_addr).await?;
    let metrics_listener = TcpListener::bind(metrics_addr).await?;

    tracing::info!(
        bind_addr = %bind_addr,
        metrics_bind_addr = %metrics_addr,
        "vellum-server listening"
    );

    let app_srv = axum::serve(app_listener, app_router(Arc::clone(&state)))
        .with_graceful_shutdown(shutdown_signal());
    let metrics_srv = axum::serve(metrics_listener, metrics_router(metrics))
        .with_graceful_shutdown(shutdown_signal());

    tokio::try_join!(app_srv, metrics_srv)?;
    tracing::info!("vellum-server shut down cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
