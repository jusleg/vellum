//! Vellum HTTP server: TRMNL device protocol, scoped webhooks, OIDC, /mcp, /metrics, and embedded UI.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    tracing::info!(
        width = vellum_core::DEFAULT_WIDTH,
        height = vellum_core::DEFAULT_HEIGHT,
        "vellum scaffold initialized"
    );
    Ok(())
}
