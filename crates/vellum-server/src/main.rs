use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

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

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!("vellum-server {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--healthcheck") => {
            if run_healthcheck() {
                return Ok(());
            }
            std::process::exit(1);
        }
        _ => {}
    }

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run_server())
}

/// Self-contained HTTP `/up` probe so minimal distroless containers do not need `curl` or `/bin/sh`.
fn run_healthcheck() -> bool {
    let port = std::env::var("VELLUM_BIND_ADDR")
        .ok()
        .and_then(|s| s.parse::<SocketAddr>().ok())
        .map(|a| a.port())
        .unwrap_or(2300);
    let target = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&target, Duration::from_secs(2)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET /up HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    let Ok(n) = stream.read(&mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
}

async fn run_server() -> anyhow::Result<()> {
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
    state.sweep_stale_pngs(0);

    // Periodic hourly GC for stale render cache rows and unreferenced PNG files on disk.
    {
        let gc_state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(3600));
            interval.tick().await;
            loop {
                interval.tick().await;
                let st = Arc::clone(&gc_state);
                let _ = tokio::task::spawn_blocking(move || st.sweep_stale_pngs(300)).await;
            }
        });
    }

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

    let app_srv = axum::serve(
        app_listener,
        app_router(Arc::clone(&state))
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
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
