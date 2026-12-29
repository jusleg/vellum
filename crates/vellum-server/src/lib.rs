//! Vellum HTTP server library: TRMNL device API, scoped webhooks, dedicated
//! Prometheus `/metrics` listener, and background HTTP JSON source poller.

pub mod cache;
pub mod config;
pub mod mcp;
pub mod metrics;
pub mod oauth;
pub mod oidc;
pub mod poller;
pub mod routes;
pub mod state;
pub mod ui;
