//! Accounts, imports, transactions, and the merchants, categories and envelopes they belong to.

use super::{AppState, Failed, Sess};
use crate::store::StoreError;
use crate::store::ledger::Filter;
use crate::{beacon, logos, web};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post, put};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use finances_api::envelopes::FundNow;
use finances_api::ledger::{
    Account, AccountSettings, AssignAccount, Duplicate, Edits, Imported, ImportedLogos, Label,
    LabelKind, LabelName, LabelRef, Logo, LookUpLogo, MAX_LOGO, MerchantCategories,
    MerchantDefault, MoneyFlow, Pair, Report, Transaction, Transactions, UnassignedAccount,
};
use finances_api::spending::SafeToSpend;

/// Beacon's exports have about 110 bytes per transaction.
const MAX_IMPORT: usize = 20 << 20;

/// A logo of 100×100 pixels has about 10 KB.
const MAX_LOGO_IMPORT: usize = 50 << 20;

type Answer<T> = Result<Json<T>, Failed>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/accounts", get(accounts))
        .route("/accounts/{id}", put(set_account))
        .route("/accounts/unassigned", get(unassigned))
        .route("/accounts/assign", post(assign))
        .route("/safe-to-spend", get(safe_to_spend))
        .route(
            "/import/beacon",
            post(import_beacon).layer(DefaultBodyLimit::max(MAX_IMPORT)),
        )
        .route(
            "/import/beacon-logos",
            post(import_beacon_logos).layer(DefaultBodyLimit::max(MAX_LOGO_IMPORT)),
        )
        .route("/labels/{kind}", get(labels).post(create_label))
        .route("/labels/{kind}/{id}", put(rename_label))
        .route(
            "/labels/merchants/{id}/logo",
            get(logo)
                .put(choose_logo)
                .delete(unchoose_logo)
                .layer(DefaultBodyLimit::max(MAX_LOGO)),
        )
        .route("/labels/merchants/{id}/logo/find", post(find_logo))
        .route("/logos/look-up", post(look_up_logo))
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

async fn set_account(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(settings): Json<AccountSettings>,
) -> Answer<()> {
    Ok(Json(
        s.db.set_account_kind(&me.uid, &id, settings.kind).await?,
    ))
}

async fn safe_to_spend(
    State(s): State<AppState>,
    Sess(me): Sess,
    Query(q): Query<FundNow>,
) -> Answer<SafeToSpend> {
    Ok(Json(
        s.db.safe_to_spend(&me.uid, sandbox(&s), &q.day).await?,
    ))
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

/// A merchant's logo, from here so that the browser asks nobody but us. The browser keeps it for a
/// week.
async fn logo(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, Failed> {
    let image = logos::logo(&s.db, &me.uid, &id)
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "merchant logo");
            Failed(
                StatusCode::SERVICE_UNAVAILABLE,
                "can't fetch the logo".into(),
            )
        })?
        .ok_or(StoreError::NotFound)?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                logos::content_type(&image).unwrap_or("application/octet-stream"),
            ),
            (header::CACHE_CONTROL, "private, max-age=604800"),
            (header::CONTENT_SECURITY_POLICY, logos::POLICY),
        ],
        image,
    ))
}

async fn choose_logo(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    image: Bytes,
) -> Answer<Option<Logo>> {
    logos::check(&image).map_err(|e| Failed(StatusCode::BAD_REQUEST, e.to_string()))?;
    let image = STANDARD.encode(&image);
    Ok(Json(s.db.choose_logo(&me.uid, &id, Some(&image)).await?))
}

async fn unchoose_logo(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<Option<Logo>> {
    Ok(Json(s.db.choose_logo(&me.uid, &id, None).await?))
}

async fn look_up_logo(Sess(_): Sess, Json(look): Json<LookUpLogo>) -> Answer<Vec<String>> {
    let found = web::look_up(&look.address)
        .await
        .map_err(|e| Failed(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(found))
}

/// Have Claude say where a merchant's logo may be, and look there. It gets the merchant's name and
/// nothing else about the user.
async fn find_logo(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<Vec<String>> {
    let claude = s.claude.ok_or(StoreError::NotFound)?;
    let name = s.db.merchant_name(&me.uid, &id).await?;
    let pages = claude.logo_pages(&name).await.map_err(|e| {
        tracing::warn!(error = %format!("{e:#}"), "asking Claude for a logo");
        Failed(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Claude didn't answer: {e}"),
        )
    })?;
    Ok(Json(web::look_up_all(&pages).await))
}

async fn import_beacon_logos(
    State(s): State<AppState>,
    Sess(me): Sess,
    file: Bytes,
) -> Answer<ImportedLogos> {
    let logos =
        logos::read_beacon(&file).map_err(|e| Failed(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let merchants = s.db.take_in_beacon_logos(&me.uid, &logos).await?;
    Ok(Json(ImportedLogos { merchants }))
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
