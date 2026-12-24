//! `/api/plaid`: link bank logins and list them.

use super::{AppState, Sess, err};
use crate::plaid::Plaid;
use crate::store::StoreError;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use finances_api::plaid::{LinkFinished, LinkStarted, LinkedItem};
use std::sync::Arc;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/items", get(items))
        .route("/link", post(start))
        .route("/link/finish", post(finish))
}

struct Failed(StatusCode, String);

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        err(self.0, self.1)
    }
}

fn configured(s: &AppState) -> Result<Arc<Plaid>, Failed> {
    s.plaid.clone().ok_or_else(|| {
        Failed(
            StatusCode::SERVICE_UNAVAILABLE,
            "Plaid isn't set up on this server".into(),
        )
    })
}

/// Plaid's own error text goes to the user: it says what to fix, and holds no token.
fn plaid_failed(e: anyhow::Error) -> Failed {
    let msg = format!("{e:#}");
    tracing::warn!(error = %msg, "plaid");
    Failed(StatusCode::BAD_GATEWAY, msg)
}

async fn items(
    State(s): State<AppState>,
    Sess(session): Sess,
) -> Result<Json<Vec<LinkedItem>>, Failed> {
    let plaid = configured(&s)?;
    s.db.plaid_items(&session.uid, plaid.environment())
        .await
        .map(Json)
        .map_err(|e: StoreError| {
            tracing::error!(error = %e, "listing plaid items");
            Failed(StatusCode::INTERNAL_SERVER_ERROR, "database error".into())
        })
}

async fn start(
    State(s): State<AppState>,
    Sess(session): Sess,
) -> Result<Json<LinkStarted>, Failed> {
    let url = configured(&s)?
        .start_link(&s.db, &session.uid)
        .await
        .map_err(plaid_failed)?;
    Ok(Json(LinkStarted { url }))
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
