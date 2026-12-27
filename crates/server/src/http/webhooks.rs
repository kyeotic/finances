//! `/webhooks/{id}`, where other services send us something, and `/api/webhooks`, where the user sets that
//! up (docs/deployment.md, "Webhooks").

use super::{AppState, Failed, Sess};
use crate::amazon;
use crate::store::{WebhookRow, ledger};
use crate::webhooks::{Data, Email, Request, Secret, Webhooks};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post, put};
use finances_api::webhooks::{Receiver, Webhook, WebhookInput, WebhookSecret};
use finances_crypto::Keyring;
use serde::Deserialize;
use serde_json::Value;

/// Pigeon asks for room for at least 10 MB.
const MAX_BODY: usize = 25 * 1024 * 1024;

/// What the debug receiver keeps, as every snapshot has it too.
const MAX_KEPT: usize = 2 * 1024 * 1024;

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
        .route("/requests/{id}", get(kept))
}

fn keys(webhooks: &Webhooks) -> Result<&Keyring, Failed> {
    webhooks.keys.as_ref().ok_or(Failed(
        StatusCode::SERVICE_UNAVAILABLE,
        "Webhooks aren't set up on this server: it has no PLAID_TOKEN_KEY to encrypt their secrets with."
            .into(),
    ))
}

async fn list(State(s): State<AppState>, Sess(me): Sess) -> Result<Json<Vec<Webhook>>, Failed> {
    let failures = s.db.webhook_failures(&me.uid).await?;
    let requests = s.db.kept_requests(&me.uid).await?;
    let webhooks = s.db.webhooks(&me.uid).await?;
    let view = |w: &WebhookRow| {
        let failures = failures.iter().filter(|(id, _)| *id == w.id);
        let requests = requests.iter().filter(|(id, _)| *id == w.id);
        s.webhooks.view(
            w,
            failures.map(|(_, f)| f.clone()).collect(),
            requests.map(|(_, r)| r.clone()).collect(),
        )
    };
    Ok(Json(webhooks.iter().map(view).collect()))
}

/// A request that the debug receiver kept. It's never sent as HTML, as someone else wrote it.
async fn kept(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, Failed> {
    let body = s.db.kept_body(&me.uid, &id).await?;
    Ok(([(CONTENT_TYPE, "application/json")], body))
}

async fn create(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(input): Json<WebhookInput>,
) -> Result<Json<Webhook>, Failed> {
    keys(&s.webhooks)?;
    let webhook = s.db.create_webhook(&me.uid, &input).await?;
    Ok(Json(s.webhooks.view(&webhook, vec![], vec![])))
}

async fn update(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(input): Json<WebhookInput>,
) -> Result<Json<()>, Failed> {
    Ok(Json(s.db.update_webhook(&me.uid, &id, &input).await?))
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

/// A request from another service. Pigeon tries again after any answer that isn't a success.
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
        let why = "Kyeeper doesn't have this webhook's secret yet";
        refused(StatusCode::UNAUTHORIZED, why)
    })?;
    let delivery = secret
        .check(&headers, &body, crate::auth::now())
        .map_err(|why| refused(StatusCode::UNAUTHORIZED, why))?;

    // From here on it's from the sender, so the user gets to see what fails.
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let field = |path| request.pointer(path).and_then(Value::as_str);
    let result = match webhook.receiver {
        Receiver::Amazon => amazon_request(&s, &webhook.user_id, delivery, &request).await,
        Receiver::Debug => {
            let about = field("/data/email/subject").or(field("/type"));
            keep(&s, &webhook, delivery, about, &body).await
        }
    };
    let noted = s.db.webhook_outcome(
        &webhook,
        delivery,
        field("/data/email/message_id"),
        field("/data/email/subject"),
        result.as_ref().err().map(|Failed(_, why)| why.as_str()),
    );
    if let Err(e) = noted.await {
        tracing::error!(error = %e, "can't note how a webhook's request went");
    }
    match result {
        // Past emails may have an older layout, which trying again doesn't change.
        Err(Failed(StatusCode::UNPROCESSABLE_ENTITY, _))
            if request.pointer("/data/backfill") == Some(&Value::Bool(true)) =>
        {
            Ok(StatusCode::NO_CONTENT)
        }
        result => result.map(|()| StatusCode::NO_CONTENT),
    }
}

fn unreadable(why: &str) -> Failed {
    refused(StatusCode::UNPROCESSABLE_ENTITY, why)
}

/// Keep a request whatever it is, also what other receivers skip or can't read.
async fn keep(
    s: &AppState,
    webhook: &WebhookRow,
    delivery: &str,
    about: Option<&str>,
    body: &[u8],
) -> Result<(), Failed> {
    if body.len() > MAX_KEPT {
        return Err(unreadable("It's larger than 2 MB, so it wasn't kept."));
    }
    let body = String::from_utf8_lossy(body);
    s.db.keep_request(webhook, delivery, about, &body).await?;
    tracing::info!(bytes = body.len(), "webhook request kept");
    Ok(())
}

/// What Pigeon sends about Amazon's emails.
async fn amazon_request(
    s: &AppState,
    user_id: &str,
    delivery: &str,
    request: &Value,
) -> Result<(), Failed> {
    let format = |_| unreadable("It isn't in Pigeon's format.");
    let request = Request::deserialize(request).map_err(format)?;
    if request.kind != "email.matched" {
        tracing::info!(kind = request.kind, "webhook");
        return Ok(());
    }
    let Data { email } = Data::deserialize(&request.data).map_err(format)?;
    amazon_email(s, user_id, delivery, &request.timestamp, email).await
}

/// An email from Amazon.
async fn amazon_email(
    s: &AppState,
    user_id: &str,
    delivery: &str,
    matched_at: &str,
    email: Email,
) -> Result<(), Failed> {
    let date = email.received_at.as_deref().or(email.date.as_deref());
    let day = date
        .unwrap_or(matched_at)
        .get(..10)
        .filter(|d| ledger::day(d).is_some())
        .ok_or_else(|| unreadable("It has no date."))?;
    let purchases = amazon::purchases(&email, day).map_err(unreadable)?;
    s.db.take_in_purchases(user_id, delivery, email.message_id.as_deref(), &purchases)
        .await?;
    tracing::info!(purchases = purchases.len(), "email from Amazon");
    Ok(())
}
