//! Envelopes: what's in them, and the income that funds them (docs/envelopes.md).

use super::ledger::{ENVELOPE, TRANSFER, id, label, need_day};
use super::{Database, Res, StoreError};
use crate::funding;
use crate::matching::PENDING_DAYS;
use finances_api::envelopes::{
    Deposit, Entry, EntryKind, Envelope, EnvelopeFunding, EnvelopeSettings, Envelopes, Frequency,
    Funding, Move, Payer, Rule, Schedule, ScheduleSettings,
};
use finances_api::ledger::{LabelKind, LabelName, LabelRef};
use finances_sql::{Row, Sql, Stmt, params};
use std::collections::{HashMap, HashSet};
use time::Date;

/// How many of a list's latest are shown.
const LATEST: i64 = 8;

/// What Beacon calls money that is in no bucket.
const FREE_TO_SPEND: &str = "Free-to-Spend";

/// A deposit `t` that may be income, and its merchant. Made-up banks don't touch envelopes. The
/// user is `?1`.
const DEPOSITS: &str = "\
    FROM transactions t JOIN accounts a ON a.id = t.account_id AND a.sandbox = 0 \
    JOIN merchants m ON m.id = COALESCE(t.user_merchant_id, t.merchant_id) \
    WHERE t.user_id = ?1 AND t.live = 1 AND t.amount_cents > 0";

/// An envelope with all that went in and out of it.
struct Held {
    id: String,
    name: String,
    group: Option<String>,
    archived: bool,
    since: Option<String>,
    funding: Option<EnvelopeFunding>,
    /// Days and cents.
    entries: Vec<(String, i64)>,
    transactions: Vec<(String, i64)>,
}

impl Held {
    fn balance(&self, until: Option<&str>) -> i64 {
        self.entries
            .iter()
            .chain(&self.transactions)
            .filter(|(date, _)| until.is_none_or(|until| date.as_str() <= until))
            .map(|(_, cents)| cents)
            .sum()
    }

    /// What a funding on `on` adds.
    fn share(&self, frequency: Frequency, on: Date, balance: i64) -> i64 {
        let Some(EnvelopeFunding { rule, .. }) = &self.funding else {
            return 0;
        };
        if self.archived || self.since.is_none() {
            return 0;
        }
        funding::amount(rule, frequency, on, balance, |after, until| {
            let (after, until) = (after.to_string(), until.to_string());
            self.transactions
                .iter()
                .filter(|(date, cents)| *cents < 0 && *date > after && *date <= until)
                .map(|(_, cents)| -cents)
                .sum()
        })
    }
}

/// One time that a schedule funded.
struct Funded {
    id: String,
    /// `None`: the user did it.
    deposit: Option<String>,
    day: i64,
    undone: bool,
    /// The source took the deposit back, as with a pending one that settles.
    withdrawn: bool,
}

fn need_date(date: &str) -> Res<Date> {
    funding::parse(date).ok_or_else(|| StoreError::Invalid(format!("{date:?} isn't a date")))
}

fn invalid<T>(why: &str) -> Res<T> {
    Err(StoreError::Invalid(why.into()))
}

fn frequency_name(f: Frequency) -> &'static str {
    match f {
        Frequency::Weekly => "weekly",
        Frequency::EveryTwoWeeks => "every_two_weeks",
        Frequency::TwiceAMonth => "twice_a_month",
        Frequency::Monthly => "monthly",
    }
}

fn frequency(name: &str) -> Frequency {
    Frequency::ALL
        .into_iter()
        .find(|f| frequency_name(*f) == name)
        .unwrap_or(Frequency::Monthly)
}

/// An envelope's funding, from its columns from `i` on.
fn rule(r: &Row, i: usize) -> Res<Option<EnvelopeFunding>> {
    let (Some(schedule_id), Some(cents)) = (r.opt_str(i)?, r.opt_i64(i + 1)?) else {
        return Ok(None);
    };
    let rule = match r.opt_str(i + 3)? {
        None => Rule::Fixed {
            cents,
            stop_cents: r.opt_i64(i + 2)?,
        },
        Some(due) => Rule::ReadyBy {
            cents,
            due,
            repeat_months: r.opt_i64(i + 4)?.and_then(|m| u32::try_from(m).ok()),
        },
    };
    Ok(Some(EnvelopeFunding { schedule_id, rule }))
}

fn entry(
    user_id: &str,
    envelope: &str,
    date: &str,
    kind: &str,
    cents: i64,
    funding: Option<&str>,
    other: Option<&str>,
) -> Stmt {
    Stmt::new(
        "INSERT INTO envelope_entries (id, user_id, envelope_id, date, kind, cents, funding_id, other_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![id(), user_id, envelope, date, kind, cents, funding, other],
    )
}

impl Database {
    /// The user's envelopes by group and name, without Free-to-Spend.
    async fn held(&self, user_id: &str) -> Res<Vec<Held>> {
        let by_envelope = |rows: Vec<Row>| -> Res<HashMap<String, Vec<(String, i64)>>> {
            let mut all = HashMap::<_, Vec<_>>::new();
            for r in rows {
                all.entry(r.str(0)?)
                    .or_default()
                    .push((r.str(1)?, r.i64(2)?));
            }
            Ok(all)
        };
        let mut entries = by_envelope(
            self.db
                .query(Stmt::new(
                    "SELECT envelope_id, date, cents FROM envelope_entries WHERE user_id = ?",
                    params![user_id],
                ))
                .await?,
        )?;
        let mut transactions = by_envelope(
            self.db
                .query(Stmt::new(
                    format!(
                        "SELECT e.id, t.date, t.amount_cents FROM transactions t \
                         JOIN accounts a ON a.id = t.account_id AND a.sandbox = 0 \
                         JOIN envelopes e ON e.id = {ENVELOPE} \
                         WHERE t.user_id = ?1 AND t.live = 1 AND t.date > e.since"
                    ),
                    params![user_id],
                ))
                .await?,
        )?;
        self.db
            .query(Stmt::new(
                "SELECT id, name, archived, since, schedule_id, amount_cents, stop_cents, due, repeat_months, group_name \
                 FROM envelopes WHERE user_id = ?1 AND id NOT IN (SELECT target_id FROM aliases \
                   WHERE user_id = ?1 AND source = 'beacon' AND kind = 'envelope' AND external_key = ?2) \
                 ORDER BY group_name IS NULL, group_name, name",
                params![user_id, FREE_TO_SPEND],
            ))
            .await?
            .iter()
            .map(|r| {
                let id = r.str(0)?;
                Ok(Held {
                    name: r.str(1)?,
                    archived: r.bool(2)?,
                    since: r.opt_str(3)?,
                    funding: rule(r, 4)?,
                    group: r.opt_str(9)?,
                    entries: entries.remove(&id).unwrap_or_default(),
                    transactions: transactions.remove(&id).unwrap_or_default(),
                    id,
                })
            })
            .collect()
    }

    pub async fn envelopes(&self, user_id: &str, day: &str) -> Res<Envelopes> {
        let today = need_date(day)?;
        let schedules = self.schedules(user_id).await?;
        // A schedule's frequency, and the day to work out its next funding for.
        let next: HashMap<&str, (Frequency, Date)> = schedules
            .iter()
            .map(|s| {
                let next = s.next.as_deref().and_then(funding::parse);
                let next = next.unwrap_or(today).max(today);
                (s.id.as_str(), (s.frequency, next))
            })
            .collect();
        let mut categories = HashMap::<String, Vec<LabelRef>>::new();
        for r in self
            .db
            .query(Stmt::new(
                "SELECT ce.envelope_id, c.id, c.name FROM category_envelopes ce JOIN categories c ON c.id = ce.category_id \
                 WHERE ce.user_id = ? AND ce.envelope_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM category_envelopes n \
                   WHERE n.category_id = ce.category_id AND n.since > ce.since) ORDER BY c.name",
                params![user_id],
            ))
            .await?
        {
            categories
                .entry(r.str(0)?)
                .or_default()
                .extend(label(&r, 1)?);
        }
        let envelopes = self
            .held(user_id)
            .await?
            .into_iter()
            .map(|e| {
                let balance = e.balance(None);
                let next_cents = e
                    .funding
                    .as_ref()
                    .and_then(|f| next.get(f.schedule_id.as_str()))
                    .map_or(0, |(frequency, on)| e.share(*frequency, *on, balance));
                Envelope {
                    balance_cents: e.since.map(|_| balance),
                    categories: categories.remove(&e.id).unwrap_or_default(),
                    id: e.id,
                    name: e.name,
                    group: e.group,
                    archived: e.archived,
                    funding: e.funding,
                    next_cents,
                }
            })
            .collect();
        Ok(Envelopes {
            envelopes,
            schedules,
        })
    }

    /// Make an empty envelope. One that has this name already isn't touched.
    pub async fn create_envelope(&self, user_id: &str, name: &str, day: &str) -> Res<LabelRef> {
        need_day(day)?;
        let name = LabelName {
            name: name.into(),
            folder: None,
        };
        let made = self
            .create_label(user_id, LabelKind::Envelopes, &name)
            .await?;
        self.exec(vec![Stmt::new(
            // One of Beacon's keeps waiting for its balance.
            "UPDATE envelopes SET since = ? WHERE id = ? AND user_id = ? AND since IS NULL AND NOT EXISTS \
             (SELECT 1 FROM aliases WHERE kind = 'envelope' AND target_id = envelopes.id)",
            params![day, &made.id, user_id],
        )])
        .await?;
        Ok(made)
    }

    pub async fn set_envelope(
        &self,
        user_id: &str,
        envelope_id: &str,
        settings: &EnvelopeSettings,
    ) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let day = settings.day.as_str();
        need_day(day)?;
        let held = self.held(user_id).await?;
        let envelope = held
            .iter()
            .find(|e| e.id == envelope_id)
            .ok_or(StoreError::NotFound)?;

        let (mut amount, mut stop, mut due, mut repeat) = (None, None, None, None);
        match settings.funding.as_ref().map(|f| &f.rule) {
            None => {}
            Some(Rule::Fixed { cents, stop_cents }) => {
                (amount, stop) = (Some(*cents), *stop_cents);
            }
            Some(Rule::ReadyBy {
                cents,
                due: date,
                repeat_months,
            }) => {
                need_day(date)?;
                (amount, due, repeat) = (Some(*cents), Some(date), *repeat_months);
            }
        }
        if amount.is_some_and(|a| a <= 0) || stop.is_some_and(|s| s <= 0) {
            return invalid("an amount has to be more than zero");
        }
        if repeat.is_some_and(|m| !(1..=120).contains(&m)) {
            return invalid("it can repeat every 1 to 120 months");
        }
        let schedule = settings.funding.as_ref().map(|f| &f.schedule_id);
        if let Some(schedule) = schedule {
            self.q1(Stmt::new(
                "SELECT 1 FROM funding_schedules WHERE id = ? AND user_id = ? AND deleted = 0",
                params![schedule, user_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        }
        let name = LabelName {
            name: settings.name.clone(),
            folder: None,
        };
        self.rename_label(user_id, LabelKind::Envelopes, envelope_id, &name)
            .await?;

        let group = settings.group.as_deref().map(str::trim);
        let group = group.filter(|g| !g.is_empty()).map(|group| {
            // Written like the others in it, so that it stays one group.
            let others = held.iter().filter(|e| e.id != envelope_id);
            others
                .filter_map(|e| e.group.as_deref())
                .find(|g| g.eq_ignore_ascii_case(group))
                .unwrap_or(group)
        });
        let mut stmts = vec![Stmt::new(
            "UPDATE envelopes SET group_name = ?, archived = ?, schedule_id = ?, amount_cents = ?, stop_cents = ?, due = ?, repeat_months = ? \
             WHERE id = ? AND user_id = ?",
            params![
                group,
                settings.archived,
                schedule,
                amount,
                stop,
                due,
                repeat,
                envelope_id,
                user_id
            ],
        )];
        if let Some(balance) = settings.balance_cents {
            if envelope.since.is_none() {
                stmts.push(Stmt::new(
                    "UPDATE envelopes SET since = ? WHERE id = ? AND user_id = ?",
                    params![day, envelope_id, user_id],
                ));
                stmts.push(entry(
                    user_id,
                    envelope_id,
                    day,
                    "start",
                    balance,
                    None,
                    None,
                ));
            } else {
                let change = balance - envelope.balance(None);
                if change != 0 {
                    stmts.push(entry(
                        user_id,
                        envelope_id,
                        day,
                        "correction",
                        change,
                        None,
                        None,
                    ));
                }
            }
        }

        // Where each category's transactions go now.
        let now: HashMap<String, String> = self
            .db
            .query(Stmt::new(
                "SELECT ce.category_id, ce.envelope_id FROM category_envelopes ce \
                 WHERE ce.user_id = ? AND ce.envelope_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM category_envelopes n \
                   WHERE n.category_id = ce.category_id AND n.since > ce.since)",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok((r.str(0)?, r.str(1)?)))
            .collect::<Res<_>>()?;
        let mut assign = |category: &str, envelope: Option<&str>| {
            stmts.push(Stmt::new(
                "DELETE FROM category_envelopes WHERE category_id = ? AND user_id = ? AND since >= ?",
                params![category, user_id, day],
            ));
            stmts.push(Stmt::new(
                "INSERT INTO category_envelopes (user_id, category_id, since, envelope_id) \
                 SELECT user_id, id, ?, ? FROM categories WHERE id = ? AND user_id = ?",
                params![day, envelope, category, user_id],
            ));
        };
        for category in &settings.categories {
            if now.get(category).is_none_or(|e| e != envelope_id) {
                assign(category, Some(envelope_id));
            }
        }
        for (category, envelope) in &now {
            if envelope == envelope_id && !settings.categories.contains(category) {
                assign(category, None);
            }
        }
        self.exec(stmts).await?;
        Ok(())
    }

    pub async fn move_money(&self, user_id: &str, m: &Move) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        need_day(&m.day)?;
        if m.cents <= 0 {
            return invalid("an amount has to be more than zero");
        }
        if m.from == m.to {
            return invalid("choose another envelope");
        }
        let held = self.held(user_id).await?;
        for envelope in [&m.from, &m.to] {
            let e = held.iter().find(|e| e.id == *envelope);
            if e.ok_or(StoreError::NotFound)?.since.is_none() {
                return invalid("give both envelopes a balance first");
            }
        }
        let entry = |envelope: &str, cents, other: &str| {
            entry(user_id, envelope, &m.day, "move", cents, None, Some(other))
        };
        self.exec(vec![
            entry(&m.from, -m.cents, &m.to),
            entry(&m.to, m.cents, &m.from),
        ])
        .await?;
        Ok(())
    }

    pub async fn envelope_entries(&self, user_id: &str, envelope_id: &str) -> Res<Vec<Entry>> {
        self.db
            .query(Stmt::new(
                "SELECT x.date, x.kind, x.cents, COALESCE(s.name, o.name) FROM envelope_entries x \
                 LEFT JOIN fundings f ON f.id = x.funding_id LEFT JOIN funding_schedules s ON s.id = f.schedule_id \
                 LEFT JOIN envelopes o ON o.id = x.other_id \
                 WHERE x.user_id = ? AND x.envelope_id = ? ORDER BY x.date DESC, x.id DESC LIMIT ?",
                params![user_id, envelope_id, LATEST],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(Entry {
                    date: r.str(0)?,
                    kind: match r.str(1)?.as_str() {
                        "start" => EntryKind::Start,
                        "funding" => EntryKind::Funding,
                        "move" => EntryKind::Move,
                        _ => EntryKind::Correction,
                    },
                    cents: r.i64(2)?,
                    with: r.opt_str(3)?,
                })
            })
            .collect()
    }

    // ---- funding ----------------------------------------------------------------------------

    async fn schedules(&self, user_id: &str) -> Res<Vec<Schedule>> {
        let mut fundings = HashMap::<String, Vec<Funding>>::new();
        for r in self
            .db
            .query(Stmt::new(
                "SELECT schedule_id, id, date, cents, by_deposit FROM ( \
                   SELECT f.schedule_id, f.id, f.date, f.transaction_id IS NOT NULL AS by_deposit, \
                     (SELECT COALESCE(SUM(x.cents), 0) FROM envelope_entries x WHERE x.funding_id = f.id) AS cents, \
                     ROW_NUMBER() OVER (PARTITION BY f.schedule_id ORDER BY f.date DESC, f.id DESC) AS n \
                   FROM fundings f WHERE f.user_id = ? AND f.undone = 0) \
                 WHERE n <= ? ORDER BY n",
                params![user_id, LATEST],
            ))
            .await?
        {
            fundings.entry(r.str(0)?).or_default().push(Funding {
                id: r.str(1)?,
                date: r.str(2)?,
                cents: r.i64(3)?,
                by_deposit: r.bool(4)?,
            });
        }
        self.db
            .query(Stmt::new(
                "SELECT s.id, s.name, s.frequency, s.min_cents, m.id, m.name FROM funding_schedules s \
                 LEFT JOIN merchants m ON m.id = s.merchant_id \
                 WHERE s.user_id = ? AND s.deleted = 0 ORDER BY s.name, s.id",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| {
                let id = r.str(0)?;
                let frequency = frequency(&r.str(2)?);
                let fundings = fundings.remove(&id).unwrap_or_default();
                let last = fundings.first().and_then(|f| funding::parse(&f.date));
                Ok(Schedule {
                    id,
                    name: r.str(1)?,
                    frequency,
                    payer: label(r, 4)?,
                    min_cents: r.i64(3)?,
                    fundings,
                    next: last.map(|d| funding::expected_after(d, frequency).to_string()),
                })
            })
            .collect()
    }

    /// Make a schedule, or with an `id` change that one.
    pub async fn set_schedule(
        &self,
        user_id: &str,
        schedule_id: Option<&str>,
        settings: &ScheduleSettings,
    ) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        need_day(&settings.day)?;
        let name = settings.name.trim();
        if name.is_empty() {
            return invalid("it needs a name");
        }
        if settings.min_cents < 0 {
            return invalid("the smallest amount can't be below zero");
        }
        if let Some(payer) = &settings.payer_id {
            self.merchant_name(user_id, payer).await?;
        }
        let new = id();
        let mut stmts = vec![];
        if schedule_id.is_none() {
            stmts.push(Stmt::new(
                "INSERT INTO funding_schedules (id, user_id, name, frequency, since) VALUES (?, ?, '', '', ?)",
                params![&new, user_id, &settings.day],
            ));
        }
        stmts.push(Stmt::new(
            "UPDATE funding_schedules SET name = ?, frequency = ?, min_cents = ?, \
               since = CASE WHEN (merchant_id, min_cents) IS (?, ?) THEN since ELSE ? END, merchant_id = ? \
             WHERE id = ? AND user_id = ? AND deleted = 0",
            params![
                name,
                frequency_name(settings.frequency),
                settings.min_cents,
                settings.payer_id.as_ref(),
                settings.min_cents,
                &settings.day,
                settings.payer_id.as_ref(),
                schedule_id.unwrap_or(&new),
                user_id
            ],
        ));
        if self.exec(stmts).await?.contains(&0) {
            return Err(StoreError::NotFound);
        }
        self.fund(user_id).await
    }

    /// Delete a schedule. What it funded stays, and its envelopes aren't funded any more.
    pub async fn delete_schedule(&self, user_id: &str, schedule_id: &str) -> Res<()> {
        let changed = self
            .exec(vec![
                Stmt::new(
                    "UPDATE funding_schedules SET deleted = 1 WHERE id = ? AND user_id = ? AND deleted = 0",
                    params![schedule_id, user_id],
                ),
                Stmt::new(
                    "UPDATE envelopes SET schedule_id = NULL, amount_cents = NULL, stop_cents = NULL, due = NULL, \
                     repeat_months = NULL WHERE schedule_id = ? AND user_id = ?",
                    params![schedule_id, user_id],
                ),
            ])
            .await?;
        if changed[0] == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Fund the envelopes with every deposit that hasn't yet. Call it, holding `writing`, after
    /// anything that may bring or change a deposit. If the server stops in between, `open` does it.
    pub(super) async fn fund(&self, user_id: &str) -> Res<()> {
        for s in self
            .db
            .query(Stmt::new(
                "SELECT id, frequency, merchant_id, min_cents, since FROM funding_schedules \
                 WHERE user_id = ? AND deleted = 0 AND merchant_id IS NOT NULL",
                params![user_id],
            ))
            .await?
        {
            let (schedule, frequency) = (s.str(0)?, frequency(&s.str(1)?));
            let mut fundings = vec![];
            for r in self
                .db
                .query(Stmt::new(
                    "SELECT f.id, f.transaction_id, f.date, f.undone, COALESCE(t.live = 0, 0) FROM fundings f \
                     LEFT JOIN transactions t ON t.id = f.transaction_id WHERE f.schedule_id = ? AND f.user_id = ?",
                    params![&schedule, user_id],
                ))
                .await?
            {
                fundings.push(Funded {
                    id: r.str(0)?,
                    deposit: r.opt_str(1)?,
                    day: need_day(&r.str(2)?)?,
                    undone: r.bool(3)?,
                    withdrawn: r.bool(4)?,
                });
            }
            let seen = self
                .db
                .query(Stmt::new(
                    "SELECT transaction_id FROM funding_deposits WHERE schedule_id = ? AND user_id = ?",
                    params![&schedule, user_id],
                ))
                .await?
                .iter()
                .map(|r| Ok(r.str(0)?))
                .collect::<Res<HashSet<_>>>()?;
            let deposits =
                format!("{DEPOSITS} AND NOT {TRANSFER} AND m.id = ?2 AND t.amount_cents >= ?3");
            let of = params![user_id, s.str(2)?, s.i64(3)?, s.str(4)?, &schedule];
            // A deposit keeps the day it had at first: if its date moves, it may no longer be close to the
            // funding that already counted for it.
            self.exec(vec![Stmt::new(
                format!(
                    "INSERT INTO funding_deposits (user_id, schedule_id, transaction_id, date) \
                     SELECT ?1, ?5, t.id, t.date {deposits} AND t.date >= ?4 ON CONFLICT DO NOTHING"
                ),
                of.clone(),
            )])
            .await?;
            for r in self
                .db
                .query(Stmt::new(
                    format!(
                        "SELECT transaction_id, date FROM funding_deposits WHERE schedule_id = ?5 AND date >= ?4 \
                         AND transaction_id IN (SELECT t.id {deposits}) ORDER BY date, transaction_id"
                    ),
                    of,
                ))
                .await?
            {
                let (deposit, date) = (r.str(0)?, r.str(1)?);
                let day = need_day(&date)?;
                // A new one may be a pending one that settled. It takes the funding over, so that the
                // next deposit can't.
                if !seen.contains(&deposit)
                    && let Some(f) = fundings
                        .iter_mut()
                        .filter(|f| f.withdrawn && (day - f.day).abs() <= PENDING_DAYS)
                        .min_by_key(|f| (day - f.day).abs())
                {
                    self.exec(vec![Stmt::new(
                        "UPDATE fundings SET transaction_id = ? WHERE id = ? AND user_id = ?",
                        params![&deposit, &f.id, user_id],
                    )])
                    .await?;
                    (f.deposit, f.withdrawn) = (Some(deposit), false);
                    continue;
                }
                let done = fundings.iter().any(|f| {
                    // One the user took back stays so, with all that came that day. A few days later,
                    // it may be the right one, and the one taken back wasn't.
                    let apart = if f.undone { 1 } else { frequency.min_days_apart() };
                    f.deposit.as_ref() == Some(&deposit) || (day - f.day).abs() < apart
                });
                if !done {
                    let id = self
                        .fund_on(user_id, &schedule, frequency, &date, Some(&deposit))
                        .await?;
                    fundings.push(Funded {
                        id,
                        deposit: Some(deposit),
                        day,
                        undone: false,
                        withdrawn: false,
                    });
                }
            }
        }
        Ok(())
    }

    async fn fund_on(
        &self,
        user_id: &str,
        schedule_id: &str,
        frequency: Frequency,
        date: &str,
        deposit: Option<&str>,
    ) -> Res<String> {
        let on = need_date(date)?;
        let funding = id();
        let mut stmts = vec![Stmt::new(
            "INSERT INTO fundings (id, user_id, schedule_id, transaction_id, date) VALUES (?, ?, ?, ?, ?)",
            params![&funding, user_id, schedule_id, deposit, date],
        )];
        for e in self.held(user_id).await? {
            let its = e.funding.as_ref().map(|f| f.schedule_id.as_str());
            if its != Some(schedule_id) || e.since.as_deref().is_none_or(|since| since > date) {
                continue;
            }
            let cents = e.share(frequency, on, e.balance(Some(date)));
            if cents > 0 {
                stmts.push(entry(
                    user_id,
                    &e.id,
                    date,
                    "funding",
                    cents,
                    Some(&funding),
                    None,
                ));
            }
        }
        self.exec(stmts).await?;
        Ok(funding)
    }

    /// Fund the envelopes of a schedule on `day`, without a deposit. One that comes within days
    /// doesn't fund them again.
    pub async fn fund_now(&self, user_id: &str, schedule_id: &str, day: &str) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let r = self
            .q1(Stmt::new(
                "SELECT frequency FROM funding_schedules WHERE id = ? AND user_id = ? AND deleted = 0",
                params![schedule_id, user_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        self.fund_on(user_id, schedule_id, frequency(&r.str(0)?), day, None)
            .await?;
        Ok(())
    }

    /// Take a funding back out of its envelopes.
    pub async fn undo_funding(&self, user_id: &str, funding_id: &str) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let changed = self
            .exec(vec![
                Stmt::new(
                    "UPDATE fundings SET undone = 1 WHERE id = ? AND user_id = ? AND undone = 0",
                    params![funding_id, user_id],
                ),
                Stmt::new(
                    "DELETE FROM envelope_entries WHERE funding_id = ? AND user_id = ?",
                    params![funding_id, user_id],
                ),
            ])
            .await?;
        if changed[0] == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Who paid the user, those who paid most in the last year first.
    pub async fn payers(&self, user_id: &str) -> Res<Vec<Payer>> {
        let mut payers = Vec::<Payer>::new();
        for r in self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT id, name, date, cents FROM ( \
                       SELECT m.id, m.name, t.date, t.amount_cents AS cents, \
                         SUM(CASE WHEN t.date >= date('now', '-1 year') THEN t.amount_cents ELSE 0 END) OVER (PARTITION BY m.id) AS lately, \
                         ROW_NUMBER() OVER (PARTITION BY m.id ORDER BY t.date DESC, t.id DESC) AS n \
                       {DEPOSITS} AND NOT {TRANSFER}) \
                     WHERE n <= ?2 ORDER BY lately DESC, name, id, n"
                ),
                params![user_id, LATEST],
            ))
            .await?
        {
            let Some(merchant) = label(&r, 0)? else {
                continue;
            };
            if payers.last().is_none_or(|p| p.merchant != merchant) {
                payers.push(Payer {
                    merchant,
                    deposits: vec![],
                });
            }
            let payer = payers.last_mut().expect("just pushed");
            payer.deposits.push(Deposit {
                date: r.str(2)?,
                cents: r.i64(3)?,
            });
        }
        Ok(payers)
    }
}

#[cfg(test)]
mod tests {
    use super::super::ledger::tests::{all, beacon, delivery, name, report, setup};
    use super::super::ledger::{BEACON, Delivery, Filter, NewReport, PLAID};
    use super::*;
    use finances_api::ledger::Edits;

    async fn import(db: &Database, user: &str, rows: Vec<NewReport>) {
        db.take_in(user, delivery(BEACON, rows)).await.unwrap();
    }

    /// A transaction in the category Coffee, unless it's another.
    fn row(id: &str, date: &str, cents: i64, merchant: &str, bucket: &str) -> NewReport {
        beacon(
            report(id, date, cents, merchant),
            merchant,
            "Coffee",
            bucket,
        )
    }

    fn settings(name: &str, day: &str) -> EnvelopeSettings {
        EnvelopeSettings {
            name: name.into(),
            group: None,
            archived: false,
            categories: vec![],
            funding: None,
            balance_cents: None,
            day: day.into(),
        }
    }

    async fn envelope(db: &Database, user: &str, name: &str) -> Envelope {
        let all = db.envelopes(user, "2026-06-01").await.unwrap().envelopes;
        all.into_iter().find(|e| e.name == name).unwrap()
    }

    async fn balance(db: &Database, user: &str, name: &str) -> Option<i64> {
        envelope(db, user, name).await.balance_cents
    }

    /// A schedule that Acme's deposits of $500 or more trigger from March 1 on, and its id.
    async fn income(db: &Database, user: &str) -> String {
        let acme = db.payers(user).await.unwrap().remove(0).merchant;
        assert_eq!(acme.name, "Acme");
        let schedule = ScheduleSettings {
            name: "Salary".into(),
            frequency: Frequency::TwiceAMonth,
            payer_id: Some(acme.id),
            min_cents: 50_000,
            day: "2026-03-01".into(),
        };
        db.set_schedule(user, None, &schedule).await.unwrap();
        db.schedules(user).await.unwrap().remove(0).id
    }

    #[tokio::test]
    async fn a_deposit_funds_whenever_it_comes_and_not_again_within_days() {
        let (db, user) = setup().await;
        let mut rows = vec![row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND)];
        import(&db, &user, rows.clone()).await;
        let schedule_id = income(&db, &user).await;
        for (name, balance_cents, rule) in [
            (
                "Fun",
                1_000,
                Rule::Fixed {
                    cents: 5_000,
                    stop_cents: Some(12_000),
                },
            ),
            (
                "Insurance",
                0,
                Rule::ReadyBy {
                    cents: 30_000,
                    due: "2026-04-10".into(),
                    repeat_months: Some(6),
                },
            ),
        ] {
            let id = db
                .create_envelope(&user, name, "2026-03-01")
                .await
                .unwrap()
                .id;
            let new = EnvelopeSettings {
                balance_cents: Some(balance_cents),
                funding: Some(EnvelopeFunding {
                    schedule_id: schedule_id.clone(),
                    rule,
                }),
                ..settings(name, "2026-03-01")
            };
            db.set_envelope(&user, &id, &new).await.unwrap();
        }
        assert_eq!(balance(&db, &user, "Fun").await, Some(1_000), "too old");

        // Early, with a bonus two days later, and something small in between.
        rows.push(row("1", "2026-03-03", 200_000, "Acme", FREE_TO_SPEND));
        rows.push(row("bonus", "2026-03-05", 90_000, "Acme", FREE_TO_SPEND));
        rows.push(row("small", "2026-03-12", 4_000, "Acme", FREE_TO_SPEND));
        rows.push(row("gift", "2026-03-12", 90_000, "Aunt", FREE_TO_SPEND));
        import(&db, &user, rows.clone()).await;
        assert_eq!(balance(&db, &user, "Fun").await, Some(6_000));
        // March 3 and 18, and April 2: a third each.
        assert_eq!(balance(&db, &user, "Insurance").await, Some(10_000));

        // Late.
        rows.push(row("2", "2026-03-24", 200_000, "Acme", FREE_TO_SPEND));
        import(&db, &user, rows.clone()).await;
        import(&db, &user, rows.clone()).await;
        assert_eq!(balance(&db, &user, "Fun").await, Some(11_000));
        // Only one more can be counted on, on April 8: no, that may be late. So all of it.
        assert_eq!(balance(&db, &user, "Insurance").await, Some(30_000));
        let schedule = db.schedules(&user).await.unwrap().remove(0);
        let dates: Vec<_> = schedule.fundings.iter().map(|f| f.date.as_str()).collect();
        assert_eq!(dates, ["2026-03-24", "2026-03-03"]);
        assert_eq!(schedule.fundings[0].cents, 25_000);
        assert_eq!(schedule.next.as_deref(), Some("2026-04-08"));

        // Taken back, it stays so. By hand, it stops at the balance.
        let last = &schedule.fundings[0].id;
        db.undo_funding(&user, last).await.unwrap();
        import(&db, &user, rows).await;
        assert_eq!(balance(&db, &user, "Fun").await, Some(6_000));
        for _ in 0..2 {
            db.fund_now(&user, &schedule_id, "2026-03-25")
                .await
                .unwrap();
        }
        assert_eq!(balance(&db, &user, "Fun").await, Some(12_000));

        db.delete_schedule(&user, &schedule_id).await.unwrap();
        let fun = envelope(&db, &user, "Fun").await;
        assert_eq!((fun.balance_cents, fun.funding), (Some(12_000), None));
    }

    /// Plaid says when a deposit posted, and Beacon's earlier day comes with the next import.
    #[tokio::test]
    async fn a_deposit_whose_day_or_amount_changes_funds_once() {
        let plaid = |id: &str, date: &str, cents| NewReport {
            merchant: row(id, date, cents, "Acme", FREE_TO_SPEND).merchant,
            ..report(id, date, cents, "Acme")
        };
        // What the envelope has before the days move by four, and after.
        for (case, before) in [("by hand", 5_000), ("two", 5_000), ("undone", 0)] {
            let (db, user) = setup().await;
            let old = row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND);
            import(&db, &user, vec![old.clone()]).await;
            let old_too = plaid("old too", "2026-02-20", 200_000);
            db.take_in(&user, delivery(PLAID, vec![old_too]))
                .await
                .unwrap();
            let schedule_id = income(&db, &user).await;
            let day = "2026-03-01";
            let fun = db.create_envelope(&user, "Fun", day).await.unwrap().id;
            let rule = Rule::Fixed {
                cents: 5_000,
                stop_cents: None,
            };
            let set = EnvelopeSettings {
                funding: Some(EnvelopeFunding {
                    schedule_id: schedule_id.clone(),
                    rule,
                }),
                ..settings("Fun", day)
            };
            db.set_envelope(&user, &fun, &set).await.unwrap();

            if case == "by hand" {
                db.fund_now(&user, &schedule_id, "2026-03-11")
                    .await
                    .unwrap();
            }
            // The second is too small until it posts.
            let pending = NewReport {
                pending: true,
                ..plaid("p", "2026-03-09", 45_000)
            };
            let first = vec![plaid("1", "2026-03-09", 200_000), pending];
            db.take_in(&user, delivery(PLAID, first)).await.unwrap();
            let posted = Delivery {
                removed: vec!["p".into()],
                ..delivery(PLAID, vec![plaid("2", "2026-03-10", 60_000)])
            };
            db.take_in(&user, posted).await.unwrap();
            assert_eq!(all(&db, &user).await.len(), 3);
            if case == "undone" {
                let last = db.schedules(&user).await.unwrap()[0].fundings[0].id.clone();
                db.undo_funding(&user, &last).await.unwrap();
            }
            assert_eq!(balance(&db, &user, "Fun").await, Some(before), "{case}");

            let earlier = vec![
                old,
                row("1", "2026-03-05", 200_000, "Acme", FREE_TO_SPEND),
                row("2", "2026-03-05", 60_000, "Acme", FREE_TO_SPEND),
            ];
            import(&db, &user, earlier).await;
            let list = all(&db, &user).await;
            assert_eq!((list.len(), list[0].date.as_str()), (3, "2026-03-05"));
            assert_eq!(balance(&db, &user, "Fun").await, Some(before), "{case}");
        }
    }

    /// The bank's text changes, so nothing links the two.
    #[tokio::test]
    async fn a_pending_deposit_that_settles_as_another_funds_once() {
        let paid = |id: &str, day: &str, raw: &str| NewReport {
            merchant: row(id, day, 1, "Acme", FREE_TO_SPEND).merchant,
            ..report(id, &format!("2026-03-{day}"), 200_000, raw)
        };
        for (settled, dates) in [
            ("10", vec!["2026-03-16", "2026-03-02"]),
            ("11", vec!["2026-03-16", "2026-03-11", "2026-03-02"]),
        ] {
            let (db, user) = setup().await;
            let old = row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND);
            import(&db, &user, vec![old]).await;
            income(&db, &user).await;
            let same = paid("same", "02", "ACME SAME DAY");
            let pending = NewReport {
                pending: true,
                ..paid("a", "02", "ACME PENDING")
            };
            db.take_in(&user, delivery(PLAID, vec![pending]))
                .await
                .unwrap();
            db.take_in(&user, delivery(PLAID, vec![same]))
                .await
                .unwrap();
            // It's gone for a while, and what was there already doesn't take its place.
            let gone = Delivery {
                removed: vec!["a".into()],
                ..delivery(PLAID, vec![])
            };
            db.take_in(&user, gone).await.unwrap();
            for next in [
                paid("b", settled, "ACME PAYROLL"),
                paid("c", "16", "ACME PAYROLL"),
            ] {
                db.take_in(&user, delivery(PLAID, vec![next]))
                    .await
                    .unwrap();
            }
            let fundings = db.schedules(&user).await.unwrap().remove(0).fundings;
            let on: Vec<_> = fundings.iter().map(|f| f.date.as_str()).collect();
            assert_eq!(on, dates, "settled on March {settled}");
        }
    }

    #[tokio::test]
    async fn a_payer_that_beacon_renames_still_funds() {
        let (db, user) = setup().await;
        let old = row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND);
        import(&db, &user, vec![old]).await;
        income(&db, &user).await;
        let rename = |r: NewReport| beacon(r, "Acme Corp", "Coffee", FREE_TO_SPEND);
        let old = report("old", "2026-02-20", 200_000, "Acme");
        let new = report("new", "2026-03-04", 200_000, "Acme");
        import(&db, &user, vec![rename(old), rename(new)]).await;
        let schedule = db.schedules(&user).await.unwrap().remove(0);
        assert_eq!(name(&schedule.payer), Some("Acme Corp"));
        assert_eq!(schedule.fundings.len(), 1);
    }

    #[tokio::test]
    async fn a_category_fills_in_the_envelope_and_transactions_empty_it() {
        let (db, user) = setup().await;
        let before = row("0", "2026-03-01", -700, "Cafe", "Food");
        import(&db, &user, vec![before.clone()]).await;
        let coffee = db
            .labels(&user, LabelKind::Categories, false)
            .await
            .unwrap()
            .remove(0)
            .id;
        assert_eq!(balance(&db, &user, "Food").await, None, "not known yet");
        let day = "2026-03-01";
        let food = envelope(&db, &user, "Food").await.id;
        let set = EnvelopeSettings {
            balance_cents: Some(5_000),
            ..settings("Food", day)
        };
        db.set_envelope(&user, &food, &set).await.unwrap();
        let cafes = db.create_envelope(&user, "Cafes", day).await.unwrap().id;
        let set = EnvelopeSettings {
            categories: vec![coffee.clone()],
            ..settings("Cafes", day)
        };
        db.set_envelope(&user, &cafes, &set).await.unwrap();

        let transfer = report("4", "2026-03-05", -9_000, "ONLINE PAYMENT CARD");
        import(
            &db,
            &user,
            vec![
                before,
                row("1", "2026-03-02", -450, "Cafe", FREE_TO_SPEND),
                row("2", "2026-03-03", -550, "Cafe", "Food"),
                row("3", "2026-03-04", 100, "Cafe", FREE_TO_SPEND),
                beacon(transfer, "Card", "Coffee", "Food"),
            ],
        )
        .await;
        let bill = all(&db, &user).await.remove(0);
        let mine = Edits {
            transfer: Some(true),
            ..Default::default()
        };
        db.edit_transaction(&user, &bill.id, &mine).await.unwrap();
        assert_eq!(balance(&db, &user, "Cafes").await, Some(-900), "overspent");
        assert_eq!(
            balance(&db, &user, "Food").await,
            Some(-4_000),
            "a transfer stays in Beacon's"
        );
        let shown = Filter {
            envelope: Some(cafes.clone()),
            ..Default::default()
        };
        let shown = db.transactions(&user, false, &shown).await.unwrap();
        assert_eq!(shown.count, 4, "the first is on the category's first day");

        // The user's own choice wins.
        let t = shown
            .transactions
            .into_iter()
            .find(|t| t.date == "2026-03-03");
        let mine = Edits {
            envelope_id: Some(food.clone()),
            ..Default::default()
        };
        let t = db
            .edit_transaction(&user, &t.unwrap().id, &mine)
            .await
            .unwrap();
        assert_eq!(name(&t.envelope), Some("Food"));
        assert_eq!(balance(&db, &user, "Cafes").await, Some(-350));

        let money = |cents| Move {
            from: food.clone(),
            to: cafes.clone(),
            cents,
            day: "2026-03-06".into(),
        };
        db.move_money(&user, &money(1_000)).await.unwrap();
        assert!(db.move_money(&user, &money(-1_000)).await.is_err());
        assert_eq!(balance(&db, &user, "Cafes").await, Some(650));
        assert_eq!(balance(&db, &user, "Food").await, Some(-5_550));

        // The category moves on, and the past stays.
        let set = EnvelopeSettings {
            categories: vec![coffee],
            balance_cents: Some(0),
            ..settings("Groceries", "2026-03-07")
        };
        db.set_envelope(&user, &food, &set).await.unwrap();
        assert!(envelope(&db, &user, "Cafes").await.categories.is_empty());
        assert_eq!(balance(&db, &user, "Cafes").await, Some(650));
        import(
            &db,
            &user,
            vec![row("5", "2026-03-08", -300, "Cafe", FREE_TO_SPEND)],
        )
        .await;
        assert_eq!(balance(&db, &user, "Groceries").await, Some(-300));
        assert_eq!(balance(&db, &user, "Cafes").await, Some(650));
        let kinds: Vec<_> = db
            .envelope_entries(&user, &food)
            .await
            .unwrap()
            .iter()
            .map(|e| (e.kind, e.cents))
            .collect();
        let expected = [
            (EntryKind::Correction, 5_550),
            (EntryKind::Move, -1_000),
            (EntryKind::Start, 5_000),
        ];
        assert_eq!(kinds, expected);
    }

    #[tokio::test]
    async fn envelopes_are_listed_by_group() {
        let (db, user) = setup().await;
        let day = "2026-03-01";
        // One group in two spellings, one that isn't a group, and one that leaves its group.
        for (name, groups) in [
            ("Water", vec!["Utilities"]),
            ("Books", vec![" "]),
            ("Electric", vec![" utilities "]),
            ("Vacation", vec!["Fun"]),
            ("Apples", vec!["Fun", ""]),
        ] {
            let id = db.create_envelope(&user, name, day).await.unwrap().id;
            for group in groups {
                let set = EnvelopeSettings {
                    group: Some(group.into()),
                    ..settings(name, day)
                };
                db.set_envelope(&user, &id, &set).await.unwrap();
            }
        }
        let all = db.envelopes(&user, day).await.unwrap().envelopes;
        let all: Vec<_> = all
            .iter()
            .map(|e| (e.group.as_deref(), e.name.as_str()))
            .collect();
        let expected = [
            (Some("Fun"), "Vacation"),
            (Some("Utilities"), "Electric"),
            (Some("Utilities"), "Water"),
            (None, "Apples"),
            (None, "Books"),
        ];
        assert_eq!(all, expected);
    }

    #[tokio::test]
    async fn a_user_reaches_only_their_own_envelopes() {
        let (db, user) = setup().await;
        import(
            &db,
            &user,
            vec![row("1", "2026-02-20", 200_000, "Acme", "Food")],
        )
        .await;
        let schedule = income(&db, &user).await;
        db.fund_now(&user, &schedule, "2026-03-01").await.unwrap();
        let funding = db.schedules(&user).await.unwrap()[0].fundings[0].id.clone();
        let day = "2026-03-01";
        let food = envelope(&db, &user, "Food").await.id;
        let coffee = all(&db, &user).await[0].category.clone().unwrap().id;
        let payer = all(&db, &user).await[0].merchant.clone().unwrap().id;
        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();

        let theirs = db.envelopes(&other, day).await.unwrap();
        assert!(theirs.envelopes.is_empty() && theirs.schedules.is_empty());
        assert!(db.payers(&other).await.unwrap().is_empty());
        let set = settings("x", day);
        assert!(db.set_envelope(&other, &food, &set).await.is_err());
        assert!(db.fund_now(&other, &schedule, day).await.is_err());
        assert!(db.undo_funding(&other, &funding).await.is_err());
        assert!(db.delete_schedule(&other, &schedule).await.is_err());
        let new = ScheduleSettings {
            name: "x".into(),
            frequency: Frequency::Weekly,
            payer_id: Some(payer),
            min_cents: 0,
            day: day.into(),
        };
        assert!(db.set_schedule(&other, None, &new).await.is_err());
        let mine = db.create_envelope(&other, "Mine", day).await.unwrap().id;
        let money = Move {
            from: food,
            to: mine.clone(),
            cents: 1,
            day: day.into(),
        };
        assert!(db.move_money(&other, &money).await.is_err());
        let set = EnvelopeSettings {
            funding: Some(EnvelopeFunding {
                schedule_id: schedule,
                rule: Rule::Fixed {
                    cents: 1,
                    stop_cents: None,
                },
            }),
            ..settings("Mine", day)
        };
        assert!(db.set_envelope(&other, &mine, &set).await.is_err());
        let set = EnvelopeSettings {
            categories: vec![coffee],
            ..settings("Mine", day)
        };
        db.set_envelope(&other, &mine, &set).await.unwrap();
        let mine = envelope(&db, &other, "Mine").await;
        assert!(mine.categories.is_empty(), "it isn't theirs to assign");
    }
}
