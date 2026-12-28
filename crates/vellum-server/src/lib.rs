//! Vellum HTTP server library: TRMNL device API, scoped webhooks, dedicated
//! Prometheus `/metrics` listener, and Open-Meteo background weather poller.

pub mod cache;
pub mod config;
pub mod mcp;
pub mod metrics;
pub mod oauth;
pub mod oidc;
pub mod routes;
pub mod state;
pub mod ui;
pub mod weather;
