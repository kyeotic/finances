//! Envelopes, and the schedules that fund them.

use super::{AppState, Failed, Sess};
use crate::buckets;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{delete, get, post, put};
use finances_api::envelopes::{
    BucketPlan, CardEnvelope, Entry, EnvelopeNames, EnvelopeSettings, Envelopes, FundNow, Move,
    NewEnvelope, Payer, ScheduleSettings, ToGroup,
};
use finances_api::ledger::{LabelName, LabelRef};
use serde::Deserialize;

type Answer<T> = Result<Json<T>, Failed>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/envelopes", get(envelopes).post(create))
        .route("/envelopes/{id}", put(set))
        .route("/envelopes/names", put(rename))
        .route("/envelopes/groups", post(create_group))
        .route("/envelopes/groups/{id}", delete(delete_group))
        .route("/envelopes/{id}/group", put(set_group))
        .route("/envelopes/{id}/entries", get(entries))
        .route("/envelopes/move", post(move_money))
        .route("/accounts/{id}/envelope", put(set_card_envelope))
        .route("/funding", post(create_schedule))
        .route("/funding/payers", get(payers))
        .route("/funding/{id}", put(set_schedule).delete(delete_schedule))
        .route("/funding/{id}/fund", post(fund_now))
        .route("/fundings/{id}/undo", post(undo))
        .route("/import/beacon-buckets/plan", post(plan_buckets))
        .route("/import/beacon-buckets", post(import_buckets))
}

#[derive(Deserialize)]
struct Days {
    /// The day it is for the user.
    day: String,
    /// When the next deposits come. `None`: when they're expected.
    on: Option<String>,
}

async fn envelopes(
    State(s): State<AppState>,
    Sess(me): Sess,
    Query(q): Query<Days>,
) -> Answer<Envelopes> {
    let on = q.on.as_deref();
    Ok(Json(s.db.envelopes(&me.uid, &q.day, on).await?))
}

async fn set_card_envelope(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(account): Path<String>,
    Json(to): Json<CardEnvelope>,
) -> Answer<()> {
    Ok(Json(s.db.set_card_envelope(&me.uid, &account, &to).await?))
}

async fn create(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(new): Json<NewEnvelope>,
) -> Answer<LabelRef> {
    let group = new.group.as_deref();
    let made = s.db.create_envelope(&me.uid, &new.name, group, &new.day);
    Ok(Json(made.await?))
}

async fn set(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(settings): Json<EnvelopeSettings>,
) -> Answer<()> {
    Ok(Json(s.db.set_envelope(&me.uid, &id, &settings).await?))
}

async fn rename(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(names): Json<EnvelopeNames>,
) -> Answer<()> {
    Ok(Json(s.db.rename_envelopes(&me.uid, &names).await?))
}

async fn create_group(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(new): Json<LabelName>,
) -> Answer<LabelRef> {
    Ok(Json(s.db.create_group(&me.uid, &new.name).await?))
}

async fn delete_group(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<()> {
    Ok(Json(s.db.delete_group(&me.uid, &id).await?))
}

async fn set_group(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(to): Json<ToGroup>,
) -> Answer<()> {
    let group = to.group_id.as_deref();
    Ok(Json(s.db.set_group(&me.uid, &id, group).await?))
}

async fn entries(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<Vec<Entry>> {
    Ok(Json(s.db.envelope_entries(&me.uid, &id).await?))
}

async fn move_money(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(money): Json<Move>,
) -> Answer<()> {
    Ok(Json(s.db.move_money(&me.uid, &money).await?))
}

async fn create_schedule(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(settings): Json<ScheduleSettings>,
) -> Answer<()> {
    Ok(Json(s.db.set_schedule(&me.uid, None, &settings).await?))
}

async fn set_schedule(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(settings): Json<ScheduleSettings>,
) -> Answer<()> {
    Ok(Json(
        s.db.set_schedule(&me.uid, Some(&id), &settings).await?,
    ))
}

async fn delete_schedule(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
) -> Answer<()> {
    Ok(Json(s.db.delete_schedule(&me.uid, &id).await?))
}

async fn payers(State(s): State<AppState>, Sess(me): Sess) -> Answer<Vec<Payer>> {
    Ok(Json(s.db.payers(&me.uid).await?))
}

async fn fund_now(
    State(s): State<AppState>,
    Sess(me): Sess,
    Path(id): Path<String>,
    Json(now): Json<FundNow>,
) -> Answer<()> {
    Ok(Json(s.db.fund_now(&me.uid, &id, &now.day).await?))
}

async fn undo(State(s): State<AppState>, Sess(me): Sess, Path(id): Path<String>) -> Answer<()> {
    Ok(Json(s.db.undo_funding(&me.uid, &id).await?))
}

#[derive(Deserialize)]
struct SavedBuckets {
    /// The income that funds them all.
    schedule: String,
    /// When the file was saved.
    day: String,
    /// How many minutes the user's clock is behind UTC.
    behind: i64,
}

async fn plan_buckets(
    State(s): State<AppState>,
    Sess(me): Sess,
    Query(q): Query<SavedBuckets>,
    file: Bytes,
) -> Answer<BucketPlan> {
    let frequency = s.db.frequency_of(&me.uid, &q.schedule).await?;
    let buckets = buckets::read(&file, frequency, q.behind)
        .map_err(|e| Failed(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(
        s.db.plan_buckets(&me.uid, &q.schedule, &q.day, buckets)
            .await?,
    ))
}

async fn import_buckets(
    State(s): State<AppState>,
    Sess(me): Sess,
    Json(plan): Json<BucketPlan>,
) -> Answer<()> {
    Ok(Json(s.db.import_buckets(&me.uid, &plan).await?))
}
