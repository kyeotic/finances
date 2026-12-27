//! `/api/push`: the devices that get a notification for each new charge.

use serde::{Deserialize, Serialize};

/// `GET /api/push`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Push {
    /// What a device needs to turn notifications on, in base64url.
    pub public_key: String,
    /// The [`Device::endpoint`]s of the user's devices.
    pub devices: Vec<String>,
}

/// `PUT /api/push` turns notifications on for a device, and sends it the first one. This is the JSON that
/// the browser makes of a `PushSubscription`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// The device's address at its push service.
    pub endpoint: String,
    pub keys: DeviceKeys,
}

/// Both in base64url.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceKeys {
    pub p256dh: String,
    pub auth: String,
}

/// `POST /api/push/off` turns them off for a device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceOff {
    pub endpoint: String,
}
