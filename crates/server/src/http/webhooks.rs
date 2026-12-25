//! `/webhooks/{id}`, where other services send us something, and `/api/webhooks`, where the user sets that
//! up (docs/deployment.md, "Webhooks").

use super::{AppState, Failed, Sess};
use crate::amazon;
use crate::store::ledger;
use crate::webhooks::{Data, Request, Secret, Webhooks};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{get, post, put};
use finances_api::webhooks::{Receiver, Webhook, WebhookInput, WebhookSecret};
use finances_crypto::Keyring;

/// Pigeon asks for room for at least 10 MB.
const MAX_BODY: usize = 25 * 1024 * 1024;

/// For other services. A signature takes the place of the login and of Cloudflare Access.
pub fn receivers() -> Router<AppState> {
    Router::new().route(
        "/webhooks/{id}",
        post(receive).layer(DefaultBodyLimit::max(MAX_BODY)),
    )
}

/// For the UI, under `/api/webhooks`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/{id}", put(update).delete(remove))
        .route("/{id}/secret", put(save_secret))
}

fn keys(webhooks: &Webhooks) -> Result<&Keyring, Failed> {
    webhooks.keys.as_ref().ok_or(Failed(
        StatusCode::SERVICE_UNAVAILABLE,
        "Webhooks aren't set up on this server: it has no PLAID_TOKEN_KEY to encrypt their secrets with."
            .into(),
    ))
}

async fn list(State(s): State<AppState>, Sess(me): Sess) -> Result<Json<Vec<Webhook>>, Failed> {
    let webhooks = s.db.webhooks(&me.uid).await?;
    Ok(Json(webhooks.iter().map(|w| s.webhooks.view(w)).collect()))
}

async fn create(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(input): Json<WebhookInput>,
) -> Result<Json<Webhook>, Failed> {
    keys(&s.webhooks)?;
    let webhook = s.db.create_webhook(&me.uid, &input).await?;
    Ok(Json(s.webhooks.view(&webhook)))
}

async fn update(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(input): Json<WebhookInput>,
) -> Result<Json<Webhook>, Failed> {
    let webhook = s.db.update_webhook(&me.uid, &id, &input).await?;
    Ok(Json(s.webhooks.view(&webhook)))
}

async fn save_secret(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(WebhookSecret { secret }): Json<WebhookSecret>,
) -> Result<Json<()>, Failed> {
    let secret = secret.trim();
    Secret::parse(secret).map_err(|why| Failed(StatusCode::BAD_REQUEST, why.into()))?;
    let sealed = keys(&s.webhooks)?.seal(
        secret.as_bytes(),
        &Webhooks::aad(&id),
        crate::auth::nonce24(),
    );
    Ok(Json(s.db.save_webhook_secret(&me.uid, &id, &sealed).await?))
}

async fn remove(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Result<Json<()>, Failed> {
    Ok(Json(s.db.delete_webhook(&me.uid, &id).await?))
}

fn refused(status: StatusCode, why: &str) -> Failed {
    tracing::warn!(why, "webhook request refused");
    Failed(status, why.into())
}

/// An email that Pigeon sends. Pigeon tries again after any answer that isn't a success.
async fn receive(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, Failed> {
    let webhook = s.db.webhook_at(&id).await?;
    let secret = s.webhooks.secret(&webhook).map_err(|e| {
        tracing::error!(error = %format!("{e:#}"), "can't open a webhook's secret");
        Failed(
            StatusCode::SERVICE_UNAVAILABLE,
            "can't open this webhook's secret".into(),
        )
    })?;
    let secret = secret.ok_or_else(|| {
        let why = "KyFy doesn't have this webhook's secret yet";
        refused(StatusCode::UNAUTHORIZED, why)
    })?;
    let delivery = secret
        .check(&headers, &body, crate::auth::now())
        .map_err(|why| refused(StatusCode::UNAUTHORIZED, why))?;

    let unreadable = |why: &str| refused(StatusCode::UNPROCESSABLE_ENTITY, why);
    let request: Request =
        serde_json::from_slice(&body).map_err(|_| unreadable("not Pigeon's format"))?;
    if request.kind != "email.matched" {
        tracing::info!(kind = request.kind, "webhook");
        return Ok(StatusCode::NO_CONTENT);
    }
    let data: Data =
        serde_json::from_value(request.data).map_err(|_| unreadable("not Pigeon's format"))?;
    match webhook.receiver {
        Receiver::Amazon => {
            amazon_email(&s, &webhook.user_id, delivery, &request.timestamp, data).await?
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// An email from Amazon. If a new one can't be read, the answer is an error, so that Pigeon tells its user:
/// that's how they learn that Amazon has changed its emails. Past emails may have an older layout, so for
/// those it's only logged.
async fn amazon_email(
    s: &AppState,
    user_id: &str,
    delivery: &str,
    matched_at: &str,
    Data { backfill, email }: Data,
) -> Result<(), Failed> {
    let unreadable = |why: &str| refused(StatusCode::UNPROCESSABLE_ENTITY, why);
    let date = email.received_at.as_deref().or(email.date.as_deref());
    let day = date
        .unwrap_or(matched_at)
        .get(..10)
        .filter(|d| ledger::day(d).is_some())
        .ok_or_else(|| unreadable("no date"))?;
    let purchases = match amazon::purchases(&email, day) {
        Err(why) if backfill => {
            tracing::warn!(why, "a past email from Amazon can't be read");
            return Ok(());
        }
        found => found.map_err(unreadable)?,
    };
    s.db.take_in_purchases(user_id, delivery, email.message_id.as_deref(), &purchases)
        .await?;
    tracing::info!(purchases = purchases.len(), "email from Amazon");
    Ok(())
}
