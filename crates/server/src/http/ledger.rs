//! Accounts, imports, transactions, and the merchants, categories and buckets they belong to.

use super::{AppState, Failed, Sess};
use crate::beacon;
use crate::store::ledger::Filter;
use anyhow::ensure;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post, put};
use finances_api::ledger::{
    Account, AssignAccount, Duplicate, Edits, Imported, Label, LabelKind, LabelName, LabelRef,
    MerchantCategories, MerchantDefault, MoneyFlow, Pair, Report, Transaction, Transactions,
    UnassignedAccount,
};
use std::sync::LazyLock;
use std::time::Duration;

/// Beacon's exports have about 110 bytes per transaction.
const MAX_IMPORT: usize = 20 << 20;

/// Where Plaid keeps merchants' logos: 100×100 PNGs.
const LOGO_HOST: &str = "plaid-merchant-logos.plaid.com";
const MAX_LOGO: u64 = 1 << 20;

type Answer<T> = Result<Json<T>, Failed>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accounts", get(accounts))
        .route("/accounts/unassigned", get(unassigned))
        .route("/accounts/assign", post(assign))
        .route(
            "/import/beacon",
            post(import_beacon).layer(DefaultBodyLimit::max(MAX_IMPORT)),
        )
        .route("/labels/{kind}", get(labels).post(create_label))
        .route("/labels/{kind}/{id}", put(rename_label))
        .route("/labels/merchants/{id}/logo", get(logo))
        .route("/transactions", get(transactions))
        .route("/transactions/{id}/edits", put(edit))
        .route(
            "/transactions/{id}/merchant-categories",
            get(merchant_categories),
        )
        .route("/transactions/{id}/merchant-default", put(merchant_default))
        .route("/transactions/{id}/reports", get(reports))
        .route("/reports/{id}/separate", post(separate))
        .route("/reports/flow", get(money_flow))
        .route("/duplicates", get(duplicates))
        .route("/duplicates/merge", post(merge))
        .route("/duplicates/dismiss", post(dismiss))
}

/// Whether the made-up banks of Plaid's sandbox show.
fn sandbox(s: &AppState) -> bool {
    s.plaid
        .as_ref()
        .is_some_and(|p| p.environment() == "sandbox")
}

async fn accounts(State(s): State<AppState>, Sess(me): Sess) -> Answer<Vec<Account>> {
    Ok(Json(s.db.accounts(&me.uid, sandbox(&s)).await?))
}

async fn unassigned(State(s): State<AppState>, Sess(me): Sess) -> Answer<Vec<UnassignedAccount>> {
    Ok(Json(s.db.unassigned_accounts(&me.uid, sandbox(&s)).await?))
}

async fn assign(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(accounts): Json<Vec<AssignAccount>>,
) -> Answer<()> {
    Ok(Json(s.db.assign_accounts(&me.uid, &accounts).await?))
}

async fn import_beacon(State(s): State<AppState>, Sess(me): Sess, file: Bytes) -> Answer<Imported> {
    let (delivery, skipped_pending) =
        beacon::read(&file).map_err(|e| Failed(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let done = s.db.take_in(&me.uid, delivery).await?;
    Ok(Json(Imported {
        skipped_pending,
        ..done
    }))
}

async fn labels(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(kind): Path<LabelKind>,
) -> Answer<Vec<Label>> {
    Ok(Json(s.db.labels(&me.uid, kind, sandbox(&s)).await?))
}

async fn create_label(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(kind): Path<LabelKind>,
    Json(label): Json<LabelName>,
) -> Answer<LabelRef> {
    Ok(Json(s.db.create_label(&me.uid, kind, &label).await?))
}

async fn rename_label(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path((kind, id)): Path<(LabelKind, String)>,
    Json(label): Json<LabelName>,
) -> Answer<()> {
    Ok(Json(s.db.rename_label(&me.uid, kind, &id, &label).await?))
}

/// A merchant's logo, fetched from Plaid so that the browser asks nobody but us. The browser keeps it
/// for a week.
async fn logo(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, Failed> {
    let url = s.db.logo_url(&me.uid, &id).await?;
    let png = fetch_logo(&url).await.map_err(|e| {
        tracing::warn!(error = %format!("{e:#}"), "merchant logo");
        Failed(StatusCode::BAD_GATEWAY, "can't fetch the logo".into())
    })?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "private, max-age=604800"),
        ],
        png,
    ))
}

async fn fetch_logo(url: &str) -> anyhow::Result<Bytes> {
    static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("the client's settings are fixed")
    });
    let url = reqwest::Url::parse(url)?;
    ensure!(
        url.scheme() == "https" && url.host_str() == Some(LOGO_HOST),
        "it isn't at {LOGO_HOST}"
    );
    let resp = HTTP.get(url).send().await?.error_for_status()?;
    let png = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|t| t == "image/png");
    ensure!(png, "it isn't a PNG");
    ensure!(
        resp.content_length().is_some_and(|n| n <= MAX_LOGO),
        "it's too large"
    );
    Ok(resp.bytes().await?)
}

async fn transactions(
    State(s): State<AppState>,
    Sess(me): Sess,
    Query(filter): Query<Filter>,
) -> Answer<Transactions> {
    Ok(Json(
        s.db.transactions(&me.uid, sandbox(&s), &filter).await?,
    ))
}

#[derive(serde::Deserialize)]
struct Period {
    #[serde(default)]
    period: String,
}

async fn money_flow(
    State(s): State<AppState>,
    Sess(me): Sess,
    Query(q): Query<Period>,
) -> Answer<MoneyFlow> {
    Ok(Json(
        s.db.money_flow(&me.uid, sandbox(&s), &q.period).await?,
    ))
}

async fn edit(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(edits): Json<Edits>,
) -> Answer<Transaction> {
    Ok(Json(s.db.edit_transaction(&me.uid, &id, &edits).await?))
}

async fn merchant_categories(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<MerchantCategories> {
    Ok(Json(
        s.db.merchant_categories(&me.uid, sandbox(&s), &id).await?,
    ))
}

async fn merchant_default(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(default): Json<MerchantDefault>,
) -> Answer<Transaction> {
    Ok(Json(
        s.db.set_merchant_default(&me.uid, &id, &default).await?,
    ))
}

async fn reports(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<Vec<Report>> {
    Ok(Json(s.db.reports(&me.uid, &id).await?))
}

async fn separate(State(s): State<AppState>, Sess(me): Sess, Path(id): Path<String>) -> Answer<()> {
    Ok(Json(s.db.separate_report(&me.uid, &id).await?))
}

async fn duplicates(State(s): State<AppState>, Sess(me): Sess) -> Answer<Vec<Duplicate>> {
    Ok(Json(s.db.duplicates(&me.uid, sandbox(&s)).await?))
}

async fn merge(State(s): State<AppState>, Sess(me): Sess, Json(pair): Json<Pair>) -> Answer<()> {
    Ok(Json(
        s.db.merge_transactions(&me.uid, &pair.a, &pair.b).await?,
    ))
}

async fn dismiss(State(s): State<AppState>, Sess(me): Sess, Json(pair): Json<Pair>) -> Answer<()> {
    Ok(Json(
        s.db.dismiss_duplicate(&me.uid, &pair.a, &pair.b).await?,
    ))
}
