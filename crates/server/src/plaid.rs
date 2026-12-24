//! Linking bank logins through Plaid (docs/plaid.md).
//!
//! It uses Hosted Link: the browser goes to a page on Plaid's site and comes back to `/accounts`, so
//! the UI loads nothing from another origin. The server then asks Plaid for the session's result and
//! exchanges its public token. Plaid's webhook would deliver it too, but Cloudflare Access is in the
//! way.
//!
//! The access token never leaves the server, and the database only holds it sealed with
//! `PLAID_TOKEN_KEY`.

use crate::auth;
use crate::store::{Database, NewItem, OpenLink};
use anyhow::{Context, Result, anyhow};
use clap::Args;
use finances_crypto::{Key, Keyring};
use reqwest::header::{HeaderMap, HeaderValue};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::time::Duration;

/// How long Plaid's page can be opened.
const LINK_URL_SECS: i64 = 30 * 60;
/// How long Plaid accepts the public token of a finished session.
const PUBLIC_TOKEN_SECS: i64 = 30 * 60;
/// The most history Plaid gives. It can't be raised once an item is linked.
const HISTORY_DAYS: u32 = 730;

/// Plaid. Off unless `PLAID_ENV` is set.
#[derive(Args, Clone)]
pub struct PlaidArgs {
    /// `sandbox` (made-up banks) or `production` (real ones).
    #[arg(long, env = "PLAID_ENV")]
    pub plaid_env: Option<String>,
    #[arg(long, env = "PLAID_CLIENT_ID")]
    pub plaid_client_id: Option<String>,
    /// The secret of that environment: Plaid has one for each.
    #[arg(long, env = "PLAID_SECRET", hide_env_values = true)]
    pub plaid_secret: Option<String>,
    /// Seals the access tokens in the database (32 bytes hex, `secrets init`). Losing it means
    /// linking every bank again.
    #[arg(long, env = "PLAID_TOKEN_KEY", hide_env_values = true)]
    pub plaid_token_key: Option<String>,
}

impl PlaidArgs {
    /// The client when Plaid is on, its settings checked. `public_url` is where Plaid's page
    /// returns to.
    pub fn checked(&self, public_url: Option<&str>) -> Result<Option<Plaid>> {
        fn set(v: Option<&str>) -> Option<&str> {
            v.map(str::trim).filter(|v| !v.is_empty())
        }
        let (environment, base_url) = match set(self.plaid_env.as_deref()) {
            None => return Ok(None),
            Some("sandbox") => ("sandbox", "https://sandbox.plaid.com"),
            Some("production") => ("production", "https://production.plaid.com"),
            Some(other) => anyhow::bail!("unknown PLAID_ENV {other:?} (sandbox or production)"),
        };
        let need = |v, name| set(v).with_context(|| format!("PLAID_ENV needs {name}"));
        let client_id = need(self.plaid_client_id.as_deref(), "PLAID_CLIENT_ID")?;
        let secret = need(self.plaid_secret.as_deref(), "PLAID_SECRET")?;
        let token_key = need(self.plaid_token_key.as_deref(), "PLAID_TOKEN_KEY")?;
        let public_url = need(public_url, "PUBLIC_URL")?;
        let token_key = Key::from_hex(token_key).context("PLAID_TOKEN_KEY")?;
        Plaid::new(
            environment,
            base_url,
            client_id,
            secret,
            token_key,
            public_url,
        )
        .map(Some)
    }
}

pub struct Plaid {
    http: reqwest::Client,
    environment: &'static str,
    base_url: String,
    return_url: String,
    token_keys: Keyring,
    /// Held while collecting, so two page loads don't exchange the same public token.
    collecting: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
struct LinkToken {
    link_token: String,
    hosted_link_url: String,
}

#[derive(Deserialize)]
struct LinkResult {
    #[serde(default)]
    link_sessions: Vec<LinkSession>,
}

#[derive(Deserialize)]
struct LinkSession {
    results: Option<LinkSessionResults>,
}

#[derive(Deserialize)]
struct LinkSessionResults {
    #[serde(default)]
    item_add_results: Vec<ItemAdded>,
}

#[derive(Deserialize)]
struct ItemAdded {
    public_token: String,
    institution: Option<Institution>,
}

#[derive(Deserialize)]
struct Institution {
    institution_id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Exchanged {
    access_token: String,
    item_id: String,
}

#[derive(Deserialize)]
struct PlaidError {
    error_code: String,
    error_message: String,
    request_id: Option<String>,
}

/// What a sealed access token is bound to, so it can't be passed off as another item's.
fn token_aad(item_id: &str) -> String {
    format!("plaid/access-token/v1/{item_id}")
}

impl Plaid {
    fn new(
        environment: &'static str,
        base_url: &str,
        client_id: &str,
        secret: &str,
        token_key: Key,
        public_url: &str,
    ) -> Result<Self> {
        let mut secret = HeaderValue::from_str(secret).context("PLAID_SECRET")?;
        secret.set_sensitive(true);
        let headers = HeaderMap::from_iter([
            (
                "plaid-client-id".parse()?,
                HeaderValue::from_str(client_id).context("PLAID_CLIENT_ID")?,
            ),
            ("plaid-secret".parse()?, secret),
            (
                "plaid-version".parse()?,
                HeaderValue::from_static("2020-09-14"),
            ),
        ]);
        Ok(Self {
            http: reqwest::Client::builder()
                .default_headers(headers)
                .timeout(Duration::from_secs(30))
                .build()?,
            environment,
            base_url: base_url.into(),
            return_url: format!("{}/accounts", public_url.trim_end_matches('/')),
            token_keys: Keyring::new(token_key, vec![]),
            collecting: tokio::sync::Mutex::new(()),
        })
    }

    pub fn environment(&self) -> &'static str {
        self.environment
    }

    async fn call<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        let resp = self
            .http
            .post(format!("{}{path}", self.base_url))
            .json(&body)
            .send()
            .await
            .context("can't reach Plaid")?;
        let status = resp.status();
        if status.is_success() {
            return resp.json().await.context("unexpected answer from Plaid");
        }
        Err(match resp.json::<PlaidError>().await {
            Ok(e) => anyhow!(
                "Plaid: {} ({}, request {})",
                e.error_message,
                e.error_code,
                e.request_id.as_deref().unwrap_or("unknown")
            ),
            Err(_) => anyhow!("Plaid: HTTP {status}"),
        })
    }

    /// Start a Link session for the user and return the URL of Plaid's page.
    pub async fn start_link(&self, db: &Database, user_id: &str) -> Result<String> {
        let link: LinkToken = self
            .call(
                "/link/token/create",
                json!({
                    "client_name": "KyFy",
                    "language": "en",
                    "country_codes": ["US"],
                    "user": { "client_user_id": user_id },
                    // Plaid wants at least one product, and in production bills for the ones here.
                    "products": ["transactions"],
                    "transactions": { "days_requested": HISTORY_DAYS },
                    "hosted_link": {
                        "completion_redirect_uri": self.return_url,
                        "url_lifetime_seconds": LINK_URL_SECS,
                    },
                }),
            )
            .await?;
        let now = auth::now() as i64;
        let expires_at = now + LINK_URL_SECS + PUBLIC_TOKEN_SECS;
        db.start_plaid_link(user_id, self.environment, &link.link_token, expires_at, now)
            .await?;
        Ok(link.hosted_link_url)
    }

    /// Store the items of the user's Link sessions that have finished, and return how many. A
    /// session without a result (cancelled, or still open) is asked about again next time, until it
    /// expires.
    pub async fn collect_links(&self, db: &Database, user_id: &str) -> Result<usize> {
        let _one_at_a_time = self.collecting.lock().await;
        let mut linked = 0;
        let mut failed = None;
        for link in db
            .open_plaid_links(user_id, self.environment, auth::now() as i64)
            .await?
        {
            // One that fails doesn't hold up the others.
            match self.collect_link(db, user_id, &link).await {
                Ok(n) => linked += n,
                Err(e) => failed = Some(e),
            }
        }
        failed.map_or(Ok(linked), Err)
    }

    async fn collect_link(&self, db: &Database, user_id: &str, link: &OpenLink) -> Result<usize> {
        let result: LinkResult = self
            .call("/link/token/get", json!({ "link_token": link.link_token }))
            .await?;
        let added: Vec<ItemAdded> = result
            .link_sessions
            .into_iter()
            .filter_map(|s| s.results)
            .flat_map(|r| r.item_add_results)
            .collect();
        if added.is_empty() {
            return Ok(0);
        }
        for item in &added {
            let Exchanged {
                access_token,
                item_id,
            } = self
                .call(
                    "/item/public_token/exchange",
                    json!({ "public_token": item.public_token }),
                )
                .await?;
            let institution = item.institution.as_ref();
            db.save_plaid_item(NewItem {
                user_id,
                environment: self.environment,
                item_id: &item_id,
                institution_id: institution.and_then(|i| i.institution_id.as_deref()),
                institution_name: institution.and_then(|i| i.name.as_deref()),
                access_token: self.token_keys.seal(
                    access_token.as_bytes(),
                    token_aad(&item_id).as_bytes(),
                    auth::nonce24(),
                ),
            })
            .await
            // Plaid support needs the id to remove an item whose token is lost.
            .with_context(|| format!("storing Plaid item {item_id}"))?;
            tracing::info!(%item_id, "plaid item linked");
        }
        db.finish_plaid_link(user_id, &link.id).await?;
        Ok(added.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlexec::Db;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use finances_crypto::Sealed;
    use finances_sql::{Sql, Stmt};
    use std::sync::{Arc, Mutex};

    const TOKEN: &str = "access-sandbox-de3ce8ef-33f8-452c-a685-8671031fc0f6";

    /// A stand-in for Plaid with one Link session, which the test finishes by setting `done`. It
    /// checks the credentials, and takes each public token only once.
    #[derive(Default)]
    struct Fake {
        created: Option<Value>,
        done: bool,
        exchanged: bool,
    }
    type Shared = Arc<Mutex<Fake>>;

    async fn fake(
        State(s): State<Shared>,
        req: axum::extract::Request,
    ) -> (StatusCode, Json<Value>) {
        let refuse = |code: &str| {
            let e = json!({ "error_code": code, "error_message": "no good", "request_id": "r1" });
            (StatusCode::BAD_REQUEST, Json(e))
        };
        if req
            .headers()
            .get("plaid-client-id")
            .is_none_or(|v| v != "client")
            || req
                .headers()
                .get("plaid-secret")
                .is_none_or(|v| v != "secret")
        {
            return refuse("INVALID_API_KEYS");
        }
        let path = req.uri().path().to_string();
        let body = axum::body::to_bytes(req.into_body(), 10_000).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let mut s = s.lock().unwrap();
        let answer = match path.as_str() {
            "/link/token/create" => {
                s.created = Some(body);
                json!({ "link_token": "link-1", "hosted_link_url": "https://secure.plaid.test/hl/1" })
            }
            "/link/token/get" if body["link_token"] != "link-1" => {
                return refuse("INVALID_LINK_TOKEN");
            }
            "/link/token/get" if !s.done => {
                json!({ "link_sessions": [{ "link_session_id": "a", "results": null }] })
            }
            "/link/token/get" => json!({ "link_sessions": [
                { "link_session_id": "a" },
                { "link_session_id": "b", "results": { "item_add_results": [{
                    "public_token": "public-1", "accounts": [],
                    "institution": { "institution_id": "ins_109508", "name": "First Platypus Bank" },
                }] } },
            ] }),
            "/item/public_token/exchange" if body["public_token"] == "public-1" && !s.exchanged => {
                s.exchanged = true;
                json!({ "access_token": TOKEN, "item_id": "item-1", "request_id": "r2" })
            }
            _ => return refuse("INVALID_PUBLIC_TOKEN"),
        };
        (StatusCode::OK, Json(answer))
    }

    fn key() -> Key {
        Key::from_bytes(&[7; 32])
    }

    async fn setup(secret: &str) -> (Shared, Plaid, Db, Database, String) {
        let shared = Shared::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/{*path}", post(fake))
            .with_state(shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let plaid = Plaid::new(
            "sandbox",
            &url,
            "client",
            secret,
            key(),
            "https://app.test/",
        )
        .unwrap();
        let raw = Db::in_memory().unwrap();
        let db = Database::open(raw.clone()).await.unwrap();
        let user = db.local_user().await.unwrap();
        (shared, plaid, raw, db, user)
    }

    #[tokio::test]
    async fn a_linked_bank_is_stored_once_with_its_token_sealed() {
        let (fake, plaid, raw, db, user) = setup("secret").await;
        let url = plaid.start_link(&db, &user).await.unwrap();
        assert_eq!(url, "https://secure.plaid.test/hl/1");
        let sent = fake.lock().unwrap().created.clone().unwrap();
        assert_eq!(
            sent["hosted_link"]["completion_redirect_uri"],
            "https://app.test/accounts"
        );
        assert_eq!(sent["user"]["client_user_id"], user.as_str());

        assert_eq!(
            plaid.collect_links(&db, &user).await.unwrap(),
            0,
            "not done"
        );
        fake.lock().unwrap().done = true;
        // The first login claims the local user, so it takes a second one to get someone else.
        db.upsert_oidc_user("a", None, None).await.unwrap();
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert_eq!(
            plaid.collect_links(&db, &other).await.unwrap(),
            0,
            "not theirs"
        );

        // Two page loads at once: the fake refuses a second exchange.
        let (a, b) = tokio::join!(
            plaid.collect_links(&db, &user),
            plaid.collect_links(&db, &user)
        );
        assert_eq!(a.unwrap() + b.unwrap(), 1);

        let items = db.plaid_items(&user, "sandbox").await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].institution.as_deref(), Some("First Platypus Bank"));
        assert!(
            db.plaid_items(&user, "production")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(db.plaid_items(&other, "sandbox").await.unwrap().is_empty());

        let row = raw
            .query(Stmt::new(
                "SELECT access_token_sealed, access_token_key_id FROM plaid_items",
                vec![],
            ))
            .await
            .unwrap()
            .remove(0);
        let sealed = Sealed {
            ct: row.str(0).unwrap(),
            key_id: row.str(1).unwrap(),
        };
        let keys = Keyring::new(key(), vec![]);
        assert_eq!(
            keys.open(&sealed, b"plaid/access-token/v1/item-1").unwrap(),
            TOKEN.as_bytes(),
            "the name it's sealed under can't change: stored tokens couldn't be opened"
        );
        assert!(keys.open(&sealed, b"plaid/access-token/v1/item-2").is_err());
    }

    #[tokio::test]
    async fn plaids_refusal_is_reported_without_the_secret() {
        let (_, plaid, _, db, user) = setup("wrong-secret").await;
        let e = plaid.start_link(&db, &user).await.unwrap_err();
        let msg = format!("{e:#}");
        assert_eq!(msg, "Plaid: no good (INVALID_API_KEYS, request r1)");
    }

    #[test]
    fn it_is_off_by_default_and_refuses_half_a_configuration() {
        let mut args = PlaidArgs {
            plaid_env: None,
            plaid_client_id: Some("client".into()),
            plaid_secret: Some("secret".into()),
            plaid_token_key: None,
        };
        let url = Some("https://app.test");
        assert!(args.checked(url).unwrap().is_none());
        args.plaid_env = Some("production".into());
        let e = args.checked(url).err().unwrap().to_string();
        assert_eq!(e, "PLAID_ENV needs PLAID_TOKEN_KEY");
        args.plaid_token_key = Some("ab".repeat(32));
        assert_eq!(
            args.checked(url).unwrap().unwrap().environment(),
            "production"
        );
        assert!(args.checked(None).is_err());
        args.plaid_env = Some("development".into());
        assert!(args.checked(url).is_err());
    }
}
