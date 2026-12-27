//! `/api/plaid`: link bank logins, list and remove them, and fetch their transactions.

use super::{AppState, Auth, Failed, Sess};
use crate::logos;
use crate::plaid::Plaid;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{delete, get, post};
use finances_api::ledger::Imported;
use finances_api::plaid::{LinkFinished, LinkStarted, LinkedItem};
use std::sync::Arc;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/items", get(items))
        .route("/items/{id}", delete(remove))
        .route("/items/{id}/link", post(start_again))
        .route("/items/{id}/refresh", post(refresh))
        .route("/link", post(start))
        .route("/link/finish", post(finish))
        .route("/sync", post(sync))
}

pub fn configured(s: &AppState) -> Result<Arc<Plaid>, Failed> {
    s.plaid.clone().ok_or_else(|| {
        Failed(
            StatusCode::SERVICE_UNAVAILABLE,
            "Plaid isn't set up on this server".into(),
        )
    })
}

/// Where to reopen the app after leaving for Plaid or tapping a notification.
pub fn return_url(s: &AppState, plaid: &Plaid, headers: &HeaderMap) -> String {
    match &s.auth {
        Auth::Oidc(o) => o.public_url(headers),
        Auth::None { .. } | Auth::Key { .. } => plaid.public_url().to_owned(),
    }
}

/// Plaid's own error text goes to the user: it says what to fix, and holds no token.
fn plaid_failed(e: anyhow::Error) -> Failed {
    let msg = format!("{e:#}");
    tracing::warn!(error = %msg, "plaid");
    Failed(StatusCode::SERVICE_UNAVAILABLE, msg)
}

async fn items(
    State(s): State<AppState>,
    Sess(session): Sess,
) -> Result<Json<Vec<LinkedItem>>, Failed> {
    let plaid = configured(&s)?;
    Ok(Json(
        s.db.plaid_items(&session.uid, plaid.environment()).await?,
    ))
}

async fn start(
    State(s): State<AppState>,
    Sess(session): Sess,
    headers: HeaderMap,
) -> Result<Json<LinkStarted>, Failed> {
    let plaid = configured(&s)?;
    let url = plaid
        .start_link(&s.db, &session.uid, None, &return_url(&s, &plaid, &headers))
        .await
        .map_err(plaid_failed)?;
    Ok(Json(LinkStarted { url }))
}

async fn start_again(
    State(s): State<AppState>,
    Sess(session): Sess,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<LinkStarted>, Failed> {
    let plaid = configured(&s)?;
    let url = plaid
        .start_link(
            &s.db,
            &session.uid,
            Some(&id),
            &return_url(&s, &plaid, &headers),
        )
        .await
        .map_err(plaid_failed)?;
    Ok(Json(LinkStarted { url }))
}

async fn remove(
    State(s): State<AppState>,
    Sess(session): Sess,
    Path(id): Path<String>,
) -> Result<Json<()>, Failed> {
    configured(&s)?
        .remove(&s.db, &session.uid, &id)
        .await
        .map_err(plaid_failed)?;
    Ok(Json(()))
}

async fn finish(
    State(s): State<AppState>,
    Sess(session): Sess,
) -> Result<Json<LinkFinished>, Failed> {
    let plaid = configured(&s)?;
    // In a task of its own: if the browser goes away, axum drops this handler, and a token that was
    // already exchanged would be lost before it's stored.
    let linked = tokio::spawn(async move { plaid.collect_links(&s.db, &session.uid).await })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r)
        .map_err(plaid_failed)?;
    Ok(Json(LinkFinished { linked }))
}

async fn sync(State(s): State<AppState>, Sess(session): Sess) -> Result<Json<Imported>, Failed> {
    let done = configured(&s)?.sync(&s.db, &session.uid).await;
    fetched(s, session.uid, done)
}

async fn refresh(
    State(s): State<AppState>,
    Sess(session): Sess,
    Path(id): Path<String>,
) -> Result<Json<Imported>, Failed> {
    let done = configured(&s)?.refresh(&s.db, &session.uid, &id).await;
    fetched(s, session.uid, done)
}

fn fetched(
    s: AppState,
    user_id: String,
    done: anyhow::Result<Imported>,
) -> Result<Json<Imported>, Failed> {
    let done = done.map_err(plaid_failed)?;
    // Its logos are kept here too, but nobody has to wait for them.
    tokio::spawn(logos::save_missing(s.db, user_id));
    Ok(Json(done))
}
