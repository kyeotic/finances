//! `/api/push`: turn notifications for new charges on and off for a device.

use super::plaid::{configured, return_url};
use super::{AppState, Failed, Sess};
use crate::push;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{get, post};
use finances_api::push::{Device, DeviceOff, Push};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(devices).put(turn_on))
        .route("/off", post(turn_off))
}

fn failed(e: anyhow::Error) -> Failed {
    let msg = format!("{e:#}");
    tracing::warn!(error = %msg, "push");
    Failed(StatusCode::SERVICE_UNAVAILABLE, msg)
}

async fn devices(State(s): State<AppState>, Sess(me): Sess) -> Result<Json<Push>, Failed> {
    let devices = s.db.push_devices(&me.uid).await?;
    Ok(Json(Push {
        public_key: push::public_key(&s.db).await.map_err(failed)?,
        devices: devices.into_iter().map(|(d, _)| d.endpoint).collect(),
    }))
}

async fn turn_on(
    State(s): State<AppState>,
    Sess(me): Sess,
    headers: HeaderMap,
    Json(device): Json<Device>,
) -> Result<Json<()>, Failed> {
    // Charges only come from Plaid.
    let plaid = configured(&s)?;
    push::turn_on(&s.db, &me.uid, &device, &return_url(&s, &plaid, &headers))
        .await
        .map_err(failed)?;
    Ok(Json(()))
}

async fn turn_off(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(device): Json<DeviceOff>,
) -> Result<Json<()>, Failed> {
    s.db.remove_push_device(&me.uid, &device.endpoint).await?;
    Ok(Json(()))
}
