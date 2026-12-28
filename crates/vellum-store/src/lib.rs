//! SQLite persistence layer, migrations, revision history, and smart scheduling state.

pub mod auth;
pub mod error;
pub mod migrations;
pub mod store;

pub use auth::{
    CreatedOAuthToken, CreatedSession, CreatedToken, OAuthAuthCode, OAuthClient, OAuthTokenRecord,
    OidcSession, PendingOAuthConsent, PendingOidcAuth, compute_content_hash, constant_time_eq_hex,
    generate_friendly_id, generate_secret_token, sha256_hex,
};
pub use error::StoreError;
pub use migrations::CURRENT_SCHEMA_VERSION;
pub use store::{
    BatteryTelemetryOutcome, DEFAULT_DEVICE_LOG_RING_SIZE, DeviceLogEntry, PlaylistWithItems,
    RegisterDeviceInput, RegisteredDevice, ScreenRenderRecord, SetPlaylistInput,
    SetPlaylistItemInput, Store, TelemetryInput, UpdateDeviceSettingsInput, UpsertAlertPinInput,
    UpsertScreenInput, WakeResult, WebhookAlertAction, WebhookPushResult,
};
pub use vellum_core::{DEFAULT_HEIGHT, DEFAULT_WIDTH};

#[cfg(test)]
#[path = "model_tests.rs"]
mod store_model_tests;
