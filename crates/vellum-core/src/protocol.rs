use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Response returned by `GET /api/setup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupResponse {
    pub status: u16,
    pub api_key: String,
    pub friendly_id: String,
    pub image_url: String,
    pub message: String,
}

/// Response returned by `GET /api/display`.
///
/// Safety invariant `INV-FW-01`: `update_firmware` and `reset_firmware` are ALWAYS
/// `false`, and `firmware_url` is ALWAYS `None`, enforced by construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayResponse {
    pub status: u16,
    pub image_url: String,
    pub filename: String,
    pub refresh_rate: u32,
    reset_firmware: bool,
    update_firmware: bool,
    firmware_url: Option<String>,
    pub special_function: String,
}

impl DisplayResponse {
    pub fn new(image_url: String, filename: String, refresh_rate: u32) -> Self {
        Self {
            status: 0,
            image_url,
            filename,
            refresh_rate,
            reset_firmware: false,
            update_firmware: false,
            firmware_url: None,
            special_function: "none".to_owned(),
        }
    }

    pub fn reset_firmware(&self) -> bool {
        self.reset_firmware
    }

    pub fn update_firmware(&self) -> bool {
        self.update_firmware
    }

    pub fn firmware_url(&self) -> Option<&str> {
        self.firmware_url.as_deref()
    }
}

/// Request body accepted by `POST /api/log`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLogRequest {
    pub log: DeviceLogEnvelope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLogEnvelope {
    #[serde(default)]
    pub logs_array: Vec<Value>,
}

/// Response returned by `POST /api/webhooks/:slug`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookResponse {
    pub slug: String,
    pub rendered_hash: String,
    pub render_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_response_enforces_inv_fw_01() {
        let resp = DisplayResponse::new(
            "http://192.0.2.10:2300/screens/0123456789abcdef.png".to_owned(),
            "0123456789abcdef.png".to_owned(),
            900,
        );
        assert!(!resp.update_firmware());
        assert!(!resp.reset_firmware());
        assert!(resp.firmware_url().is_none());

        let json = serde_json::to_value(&resp).unwrap();
        assert_eq!(json["update_firmware"], false);
        assert_eq!(json["reset_firmware"], false);
        assert!(json["firmware_url"].is_null());
        assert_eq!(json["status"], 0);
    }
}
