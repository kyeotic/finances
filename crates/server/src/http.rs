//! The HTTP side: `/api`, login, health checks and the built UI. The current user comes from the
//! session cookie (`auth`), or is the one local user with `AUTH_MODE=none`. The internal listener
//! ([`internal_router`]) serves the same `/api` to a bearer key.

mod envelopes;
mod ledger;
mod plaid;
mod push;
mod webhooks;

use crate::auth::{self, Auth};
use crate::claude::Claude;
use crate::plaid::Plaid;
use crate::store::{Database, StoreError};
use crate::webhooks::Webhooks;
use axum::Router;
use axum::extract::{FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use finances_api as api;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Clone)]
pub struct AppState {
    pub auth: Auth,
    pub db: Database,
    /// `None`: Plaid is off.
    pub plaid: Option<Arc<Plaid>>,
    /// `None`: Claude is off.
    pub claude: Option<Arc<Claude>>,
    pub webhooks: Webhooks,
}

/// The `/api` routes, shared by both listeners (the auth in `AppState` decides who's calling).
/// Add your app's routes here. A handler that takes [`Sess`] needs a login.
fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/me", get(me))
        .nest("/plaid", plaid::routes())
        .nest("/push", push::routes())
        .nest("/webhooks", webhooks::routes())
        .merge(envelopes::routes())
        .merge(ledger::routes())
        .fallback(|| async { err(StatusCode::NOT_FOUND, "no such API route") })
        .layer(axum::middleware::from_fn(auth::require_csrf_header))
}

/// The public listener (behind the tunnel): health, `/api`, login, webhooks and the UI.
pub fn router(state: AppState, ui_dir: Option<PathBuf>) -> Router {
    let login = Router::new()
        .route("/login", get(login))
        .route("/callback", get(callback))
        .route(
            "/logout",
            post(logout).layer(axum::middleware::from_fn(auth::require_csrf_header)),
        );

    let mut app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(readyz))
        .nest(
            "/api",
            api_routes()
                .layer(axum::middleware::from_fn(log_timing))
                // API data never sits in a browser or proxy cache.
                .layer(axum::middleware::map_response(
                    |mut res: Response| async move {
                        res.headers_mut()
                            .entry(axum::http::header::CACHE_CONTROL)
                            .or_insert(axum::http::HeaderValue::from_static("no-store"));
                        res
                    },
                )),
        )
        .nest("/auth", login)
        .with_state(state.clone());

    let mut scripts = vec![];
    if let Some(dir) = ui_dir {
        // SPA: unknown paths fall back to index.html so client-side routes work on reload.
        let index = dir.join("index.html");
        scripts = std::fs::read_to_string(&index)
            .map(|html| inline_script_hashes(&html))
            .unwrap_or_default();
        let ui = Router::new()
            .fallback_service(ServeDir::new(&dir).fallback(ServeFile::new(index)))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                require_login,
            ));
        app = app.fallback_service(ui);
    }
    let csp = content_security_policy(&scripts);
    let receivers = webhooks::receivers().with_state(state.clone());
    // Webhooks are apart from that layer: a signature takes its place. `app` is merged into them and not
    // the other way round, because the fallback of the one merged last is kept, and it needs the layer.
    receivers
        .merge(app.layer(axum::middleware::from_fn_with_state(state, require_access)))
        .layer(axum::middleware::map_response(move |res: Response| {
            security_headers(res, csp.clone())
        }))
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(tower_http::trace::TraceLayer::new_for_http())
}

/// `'sha256-…'` sources for the inline `<script>`s of the built `index.html` (trunk's module
/// loader, whose text changes with every build), so the CSP needs no `'unsafe-inline'`.
fn inline_script_hashes(html: &str) -> Vec<String> {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let mut out = vec![];
    let mut rest = html;
    while let Some(start) = rest.find("<script") {
        let after = &rest[start..];
        let (Some(open_end), Some(close)) = (after.find('>'), after.find("</script>")) else {
            break;
        };
        let tag = &after[..open_end];
        let body = &after[open_end + 1..close];
        if !tag.contains("src=") {
            let digest = Sha256::digest(body.as_bytes());
            out.push(format!(
                "'sha256-{}'",
                base64::engine::general_purpose::STANDARD.encode(digest)
            ));
        }
        rest = &after[close + "</script>".len()..];
    }
    out
}

/// The UI's CSP: only the app's own origin; wasm, but no `eval`; inline scripts only by
/// hash; inline styles (Leptos sets `style` attributes); never framed.
fn content_security_policy(script_hashes: &[String]) -> axum::http::HeaderValue {
    let scripts = std::iter::once("'self' 'wasm-unsafe-eval'".to_string())
        .chain(script_hashes.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "default-src 'self'; script-src {scripts}; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data:; connect-src 'self'; manifest-src 'self'; worker-src 'self'; \
         object-src 'none'; \
         frame-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    )
    .parse()
    .expect("the CSP is a valid header value")
}

/// With OIDC, every request but the health checks must have come through Cloudflare Access
///: a request that reached the port some other way (the LAN, another tunnel route) is
/// refused before it gets to the login or the API.
async fn require_access(
    State(s): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Auth::Oidc(o) = &s.auth else {
        return next.run(req).await;
    };
    if matches!(req.uri().path(), "/healthz" | "/readyz") {
        return next.run(req).await;
    }
    match o.came_through_access(req.headers()).await {
        Ok(true) => next.run(req).await,
        Ok(false) => (StatusCode::FORBIDDEN, "not through Cloudflare Access").into_response(),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "can't check the Access token");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "can't check the Access token",
            )
                .into_response()
        }
    }
}

/// Sends a browser opening a page without a session to the login, which returns it to the same
/// page. The provider doesn't ask again if it knows the user, and they just came through Cloudflare
/// Access's login there, so they normally see none of it. The UI's other files need no session.
async fn require_login(
    State(s): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let page = req
        .headers()
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"));
    if !page || s.auth.session(&s.db, req.headers()).await.is_some() {
        return next.run(req).await;
    }
    let to = req.uri().path_and_query().map_or("/", |p| p.as_str());
    Redirect::to(&auth::login_url(to)).into_response()
}

/// Response headers for the public listener. A response that sets its own CSP
/// keeps it, and its framing is up to that CSP.
async fn security_headers(mut res: Response, csp: axum::http::HeaderValue) -> Response {
    use axum::http::header::{self, HeaderValue};
    let h = res.headers_mut();
    let own = h.contains_key(header::CONTENT_SECURITY_POLICY);
    // The UI's files: a cache (Cloudflare's, the browser's) must ask again each time. Trunk keeps
    // some names across builds (`snippets/…`), and a stale copy of one next to a new wasm stops the UI
    // from loading. Unchanged files come back 304. The page itself is never kept: files are compared by
    // their time alone, so after a deploy that goes back to an older build a kept page would count as
    // unchanged, and its files are gone. `/api` sets its own (`no-store`), which stays.
    let page = h
        .get(header::CONTENT_TYPE)
        .is_some_and(|kind| kind.as_bytes().starts_with(b"text/html"));
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static(if page {
            "no-store"
        } else {
            "no-cache"
        }));
    if !own {
        h.insert(header::CONTENT_SECURITY_POLICY, csp);
        h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    h.insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=31536000"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static(
            "camera=(), microphone=(), geolocation=(), payment=(), usb=(), interest-cohort=()",
        ),
    );
    res
}

/// The internal listener (LAN only, `state.auth` is `Auth::Key`): `/healthz` and `/api`,
/// no UI and no `/auth`. Every change made through it is logged.
pub fn internal_router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest("/api", api_routes())
        .with_state(state)
        .layer(axum::middleware::from_fn(log_changes))
        .layer(tower_http::trace::TraceLayer::new_for_http())
}

/// Middleware: log every non-GET request on the internal port (method, path, status; never a
/// header), so key-made changes show in the logs next to the UI's.
async fn log_changes(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = req.method().clone();
    if matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    let path = req.uri().path().to_string();
    let start = std::time::Instant::now();
    let resp = next.run(req).await;
    let ms = start.elapsed().as_millis() as u64;
    tracing::info!(%method, %path, status = resp.status().as_u16(), ms, "internal API");
    resp
}

/// Middleware: log the UI's `/api` changes, and any request taking 500 ms or more, with how long
/// the server took (method, path, status, ms; never a header or the query).
async fn log_timing(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let start = std::time::Instant::now();
    let resp = next.run(req).await;
    let ms = start.elapsed().as_millis() as u64;
    let change = !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS);
    if change || ms >= 500 {
        tracing::info!(%method, %path, status = resp.status().as_u16(), ms, "api request");
    }
    resp
}

/// The current session.
pub struct Sess(pub auth::Session);

impl FromRequestParts<AppState> for Sess {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Response> {
        s.auth
            .session(&s.db, &parts.headers)
            .await
            .map(Sess)
            .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "login required"))
    }
}

fn err(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(api::ApiError { error: msg.into() })).into_response()
}

/// An error response from a handler. When another service fails it's a 503, never a 502 or 504:
/// Cloudflare replaces those with a page of its own, so the user wouldn't see our text.
struct Failed(StatusCode, String);

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        err(self.0, self.1)
    }
}

impl From<StoreError> for Failed {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound => Failed(StatusCode::NOT_FOUND, "not found".into()),
            StoreError::Invalid(why) => Failed(StatusCode::BAD_REQUEST, why),
            StoreError::Sql(e) => {
                tracing::error!(error = %e, "database");
                Failed(StatusCode::INTERNAL_SERVER_ERROR, "database error".into())
            }
        }
    }
}

/// Ready once the database answers.
async fn readyz(State(s): State<AppState>) -> Response {
    match s.db.ping().await {
        Ok(()) => "ready".into_response(),
        Err(e) => {
            tracing::error!(error = %e, "not ready");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "the database doesn't answer",
            )
                .into_response()
        }
    }
}

async fn me(State(s): State<AppState>, Sess(session): Sess) -> Json<api::Me> {
    Json(api::Me {
        user_id: session.uid,
        email: session.email,
        name: session.name,
        auth_mode: s.auth.mode().into(),
        claude: s.claude.is_some(),
    })
}

// ---- login ----------------------------------------------------------------------------------

fn login_page(code: StatusCode, msg: &str) -> Response {
    let msg = msg
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let body = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>Login</title>\
         <body style=\"font:16px system-ui;max-width:32rem;margin:3rem auto;padding:0 16px\">\
         <h1>Can't log in</h1><p>{msg}</p><p><a href=\"/auth/login\">Try again</a></p>"
    );
    (code, axum::response::Html(body)).into_response()
}

#[derive(Deserialize)]
struct LoginQuery {
    /// The page to return to (the UI sends its path).
    to: Option<String>,
}

async fn login(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LoginQuery>,
) -> Response {
    let to = q.to.unwrap_or_default();
    match &s.auth {
        // `Key` only for exhaustiveness: `/auth` isn't mounted on the internal port.
        Auth::None { .. } | Auth::Key { .. } => {
            Redirect::to(&auth::local_path(&to)).into_response()
        }
        Auth::Oidc(o) => match o.login(&headers, &to).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "login: provider unavailable");
                login_page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The login provider isn't reachable right now.",
                )
            }
        },
    }
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn callback(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let Auth::Oidc(o) = &s.auth else {
        return Redirect::to("/").into_response();
    };
    if let Some(e) = q.error {
        let desc = q.error_description.unwrap_or_default();
        tracing::warn!(error = %e, description = %desc, "login: provider error");
        let why = if desc.is_empty() { e } else { desc };
        return login_page(
            StatusCode::FORBIDDEN,
            &format!("The provider refused: {why}"),
        );
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return login_page(
            StatusCode::BAD_REQUEST,
            "The login response was incomplete.",
        );
    };
    match o.callback(&s.db, &headers, &code, &state).await {
        Ok((session, to)) => {
            let mut resp = Redirect::to(&to).into_response();
            let h = resp.headers_mut();
            for (k, v) in auth::clear_cookies() {
                h.append(k, v.parse().expect("cookie header"));
            }
            h.append(
                axum::http::header::SET_COOKIE,
                auth::session_cookie(o.session_key(), &session)
                    .parse()
                    .expect("cookie header"),
            );
            resp
        }
        Err(e) => {
            let msg = format!("{e:#}");
            tracing::warn!(error = %msg, "login refused");
            login_page(StatusCode::FORBIDDEN, &msg)
        }
    }
}

/// Ends this browser's session, then clears its cookies.
async fn logout(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let (Auth::Oidc(_), Some(session)) = (&s.auth, s.auth.session(&s.db, &headers).await)
        && let Err(e) = s.db.end_session(&session.uid, &session.sid).await
    {
        tracing::warn!(error = %e, "logout: ending the session");
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    for (k, v) in auth::clear_cookies() {
        resp.headers_mut()
            .append(k, v.parse().expect("cookie header"));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[test]
    fn csp_allows_only_the_inline_loader_by_hash() {
        // Expected hash from `openssl dgst -sha256 -binary | base64` of the script body.
        let html = "<head><script src=\"/x.js\"></script><script type=\"module\">\nimport x from \"/a.js\";\n</script></head>";
        assert_eq!(
            inline_script_hashes(html),
            ["'sha256-B182S/WZxWkMeA/QHaIjY03NRnkKk9ClQ1nqaGOmkpU='"],
            "the src script isn't hashed, the inline one is, byte for byte"
        );
        let csp = content_security_policy(&inline_script_hashes(html));
        let csp = csp.to_str().unwrap();
        assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval' 'sha256-B182S/"));
        assert!(!csp.contains("script-src 'self' 'unsafe-inline'"));
    }

    async fn send(app: Router, method: &str, path: &str) -> Response {
        let req = Request::builder().method(method).uri(path);
        app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
    }

    #[tokio::test]
    async fn local_mode_serves_the_api_with_security_headers() {
        let db = Database::in_memory().await;
        let local_user = db.local_user().await.unwrap();
        let auth = Auth::None { local_user };
        let app = router(
            AppState {
                auth,
                db,
                plaid: None,
                claude: None,
                webhooks: Webhooks::new(None, ""),
            },
            None,
        );
        for path in ["/healthz", "/readyz", "/api/me"] {
            let res = send(app.clone(), "GET", path).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert!(res.headers().contains_key("content-security-policy"));
        }
        let res = send(app.clone(), "GET", "/api/me").await;
        assert_eq!(res.headers()["cache-control"], "no-store");
        let res = send(app.clone(), "GET", "/api/nope").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = send(app, "POST", "/api/me").await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "no CSRF header");
    }

    /// The installed app updates itself by comparing the page with the running one's.
    #[tokio::test]
    async fn no_cache_keeps_the_page_and_every_file_is_checked_again() {
        let dir = std::env::temp_dir().join(format!("finances-ui-{}", ulid::Ulid::new()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(dir.join("a.js"), "").unwrap();
        let db = Database::in_memory().await;
        let local_user = db.local_user().await.unwrap();
        let state = AppState {
            auth: Auth::None { local_user },
            db,
            plaid: None,
            claude: None,
            webhooks: Webhooks::new(None, ""),
        };
        let app = router(state, Some(dir.clone()));
        for (path, expected) in [
            ("/", "no-store"),
            ("/reports", "no-store"),
            ("/a.js", "no-cache"),
        ] {
            let res = send(app.clone(), "GET", path).await;
            assert_eq!(res.headers()["cache-control"], expected, "{path}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An SVG can hold scripts, so a logo opened as a page must not run any.
    #[tokio::test]
    async fn a_logo_comes_with_a_policy_that_forbids_scripts() {
        let db = Database::in_memory().await;
        let local_user = db.local_user().await.unwrap();
        let name = api::ledger::LabelName {
            name: "Cafe".into(),
            folder: None,
        };
        let kind = api::ledger::LabelKind::Merchants;
        let cafe = db.create_label(&local_user, kind, &name).await.unwrap().id;
        // `<svg xmlns="http://www.w3.org/2000/svg"/>`
        let svg = "PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=";
        db.choose_logo(&local_user, &cafe, Some(svg)).await.unwrap();
        let state = AppState {
            auth: Auth::None { local_user },
            db,
            plaid: None,
            claude: None,
            webhooks: Webhooks::new(None, ""),
        };
        let path = format!("/api/labels/merchants/{cafe}/logo");
        for app in [router(state.clone(), None), internal_router(state)] {
            let res = send(app, "GET", &path).await;
            assert_eq!(res.headers()["content-type"], "image/svg+xml");
            let policy = res.headers()["content-security-policy"].to_str().unwrap();
            assert!(policy.contains("default-src 'none'") && policy.contains("sandbox"));
            assert!(!policy.contains("script-src"));
        }
    }

    /// The app as deployed.
    async fn deployed() -> (Router, Database) {
        let oidc = auth::Oidc::new(auth::OidcConfig {
            issuer: "https://id.example.test".into(),
            client_id: "client".into(),
            client_secret: None,
            public_url: "https://finances.example.test".into(),
            public_alias_host: None,
            session_key: finances_crypto::Key::from_bytes(&[9; 32]),
            access_team_domain: "team.example.test".into(),
            access_aud: "aud".into(),
        })
        .unwrap();
        let db = Database::in_memory().await;
        let key = finances_crypto::Key::from_bytes(&[7; 32]);
        let keys = finances_crypto::Keyring::new(key, vec![]);
        let auth = Auth::Oidc(std::sync::Arc::new(oidc));
        let app = router(
            AppState {
                auth,
                db: db.clone(),
                plaid: None,
                claude: None,
                webhooks: Webhooks::new(Some(keys), "http://finances.test:8080"),
            },
            None,
        );
        (app, db)
    }

    /// Requests that didn't come through Cloudflare Access get the health checks and nothing else.
    #[tokio::test]
    async fn oidc_mode_refuses_requests_around_access() {
        let (app, _) = deployed().await;
        for path in ["/", "/api/me", "/auth/login"] {
            let res = send(app.clone(), "GET", path).await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{path}");
        }
        for path in ["/healthz", "/readyz"] {
            let res = send(app.clone(), "GET", path).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
        }
    }

    #[tokio::test]
    async fn an_amazon_email_needs_a_signature_and_no_access_token() {
        use crate::webhooks::tests::{secret, sign};
        use finances_api::webhooks::{Receiver, WebhookInput};
        let (app, db) = deployed().await;
        let user = db.local_user().await.unwrap();
        let input = WebhookInput {
            name: "Orders".into(),
            receiver: Receiver::Amazon,
        };
        let id = db.create_webhook(&user, &input).await.unwrap().id;
        let path = format!("/webhooks/{id}");
        let key = finances_crypto::Key::from_bytes(&[7; 32]);
        let sealed = finances_crypto::Keyring::new(key, vec![]).seal(
            secret().as_bytes(),
            &Webhooks::aad(&id),
            auth::nonce24(),
        );
        let post = async |headers: HeaderMap, body: &str| {
            let mut req = Request::post(&path)
                .body(Body::from(body.to_string()))
                .unwrap();
            *req.headers_mut() = headers;
            app.clone().oneshot(req).await.unwrap().status()
        };
        let request = |kind: &str, text: &str| {
            serde_json::json!({
                "type": kind,
                "timestamp": "2026-03-02T10:00:00Z",
                "data": { "rule": { "id": "r", "name": "Amazon" }, "email": {
                    "date": "2026-03-02T09:59:00+00:00",
                    "subject": "Ordered 1 item: Office",
                    "from": [{ "name": "Amazon.com", "address": "auto-confirm@amazon.com" }],
                    "text": text,
                    "html": null,
                } },
            })
            .to_string()
        };
        let waiting = async || {
            let user = db.local_user().await.unwrap();
            db.waiting_purchases(&user).await
        };
        let order = request(
            "email.matched",
            "Order # 111-0000001-0000001 Grand Total: 5.0 USD",
        );
        let now = auth::now();
        let status = post(sign("a", now, &order), &order).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "no secret saved yet");
        db.save_webhook_secret(&user, &id, &sealed).await.unwrap();
        let status = post(HeaderMap::new(), &order).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let status = post(sign("a", now, "{}"), &order).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(waiting().await, 0);

        let test = request("webhook.test", "");
        assert_eq!(
            post(sign("t", now, &test), &test).await,
            StatusCode::NO_CONTENT
        );
        let changed = request("email.matched", "Amazon has a new layout");
        let status = post(sign("b", now, &changed), &changed).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(waiting().await, 0);
        assert_eq!(
            post(sign("a", now, &order), &order).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(waiting().await, 1);

        // The rest of what Pigeon's docs/webhooks.md asks of a receiver.
        let empty = serde_json::json!({
            "type": "email.matched",
            "timestamp": "2026-03-02T10:00:00.000Z",
            "data": { "backfill": false, "email": {
                "message_id": null, "date": null, "received_at": null, "subject": null,
                "from": [], "text": null, "html": null,
            } },
        });
        let unknown = r#"{"type":"email.moved","timestamp":"2026-03-02T10:00:00Z","data":{}}"#;
        let past = changed.replacen(r#""rule""#, r#""backfill":true,"rule""#, 1);
        let large = request("webhook.test", &"x".repeat(25_000_000));
        for body in [&empty.to_string(), unknown, &past, &large] {
            let status = post(sign("c", now, body), body).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        assert_eq!(waiting().await, 1);

        // The user sees what failed until it's processed after all, also as a new delivery.
        let failures = async || {
            let found = db.webhook_failures(&user).await.unwrap();
            let found = found.into_iter().map(|(webhook, f)| {
                assert_eq!(webhook, id);
                (f.about.unwrap_or_default(), f.tries)
            });
            found.collect::<Vec<_>>()
        };
        let only_b = |tries| vec![("Ordered 1 item: Office".to_string(), tries)];
        assert_eq!(failures().await, only_b(1));
        for body in [&order, r#"{"type":1}"#] {
            post(HeaderMap::new(), body).await;
        }
        assert_eq!(failures().await.len(), 1, "no strangers' requests");
        post(sign("past", now, &past), &past).await;
        assert_eq!(failures().await.len(), 2);
        post(sign("past", now, &order), &order).await;
        assert_eq!(failures().await, only_b(1), "it worked");
        post(sign("b", now, &changed), &changed).await;
        assert_eq!(failures().await, only_b(2), "tried again");

        let with_id = |request: &str| {
            request.replacen(r#""date""#, r#""message_id":"m@amazon.com","date""#, 1)
        };
        post(sign("f", now, &with_id(&changed)), &with_id(&changed)).await;
        assert_eq!(failures().await.len(), 2);
        let other = with_id(&order).replace("111-0000001", "111-0000002");
        for id in ["d", "e"] {
            let status = post(sign(id, now, &other), &other).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            assert_eq!(waiting().await, 2, "an email counts once");
        }
        assert_eq!(failures().await, only_b(2), "the same email worked");
    }

    #[tokio::test]
    async fn a_user_manages_their_webhooks_and_never_sees_a_secret() {
        use finances_api::webhooks::{Receiver, Webhook, WebhookInput};
        let db = Database::in_memory().await;
        let local_user = db.local_user().await.unwrap();
        let keys =
            finances_crypto::Keyring::new(finances_crypto::Key::from_bytes(&[7; 32]), vec![]);
        let app = router(
            AppState {
                auth: Auth::None { local_user },
                db: db.clone(),
                plaid: None,
                claude: None,
                webhooks: Webhooks::new(Some(keys), "http://finances.test:8080/"),
            },
            None,
        );
        let call = async |method: &str, path: &str, body: String| {
            let req = Request::builder()
                .method(method)
                .uri(format!("/api/webhooks{path}"))
                .header("x-requested-with", "finances-ui")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            let status = res.status();
            let body = axum::body::to_bytes(res.into_body(), 10_000).await.unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        };
        let list = async || -> Vec<Webhook> {
            let (_, body) = call("GET", "", String::new()).await;
            assert!(!body.contains("whsec_"));
            serde_json::from_str(&body).unwrap()
        };
        let input = |name: &str| format!(r#"{{"name":"{name}","receiver":"amazon"}}"#);
        for name in ["One", " Two "] {
            let (status, _) = call("POST", "", input(name)).await;
            assert_eq!(status, StatusCode::OK);
        }
        let (status, _) = call("POST", "", input(" ")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let unknown = r#"{"name":"x","receiver":"other"}"#.to_string();
        assert!(call("POST", "", unknown).await.0.is_client_error());
        let made = list().await;
        assert_eq!(made.len(), 2, "the same receiver twice is fine");
        let two = made.iter().find(|w| w.name == "Two").unwrap();
        let address = format!("http://finances.test:8080/webhooks/{}", two.id);
        assert_eq!((&two.url, two.has_secret), (&address, false));

        let secret = |s: &str| format!(r#"{{"secret":"{s}"}}"#);
        let path = format!("/{}/secret", two.id);
        let (status, _) = call("PUT", &path, secret("hunter2")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call("PUT", &path, secret(&crate::webhooks::tests::secret())).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call("PUT", &format!("/{}", two.id), input("Renamed")).await;
        assert_eq!(status, StatusCode::OK);
        let now: Vec<_> = list().await;
        let now: Vec<_> = now
            .iter()
            .map(|w| (w.name.as_str(), w.has_secret))
            .collect();
        assert!(now.contains(&("Renamed", true)) && now.contains(&("One", false)));
        let stored = db.webhook_at(&two.id).await.unwrap().secret.unwrap();
        assert!(!stored.ct.contains("whsec_"), "sealed");

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        let theirs = WebhookInput {
            name: "x".into(),
            receiver: Receiver::Amazon,
        };
        assert!(db.webhooks(&other).await.unwrap().is_empty());
        assert!(db.update_webhook(&other, &two.id, &theirs).await.is_err());
        assert!(
            db.save_webhook_secret(&other, &two.id, &stored)
                .await
                .is_err()
        );
        assert!(db.delete_webhook(&other, &two.id).await.is_err());

        let (status, _) = call("DELETE", &format!("/{}", two.id), String::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list().await.len(), 1);
    }

    #[tokio::test]
    async fn the_debug_receiver_keeps_requests_as_they_were_sent() {
        use crate::webhooks::tests::{secret, sign};
        use finances_api::webhooks::Webhook;
        let db = Database::in_memory().await;
        let local_user = db.local_user().await.unwrap();
        let key = finances_crypto::Key::from_bytes(&[7; 32]);
        let keys = finances_crypto::Keyring::new(key, vec![]);
        let app = router(
            AppState {
                auth: Auth::None { local_user },
                db: db.clone(),
                plaid: None,
                claude: None,
                webhooks: Webhooks::new(Some(keys), "http://finances.test:8080"),
            },
            None,
        );
        let call = async |method: &str, path: &str, mut headers: HeaderMap, body: &str| {
            headers.insert("x-requested-with", "finances-ui".parse().unwrap());
            headers.insert("content-type", "application/json".parse().unwrap());
            let mut req = Request::builder().method(method).uri(path);
            *req.headers_mut().unwrap() = headers;
            let req = req.body(Body::from(body.to_string())).unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            let (status, kind) = (res.status(), res.headers().get("content-type").cloned());
            let body = axum::body::to_bytes(res.into_body(), 100_000)
                .await
                .unwrap();
            (status, kind, String::from_utf8(body.to_vec()).unwrap())
        };
        let api = async |method: &str, path: &str, body: &str| {
            call(method, path, HeaderMap::new(), body).await
        };
        let webhook = async || -> Webhook {
            let (_, _, body) = api("GET", "/api/webhooks", "").await;
            let all: Vec<Webhook> = serde_json::from_str(&body).unwrap();
            all.into_iter().next().unwrap()
        };
        let input = r#"{"name":"Look","receiver":"debug"}"#;
        api("POST", "/api/webhooks", input).await;
        let id = webhook().await.id;
        let settings = format!("/api/webhooks/{id}");
        let secret = format!(r#"{{"secret":"{}"}}"#, secret());
        api("PUT", &format!("{settings}/secret"), &secret).await;
        let address = format!("/webhooks/{id}");
        let send = async |delivery: &str, body: &str| {
            let headers = sign(delivery, auth::now(), body);
            call("POST", &address, headers, body).await.0
        };

        let email = r#"{ "type":"email.matched", "data":{"email":{"subject":"Your order","html":"<b>1 é</b>"},"extra":[1]}}"#;
        let status = call("POST", &address, HeaderMap::new(), email).await.0;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(
            webhook().await.requests.is_empty(),
            "no strangers' requests"
        );
        for (delivery, body) in [
            ("a", email),
            ("a", email), // tried again
            ("b", r#"{"type":"webhook.test"}"#),
            ("c", "not JSON"),
        ] {
            assert_eq!(send(delivery, body).await, StatusCode::NO_CONTENT);
        }
        let kept = webhook().await.requests;
        let about: Vec<_> = kept.iter().map(|r| r.about.as_deref()).collect();
        assert_eq!(about, [None, Some("webhook.test"), Some("Your order")]);
        assert_eq!(kept[2].bytes, email.len() as i64);
        let first = format!("/api/webhooks/requests/{}", kept[2].id);
        let (status, kind, body) = api("GET", &first, "").await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, email));
        assert_eq!(kind.unwrap(), "application/json");

        let large = "x".repeat(2 * 1024 * 1024 + 1);
        let status = send("large", &large).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let now = webhook().await;
        assert_eq!((now.requests.len(), now.failures.len()), (3, 1));

        for n in 0..48 {
            send(&format!("n{n}"), &format!(r#"{{"type":"{n}"}}"#)).await;
        }
        let now = webhook().await.requests;
        assert_eq!(now.len(), 50, "the newest");
        assert_eq!(now[0].about.as_deref(), Some("47"));
        assert_eq!(api("GET", &first, "").await.0, StatusCode::NOT_FOUND);

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(db.kept_requests(&other).await.unwrap().is_empty());
        assert!(db.kept_body(&other, &now[0].id).await.is_err());

        api("DELETE", &settings, "").await;
        let last = format!("/api/webhooks/requests/{}", now[0].id);
        assert_eq!(api("GET", &last, "").await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_internal_api_needs_its_key() {
        let db = Database::in_memory().await;
        let user = db.local_user().await.unwrap();
        let key: std::sync::Arc<str> = "k".repeat(64).into();
        let auth = Auth::Key {
            key: key.clone(),
            user,
        };
        let app = internal_router(AppState {
            auth,
            db,
            plaid: None,
            claude: None,
            webhooks: Webhooks::new(None, ""),
        });
        let res = send(app.clone(), "GET", "/api/me").await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let req = Request::get("/api/me")
            .header("authorization", format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res = send(app, "GET", "/auth/login").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "no login here");
    }
}
