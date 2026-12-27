//! Envelopes: what's in them, and the income that funds them (docs/envelopes.md).

use super::ledger::{BEACON, CARD_ENVELOPE, ENVELOPE, TRANSFER, id, label, need_day};
use super::spending::KIND;
use super::{Database, Res, StoreError};
use crate::buckets::{Bucket, is_color};
use crate::funding;
use crate::matching::PENDING_DAYS;
use finances_api::envelopes::{
    BucketPlan, CardEnvelope, Deposit, Entry, EntryKind, Envelope, EnvelopeFunding, EnvelopeNames,
    EnvelopeSettings, Envelopes, Frequency, Funding, Group, Move, Nothing, Payer, PlannedBucket,
    Repeat, Rule, Schedule, ScheduleSettings, Target, group_order, plain,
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
    target: Option<Target>,
    funding: Option<EnvelopeFunding>,
    /// Days and cents.
    entries: Vec<(String, i64)>,
    /// With what was charged to its card, as money that came in.
    transactions: Vec<(String, i64)>,
    /// The same from before it had a balance, as far back as `Rule::Total` counts. The balance it started
    /// with is what they left.
    earlier: Vec<(String, i64)>,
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

    /// What counts toward the target of an envelope with this `rule`: the balance, or with `Rule::Total`
    /// what was put in.
    fn saved(&self, rule: Option<&Rule>, until: Option<&str>) -> i64 {
        let balance = self.balance(until);
        let Some(Rule::Total { from }) = rule else {
            return balance;
        };
        let all = self.earlier.iter().chain(&self.transactions);
        let since = all.filter(|(date, _)| date >= from);
        let since = since.filter(|(date, _)| until.is_none_or(|until| date.as_str() <= until));
        balance - since.map(|(_, cents)| cents).sum::<i64>()
    }

    /// What a funding by its `rule` on `on` adds.
    fn share(&self, rule: &Rule, frequency: Frequency, on: Date) -> Result<i64, Nothing> {
        let date = on.to_string();
        if self.archived {
            return Err(Nothing::Archived);
        }
        if self.since.as_ref().is_none_or(|since| *since > date) {
            return Err(Nothing::NoBalance);
        }
        let (target, saved) = (self.target.as_ref(), self.saved(Some(rule), Some(&date)));
        funding::amount(rule, target, frequency, on, saved, |after, until| {
            self.spent(after, until)
        })
    }

    /// What was spent from it after one day and until another.
    fn spent(&self, after: Date, until: Date) -> i64 {
        let (after, until) = (after.to_string(), until.to_string());
        self.transactions
            .iter()
            .filter(|(date, cents)| *cents < 0 && *date > after && *date <= until)
            .map(|(_, cents)| -cents)
            .sum()
    }
}

impl Held {
    /// One that is about to be made.
    fn new(name: &str) -> Self {
        Self {
            id: id(),
            name: name.into(),
            group: None,
            archived: false,
            since: None,
            target: None,
            funding: None,
            entries: vec![],
            transactions: vec![],
            earlier: vec![],
        }
    }
}

/// Labels of one kind, and what Beacon calls them.
struct Beacons {
    labels: Vec<LabelRef>,
    /// Beacon's name and a label's id.
    keys: Vec<(String, String)>,
}

impl Beacons {
    /// The one label with this name in Beacon or in KyFy, that isn't `taken`. A `similar` one differs
    /// in emoji and punctuation, and only counts without another that has the name itself.
    fn find(&self, name: &str, similar: bool, taken: &HashSet<String>) -> Option<&LabelRef> {
        let name = name.trim();
        let one = |same: &dyn Fn(&str) -> bool| {
            let by_key = self.keys.iter().filter(|(key, _)| same(key));
            let ids: HashSet<&str> = by_key.map(|(_, id)| id.as_str()).collect();
            let mut found = self.labels.iter().filter(|l| {
                (same(&l.name) || ids.contains(l.id.as_str())) && !taken.contains(&l.id)
            });
            found.next().filter(|_| found.next().is_none())
        };
        let exact = one(&|other| other.trim().to_lowercase() == name.to_lowercase());
        let wanted = plain(name);
        exact.or_else(|| {
            (similar && !wanted.is_empty())
                .then(|| one(&|other| plain(other) == wanted))
                .flatten()
        })
    }
}

/// Where categories and merchants go before a change.
struct Now {
    categories: HashMap<String, String>,
    merchants: HashMap<String, String>,
}

impl Now {
    /// Give the envelope `e` these settings, except for its name. The balance is as it is now, and
    /// categories and merchants go here from `settings.day` on. With `next`, the day after that one, the
    /// balance is as of the end of `settings.day`, and they go here from `next` on.
    fn change(
        &self,
        user_id: &str,
        e: &Held,
        settings: &EnvelopeSettings,
        next: Option<&str>,
    ) -> Vec<Stmt> {
        let day = settings.day.as_str();
        let from = next.unwrap_or(day);
        let group = group_name(settings.group.as_deref());
        let target = settings.target.as_ref();
        let (weeks, months) = match target.and_then(|t| t.repeat) {
            Some(Repeat::Weeks(n)) => (Some(n), None),
            Some(Repeat::Months(n)) => (None, Some(n)),
            None => (None, None),
        };
        let funding = settings.funding.as_ref();
        let (rule, amount, stop, from_day) = match funding.map(|f| &f.rule) {
            None => (None, None, None, None),
            Some(Rule::Fixed { cents, stop_cents }) => {
                (Some("fixed"), Some(*cents), *stop_cents, None)
            }
            Some(Rule::ReadyBy) => (Some("ready_by"), None, None, None),
            Some(Rule::CatchUp { stop_cents }) => (Some("catch_up"), None, *stop_cents, None),
            Some(Rule::Total { from }) => (Some("total"), None, None, Some(from)),
        };
        let mut stmts: Vec<_> = group.map(|g| make_group(user_id, g)).into_iter().collect();
        stmts.push(Stmt::new(
            format!(
                "UPDATE envelopes SET group_name = {GROUP}, archived = ?, target_cents = ?, due = ?, \
                   repeat_weeks = ?, repeat_months = ?, schedule_id = ?, rule = ?, amount_cents = ?, stop_cents = ?, \
                   total_from = ? \
                 WHERE id = ? AND user_id = ?"
            ),
            params![
                user_id,
                group,
                settings.archived,
                target.map(|t| t.cents),
                target.and_then(|t| t.due.as_ref()),
                weeks,
                months,
                funding.map(|f| &f.schedule_id),
                rule,
                amount,
                stop,
                from_day,
                &e.id,
                user_id
            ],
        ));
        if let Some(balance) = settings.balance_cents {
            let mut add = |kind, cents| {
                stmts.push(entry(user_id, &e.id, day, kind, cents, None, None));
            };
            if e.since.is_none() {
                add("start", balance);
                stmts.push(Stmt::new(
                    "UPDATE envelopes SET since = ? WHERE id = ? AND user_id = ?",
                    params![day, &e.id, user_id],
                ));
            } else {
                let change = balance - e.balance(next.map(|_| day));
                if change != 0 {
                    add("correction", change);
                }
            }
        }

        for (table, label, wanted, now) in [
            (
                "categories",
                "category",
                &settings.categories,
                &self.categories,
            ),
            (
                "merchants",
                "merchant",
                &settings.merchants,
                &self.merchants,
            ),
        ] {
            let mut assign = |id: &str, envelope: Option<&str>| {
                stmts.push(Stmt::new(
                    format!("DELETE FROM {label}_envelopes WHERE {label}_id = ? AND user_id = ? AND since >= ?"),
                    params![id, user_id, from],
                ));
                stmts.push(Stmt::new(
                    format!(
                        "INSERT INTO {label}_envelopes (user_id, {label}_id, since, envelope_id) \
                         SELECT user_id, id, ?, ? FROM {table} WHERE id = ? AND user_id = ?"
                    ),
                    params![from, envelope, id, user_id],
                ));
            };
            for id in wanted {
                if now.get(id) != Some(&e.id) {
                    assign(id, Some(&e.id));
                }
            }
            for (id, envelope) in now {
                if *envelope == e.id && !wanted.contains(id) {
                    assign(id, None);
                }
            }
        }
        stmts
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

impl Funded {
    /// Whether a deposit on `day` is too close to this one to fund.
    fn covers(&self, day: i64, frequency: Frequency) -> bool {
        // One the user took back stays so, with all that came that day. A few days later, it may be the
        // right one, and the one taken back wasn't.
        let apart = if self.undone {
            1
        } else {
            frequency.min_days_apart()
        };
        (day - self.day).abs() < apart
    }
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

/// The columns of an envelope that [`target`] and [`rule`] read.
const RULE: &str = "target_cents, due, repeat_weeks, repeat_months, schedule_id, rule, amount_cents, stop_cents, total_from";

/// An envelope's target, from its [`RULE`] columns from `i` on.
fn target(r: &Row, i: usize) -> Res<Option<Target>> {
    let Some(cents) = r.opt_i64(i)? else {
        return Ok(None);
    };
    let every = |i| Ok::<_, StoreError>(r.opt_i64(i)?.and_then(|n| u32::try_from(n).ok()));
    let weeks = every(i + 2)?.map(Repeat::Weeks);
    Ok(Some(Target {
        cents,
        due: r.opt_str(i + 1)?,
        repeat: weeks.or(every(i + 3)?.map(Repeat::Months)),
    }))
}

/// An envelope's funding, from its [`RULE`] columns from `i` on.
fn rule(r: &Row, i: usize) -> Res<Option<EnvelopeFunding>> {
    let (Some(schedule_id), Some(rule)) = (r.opt_str(i + 4)?, r.opt_str(i + 5)?) else {
        return Ok(None);
    };
    let stop_cents = r.opt_i64(i + 7)?;
    let rule = match rule.as_str() {
        "ready_by" => Rule::ReadyBy,
        "catch_up" => Rule::CatchUp { stop_cents },
        "total" => Rule::Total {
            from: r.str(i + 8)?,
        },
        _ => Rule::Fixed {
            cents: r.i64(i + 6)?,
            stop_cents,
        },
    };
    Ok(Some(EnvelopeFunding { schedule_id, rule }))
}

/// Whether a target and a rule make sense, and the rule fits the target.
fn check(target: Option<&Target>, rule: Option<&Rule>) -> Res<()> {
    let (cents, stop) = match rule {
        Some(Rule::Fixed { cents, stop_cents }) => (Some(*cents), *stop_cents),
        Some(Rule::CatchUp { stop_cents }) => (None, *stop_cents),
        Some(Rule::ReadyBy | Rule::Total { .. }) | None => (None, None),
    };
    let amounts = [cents, stop, target.map(|t| t.cents)];
    if amounts.into_iter().flatten().any(|cents| cents <= 0) {
        return invalid("an amount has to be more than zero");
    }
    let due = target.and_then(|t| t.due.as_deref());
    due.map(need_day).transpose()?;
    let repeat = target.and_then(|t| t.repeat);
    if let Some(Repeat::Weeks(n) | Repeat::Months(n)) = repeat
        && !(1..=120).contains(&n)
    {
        return invalid("it can repeat every 1 to 120 weeks or months");
    }
    if let Some(Rule::Total { from }) = rule {
        need_day(from)?;
    }
    match rule {
        Some(Rule::ReadyBy | Rule::CatchUp { .. } | Rule::Total { .. }) if due.is_none() => {
            invalid("this funding needs a target and the day it's due")
        }
        Some(Rule::CatchUp { .. }) if repeat.is_none() => {
            invalid("flexible catch-up needs a target that comes again")
        }
        Some(Rule::Total { .. }) if repeat.is_some() => invalid("a total target can't come again"),
        _ => Ok(()),
    }
}

/// A group's name as it's written in the others in it: `?` is the user, and then the name.
const GROUP: &str = "(SELECT name FROM envelope_groups WHERE user_id = ? AND name = ?)";

/// What the user typed as the group. `None`: no group.
fn group_name(typed: Option<&str>) -> Option<&str> {
    typed.map(str::trim).filter(|name| !name.is_empty())
}

/// Make the group, unless there is one with this name.
fn make_group(user_id: &str, name: &str) -> Stmt {
    Stmt::new(
        "INSERT INTO envelope_groups (id, user_id, name) VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
        params![id(), user_id, name],
    )
}

/// Put new names in `all`, by the same keys. No two can have the same one.
fn rename<'a>(
    all: &mut HashMap<String, String>,
    new: impl Iterator<Item = (String, &'a str)>,
) -> Res<()> {
    let invalid = |why: String| Err(StoreError::Invalid(why));
    for (key, name) in new {
        let name = name.trim();
        if name.is_empty() {
            return invalid("every envelope and group needs a name".into());
        }
        *all.get_mut(&key).ok_or(StoreError::NotFound)? = name.into();
    }
    let mut seen = HashSet::new();
    match all.values().find(|n| !seen.insert(n.to_ascii_lowercase())) {
        Some(name) => invalid(format!("there can't be two called {name}")),
        None => Ok(()),
    }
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
                         WHERE t.user_id = ?1 AND t.live = 1 AND (t.date > e.since OR t.date >= e.total_from) \
                         UNION ALL \
                         SELECT e.id, t.date, -t.amount_cents FROM transactions t \
                         JOIN accounts a ON a.id = t.account_id AND a.sandbox = 0 \
                         JOIN envelopes e ON e.id = {CARD_ENVELOPE} \
                         WHERE t.user_id = ?1 AND t.live = 1 AND (t.date > e.since OR t.date >= e.total_from) \
                           AND NOT ({TRANSFER} AND t.amount_cents > 0)"
                    ),
                    params![user_id],
                ))
                .await?,
        )?;
        let mut held = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT e.id, e.name, archived, since, g.name, {RULE} FROM envelopes e \
                     LEFT JOIN envelope_groups g ON g.user_id = e.user_id AND g.name = e.group_name \
                     WHERE e.user_id = ?1 AND e.id NOT IN (SELECT target_id FROM aliases \
                       WHERE user_id = ?1 AND source = 'beacon' AND kind = 'envelope' AND external_key = ?2) \
                     ORDER BY e.name"
                ),
                params![user_id, FREE_TO_SPEND],
            ))
            .await?
            .iter()
            .map(|r| {
                let id = r.str(0)?;
                let since = r.opt_str(3)?;
                let all = transactions.remove(&id).unwrap_or_default();
                let (transactions, earlier) = all
                    .into_iter()
                    .partition(|(date, _)| since.as_ref().is_some_and(|since| date > since));
                Ok(Held {
                    name: r.str(1)?,
                    archived: r.bool(2)?,
                    since,
                    group: r.opt_str(4)?,
                    target: target(r, 5)?,
                    funding: rule(r, 5)?,
                    entries: entries.remove(&id).unwrap_or_default(),
                    transactions,
                    earlier,
                    id,
                })
            })
            .collect::<Res<Vec<_>>>()?;
        held.sort_by_cached_key(|e| (e.group.is_none(), e.group.as_deref().map(group_order)));
        Ok(held)
    }

    /// The envelope that each `label`, category or merchant, has now, by the label's id.
    async fn assigned(&self, user_id: &str, label: &str) -> Res<HashMap<String, String>> {
        self.db
            .query(Stmt::new(
                format!(
                    "SELECT a.{label}_id, a.envelope_id FROM {label}_envelopes a \
                     WHERE a.user_id = ? AND a.envelope_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM {label}_envelopes n \
                       WHERE n.{label}_id = a.{label}_id AND n.since > a.since)"
                ),
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok((r.str(0)?, r.str(1)?)))
            .collect()
    }

    /// The categories or merchants of each envelope, by its id.
    async fn assigned_labels(
        &self,
        user_id: &str,
        kind: LabelKind,
    ) -> Res<HashMap<String, Vec<LabelRef>>> {
        let (table, label) = match kind {
            LabelKind::Merchants => ("merchants", "merchant"),
            _ => ("categories", "category"),
        };
        let mut assigned = self.assigned(user_id, label).await?;
        let mut all = HashMap::<String, Vec<LabelRef>>::new();
        for r in self
            .db
            .query(Stmt::new(
                format!("SELECT id, name FROM {table} WHERE user_id = ? ORDER BY name"),
                params![user_id],
            ))
            .await?
        {
            let label = LabelRef {
                id: r.str(0)?,
                name: r.str(1)?,
            };
            if let Some(envelope) = assigned.remove(&label.id) {
                all.entry(envelope).or_default().push(label);
            }
        }
        Ok(all)
    }

    /// With `on`, the next fundings are those of deposits that come then.
    pub async fn envelopes(&self, user_id: &str, day: &str, on: Option<&str>) -> Res<Envelopes> {
        let today = need_date(day)?;
        let on = on.map(need_date).transpose()?;
        let schedules = self.schedules(user_id, today, on).await?;
        // A schedule's frequency, the day of its next funding, and whether a deposit then funds.
        let mut next = HashMap::new();
        for s in &schedules {
            let day = need_day(&s.on)?;
            let funded = self.funded(user_id, &s.id).await?;
            let funds = s.payer.is_none() || !funded.iter().any(|f| f.covers(day, s.frequency));
            next.insert(s.id.as_str(), (s.frequency, need_date(&s.on)?, funds));
        }
        let mut categories = self.assigned_labels(user_id, LabelKind::Categories).await?;
        let mut merchants = self.assigned_labels(user_id, LabelKind::Merchants).await?;
        let envelopes = self
            .held(user_id)
            .await?
            .into_iter()
            .map(|e| {
                let funding = e.funding.as_ref();
                let balance = e.balance(None);
                let saved = e.saved(funding.map(|f| &f.rule), None);
                let its = funding.and_then(|f| Some((f, next.get(f.schedule_id.as_str())?)));
                let next = its.map(|(f, (frequency, on, funds))| {
                    let share = e.share(&f.rule, *frequency, *on);
                    share.and_then(|cents| funds.then_some(cents).ok_or(Nothing::TooSoon))
                });
                let saves_for = its.and_then(|(_, (_, on, _))| {
                    let target = e.target.as_ref()?;
                    funding::saves_for(target, *on, |after, until| e.spent(after, until))
                });
                Envelope {
                    balance_cents: e.since.as_ref().map(|_| balance),
                    saved_cents: e.since.map(|_| saved),
                    categories: categories.remove(&e.id).unwrap_or_default(),
                    merchants: merchants.remove(&e.id).unwrap_or_default(),
                    id: e.id,
                    name: e.name,
                    group: e.group,
                    archived: e.archived,
                    next_due: e.target.as_ref().and_then(|t| {
                        let due = funding::parse(t.due.as_deref()?)?;
                        Some(funding::due_from(due, t.repeat, today)?.to_string())
                    }),
                    target: e.target,
                    funding: e.funding,
                    next_cents: next.and_then(Result::ok).unwrap_or(0),
                    nothing: next.and_then(Result::err),
                    saves_for: saves_for.map(|day| day.to_string()),
                }
            })
            .collect();
        Ok(Envelopes {
            envelopes,
            groups: self.groups(user_id).await?,
            schedules,
        })
    }

    async fn groups(&self, user_id: &str) -> Res<Vec<Group>> {
        let find = "SELECT id, name, color FROM envelope_groups WHERE user_id = ?";
        let rows = self.db.query(Stmt::new(find, params![user_id])).await?;
        let group = |r: &Row| {
            Ok(Group {
                id: r.str(0)?,
                name: r.str(1)?,
                color: r.opt_str(2)?,
            })
        };
        let mut groups = rows.iter().map(group).collect::<Res<Vec<_>>>()?;
        groups.sort_by_cached_key(|g| group_order(&g.name));
        Ok(groups)
    }

    /// Make a group without envelopes.
    pub async fn create_group(&self, user_id: &str, name: &str) -> Res<LabelRef> {
        let _one_at_a_time = self.writing.lock().await;
        let Some(name) = group_name(Some(name)) else {
            return invalid("a group needs a name");
        };
        if self.exec(vec![make_group(user_id, name)]).await? != [1] {
            return invalid(&format!("there is already a group called {name}"));
        }
        let groups = self.groups(user_id).await?;
        let made = groups.into_iter().find(|g| g.name == name);
        let Group { id, name, .. } = made.ok_or(StoreError::NotFound)?;
        Ok(LabelRef { id, name })
    }

    /// Remove a group, if no envelope is in it.
    pub async fn delete_group(&self, user_id: &str, group_id: &str) -> Res<()> {
        let delete = "DELETE FROM envelope_groups WHERE id = ? AND user_id = ? AND NOT EXISTS (SELECT 1 FROM envelopes e \
             WHERE e.user_id = envelope_groups.user_id AND e.group_name = envelope_groups.name)";
        let delete = Stmt::new(delete, params![group_id, user_id]);
        if self.exec(vec![delete]).await? != [1] {
            return invalid("this group isn't there any more, or it has envelopes in it");
        }
        Ok(())
    }

    /// Put an envelope in a group there is, or in none.
    pub async fn set_group(&self, user_id: &str, envelope: &str, group: Option<&str>) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let group = match group {
            None => None,
            Some(id) => {
                let groups = self.groups(user_id).await?;
                let its = groups.into_iter().find(|g| g.id == id);
                Some(its.ok_or(StoreError::NotFound)?.name)
            }
        };
        let set = "UPDATE envelopes SET group_name = ? WHERE id = ? AND user_id = ?";
        let set = Stmt::new(set, params![group, envelope, user_id]);
        if self.exec(vec![set]).await? != [1] {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    /// Make an empty envelope. A group that doesn't exist yet is made with it.
    pub async fn create_envelope(
        &self,
        user_id: &str,
        name: &str,
        group: Option<&str>,
        day: &str,
    ) -> Res<LabelRef> {
        let _one_at_a_time = self.writing.lock().await;
        need_day(day)?;
        let name = name.trim();
        if name.is_empty() {
            return invalid("an envelope needs a name");
        }
        let same = "SELECT archived FROM envelopes WHERE user_id = ? AND name = ?";
        let same = self.q1(Stmt::new(same, params![user_id, name])).await?;
        if let Some(r) = same {
            let archived = if r.bool(0)? {
                ", which is archived"
            } else {
                ""
            };
            return invalid(&format!("there is already one called {name}{archived}"));
        }
        let group = group_name(group);
        let id = id();
        let mut stmts: Vec<_> = group.map(|g| make_group(user_id, g)).into_iter().collect();
        stmts.push(Stmt::new(
            format!("INSERT INTO envelopes (id, user_id, name, since, group_name) VALUES (?, ?, ?, ?, {GROUP})"),
            params![&id, user_id, name, day, user_id, group],
        ));
        self.exec(stmts).await?;
        let name = name.into();
        Ok(LabelRef { id, name })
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

        let funding = settings.funding.as_ref();
        check(settings.target.as_ref(), funding.map(|f| &f.rule))?;
        if let Some(f) = funding {
            self.frequency_of(user_id, &f.schedule_id).await?;
        }
        let name = LabelName {
            name: settings.name.clone(),
            folder: None,
        };
        self.rename_label(user_id, LabelKind::Envelopes, envelope_id, &name)
            .await?;

        let now = Now {
            categories: self.assigned(user_id, "category").await?,
            merchants: self.assigned(user_id, "merchant").await?,
        };
        self.exec(now.change(user_id, envelope, settings, None))
            .await?;
        Ok(())
    }

    /// Rename envelopes and groups, all of them or none.
    pub async fn rename_envelopes(&self, user_id: &str, new: &EnvelopeNames) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let all = self.groups(user_id).await?;
        let ids = all
            .iter()
            .map(|g| (g.name.to_ascii_lowercase(), g.id.clone()));
        let ids: HashMap<_, _> = ids.collect();
        let groups = all
            .into_iter()
            .map(|g| (g.name.to_ascii_lowercase(), g.name));
        let mut groups: HashMap<_, _> = groups.collect();
        let mut names = HashMap::new();
        let mut grouped = vec![];
        for r in self
            .db
            .query(Stmt::new(
                "SELECT id, name, group_name FROM envelopes WHERE user_id = ?",
                params![user_id],
            ))
            .await?
        {
            let id = r.str(0)?;
            names.insert(id.clone(), r.str(1)?);
            if let Some(group) = r.opt_str(2)? {
                grouped.push((id, group.to_ascii_lowercase()));
            }
        }
        let envelopes = new.envelopes.iter();
        rename(
            &mut names,
            envelopes.clone().map(|e| (e.id.clone(), e.name.as_str())),
        )?;
        let changed = new.groups.iter();
        let changed = changed.map(|g| (g.from.to_ascii_lowercase(), g.to.as_str()));
        rename(&mut groups, changed.clone())?;

        let set = |column: &str, value: &str, id: &str| {
            Stmt::new(
                format!("UPDATE {column} = ? WHERE id = ? AND user_id = ?"),
                params![value, id, user_id],
            )
        };
        const ENVELOPE: &str = "envelopes SET name";
        const GROUP: &str = "envelope_groups SET name";
        // Two may swap their names, which are unique at every step. So each is called by its id in between.
        let aside = envelopes.clone().map(|e| set(ENVELOPE, &e.id, &e.id));
        let aside = aside.chain(
            changed
                .clone()
                .map(|(key, _)| set(GROUP, &ids[&key], &ids[&key])),
        );
        let envelopes = envelopes.map(|e| set(ENVELOPE, &names[&e.id], &e.id));
        let envelopes =
            envelopes.chain(changed.map(|(key, _)| set(GROUP, &groups[&key], &ids[&key])));
        let grouped = grouped
            .iter()
            .filter_map(|(id, key)| Some(set("envelopes SET group_name", groups.get(key)?, id)));
        self.exec(aside.chain(envelopes).chain(grouped).collect())
            .await?;
        Ok(())
    }

    /// How often a schedule of the user's is expected.
    pub async fn frequency_of(&self, user_id: &str, schedule_id: &str) -> Res<Frequency> {
        let r = self
            .q1(Stmt::new(
                "SELECT frequency FROM funding_schedules WHERE id = ? AND user_id = ? AND deleted = 0",
                params![schedule_id, user_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(frequency(&r.str(0)?))
    }

    // ---- Beacon's buckets -------------------------------------------------------------------

    /// What importing these buckets would do. All are funded by the one schedule.
    pub async fn plan_buckets(
        &self,
        user_id: &str,
        schedule_id: &str,
        day: &str,
        buckets: Vec<Bucket>,
    ) -> Res<BucketPlan> {
        need_day(day)?;
        let held = self.held(user_id).await?;
        let envelopes = held.iter().map(|e| (e.id.clone(), e.name.clone()));
        let envelopes = self
            .beacons(user_id, "envelope", envelopes.collect())
            .await?;
        let mut labels = vec![];
        for (kind, label) in [
            (LabelKind::Categories, "category"),
            (LabelKind::Merchants, "merchant"),
        ] {
            let all = self.labels(user_id, kind, false).await?;
            let all = all.into_iter().map(|l| (l.id, l.name)).collect();
            labels.push(self.beacons(user_id, label, all).await?);
        }
        // Those with the same name first, so that a similar one can't take their envelope.
        let mut found: Vec<Option<String>> = vec![None; buckets.len()];
        let mut taken = HashSet::new();
        for similar in [false, true] {
            for (b, found) in buckets.iter().zip(&mut found) {
                if found.is_none() {
                    let its = envelopes.find(&b.name, similar, &taken);
                    taken.extend(its.map(|e| e.id.clone()));
                    *found = its.map(|e| e.id.clone());
                }
            }
        }
        let buckets = buckets.into_iter().zip(found).map(|(b, envelope_id)| {
            let mut problems = b.problems;
            let mut known = |names: Vec<String>, all: &Beacons| {
                let mut known = vec![];
                for name in names {
                    match all.find(&name, true, &HashSet::new()) {
                        Some(label) => known.push(label.clone()),
                        None => problems.push(format!(
                            "{:?} isn't in KyFy, or it's there twice, so it's left out.",
                            name.trim()
                        )),
                    }
                }
                known
            };
            PlannedBucket {
                categories: known(b.categories, &labels[0]),
                merchants: known(b.merchants, &labels[1]),
                problems,
                name: b.name,
                envelope_id,
                group: b.group,
                group_color: b.color,
                archived: b.vault,
                balance_cents: (!b.vault).then_some(b.balance_cents),
                target: b.target,
                funding: b.rule.map(|rule| EnvelopeFunding {
                    schedule_id: schedule_id.into(),
                    rule,
                }),
            }
        });
        Ok(BucketPlan {
            day: day.into(),
            buckets: buckets.collect(),
        })
    }

    /// `all` labels of one kind, with what Beacon calls them.
    async fn beacons(&self, user_id: &str, kind: &str, all: Vec<(String, String)>) -> Res<Beacons> {
        let keys = self
            .db
            .query(Stmt::new(
                "SELECT external_key, target_id FROM aliases WHERE user_id = ? AND source = ? AND kind = ?",
                params![user_id, BEACON, kind],
            ))
            .await?
            .iter()
            .map(|r| {
                let key = r.str(0)?;
                // A category's has its folder first, which a bucket doesn't say.
                let name = key.rsplit(" › ").next().unwrap_or(&key).to_string();
                Ok((name, r.str(1)?))
            })
            .collect::<Res<_>>()?;
        let labels = all.into_iter().map(|(id, name)| LabelRef { id, name });
        Ok(Beacons {
            labels: labels.collect(),
            keys,
        })
    }

    /// Fill in envelopes from Beacon's buckets, all or none. What an envelope has and its bucket
    /// doesn't is kept.
    pub async fn import_buckets(&self, user_id: &str, plan: &BucketPlan) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let next = need_date(&plan.day)?.next_day();
        let next = next.map_or(plan.day.clone(), |next| next.to_string());
        let held = self.held(user_id).await?;
        let now = Now {
            categories: self.assigned(user_id, "category").await?,
            merchants: self.assigned(user_id, "merchant").await?,
        };
        let mut filled = HashSet::new();
        let mut names = HashSet::from([FREE_TO_SPEND.to_lowercase()]);
        names.extend(held.iter().map(|e| e.name.to_lowercase()));
        let (mut stmts, mut colors) = (vec![], vec![]);
        for b in &plan.buckets {
            check(b.target.as_ref(), b.funding.as_ref().map(|f| &f.rule))?;
            if let Some(f) = &b.funding {
                self.frequency_of(user_id, &f.schedule_id).await?;
            }
            let name = b.name.trim();
            let new;
            let envelope = match &b.envelope_id {
                Some(id) => held
                    .iter()
                    .find(|e| e.id == *id)
                    .ok_or(StoreError::NotFound)?,
                None => {
                    if name.is_empty() {
                        return invalid("an envelope needs a name");
                    }
                    if !names.insert(name.to_lowercase()) {
                        return invalid(&format!("there is already one called {name}"));
                    }
                    new = Held::new(name);
                    stmts.push(Stmt::new(
                        "INSERT INTO envelopes (id, user_id, name) VALUES (?, ?, ?)",
                        params![&new.id, user_id, name],
                    ));
                    &new
                }
            };
            if !filled.insert(envelope.id.clone()) {
                return invalid(&format!("two buckets can't both fill {}", envelope.name));
            }
            // So that Beacon's transactions find it, also under another name.
            stmts.push(Stmt::new(
                "INSERT INTO aliases (user_id, source, kind, external_key, target_id) \
                 VALUES (?, ?, 'envelope', ?, ?) ON CONFLICT DO NOTHING",
                params![user_id, BEACON, name, &envelope.id],
            ));
            let with = |labels: &[LabelRef], now: &HashMap<String, String>| {
                let had = now.iter().filter(|(_, e)| **e == envelope.id);
                let mut all: Vec<_> = had.map(|(label, _)| label.clone()).collect();
                all.extend(labels.iter().map(|l| l.id.clone()));
                all
            };
            // A balance that starts later than the file's can't be corrected as of its day.
            let known = envelope.since.as_ref().is_some_and(|s| *s > plan.day);
            let settings = EnvelopeSettings {
                name: envelope.name.clone(),
                group: b.group.clone().or(envelope.group.clone()),
                archived: b.archived,
                categories: with(&b.categories, &now.categories),
                merchants: with(&b.merchants, &now.merchants),
                target: b.target.clone().or(envelope.target.clone()),
                funding: b.funding.clone().or(envelope.funding.clone()),
                balance_cents: b.balance_cents.filter(|_| !known),
                day: plan.day.clone(),
            };
            stmts.extend(now.change(user_id, envelope, &settings, Some(&next)));
            if let (Some(group), Some(color)) = (&b.group, &b.group_color)
                && is_color(color)
            {
                colors.push(Stmt::new(
                    "UPDATE envelope_groups SET color = ? WHERE user_id = ? AND name = ?",
                    params![color, user_id, group],
                ));
            }
        }
        stmts.extend(colors);
        self.exec(stmts).await?;
        Ok(())
    }

    /// Hold the money for a card's bill in an envelope, or with `None` in none, from the end of `day` on.
    pub async fn set_card_envelope(
        &self,
        user_id: &str,
        account_id: &str,
        to: &CardEnvelope,
    ) -> Res<()> {
        need_day(&to.day)?;
        let changed = self
            .exec(vec![Stmt::new(
                format!(
                    "INSERT INTO card_envelopes (user_id, account_id, since, envelope_id) \
                     SELECT a.user_id, a.id, ?3, ?4 FROM accounts a WHERE a.id = ?2 AND a.user_id = ?1 AND {KIND} = 'card' \
                       AND (?4 IS NULL OR EXISTS (SELECT 1 FROM envelopes e WHERE e.id = ?4 AND e.user_id = ?1)) \
                     ON CONFLICT (account_id, since) DO UPDATE SET envelope_id = excluded.envelope_id"
                ),
                params![user_id, account_id, &to.day, to.envelope_id.as_ref()],
            )])
            .await?;
        if changed == [0] {
            return Err(StoreError::NotFound);
        }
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

    /// With `on`, the next deposits come then.
    async fn schedules(&self, user_id: &str, today: Date, on: Option<Date>) -> Res<Vec<Schedule>> {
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
        let mut deposits = HashMap::<String, Vec<Deposit>>::new();
        for r in self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT s.id, d.date, d.amount_cents FROM funding_schedules s \
                     JOIN transactions d ON d.id IN (SELECT t.id {DEPOSITS} AND NOT {TRANSFER} \
                       AND m.id = s.merchant_id AND t.amount_cents >= s.min_cents \
                       ORDER BY t.date DESC, t.id DESC LIMIT {}) \
                     WHERE s.user_id = ?1 AND s.deleted = 0 ORDER BY d.date DESC, d.id DESC",
                    funding::USUAL_OF
                ),
                params![user_id],
            ))
            .await?
        {
            deposits.entry(r.str(0)?).or_default().push(Deposit {
                date: r.str(1)?,
                cents: r.i64(2)?,
            });
        }
        self.db
            .query(Stmt::new(
                "SELECT s.id, s.name, s.frequency, s.min_cents, m.id, m.name \
                 FROM funding_schedules s LEFT JOIN merchants m ON m.id = s.merchant_id \
                 WHERE s.user_id = ? AND s.deleted = 0 ORDER BY s.name, s.id",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| {
                let id = r.str(0)?;
                let frequency = frequency(&r.str(2)?);
                let fundings = fundings.remove(&id).unwrap_or_default();
                let deposits = deposits.remove(&id).unwrap_or_default();
                let last_deposit = deposits.first().cloned();
                let last = fundings.first().map(|f| &f.date);
                let last = last.or(last_deposit.as_ref().map(|d| &d.date));
                let last = last.and_then(|date| funding::parse(date));
                let next = last.map(|d| funding::expected_after(d, frequency));
                Ok(Schedule {
                    id,
                    name: r.str(1)?,
                    frequency,
                    payer: label(r, 4)?,
                    min_cents: r.i64(3)?,
                    next_deposit: funding::next_deposit(&deposits),
                    last_deposit,
                    fundings,
                    next: next.map(|d| d.to_string()),
                    on: on.or(next).unwrap_or(today).max(today).to_string(),
                })
            })
            .collect()
    }

    /// Every time that a schedule funded, also those undone.
    async fn funded(&self, user_id: &str, schedule_id: &str) -> Res<Vec<Funded>> {
        self.db
            .query(Stmt::new(
                "SELECT f.id, f.transaction_id, f.date, f.undone, COALESCE(t.live = 0, 0) FROM fundings f \
                 LEFT JOIN transactions t ON t.id = f.transaction_id WHERE f.schedule_id = ? AND f.user_id = ?",
                params![schedule_id, user_id],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(Funded {
                    id: r.str(0)?,
                    deposit: r.opt_str(1)?,
                    day: need_day(&r.str(2)?)?,
                    undone: r.bool(3)?,
                    withdrawn: r.bool(4)?,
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
                    "UPDATE envelopes SET schedule_id = NULL, rule = NULL, amount_cents = NULL, stop_cents = NULL, total_from = NULL WHERE schedule_id = ? AND user_id = ?",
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
            let mut fundings = self.funded(user_id, &schedule).await?;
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
                let done = fundings
                    .iter()
                    .any(|f| f.deposit.as_ref() == Some(&deposit) || f.covers(day, frequency));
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
            let its = e.funding.as_ref().filter(|f| f.schedule_id == schedule_id);
            if let Some(Ok(cents)) = its.map(|f| e.share(&f.rule, frequency, on)) {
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
    use crate::buckets;
    use crate::buckets::tests::{file, saved};
    use finances_api::envelopes::GroupName;
    use finances_api::ledger::Edits;
    use serde_json::json;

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
            merchants: vec![],
            target: None,
            funding: None,
            balance_cents: None,
            day: day.into(),
        }
    }

    async fn envelope(db: &Database, user: &str, name: &str) -> Envelope {
        let all = db
            .envelopes(user, "2026-06-01", None)
            .await
            .unwrap()
            .envelopes;
        all.into_iter().find(|e| e.name == name).unwrap()
    }

    async fn balance(db: &Database, user: &str, name: &str) -> Option<i64> {
        envelope(db, user, name).await.balance_cents
    }

    /// The user's only schedule.
    async fn only_schedule(db: &Database, user: &str) -> Schedule {
        let all = db.envelopes(user, "2026-06-01", None).await.unwrap();
        all.schedules.into_iter().next().unwrap()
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
        only_schedule(db, user).await.id
    }

    #[tokio::test]
    async fn a_deposit_funds_whenever_it_comes_and_not_again_within_days() {
        let (db, user) = setup().await;
        let mut rows = vec![row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND)];
        import(&db, &user, rows.clone()).await;
        let schedule_id = income(&db, &user).await;
        let every_six_months = Target {
            cents: 30_000,
            due: Some("2026-04-10".into()),
            repeat: Some(Repeat::Months(6)),
        };
        for (name, balance_cents, target, rule) in [
            (
                "Fun",
                1_000,
                None,
                Rule::Fixed {
                    cents: 5_000,
                    stop_cents: Some(12_000),
                },
            ),
            ("Insurance", 0, Some(every_six_months), Rule::ReadyBy),
        ] {
            let id = db
                .create_envelope(&user, name, None, "2026-03-01")
                .await
                .unwrap()
                .id;
            let new = EnvelopeSettings {
                balance_cents: Some(balance_cents),
                target,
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
        let schedule = only_schedule(&db, &user).await;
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

    /// What `envelopes` says of the next funding is what the deposit does.
    #[tokio::test]
    async fn the_next_funding_is_known_before_the_deposit() {
        let target = |cents, due: &str, repeat| Target {
            cents,
            due: Some(due.into()),
            repeat,
        };
        let fixed = Rule::Fixed {
            cents: 5_000,
            stop_cents: Some(12_000),
        };
        let six = Some(Repeat::Months(6));
        let monthly = Some(Repeat::Months(1));
        let bill = Some(target(30_000, "2026-04-10", six));
        let once = Some(target(30_000, "2026-03-05", None));
        let food = Some(target(30_000, "2026-04-01", monthly));
        let catch_up = Rule::CatchUp { stop_cents: None };
        let envelopes = [
            ("Bill", Some(0), bill.clone(), Rule::ReadyBy),
            ("Blank", None, None, fixed.clone()),
            ("Food", Some(2_000), food, catch_up),
            ("Fun", Some(9_000), None, fixed.clone()),
            ("Full", Some(12_000), None, fixed.clone()),
            ("Once", Some(0), once, Rule::ReadyBy),
            ("Paid", Some(30_000), bill, Rule::ReadyBy),
            ("Past", Some(0), None, fixed),
        ];
        // The last deposit was on February 20, so the next is expected 15 days later. After that one, two more
        // are sure to come before the bill and one before Food's day. After one on the 30th, none is.
        for (on, day, bill, food) in [
            (None, "2026-03-07", 10_000, 15_000),
            (Some("2026-03-30"), "2026-03-30", 30_000, 28_800),
        ] {
            let (db, user) = setup().await;
            let mut rows = vec![row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND)];
            rows.extend(
                envelopes
                    .each_ref()
                    .map(|(name, ..)| row(name, "2026-02-20", -1, "Cafe", name)),
            );
            import(&db, &user, rows.clone()).await;
            let schedule_id = income(&db, &user).await;
            for (name, balance_cents, target, rule) in envelopes.clone() {
                let id = envelope(&db, &user, name).await.id;
                let set = EnvelopeSettings {
                    archived: name == "Past",
                    balance_cents,
                    target,
                    funding: Some(EnvelopeFunding {
                        schedule_id: schedule_id.clone(),
                        rule,
                    }),
                    ..settings(name, "2026-03-01")
                };
                db.set_envelope(&user, &id, &set).await.unwrap();
            }
            rows.push(row("shop", "2026-03-02", -800, "Cafe", "Food"));
            rows.push(row("older", "2026-02-04", 190_000, "Acme", FREE_TO_SPEND));
            rows.push(row("small", "2026-03-02", 4_000, "Acme", FREE_TO_SPEND));
            import(&db, &user, rows.clone()).await;

            let list = async |on| db.envelopes(&user, "2026-03-03", on).await.unwrap();
            let before = list(on).await;
            assert_eq!(before.schedules[0].on, day);
            assert!(before.schedules[0].fundings.is_empty(), "it only looks");
            let last = before.schedules[0].last_deposit.as_ref().unwrap();
            assert_eq!((last.date.as_str(), last.cents), ("2026-02-20", 200_000));
            let next = before.schedules[0].next_deposit.as_ref().unwrap();
            assert_eq!((next.cents, next.count), (195_000, 2));
            let said = before.envelopes.iter();
            let said: Vec<_> = said
                .map(|e| (e.name.as_str(), e.next_cents, e.nothing))
                .collect();
            let expected = [
                ("Bill", bill, None),
                ("Blank", 0, Some(Nothing::NoBalance)),
                ("Food", food, None),
                ("Full", 0, Some(Nothing::Stopped)),
                ("Fun", 3_000, None),
                ("Once", 0, Some(Nothing::Over)),
                ("Paid", 0, Some(Nothing::Reached)),
                ("Past", 0, Some(Nothing::Archived)),
            ];
            assert_eq!(said, expected);

            rows.push(row("pay", day, 200_000, "Acme", FREE_TO_SPEND));
            import(&db, &user, rows).await;
            let after = list(None).await;
            assert_eq!(after.schedules[0].fundings[0].date, day);
            for (before, after) in before.envelopes.iter().zip(&after.envelopes) {
                let added = before.balance_cents.map(|b| b + before.next_cents);
                assert_eq!(after.balance_cents, added, "{}", before.name);
            }

            // Another deposit that day adds nothing, not even once this one is taken back.
            let food = async |on| {
                let all = list(Some(on)).await.envelopes;
                all.into_iter().find(|e| e.name == "Food").unwrap().nothing
            };
            let next_day = need_date(day).unwrap().next_day().unwrap().to_string();
            assert_eq!(food(&next_day).await, Some(Nothing::TooSoon));
            let funding = &after.schedules[0].fundings[0].id;
            db.undo_funding(&user, funding).await.unwrap();
            assert_eq!(food(day).await, Some(Nothing::TooSoon));
            assert_eq!(food(&next_day).await, None);
        }
    }

    #[tokio::test]
    async fn spending_early_doesnt_change_what_a_total_target_adds() {
        let (db, user) = setup().await;
        let mut rows = vec![
            row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND),
            row("taxi", "2026-02-20", -900, "Taxi", "Trip"),
            row("bus", "2026-03-01", -100, "Taxi", "Trip"),
        ];
        import(&db, &user, rows.clone()).await;
        let schedule_id = income(&db, &user).await;
        let id = envelope(&db, &user, "Trip").await.id;
        let trip = |due: &str, repeat, from: &str| EnvelopeSettings {
            balance_cents: Some(0),
            target: Some(Target {
                cents: 1_000_000,
                due: Some(due.into()),
                repeat,
            }),
            funding: Some(EnvelopeFunding {
                schedule_id: schedule_id.clone(),
                rule: Rule::Total { from: from.into() },
            }),
            ..settings("Trip", "2026-03-01")
        };
        let monthly = trip("2026-05-01", Some(Repeat::Months(1)), "2026-03-03");
        assert!(db.set_envelope(&user, &id, &monthly).await.is_err());

        // The balance starts on March 1. What was spent until then isn't in it, but it can count as saved.
        for (from, saved, next) in [
            ("2026-02-20", 1_000, 249_750),
            ("2026-02-21", 100, 249_975),
            ("2026-03-02", 0, 250_000),
        ] {
            let once = trip("2026-05-01", None, from);
            db.set_envelope(&user, &id, &once).await.unwrap();
            let all = db.envelopes(&user, "2026-03-02", Some("2026-03-05")).await;
            let all = all.unwrap().envelopes;
            let e = all.into_iter().find(|e| e.name == "Trip").unwrap();
            let said = (e.balance_cents, e.saved_cents, e.next_cents);
            assert_eq!(said, (Some(0), Some(saved), next), "{from}");
        }
        let once = trip("2026-05-01", None, "2026-03-03");
        db.set_envelope(&user, &id, &once).await.unwrap();

        // $400 from before it counts have to be made up for, so four deposits share $10,400.
        let mut spent = 0;
        for (i, (day, cents, added)) in [
            ("2026-03-02", -40_000, 0),
            ("2026-03-03", -20_000, 0),
            ("2026-03-05", 0, 260_000),
            ("2026-03-20", 0, 260_000),
            ("2026-03-25", -300_000, 0),
            ("2026-04-05", 0, 260_000),
            ("2026-04-06", 20_000, 0),
            ("2026-04-20", 0, 260_000),
            ("2026-04-25", -100_000, 0),
            ("2026-04-28", 0, 0),
            ("2026-05-05", 0, 0),
        ]
        .into_iter()
        .enumerate()
        {
            let before = balance(&db, &user, "Trip").await.unwrap();
            rows.push(match cents {
                0 => row(&format!("{i}"), day, 200_000, "Acme", FREE_TO_SPEND),
                _ => row(&format!("{i}"), day, cents, "Taxi", "Trip"),
            });
            import(&db, &user, rows.clone()).await;
            spent -= cents;
            let now = balance(&db, &user, "Trip").await.unwrap();
            assert_eq!(now - before, cents + added, "{day}");
        }
        let e = envelope(&db, &user, "Trip").await;
        assert_eq!(e.saved_cents, Some(1_000_000));
        assert_eq!(e.balance_cents, Some(1_040_000 - spent));

        // The next trip counts from its own day: what's left of this one is a start.
        let next = trip("2026-07-01", None, "2026-05-06");
        let next = EnvelopeSettings {
            balance_cents: None,
            ..next
        };
        db.set_envelope(&user, &id, &next).await.unwrap();
        let e = envelope(&db, &user, "Trip").await;
        assert_eq!(e.saved_cents, e.balance_cents);
    }

    /// Plaid says when a deposit posted, and Beacon's earlier day comes with its first import.
    #[tokio::test]
    async fn a_deposit_whose_day_or_amount_changes_funds_once() {
        let plaid = |id: &str, date: &str, cents| NewReport {
            merchant: row(id, date, cents, "Acme", FREE_TO_SPEND).merchant,
            ..report(id, date, cents, "Acme")
        };
        // What the envelope has before the days move by four, and after.
        for (case, before) in [("by hand", 5_000), ("two", 5_000), ("undone", 0)] {
            let (db, user) = setup().await;
            let old = plaid("old", "2026-02-20", 200_000);
            db.take_in(&user, delivery(PLAID, vec![old])).await.unwrap();
            let schedule_id = income(&db, &user).await;
            let day = "2026-03-01";
            let fun = db
                .create_envelope(&user, "Fun", None, day)
                .await
                .unwrap()
                .id;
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
                let last = only_schedule(&db, &user).await.fundings[0].id.clone();
                db.undo_funding(&user, &last).await.unwrap();
            }
            assert_eq!(balance(&db, &user, "Fun").await, Some(before), "{case}");

            let earlier = vec![
                row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND),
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
            let fundings = only_schedule(&db, &user).await.fundings;
            let on: Vec<_> = fundings.iter().map(|f| f.date.as_str()).collect();
            assert_eq!(on, dates, "settled on March {settled}");
        }
    }

    /// The next deposit looks like the pending one before it, which settled with another text.
    #[tokio::test]
    async fn a_deposit_funds_that_could_be_an_earlier_pending_one() {
        let paid = |id: &str, day: &str, raw: &str, pending| NewReport {
            merchant: row(id, day, 1, "Acme", FREE_TO_SPEND).merchant,
            pending,
            ..report(id, &format!("2026-03-{day}"), 200_000, raw)
        };
        for pending in [true, false] {
            let (db, user) = setup().await;
            let old = row("old", "2026-02-20", 200_000, "Acme", FREE_TO_SPEND);
            import(&db, &user, vec![old]).await;
            income(&db, &user).await;
            let gone = Delivery {
                removed: vec!["a".into()],
                ..delivery(PLAID, vec![])
            };
            for next in [
                delivery(PLAID, vec![paid("a", "02", "ACME", true)]),
                gone,
                delivery(PLAID, vec![paid("b", "03", "ACME PAYROLL", false)]),
                delivery(PLAID, vec![paid("c", "09", "ACME", pending)]),
            ] {
                db.take_in(&user, next).await.unwrap();
            }
            let fundings = only_schedule(&db, &user).await.fundings;
            let on: Vec<_> = fundings.iter().map(|f| f.date.as_str()).collect();
            assert_eq!(on, ["2026-03-09", "2026-03-02"], "pending: {pending}");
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
        let schedule = only_schedule(&db, &user).await;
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
        let cafes = db
            .create_envelope(&user, "Cafes", None, day)
            .await
            .unwrap()
            .id;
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
    async fn a_merchants_envelope_wins_over_its_categorys() {
        let (db, user) = setup().await;
        let old = row("0", "2026-03-01", -100, "Cafe", FREE_TO_SPEND);
        import(&db, &user, vec![old.clone()]).await;
        let t = all(&db, &user).await.remove(0);
        let (cafe, coffee) = (t.merchant.unwrap().id, t.category.unwrap().id);
        let day = "2026-03-02";
        let mut ids = vec![];
        for (name, categories, merchants) in [
            ("Food", vec![coffee], vec![]),
            ("Treats", vec![], vec![cafe]),
        ] {
            let id = db.create_envelope(&user, name, None, "2026-03-01").await;
            let set = EnvelopeSettings {
                categories,
                merchants,
                ..settings(name, day)
            };
            ids.push(id.unwrap().id);
            db.set_envelope(&user, ids.last().unwrap(), &set)
                .await
                .unwrap();
        }
        let new = vec![
            old,
            row("1", "2026-03-02", -450, "Cafe", FREE_TO_SPEND),
            row("2", "2026-03-02", -300, "Kiosk", FREE_TO_SPEND),
        ];
        import(&db, &user, new.clone()).await;
        assert_eq!(balance(&db, &user, "Treats").await, Some(-450));
        assert_eq!(balance(&db, &user, "Food").await, Some(-300));
        let treats = envelope(&db, &user, "Treats").await;
        assert_eq!(treats.merchants[0].name, "Cafe");

        // Beacon renames the merchant, and its envelope goes along.
        let renamed = |r: &NewReport| {
            let name = r
                .merchant
                .as_ref()
                .unwrap()
                .name
                .replace("Cafe", "Cafe Uno");
            beacon(r.clone(), &name, "Coffee", FREE_TO_SPEND)
        };
        import(&db, &user, new.iter().map(renamed).collect()).await;
        assert_eq!(balance(&db, &user, "Treats").await, Some(-450));

        // Without it, the category's is next.
        db.set_envelope(&user, &ids[1], &settings("Treats", day))
            .await
            .unwrap();
        assert_eq!(balance(&db, &user, "Treats").await, Some(0));
        assert_eq!(balance(&db, &user, "Food").await, Some(-750));
    }

    #[tokio::test]
    async fn beacons_buckets_fill_in_envelopes() {
        let (db, user) = setup().await;
        let pay = |id: &str, day: &str| {
            let deposit = report(id, day, 200_000, "Acme");
            beacon(deposit, "Acme", "Pay", FREE_TO_SPEND)
        };
        let rows = |day: &str| {
            vec![
                pay("old", "2026-02-20"),
                row("1", day, -1_000, "Cafe", "Food"),
                row("2", day, -2_000, "Garage", "Band"),
            ]
        };
        import(&db, &user, rows("2026-03-04")).await;
        let schedule = income(&db, &user).await;
        let kept = db
            .create_envelope(&user, "Music costs", None, "2026-03-01")
            .await;
        let kept = kept.unwrap().id;
        let food = envelope(&db, &user, "Food").await.id;
        db.set_envelope(&user, &food, &settings("Groceries", "2026-03-01"))
            .await
            .unwrap();

        let monthly = |more: serde_json::Value| {
            let mut fields = json!({
                "target_amount": "300", "current_amount": "120.50", "funding_schedule_id": "s",
                "schedule": "FREQ=MONTHLY;BYMONTHDAY=20", "schedule_next_date": "2026-03-21T00:00:00Z",
            });
            let all = fields.as_object_mut().unwrap();
            all.extend(more.as_object().unwrap().clone());
            fields
        };
        let categories = json!({"categories": ["Coffee", "Tea"], "bucket_group_id": "g"});
        let file = |food_has: &str| {
            let mut food = monthly(categories.clone());
            food["current_amount"] = food_has.into();
            file(vec![
                saved("Food", food),
                saved("🎸 Band!", monthly(json!({"contribution": "reach"}))),
                saved("Trip", monthly(json!({"merchants": ["Garage"]}))),
                saved("Rainy day", monthly(json!({"kind": "vault"}))),
            ])
        };
        let read = |file: &[u8]| buckets::read(file, Frequency::TwiceAMonth, 480).unwrap();
        let day = "2026-03-04";
        let plan = db
            .plan_buckets(&user, &schedule, day, read(&file("120.50")))
            .await
            .unwrap();
        let band = envelope(&db, &user, "Band").await.id;
        let found: Vec<_> = plan.buckets.iter().map(|b| b.envelope_id.clone()).collect();
        assert_eq!(found, [Some(food.clone()), Some(band), None, None]);
        assert_eq!(plan.buckets[0].problems.len(), 1, "there is no Tea");

        // All or none: two can't fill one.
        let mut wrong = plan.clone();
        wrong.buckets[2].envelope_id = Some(food.clone());
        assert!(db.import_buckets(&user, &wrong).await.is_err());
        assert_eq!(balance(&db, &user, "Groceries").await, None);

        // The user says which one Trip is.
        let mut plan = plan;
        plan.buckets[2].envelope_id = Some(kept);
        db.import_buckets(&user, &plan).await.unwrap();
        let e = envelope(&db, &user, "Groceries").await;
        assert_eq!((e.balance_cents, e.next_cents), (Some(12_050), 15_000));
        assert_eq!(
            (e.categories.len(), e.group.as_deref()),
            (1, Some("🏡 Home"))
        );
        let groups = db
            .envelopes(&user, "2026-06-01", None)
            .await
            .unwrap()
            .groups;
        let its = groups.iter().find(|g| Some(&g.name) == e.group.as_ref());
        assert_eq!(its.unwrap().color.as_deref(), Some("#aabb01"));
        let e = envelope(&db, &user, "Music costs").await;
        assert_eq!((e.balance_cents, e.merchants.len()), (Some(12_050), 1));
        let vault = envelope(&db, &user, "Rainy day").await;
        assert_eq!((vault.archived, vault.balance_cents), (true, None));
        assert!(vault.funding.is_none());

        // Income funds them all, and what was bought later comes out.
        let mut later = rows("2026-03-04");
        later.push(pay("3", "2026-03-05"));
        later.push(row("4", "2026-03-06", -500, "Cafe", "Trip"));
        later.push(row("5", "2026-03-06", -700, "Kiosk", "Trip"));
        import(&db, &user, later).await;
        // It's due March 20 and no other deposit is sure to come before, so this one brings all that's
        // missing.
        assert_eq!(balance(&db, &user, "Groceries").await, Some(28_800));
        assert_eq!(balance(&db, &user, "Band").await, Some(30_000));

        // A newer file corrects the balance as of its day, once.
        for _ in 0..2 {
            let buckets = read(&file("250"));
            let plan = db.plan_buckets(&user, &schedule, "2026-03-05", buckets);
            db.import_buckets(&user, &plan.await.unwrap())
                .await
                .unwrap();
            assert_eq!(balance(&db, &user, "Groceries").await, Some(23_800));
        }

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(db.import_buckets(&other, &plan).await.is_err());
        let theirs = db.plan_buckets(&other, &schedule, day, read(&file("1")));
        let theirs = theirs.await.unwrap().buckets;
        assert!(theirs.iter().all(|b| b.envelope_id.is_none()));
        assert!(theirs.iter().all(|b| b.categories.is_empty()));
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
            let id = db.create_envelope(&user, name, None, day).await.unwrap().id;
            for group in groups {
                let set = EnvelopeSettings {
                    group: Some(group.into()),
                    ..settings(name, day)
                };
                db.set_envelope(&user, &id, &set).await.unwrap();
            }
        }
        let all = db.envelopes(&user, day, None).await.unwrap().envelopes;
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
    async fn envelopes_and_groups_are_renamed_together_or_not_at_all() {
        let (db, user) = setup().await;
        let day = "2026-03-01";
        let mut ids = vec![];
        for (name, group, archived) in [
            ("Water", "Utilities", false),
            ("Power", "Utilities", false),
            ("Phone", "Utilities", true),
            ("Cinema", "Fun", false),
            ("Books", "", false),
        ] {
            let id = db.create_envelope(&user, name, None, day).await.unwrap().id;
            let set = EnvelopeSettings {
                group: Some(group.into()),
                archived,
                ..settings(name, day)
            };
            db.set_envelope(&user, &id, &set).await.unwrap();
            ids.push(id);
        }
        let color = "UPDATE envelope_groups SET color = '#aabb01' WHERE name = 'Fun'";
        db.exec(vec![Stmt::new(color, vec![])]).await.unwrap();
        let names = |envelopes: &[(usize, &str)], groups: &[(&str, &str)]| EnvelopeNames {
            envelopes: envelopes
                .iter()
                .map(|(i, name)| LabelRef {
                    id: ids[*i].clone(),
                    name: name.to_string(),
                })
                .collect(),
            groups: groups
                .iter()
                .map(|(from, to)| GroupName {
                    from: from.to_string(),
                    to: to.to_string(),
                })
                .collect(),
        };
        let list = async || {
            let all = db.envelopes(&user, day, None).await.unwrap();
            let one = |e: Envelope| {
                let its = all
                    .groups
                    .iter()
                    .find(|g| Some(&g.name) == e.group.as_ref());
                let colored = its.is_some_and(|g| g.color.is_some());
                (e.group.unwrap_or_default(), e.name, colored)
            };
            all.envelopes.into_iter().map(one).collect::<Vec<_>>()
        };

        // What a transaction's envelope is chosen from: by name, each with its group.
        let labels = db.labels(&user, LabelKind::Envelopes, false).await.unwrap();
        let labels: Vec<_> = labels
            .iter()
            .map(|l| (l.name.as_str(), l.folder.as_deref()))
            .collect();
        assert_eq!(labels[..2], [("Books", None), ("Cinema", Some("Fun"))]);

        let before = list().await;
        for wrong in [
            names(&[(0, "Rain")], &[("Fun", " ")]),
            names(&[(0, "Rain"), (1, "books")], &[]),
            names(&[(0, "Rain")], &[("Fun", "utilities")]),
            names(&[(0, "Rain")], &[("Gone", "Here")]),
        ] {
            assert!(db.rename_envelopes(&user, &wrong).await.is_err());
        }
        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        for theirs in [names(&[(0, "x")], &[]), names(&[], &[("Fun", "x")])] {
            assert!(db.rename_envelopes(&other, &theirs).await.is_err());
        }
        assert_eq!(list().await, before);

        // A new one joins a group as that is written, and takes no other's name.
        let add = async |name, group| db.create_envelope(&user, name, Some(group), day).await;
        assert!(add("phone", "Fun").await.is_err(), "that's archived");
        assert!(add(" ", "Fun").await.is_err());
        assert_eq!(list().await, before);
        let made = add(" Games ", " fun ").await.unwrap();
        assert_eq!(made.name, "Games");
        assert!(list().await.contains(&("Fun".into(), "Games".into(), true)));
        assert_eq!(balance(&db, &user, "Games").await, Some(0));
        let gone = "DELETE FROM envelopes WHERE name = 'Games'";
        db.exec(vec![Stmt::new(gone, vec![])]).await.unwrap();

        // Two swap their names, and so do the groups, one of which has an archived envelope.
        let swap = names(
            &[(0, "Power"), (1, " Water ")],
            &[("Utilities", "Fun"), ("Fun", "Utilities")],
        );
        db.rename_envelopes(&user, &swap).await.unwrap();
        let expected = [
            ("Fun", "Phone", false),
            ("Fun", "Power", false),
            ("Fun", "Water", false),
            ("Utilities", "Cinema", true),
            ("", "Books", false),
        ];
        let expected = expected.map(|(group, name, color)| (group.into(), name.into(), color));
        assert_eq!(list().await, expected);
        let all = db.envelopes(&user, day, None).await.unwrap().envelopes;
        let power = all.iter().find(|e| e.name == "Power").unwrap();
        assert_eq!(power.id, ids[0]);
    }

    #[tokio::test]
    async fn a_group_can_be_empty_and_envelopes_move_between_groups() {
        let (db, user) = setup().await;
        let day = "2026-03-01";
        let water = db.create_envelope(&user, "Water", Some("Utilities"), day);
        let water = water.await.unwrap().id;
        let made = db.create_group(&user, " Fun ").await.unwrap();
        assert_eq!(made.name, "Fun");
        for taken in ["fun", "UTILITIES", " "] {
            assert!(db.create_group(&user, taken).await.is_err());
        }
        let groups = async |user: &str| {
            let all = db.envelopes(user, day, None).await.unwrap().groups;
            all.into_iter().map(|g| g.name).collect::<Vec<_>>()
        };
        assert_eq!(groups(&user).await, ["Fun", "Utilities"]);

        db.set_group(&user, &water, Some(&made.id)).await.unwrap();
        assert_eq!(
            envelope(&db, &user, "Water").await.group.as_deref(),
            Some("Fun")
        );
        assert_eq!(
            groups(&user).await,
            ["Fun", "Utilities"],
            "the empty one stays"
        );
        assert!(
            db.delete_group(&user, &made.id).await.is_err(),
            "it isn't empty"
        );
        assert!(db.set_group(&user, &water, Some("gone")).await.is_err());

        // An empty one is renamed too, and one written differently is the same.
        let names = EnvelopeNames {
            envelopes: vec![],
            groups: vec![GroupName {
                from: "Utilities".into(),
                to: "Bills".into(),
            }],
        };
        db.rename_envelopes(&user, &names).await.unwrap();
        assert_eq!(groups(&user).await, ["Bills", "Fun"]);
        let gas = db.create_envelope(&user, "Gas", Some("bills"), day).await;
        assert_eq!(
            envelope(&db, &user, "Gas").await.group.as_deref(),
            Some("Bills")
        );

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(groups(&other).await.is_empty());
        let theirs = db.create_group(&other, "Fun").await.unwrap().id;
        assert!(db.set_group(&other, &water, None).await.is_err());
        assert!(db.set_group(&user, &water, Some(&theirs)).await.is_err());

        db.set_group(&user, &water, None).await.unwrap();
        assert_eq!(envelope(&db, &user, "Water").await.group, None);
        assert!(db.delete_group(&other, &made.id).await.is_err());
        db.delete_group(&user, &made.id).await.unwrap();
        assert_eq!(groups(&user).await, ["Bills"]);
        assert_eq!(groups(&other).await, ["Fun"]);
        assert!(gas.is_ok());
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
        let funding = only_schedule(&db, &user).await.fundings[0].id.clone();
        let day = "2026-03-01";
        let food = envelope(&db, &user, "Food").await.id;
        let coffee = all(&db, &user).await[0].category.clone().unwrap().id;
        let payer = all(&db, &user).await[0].merchant.clone().unwrap().id;
        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();

        let theirs = db.envelopes(&other, day, None).await.unwrap();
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
        let mine = db
            .create_envelope(&other, "Mine", None, day)
            .await
            .unwrap()
            .id;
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
