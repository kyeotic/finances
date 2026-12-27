//! Linking bank logins through Plaid, and fetching their transactions (docs/plaid.md).
//!
//! It uses Hosted Link: the browser goes to a page on Plaid's site and comes back to `/accounts`, so
//! the UI loads nothing from another origin. The server then asks Plaid for the session's result and
//! exchanges its public token. Plaid's webhook would deliver it too, but Cloudflare Access is in the
//! way. For the same reason the server fetches transactions on a timer, instead of when Plaid has
//! new ones.
//!
//! The access token never leaves the server, and the database only holds it sealed with
//! `PLAID_TOKEN_KEY`.

use crate::auth;
use crate::logos;
use crate::push;
use crate::store::ledger::{Delivery, Named, NamedCategory, NewReport, PLAID, SourceAccount};
use crate::store::{Balance, Database, NewItem, OpenLink, SyncItem};
use anyhow::{Context, Result, anyhow};
use clap::Args;
use finances_api::ledger::{AccountKind, Imported};
use finances_crypto::{Key, Keyring};
use reqwest::header::{HeaderMap, HeaderValue};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Date, Month, OffsetDateTime, Time, UtcOffset, Weekday};

/// How long Plaid's page can be opened.
const LINK_URL_SECS: i64 = 30 * 60;
/// How long Plaid accepts the public token of a finished session.
const PUBLIC_TOKEN_SECS: i64 = 30 * 60;
/// The most history Plaid gives. It can't be raised once an item is linked.
const HISTORY_DAYS: u32 = 730;
/// Fetching is part of the monthly fee, and far below Plaid's limit of 15 requests a minute for each bank.
const FETCH_EVERY: Duration = Duration::from_secs(60 * 60);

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
    /// Seals the access tokens in the database, and the secrets of webhooks (32 bytes hex, `secrets
    /// init`). Losing it means linking every bank and saving those secrets again.
    #[arg(long, env = "PLAID_TOKEN_KEY", hide_env_values = true)]
    pub plaid_token_key: Option<String>,
}

impl PlaidArgs {
    /// `PLAID_TOKEN_KEY`, also when Plaid is off.
    pub fn token_key(&self) -> Result<Option<Key>> {
        let key = self.plaid_token_key.as_deref().map(str::trim);
        key.filter(|k| !k.is_empty())
            .map(|k| Key::from_hex(k).context("PLAID_TOKEN_KEY"))
            .transpose()
    }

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
        let public_url = need(public_url, "PUBLIC_URL")?;
        let token_key = self
            .token_key()?
            .context("PLAID_ENV needs PLAID_TOKEN_KEY")?;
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
    /// Where users open Kyeeper, without a slash at the end.
    public_url: String,
    token_keys: Keyring,
    /// Held while collecting, so two page loads don't exchange the same public token.
    collecting: tokio::sync::Mutex<()>,
    /// Held while syncing: a sync continues from the cursor the last one stored.
    syncing: tokio::sync::Mutex<()>,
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
    #[serde(default)]
    accounts: Vec<AccountAdded>,
}

#[derive(Deserialize)]
struct AccountAdded {
    name: Option<String>,
    mask: Option<String>,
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
struct SyncPage {
    accounts: Vec<PlaidAccount>,
    added: Vec<Value>,
    modified: Vec<Value>,
    removed: Vec<Removed>,
    next_cursor: String,
    has_more: bool,
    transactions_update_status: Option<String>,
}

#[derive(Deserialize)]
struct PlaidAccount {
    account_id: String,
    name: String,
    mask: Option<String>,
    subtype: Option<String>,
}

/// An answer to `/item/get`.
#[derive(Deserialize)]
struct ItemAnswer {
    item: ItemState,
    status: Option<ItemStatus>,
}

#[derive(Deserialize)]
struct ItemState {
    error: Option<PlaidError>,
}

#[derive(Deserialize)]
struct ItemStatus {
    transactions: Option<UpdateStatus>,
}

#[derive(Deserialize)]
struct UpdateStatus {
    last_successful_update: Option<String>,
}

/// An answer to `/accounts/get`.
#[derive(Deserialize)]
struct BalancesAnswer {
    accounts: Vec<PlaidBalance>,
}

#[derive(Deserialize)]
struct PlaidBalance {
    account_id: String,
    #[serde(rename = "type")]
    kind: String,
    subtype: Option<String>,
    balances: Amounts,
}

#[derive(Deserialize)]
struct Amounts {
    available: Option<f64>,
    current: Option<f64>,
}

fn balance(a: PlaidBalance) -> Balance {
    let kind = match (a.kind.as_str(), a.subtype.as_deref()) {
        ("depository", Some("savings" | "money market" | "cd" | "hsa")) => AccountKind::Savings,
        ("depository", _) => AccountKind::Checking,
        ("credit", _) => AccountKind::Card,
        // An investment or a loan isn't there to spend either.
        _ => AccountKind::Savings,
    };
    // `available` has pending transactions taken off, as the envelopes do. On a card it's the credit
    // that is left, which isn't money.
    let dollars = a.balances.available.or(a.balances.current);
    Balance {
        account_key: a.account_id,
        kind,
        cents: dollars
            .filter(|_| a.kind == "depository")
            .map(|d| (d * 100.0).round() as i64),
    }
}

#[derive(Deserialize)]
struct Removed {
    transaction_id: String,
}

/// The parts of a transaction we use. The rest stays in the report's payload.
#[derive(Deserialize)]
struct PlaidTransaction {
    transaction_id: String,
    pending_transaction_id: Option<String>,
    account_id: String,
    /// Positive is money out.
    amount: f64,
    date: String,
    authorized_date: Option<String>,
    datetime: Option<String>,
    authorized_datetime: Option<String>,
    pending: bool,
    name: String,
    original_description: Option<String>,
    merchant_name: Option<String>,
    merchant_entity_id: Option<String>,
    personal_finance_category: Option<PlaidCategory>,
    logo_url: Option<String>,
}

#[derive(Deserialize)]
struct PlaidCategory {
    detailed: String,
}

/// The bank whose times are US Eastern, though Plaid says they are UTC (docs/transactions.md, "Days and
/// times").
const EASTERN_BANK: &str = "Chase";

/// US Eastern time's offset on a day. The hour of the night when it changes isn't told apart.
fn eastern(day: Date) -> Option<UtcOffset> {
    let sunday_after = |month, d| {
        Some(
            Date::from_calendar_date(day.year(), month, d)
                .ok()?
                .next_occurrence(Weekday::Sunday),
        )
    };
    let summer = sunday_after(Month::March, 7)?..sunday_after(Month::October, 31)?;
    UtcOffset::from_hms(if summer.contains(&day) { -4 } else { -5 }, 0, 0).ok()
}

/// A time from Plaid in UTC. It passes on what the bank sends, and some banks send midnight for "no
/// time".
fn time_of_day(at: &str, bank: Option<&str>) -> Option<String> {
    let mut at = OffsetDateTime::parse(at, &Rfc3339).ok()?;
    if at.time() == Time::MIDNIGHT {
        return None;
    }
    if bank == Some(EASTERN_BANK) {
        at = at.replace_offset(eastern(at.date())?);
    }
    let format = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");
    at.to_offset(UtcOffset::UTC).format(format).ok()
}

fn report(payload: &Value, bank: Option<&str>) -> Result<NewReport> {
    let t = PlaidTransaction::deserialize(payload).context("unexpected transaction from Plaid")?;
    let merchant = t.merchant_name.filter(|m| !m.trim().is_empty());
    // The time that goes with the date we use: the hour it posted says nothing about the purchase.
    let at = match t.authorized_date {
        Some(_) => t.authorized_datetime,
        None => t.datetime,
    };
    Ok(NewReport {
        account_key: t.account_id,
        external_id: t.transaction_id,
        replaces: t.pending_transaction_id,
        posted_date: (!t.pending).then(|| t.date.clone()),
        date: t.authorized_date.unwrap_or(t.date),
        time: at.as_deref().and_then(|at| time_of_day(at, bank)),
        amount_cents: -(t.amount * 100.0).round() as i64,
        pending: t.pending,
        raw_description: t.original_description.unwrap_or_else(|| t.name.clone()),
        name: Some(t.name.clone()),
        description: merchant.clone().unwrap_or(t.name),
        note: None,
        merchant: merchant.map(|name| Named {
            key: t.merchant_entity_id.unwrap_or_else(|| name.clone()),
            name: name.trim().into(),
        }),
        category: t.personal_finance_category.map(|c| NamedCategory {
            key: c.detailed,
            folder_and_name: None,
        }),
        envelope: None,
        logo_url: t.logo_url,
        payload: payload.to_string(),
    })
}

const LOGIN_REQUIRED: &str = "ITEM_LOGIN_REQUIRED";

#[derive(Debug, Deserialize)]
struct PlaidError {
    error_code: String,
    error_message: String,
    request_id: Option<String>,
}

impl std::error::Error for PlaidError {}

impl fmt::Display for PlaidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Plaid's own text is for developers.
        if self.error_code == LOGIN_REQUIRED {
            return f.write_str("the bank wants you to log in again");
        }
        write!(
            f,
            "Plaid: {} ({}, request {})",
            self.error_message,
            self.error_code,
            self.request_id.as_deref().unwrap_or("unknown")
        )
    }
}

/// What a sealed access token is bound to, so it can't be passed off as another item's.
fn token_aad(item_id: &str) -> String {
    format!("plaid/access-token/v1/{item_id}")
}

/// Fetch for everyone, now and then every [`FETCH_EVERY`].
pub fn spawn(plaid: Arc<Plaid>, db: Database) {
    tokio::spawn(async move {
        loop {
            let (plaid, db) = (plaid.clone(), db.clone());
            // In a task of its own, so that a panic doesn't end the loop.
            if let Err(e) = tokio::spawn(async move { plaid.sync_everyone(&db).await }).await {
                tracing::error!(error = %e, "plaid sync task panicked");
            }
            tokio::time::sleep(FETCH_EVERY).await;
        }
    });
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
                // `/transactions/refresh` waits for the bank, now and then for over 30 seconds.
                .timeout(Duration::from_secs(60))
                .build()?,
            environment,
            base_url: base_url.into(),
            public_url: public_url.trim_end_matches('/').into(),
            token_keys: Keyring::new(token_key, vec![]),
            collecting: tokio::sync::Mutex::new(()),
            syncing: tokio::sync::Mutex::new(()),
        })
    }

    pub fn environment(&self) -> &'static str {
        self.environment
    }

    pub fn public_url(&self) -> &str {
        &self.public_url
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
            Ok(e) => e.into(),
            Err(_) => anyhow!("Plaid: HTTP {status}"),
        })
    }

    /// Start a Link session for the user and return the URL of Plaid's page: to link another bank, or
    /// with an `item` to log in at that one again.
    pub async fn start_link(
        &self,
        db: &Database,
        user_id: &str,
        item: Option<&str>,
        return_url: &str,
    ) -> Result<String> {
        let mut request = json!({
            "client_name": "Kyeeper",
            "language": "en",
            "country_codes": ["US"],
            "user": { "client_user_id": user_id },
            "hosted_link": {
                "completion_redirect_uri": format!("{return_url}/accounts"),
                "url_lifetime_seconds": LINK_URL_SECS,
            },
        });
        if let Some(id) = item {
            // Without products: the item has them.
            let item = self.item(db, user_id, id).await?;
            request["access_token"] = self.access_token(&item)?.into();
            // The item and its token stay the same, so there is nothing to collect.
            let link: LinkToken = self.call("/link/token/create", request).await?;
            return Ok(link.hosted_link_url);
        }
        // Plaid wants at least one product, and in production bills for the ones here.
        request["products"] = json!(["transactions"]);
        request["transactions"] = json!({ "days_requested": HISTORY_DAYS });
        let link: LinkToken = self.call("/link/token/create", request).await?;
        let now = auth::now() as i64;
        let expires_at = now + LINK_URL_SECS + PUBLIC_TOKEN_SECS;
        db.start_plaid_link(user_id, self.environment, &link.link_token, expires_at, now)
            .await?;
        Ok(link.hosted_link_url)
    }

    async fn item(&self, db: &Database, user_id: &str, id: &str) -> Result<SyncItem> {
        let items = db.plaid_items_to_sync(user_id, self.environment).await?;
        items
            .into_iter()
            .find(|i| i.id == id)
            .context("no such bank")
    }

    /// Remove an item at Plaid, which ends its monthly fee. Its transactions stay.
    pub async fn remove(&self, db: &Database, user_id: &str, id: &str) -> Result<()> {
        // A sync under way would remember its accounts again.
        let _one_at_a_time = self.syncing.lock().await;
        let item = self.item(db, user_id, id).await?;
        let request = json!({ "access_token": self.access_token(&item)? });
        if let Err(e) = self.call::<Value>("/item/remove", request).await {
            // The user removed it at my.plaid.com, or an earlier try got this far.
            let gone = e
                .downcast_ref::<PlaidError>()
                .is_some_and(|e| e.error_code == "ITEM_NOT_FOUND");
            if !gone {
                return Err(e);
            }
        }
        db.remove_plaid_item(user_id, id).await?;
        tracing::info!(item_id = %item.item_id, "plaid item removed");
        Ok(())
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
        let mut linked = 0;
        let mut refused = None;
        for item in &added {
            // Before the exchange, which is what makes it count as another item.
            if let Some(account) = self.already_linked(db, user_id, item).await? {
                refused = Some(account);
                continue;
            }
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
            linked += 1;
        }
        db.finish_plaid_link(user_id, &link.id).await?;
        match refused {
            Some(account) => Err(anyhow!(
                "{account} is linked already, so Kyeeper didn't link it again. If its bank stops working, \
                 choose \"Log in again\" next to it."
            )),
            None => Ok(linked),
        }
    }

    /// The first of a new item's accounts that the user has linked already.
    async fn already_linked(
        &self,
        db: &Database,
        user_id: &str,
        item: &ItemAdded,
    ) -> Result<Option<String>> {
        let institution = item
            .institution
            .as_ref()
            .and_then(|i| i.institution_id.as_deref());
        for a in &item.accounts {
            let (name, mask) = (a.name.as_deref(), a.mask.as_deref());
            if db
                .plaid_account_linked(user_id, self.environment, institution, name, mask)
                .await?
            {
                let words = [name, mask].into_iter().flatten();
                return Ok(Some(words.collect::<Vec<_>>().join(" ")));
            }
        }
        Ok(None)
    }

    async fn sync_everyone(&self, db: &Database) {
        let users = match db.users_with_plaid_items(self.environment).await {
            Ok(users) => users,
            Err(e) => return tracing::error!(error = %e, "listing who has banks"),
        };
        for user in users {
            match self.sync(db, &user).await {
                Ok(done) => tracing::info!(
                    added = done.added,
                    updated = done.updated,
                    failed = done.failed.len(),
                    "plaid synced"
                ),
                Err(e) => tracing::error!(error = %format!("{e:#}"), "plaid sync"),
            }
            logos::save_missing(db.clone(), user).await;
        }
    }

    /// Make Plaid check a bank now, then fetch. Plaid charges for this every time, so only do it when the
    /// user asks. It also renews the balances that `/accounts/get` has.
    pub async fn refresh(&self, db: &Database, user_id: &str, id: &str) -> Result<Imported> {
        let item = self.item(db, user_id, id).await?;
        let request = json!({ "access_token": self.access_token(&item)? });
        self.call::<Value>("/transactions/refresh", request).await?;
        let mut done = self.sync(db, user_id).await?;
        // Plaid answers a few seconds before it has the new transactions, and doesn't say if there are
        // any. The next fetch gets those that take longer.
        for _ in 0..5 {
            if done != Imported::default() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
            done = self.sync(db, user_id).await?;
        }
        Ok(done)
    }

    /// Fetch what changed at each of the user's banks since the last time. One that fails doesn't
    /// hold up the others.
    pub async fn sync(&self, db: &Database, user_id: &str) -> Result<Imported> {
        let _one_at_a_time = self.syncing.lock().await;
        let mut all = Imported::default();
        for item in db.plaid_items_to_sync(user_id, self.environment).await? {
            let bank = item.institution.as_deref().unwrap_or("A bank");
            let synced = self.sync_item(db, user_id, &item).await;
            let balances = self.sync_balances(db, user_id, &item, synced.is_ok());
            let balances = balances.await.context("can't get its balances");
            let mut why = None;
            match synced {
                Ok(one) => {
                    if one.needs_accounts {
                        why = Some("choose which accounts these are first".into());
                    }
                    all.added += one.added;
                    all.matched += one.matched;
                    all.updated += one.updated;
                    all.needs_accounts |= one.needs_accounts;
                    all.preparing |= one.preparing;
                    // The transactions are in, so the fetch didn't fail.
                    if let Err(e) = balances {
                        let failed = format!("{bank}: {e:#}");
                        tracing::warn!(item_id = %item.item_id, error = %failed, "plaid balances");
                        all.balances_failed.push(failed);
                    }
                }
                Err(e) => {
                    let failed = format!("{bank}: {e:#}");
                    tracing::warn!(item_id = %item.item_id, error = %failed, "plaid sync");
                    all.failed.push(failed);
                    why = Some(format!("{e:#}"));
                }
            }
            db.save_plaid_fetch(user_id, &item.id, why.as_deref())
                .await?;
        }
        // Now that every balance is in. A development server may have a copy of production's database, with
        // the user's phone in it.
        if self.environment != "sandbox"
            && let Err(e) = push::tell_charges(db, user_id, &self.public_url).await
        {
            tracing::warn!(error = %format!("{e:#}"), "notifying about new charges");
        }
        Ok(all)
    }

    fn access_token(&self, item: &SyncItem) -> Result<String> {
        let token = self
            .token_keys
            .open(&item.access_token, token_aad(&item.item_id).as_bytes())
            .context("can't open its access token")?;
        String::from_utf8(token).context("its access token")
    }

    /// Save whether the bank wants a new login, and with `fetch` what's in its accounts. Both calls
    /// are free, and give what Plaid last got from the bank: `/accounts/balance/get` asks the bank
    /// itself, and costs money each time.
    async fn sync_balances(
        &self,
        db: &Database,
        user_id: &str,
        item: &SyncItem,
        fetch: bool,
    ) -> Result<()> {
        let request = json!({ "access_token": self.access_token(item)? });
        let got: ItemAnswer = self.call("/item/get", request.clone()).await?;
        let needs_login = got
            .item
            .error
            .is_some_and(|e| e.error_code == LOGIN_REQUIRED);
        db.save_needs_login(user_id, &item.id, needs_login).await?;
        if needs_login || !fetch {
            return Ok(());
        }
        let updated = got
            .status
            .and_then(|s| s.transactions)
            .and_then(|t| t.last_successful_update);
        let got: BalancesAnswer = self.call("/accounts/get", request).await?;
        let balances: Vec<_> = got.accounts.into_iter().map(balance).collect();
        db.save_balances(user_id, &item.id, updated.as_deref(), &balances)
            .await?;
        Ok(())
    }

    async fn sync_item(&self, db: &Database, user_id: &str, item: &SyncItem) -> Result<Imported> {
        let token = self.access_token(item)?;
        let mut cursor = item.cursor.clone().unwrap_or_default();
        let mut accounts: Vec<SourceAccount> = vec![];
        let (mut reports, mut removed) = (vec![], vec![]);
        // Everything is stored with the last cursor, so a sync that breaks off changes nothing.
        let preparing = loop {
            let page: SyncPage = self
                .call(
                    "/transactions/sync",
                    json!({
                        "access_token": token,
                        "cursor": cursor,
                        "count": 500,
                        "options": { "include_original_description": true },
                    }),
                )
                .await?;
            for a in page.accounts {
                if !accounts.iter().any(|b| b.external_key == a.account_id) {
                    accounts.push(SourceAccount {
                        external_key: a.account_id,
                        name: a.name,
                        institution: item.institution.clone(),
                        kind: a.subtype,
                        mask: a.mask,
                    });
                }
            }
            for t in page.added.iter().chain(&page.modified) {
                reports.push(report(t, item.institution.as_deref())?);
            }
            removed.extend(page.removed.into_iter().map(|r| r.transaction_id));
            cursor = page.next_cursor;
            if !page.has_more {
                break page.transactions_update_status.as_deref()
                    != Some("HISTORICAL_UPDATE_COMPLETE");
            }
        };
        let done = db
            .take_in(
                user_id,
                Delivery {
                    source: PLAID,
                    sandbox: self.environment == "sandbox",
                    accounts,
                    reports,
                    removed,
                    cursor: Some((&item.id, &cursor)),
                },
            )
            .await?;
        Ok(Imported { preparing, ..done })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::tests::Phone;
    use crate::sqlexec::Db;
    use crate::store::ledger::Filter;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use finances_api::envelopes::EnvelopeSettings;
    use finances_api::ledger::{AssignAccount, LabelKind};
    use finances_crypto::Sealed;
    use finances_sql::{Sql, Stmt};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    const TOKEN: &str = "the access token";

    /// A stand-in for Plaid with one Link session, which the test finishes by setting `done`. It
    /// checks the credentials, and takes each public token only once.
    #[derive(Default)]
    struct Fake {
        created: Option<Value>,
        done: bool,
        exchanged: bool,
        expired: bool,
        no_balances: bool,
        removed: bool,
        refreshes: usize,
        /// How many more syncs bring nothing before what a refresh found.
        late: Option<usize>,
        /// What the next syncs bring instead of the usual: added and removed transactions.
        news: VecDeque<(Vec<Value>, Vec<&'static str>)>,
        available: Option<f64>,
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
                    "public_token": "public-1",
                    "accounts": [{ "id": "new-id", "name": "Checking", "mask": "0000" }],
                    "institution": { "institution_id": "ins_109508", "name": "First Platypus Bank" },
                }] } },
            ] }),
            "/item/public_token/exchange" if body["public_token"] == "public-1" && !s.exchanged => {
                s.exchanged = true;
                let id = if s.removed { "item-2" } else { "item-1" };
                json!({ "access_token": TOKEN, "item_id": id, "request_id": "r2" })
            }
            "/item/remove" if s.removed => return refuse("ITEM_NOT_FOUND"),
            "/item/remove" if body["access_token"] == TOKEN => {
                s.removed = true;
                json!({ "request_id": "r3" })
            }
            "/transactions/refresh" if body["access_token"] == TOKEN => {
                s.refreshes += 1;
                s.late = Some(1);
                json!({ "request_id": "r4" })
            }
            "/transactions/sync" if s.expired => return refuse("ITEM_LOGIN_REQUIRED"),
            "/transactions/sync" if !s.news.is_empty() => {
                let (added, removed) = s.news.pop_front().unwrap();
                let removed: Vec<_> = removed
                    .iter()
                    .map(|id| json!({ "transaction_id": id }))
                    .collect();
                json!({
                    "accounts": [{ "account_id": "acc-1", "name": "Checking", "mask": "0000", "subtype": "checking" }],
                    "added": added, "modified": [], "removed": removed, "next_cursor": "c3", "has_more": false,
                    "transactions_update_status": "HISTORICAL_UPDATE_COMPLETE",
                })
            }
            // Two pages, then nothing new.
            "/transactions/sync" if body["access_token"] == TOKEN => {
                let (added, next, more) = match body["cursor"].as_str().unwrap() {
                    "" => (vec![transaction("t1", 12.345, "2026-03-04")], "c1", true),
                    "c1" => (vec![transaction("t2", -1500.0, "2026-03-05")], "c2", false),
                    "c2" if s.late == Some(0) => {
                        (vec![transaction("t3", 7.0, "2026-03-06")], "c3", false)
                    }
                    "c3" => (vec![], "c3", false),
                    _ => (vec![], "c2", false),
                };
                s.late = s.late.map(|n| n.saturating_sub(1));
                json!({
                    "accounts": [{ "account_id": "acc-1", "name": "Checking", "mask": "0000", "subtype": "checking" }],
                    "added": added, "modified": [], "removed": [], "next_cursor": next, "has_more": more,
                    "transactions_update_status": "HISTORICAL_UPDATE_COMPLETE",
                })
            }
            "/item/get" if body["access_token"] == TOKEN => {
                let error =
                    json!({ "error_code": "ITEM_LOGIN_REQUIRED", "error_message": "no good" });
                json!({
                    "item": { "item_id": "item-1", "error": if s.expired { error } else { Value::Null } },
                    "status": { "transactions": { "last_successful_update": "2026-03-05T06:07:08Z" } },
                })
            }
            "/accounts/get" if s.no_balances => return refuse("INTERNAL_SERVER_ERROR"),
            "/accounts/get" if s.expired => return refuse("ITEM_LOGIN_REQUIRED"),
            "/accounts/get" if body["access_token"] == TOKEN => json!({ "accounts": [{
                "account_id": "acc-1", "name": "Checking", "type": "depository", "subtype": "checking",
                "balances": { "available": s.available.unwrap_or(1487.65), "current": 1500.0, "limit": null },
            }] }),
            _ => return refuse("INVALID_PUBLIC_TOKEN"),
        };
        (StatusCode::OK, Json(answer))
    }

    fn transaction(id: &str, amount: f64, date: &str) -> Value {
        json!({
            "transaction_id": id, "pending_transaction_id": null, "account_id": "acc-1",
            "amount": amount, "date": date, "authorized_date": "2026-03-02", "pending": false,
            "name": "Cafe", "original_description": "CAFE 12", "merchant_name": null,
            "personal_finance_category": { "primary": "FOOD", "detailed": "FOOD_COFFEE" },
        })
    }

    fn key() -> Key {
        Key::from_bytes(&[7; 32])
    }

    async fn setup(secret: &str) -> (Shared, Plaid, Db, Database, String) {
        setup_in("sandbox", secret).await
    }

    async fn setup_in(
        environment: &'static str,
        secret: &str,
    ) -> (Shared, Plaid, Db, Database, String) {
        let shared = Shared::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/{*path}", post(fake))
            .with_state(shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let plaid = Plaid::new(
            environment,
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
        let url = plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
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
    async fn a_sync_waits_for_the_accounts_then_stores_every_page_once() {
        let (fake, plaid, _, db, user) = setup("secret").await;
        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        fake.lock().unwrap().done = true;
        plaid.collect_links(&db, &user).await.unwrap();

        let first = plaid.sync(&db, &user).await.unwrap();
        assert!(first.needs_accounts && first.added == 0);
        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        assert!(item.fetched_at.is_none() && item.failed.is_some());
        let waiting = db.unassigned_accounts(&user, true).await.unwrap();
        let assign = AssignAccount {
            id: waiting[0].id.clone(),
            account_id: None,
        };
        db.assign_accounts(&user, &[assign]).await.unwrap();

        let second = plaid.sync(&db, &user).await.unwrap();
        assert_eq!(second.added, 2, "the first sync didn't use them up");
        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        assert!(item.fetched_at.is_some() && item.failed.is_none());
        assert_eq!(item.checked_at.as_deref(), Some("2026-03-05T06:07:08Z"));
        assert_eq!(plaid.sync(&db, &user).await.unwrap(), Imported::default());

        let list = db
            .transactions(&user, true, &Filter::default())
            .await
            .unwrap();
        assert_eq!(
            (list.out_cents, list.in_cents),
            (-1235, 150_000),
            "the sign flips"
        );
        assert!(list.transactions.iter().all(|t| t.date == "2026-03-02"));
        let real = db
            .transactions(&user, false, &Filter::default())
            .await
            .unwrap();
        assert_eq!(real.count, 0, "made-up banks don't show in production");

        let safe = db.safe_to_spend(&user, true, "2026-03-06").await.unwrap();
        assert_eq!(safe.cents, Some(148_765));
        assert_eq!(
            safe.checking[0].as_of.as_deref(),
            Some("2026-03-05T06:07:08Z"),
            "when the bank said it, not when we asked"
        );

        fake.lock().unwrap().no_balances = true;
        let done = plaid.sync(&db, &user).await.unwrap();
        assert_eq!((done.failed.len(), done.balances_failed.len()), (0, 1));
        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        assert_eq!(item.failed, None, "the transactions are in");

        fake.lock().unwrap().expired = true;
        plaid.sync(&db, &user).await.unwrap();
        let safe = db.safe_to_spend(&user, true, "2026-03-06").await.unwrap();
        assert!(safe.checking[0].needs_login);
        assert_eq!(safe.cents, Some(148_765), "the last one it knows");
    }

    #[tokio::test]
    async fn an_expired_login_is_renewed_for_the_same_item() {
        let (fake, plaid, _, db, user) = setup("secret").await;
        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        fake.lock().unwrap().done = true;
        plaid.collect_links(&db, &user).await.unwrap();
        fake.lock().unwrap().expired = true;
        plaid.sync_everyone(&db).await;
        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        let failed = item.failed.as_deref();
        assert_eq!(failed, Some("the bank wants you to log in again"));

        let item = item.id;
        plaid
            .start_link(&db, &user, Some(&item), "https://alias.test")
            .await
            .unwrap();
        assert_eq!(plaid.collect_links(&db, &user).await.unwrap(), 0);
        let sent = fake.lock().unwrap().created.clone().unwrap();
        assert_eq!(
            sent["hosted_link"]["completion_redirect_uri"],
            "https://alias.test/accounts"
        );
        assert_eq!(sent["access_token"], TOKEN);
        assert!(sent.get("products").is_none(), "the item has them");

        db.upsert_oidc_user("a", None, None).await.unwrap();
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(
            plaid
                .start_link(&db, &other, Some(&item), plaid.public_url())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_account_is_linked_once_until_its_bank_is_removed() {
        let (fake, plaid, _, db, user) = setup("secret").await;
        fake.lock().unwrap().done = true;
        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        plaid.collect_links(&db, &user).await.unwrap();
        plaid.sync(&db, &user).await.unwrap();

        fake.lock().unwrap().exchanged = false;
        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        let refused = plaid.collect_links(&db, &user).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("Checking 0000 is linked already")
        );
        assert!(
            !fake.lock().unwrap().exchanged,
            "it would cost a second fee"
        );
        assert_eq!(plaid.collect_links(&db, &user).await.unwrap(), 0, "done");

        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        db.upsert_oidc_user("a", None, None).await.unwrap();
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(plaid.remove(&db, &other, &item.id).await.is_err());
        assert!(!fake.lock().unwrap().removed, "not theirs");
        plaid.remove(&db, &user, &item.id).await.unwrap();
        assert!(fake.lock().unwrap().removed);
        assert!(db.plaid_items(&user, "sandbox").await.unwrap().is_empty());
        let waiting = db.unassigned_accounts(&user, true).await.unwrap();
        assert!(waiting.is_empty(), "nobody can assign them anymore");

        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        assert_eq!(plaid.collect_links(&db, &user).await.unwrap(), 1);
        // The user removed this one at my.plaid.com.
        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        plaid.remove(&db, &user, &item.id).await.unwrap();
        assert!(db.plaid_items(&user, "sandbox").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn plaid_checks_a_bank_only_when_its_user_asks() {
        let (fake, plaid, _, db, user) = setup("secret").await;
        fake.lock().unwrap().done = true;
        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        plaid.collect_links(&db, &user).await.unwrap();
        plaid.sync_everyone(&db).await;
        assert_eq!(fake.lock().unwrap().refreshes, 0, "each one costs money");

        let item = db.plaid_items(&user, "sandbox").await.unwrap().remove(0);
        db.upsert_oidc_user("a", None, None).await.unwrap();
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(plaid.refresh(&db, &other, &item.id).await.is_err());
        assert_eq!(fake.lock().unwrap().refreshes, 0, "not theirs");

        let waiting = db.unassigned_accounts(&user, true).await.unwrap();
        let assign = AssignAccount {
            id: waiting[0].id.clone(),
            account_id: None,
        };
        db.assign_accounts(&user, &[assign]).await.unwrap();
        plaid.sync(&db, &user).await.unwrap();
        let done = plaid.refresh(&db, &user, &item.id).await.unwrap();
        assert_eq!(done.added, 1, "it waits for what Plaid finds");
        assert_eq!(fake.lock().unwrap().refreshes, 1);
    }

    /// A charge at a shop some days ago.
    fn charge(id: &str, days_ago: i64, amount: f64, shop: &str, pending: bool) -> Value {
        let day = (OffsetDateTime::now_utc() - time::Duration::days(days_ago)).date();
        let mut t = transaction(id, amount, &day.to_string());
        t["authorized_date"] = json!(day.to_string());
        t["pending"] = json!(pending);
        t["name"] = json!(shop);
        t["original_description"] = json!(shop);
        t["merchant_name"] = json!(shop);
        t
    }

    /// A phone with notifications on, and a bank whose first transactions are in: a charge at Corner Market of
    /// yesterday. That shop's charges come out of the envelope Groceries, which holds $200.
    async fn with_phone() -> (Shared, Plaid, Database, String, Phone) {
        let (fake, plaid, _, db, user) = setup_in("production", "secret").await;
        let phone = Phone::new().await;
        db.add_push_device(&user, &phone.device, None)
            .await
            .unwrap();
        plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap();
        fake.lock().unwrap().done = true;
        plaid.collect_links(&db, &user).await.unwrap();
        plaid.sync(&db, &user).await.unwrap();
        let waiting = db.unassigned_accounts(&user, false).await.unwrap();
        let assign = AssignAccount {
            id: waiting[0].id.clone(),
            account_id: None,
        };
        db.assign_accounts(&user, &[assign]).await.unwrap();
        let first = charge("old", 1, 9.0, "Corner Market", false);
        fake.lock().unwrap().news.push_back((vec![first], vec![]));
        assert_eq!(plaid.sync(&db, &user).await.unwrap().added, 1);
        assert_eq!(
            phone.shown("https://app.test/"),
            [],
            "a new bank's history isn't news"
        );

        let shops = db.labels(&user, LabelKind::Merchants, false).await.unwrap();
        let day = (OffsetDateTime::now_utc() - time::Duration::days(1)).date();
        let groceries = db
            .create_envelope(&user, "Groceries", None, &day.to_string())
            .await
            .unwrap();
        let settings = EnvelopeSettings {
            name: "Groceries".into(),
            group: None,
            archived: false,
            categories: vec![],
            merchants: vec![shops[0].id.clone()],
            target: None,
            funding: None,
            balance_cents: Some(20_000),
            day: day.to_string(),
        };
        db.set_envelope(&user, &groceries.id, &settings)
            .await
            .unwrap();
        (fake, plaid, db, user, phone)
    }

    /// The bank's balance in the fake is from long ago.
    fn shown(title: &str, body: &str) -> (String, String) {
        (title.into(), format!("{body} (old balance)"))
    }

    #[tokio::test]
    async fn each_new_charge_notifies_once_with_what_the_app_shows() {
        let (fake, plaid, db, user, phone) = with_phone().await;
        let second = Phone::new().await;
        db.add_push_device(&user, &second.device, Some("https://alias.test"))
            .await
            .unwrap();
        let sync = async |added: Vec<Value>, removed: Vec<&'static str>, available: f64| {
            fake.lock().unwrap().news.push_back((added, removed));
            fake.lock().unwrap().available = Some(available);
            plaid.sync(&db, &user).await.unwrap();
            let told = phone.shown("https://app.test/");
            assert_eq!(second.shown("https://alias.test/"), told);
            told
        };
        let market = |id, amount, pending| charge(id, 0, amount, "Corner Market", pending);
        let told = sync(
            vec![
                market("a", 42.10, true),
                charge("b", 0, -500.0, "Employer", false),
                charge("c", 0, 80.0, "TESTBANK CREDIT CRD AUTOPAY", false),
                charge("d", 10, 7.0, "Bookshop", false),
            ],
            vec![],
            957.90,
        )
        .await;
        let groceries = "Groceries: $157.90 left";
        assert_eq!(told, [("$42.10 · Corner Market".into(), groceries.into())]);
        let app = db.safe_to_spend(&user, false, "2026-03-06").await.unwrap();
        assert_eq!(app.cents, Some(80_000));

        // It posts with a tip.
        let mut posted = market("a2", 50.0, false);
        posted["pending_transaction_id"] = json!("a");
        assert_eq!(sync(vec![posted], vec!["a"], 950.0).await, []);

        // A gas pump holds one amount and charges another, and Plaid doesn't say that they belong together.
        let gas = |id, amount, pending| charge(id, 0, amount, "Gas Station", pending);
        let told = sync(vec![gas("g1", 125.0, true)], vec![], 825.0).await;
        assert_eq!(
            told,
            [shown("$125.00 · Gas Station", "Safe to spend: $675.00")]
        );
        assert_eq!(sync(vec![], vec!["g1"], 950.0).await, []);
        let told = sync(vec![gas("g2", 48.20, false)], vec![], 901.80).await;
        assert_eq!(told, []);
        // The next time at that pump is a purchase of its own.
        let told = sync(vec![gas("g3", 30.0, true)], vec![], 871.80).await;
        assert_eq!(
            told,
            [shown("$30.00 · Gas Station", "Safe to spend: $721.80")]
        );

        let told = sync(vec![market("e", 200.0, true)], vec![], 671.80).await;
        let over = "Groceries: $50.00 overspent";
        assert_eq!(told, [("$200.00 · Corner Market".into(), over.into())]);
    }

    #[tokio::test]
    async fn a_charge_waits_for_the_push_service_and_only_its_users_devices_get_it() {
        let (fake, plaid, db, user, phone) = with_phone().await;
        db.upsert_oidc_user("a", None, None).await.unwrap();
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        let theirs = Phone::new().await;
        db.add_push_device(&other, &theirs.device, None)
            .await
            .unwrap();
        let buy = |id| {
            let coffee = charge(id, 0, 4.5, "Coffee Shop", true);
            fake.lock().unwrap().news.push_back((vec![coffee], vec![]));
        };

        buy("a");
        phone.answer(503);
        plaid.sync(&db, &user).await.unwrap();
        assert_eq!(phone.shown("https://app.test/").len(), 1, "it was tried");
        phone.answer(201);
        plaid.sync(&db, &user).await.unwrap();
        assert_eq!(phone.shown("https://app.test/").len(), 1);
        plaid.sync(&db, &user).await.unwrap();
        assert_eq!(phone.shown("https://app.test/").len(), 0);

        buy("b");
        phone.answer(410);
        plaid.sync(&db, &user).await.unwrap();
        assert!(db.push_devices(&user).await.unwrap().is_empty());
        assert_eq!(db.push_devices(&other).await.unwrap().len(), 1);
        assert_eq!(theirs.shown("https://app.test/"), []);
    }

    #[test]
    fn only_a_bank_account_has_a_balance() {
        let read = |kind: &str, subtype: &str, available: Option<f64>, current: Option<f64>| {
            let b = balance(PlaidBalance {
                account_id: "a".into(),
                kind: kind.into(),
                subtype: Some(subtype.into()),
                balances: Amounts { available, current },
            });
            (b.kind, b.cents)
        };
        use AccountKind::{Card, Checking, Savings};
        for (got, expected) in [
            (
                read("depository", "checking", Some(90.29), Some(100.0)),
                (Checking, Some(9_029)),
            ),
            (
                read("depository", "cash management", None, Some(100.0)),
                (Checking, Some(10_000)),
            ),
            (
                read("depository", "savings", Some(5.0), Some(5.0)),
                (Savings, Some(500)),
            ),
            (
                read("credit", "credit card", Some(4_700.0), Some(300.0)),
                (Card, None),
            ),
            (
                read("investment", "brokerage", Some(1.0), Some(2.0)),
                (Savings, None),
            ),
        ] {
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn a_time_is_kept_only_if_it_is_the_purchases() {
        let time =
            |authorized_date: Option<&str>, authorized: Option<&str>, posted: Option<&str>| {
                let mut t = transaction("t", 1.0, "2026-03-04");
                t["authorized_date"] = json!(authorized_date);
                t["authorized_datetime"] = json!(authorized);
                t["datetime"] = json!(posted);
                report(&t, None).unwrap().time
            };
        let day = Some("2026-03-02");
        let evening = Some("2026-03-02T19:41:30-08:00");
        assert_eq!(
            time(day, evening, None).as_deref(),
            Some("2026-03-03T03:41:30Z")
        );
        assert_eq!(time(day, None, evening), None, "when it posted");
        assert!(
            time(None, None, evening).is_some(),
            "all we know is posting"
        );
        assert_eq!(time(day, Some("2026-03-02T00:00:00Z"), None), None);
        assert_eq!(time(day, Some("2026-03-02T00:00:00-08:00"), None), None);
        assert_eq!(time(day, None, None), None);
    }

    #[test]
    fn chases_times_are_eastern_whatever_plaid_says() {
        let chase = |at| time_of_day(at, Some("Chase"));
        for (sent, utc) in [
            // Around both changes of the clocks in 2026: March 8 and November 1.
            ("2026-03-07T12:00:00Z", "2026-03-07T17:00:00Z"),
            ("2026-03-08T12:00:00Z", "2026-03-08T16:00:00Z"),
            ("2026-10-31T23:30:00Z", "2026-11-01T03:30:00Z"),
            ("2026-11-01T12:00:00Z", "2026-11-01T17:00:00Z"),
        ] {
            assert_eq!(chase(sent).as_deref(), Some(utc), "{sent}");
            assert_eq!(time_of_day(sent, Some("Other")).as_deref(), Some(sent));
        }
        assert_eq!(chase("2026-03-08T00:00:00Z"), None, "it doesn't know");
    }

    #[tokio::test]
    async fn plaids_refusal_is_reported_without_the_secret() {
        let (_, plaid, _, db, user) = setup("wrong-secret").await;
        let e = plaid
            .start_link(&db, &user, None, plaid.public_url())
            .await
            .unwrap_err();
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
