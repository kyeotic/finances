//! The ledger: transactions, what each source reported about them, and the user's edits
//! (docs/transactions.md).

use super::push::{move_charge, queue_charge};
use super::spending::{KIND, kind};
use super::{Database, NOW, Res, StoreError};
use crate::logos::BeaconLogos;
use crate::matching::{self, Entry};
use crate::transfers::{self, Clue};
use finances_api::ledger::{
    Account, AssignAccount, Duplicate, Edits, Flow, Imported, Label, LabelKind, LabelName,
    LabelRef, Logo, MerchantCategories, MerchantCategory, MerchantDefault, MoneyFlow, Reach,
    Report, Transaction, Transactions, UnassignedAccount,
};
use finances_sql::{Row, Sql, SqlValue, Stmt, params};
use std::collections::{HashMap, HashSet};

pub const PLAID: &str = "plaid";
pub const BEACON: &str = "beacon";
const PAGE: u64 = 100;

/// An account as a source describes it.
pub struct SourceAccount {
    pub external_key: String,
    pub name: String,
    pub institution: Option<String>,
    pub kind: Option<String>,
    pub mask: Option<String>,
}

/// A source's name for a merchant or envelope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Named {
    pub key: String,
    pub name: String,
}

/// A source's name for a category. One without a folder isn't made into a category of ours: it only
/// gets one by learning from a source that has them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NamedCategory {
    pub key: String,
    pub folder_and_name: Option<(String, String)>,
}

/// One transaction as a source reports it.
#[derive(Debug, Clone)]
pub struct NewReport {
    /// [`SourceAccount::external_key`].
    pub account_key: String,
    pub external_id: String,
    /// The report this one takes the place of: a pending one that has now posted.
    pub replaces: Option<String>,
    pub date: String,
    /// `YYYY-MM-DDTHH:MM:SSZ`, if the source says when on that day.
    pub time: Option<String>,
    pub posted_date: Option<String>,
    /// Negative is money out.
    pub amount_cents: i64,
    pub pending: bool,
    /// The bank's text.
    pub raw_description: String,
    /// The source's own version of it, if it has one. Another source may have passed on either.
    pub name: Option<String>,
    pub description: String,
    pub note: Option<String>,
    pub merchant: Option<Named>,
    pub category: Option<NamedCategory>,
    pub envelope: Option<Named>,
    /// The merchant's.
    pub logo_url: Option<String>,
    pub payload: String,
}

/// One delivery from a source.
pub struct Delivery<'a> {
    pub source: &'static str,
    /// From Plaid's sandbox: kept apart from real accounts.
    pub sandbox: bool,
    pub accounts: Vec<SourceAccount>,
    pub reports: Vec<NewReport>,
    /// Ids of reports the source withdrew.
    pub removed: Vec<String>,
    /// A Plaid item's id and the cursor to store with this delivery.
    pub cursor: Option<(&'a str, &'a str)>,
}

/// What `GET /api/transactions` filters on and sorts by ([`Transactions`] has the values).
#[derive(Debug, Default, serde::Deserialize)]
pub struct Filter {
    pub merchant: Option<String>,
    pub category: Option<String>,
    pub envelope: Option<String>,
    pub cards: Option<String>,
    pub account: Option<String>,
    pub transfer: Option<String>,
    pub q: Option<String>,
    #[serde(default)]
    pub counted: bool,
    #[serde(default)]
    pub period: String,
    pub flow: Option<String>,
    pub sort: Option<String>,
    #[serde(default)]
    pub offset: u64,
}

/// `YYYY-MM-DD` as a day number, if it's a date.
pub fn day(date: &str) -> Option<i64> {
    let format = time::macros::format_description!("[year]-[month]-[day]");
    time::Date::parse(date, format)
        .ok()
        .map(|d| d.to_julian_day().into())
}

pub(super) fn need_day(date: &str) -> Res<i64> {
    day(date).ok_or_else(|| StoreError::Invalid(format!("{date:?} isn't a date")))
}

/// What to recognize a report by: the bank's text, and the source's own version of it.
fn texts(raw_description: &str, name: Option<&str>) -> Vec<String> {
    [Some(raw_description), name]
        .into_iter()
        .flatten()
        .map(matching::normalized)
        .collect()
}

pub(super) fn id() -> String {
    ulid::Ulid::new().to_string()
}

/// The table of a kind, its `aliases.kind`, and the column of `transactions` that refers to it.
fn table(kind: LabelKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        LabelKind::Merchants => ("merchants", "merchant", "merchant_id"),
        LabelKind::Categories => ("categories", "category", "category_id"),
        LabelKind::Envelopes => ("envelopes", "envelope", "envelope_id"),
    }
}

/// The default that covers a transaction `t`: the last one of its merchant that starts by its day.
macro_rules! default_category {
    () => {
        "(SELECT d.category_id FROM merchant_defaults d \
          WHERE d.merchant_id = COALESCE(t.user_merchant_id, t.merchant_id) AND d.since <= t.date \
          ORDER BY d.since DESC LIMIT 1)"
    };
}

/// The category of a transaction `t`: the user's choice for it alone, else its merchant's default,
/// else the sources'.
macro_rules! category {
    () => {
        concat!(
            "COALESCE(t.user_category_id, ",
            default_category!(),
            ", t.category_id)"
        )
    };
}
pub(super) const CATEGORY: &str = category!();

/// Whether a transaction `t` is an internal transfer. The user's word wins.
macro_rules! transfer {
    () => {
        "COALESCE(t.user_transfer, t.transfer)"
    };
}
pub(super) const TRANSFER: &str = transfer!();

/// The envelope that holds the money for the card `$account`'s bill on the day of a transaction `t`.
macro_rules! card_envelope {
    ($account:literal) => {
        concat!(
            "(SELECT cd.envelope_id FROM card_envelopes cd WHERE cd.account_id = ",
            $account,
            " AND cd.since < t.date ORDER BY cd.since DESC LIMIT 1)"
        )
    };
}
/// That of the card that `t` was made with. A payment to the card has none: it comes out on the paying side.
pub(super) const CARD_ENVELOPE: &str = concat!(
    "CASE WHEN NOT (",
    transfer!(),
    " AND t.amount_cents > 0) THEN ",
    card_envelope!("t.account_id"),
    " END"
);

/// The envelope of a transaction `t`: the user's choice for it alone, else its merchant's on its day,
/// else its category's, else Beacon's bucket. Merchants and categories have no say in transfers: a
/// card's purchases count, so its bill doesn't. Money that goes to a card comes out of the card's.
macro_rules! envelope {
    () => {
        concat!(
            "COALESCE(t.user_envelope_id, CASE WHEN NOT ",
            transfer!(),
            " THEN COALESCE((SELECT me.envelope_id FROM merchant_envelopes me \
               WHERE me.merchant_id = COALESCE(t.user_merchant_id, t.merchant_id) AND me.since <= t.date \
               ORDER BY me.since DESC LIMIT 1), (SELECT ce.envelope_id FROM category_envelopes ce \
               WHERE ce.category_id = ",
            category!(),
            " AND ce.since <= t.date ORDER BY ce.since DESC LIMIT 1)) \
               WHEN t.amount_cents < 0 THEN ",
            card_envelope!("(SELECT o.account_id FROM transactions o WHERE o.id = t.transfer_with)"),
            " END, t.envelope_id)"
        )
    };
}
pub(super) const ENVELOPE: &str = envelope!();

/// Transactions with the user's edits applied. Its parameters, `?1` and `?2`, are the user and
/// whether sandbox accounts show.
const LEDGER: &str = concat!(
    "FROM transactions t \
     JOIN accounts acc ON acc.id = t.account_id \
     LEFT JOIN merchants m ON m.id = COALESCE(t.user_merchant_id, t.merchant_id) \
     LEFT JOIN categories c ON c.id = ",
    category!(),
    " LEFT JOIN envelopes e ON e.id = ",
    envelope!(),
    " WHERE t.user_id = ?1 AND t.live = 1 AND acc.sandbox <= ?2"
);

/// Whether a transaction of [`LEDGER`] counts in reports.
fn counted() -> String {
    format!("NOT t.exempt AND NOT {TRANSFER}")
}

/// Whether a transaction is in a period, `YYYY` or `YYYY-MM`. Every one is in the empty period.
const IN_PERIOD: &str = "instr(t.date, ?) = 1";

/// A logo belongs to what its source calls the merchant, so it follows the merchant here to every
/// transaction, whoever reported it. The user is `?1`.
const LOGOS: &str = "\
    FROM transaction_reports r \
    JOIN aliases a ON a.user_id = r.user_id AND a.source = r.source AND a.kind = 'merchant' \
        AND a.external_key = r.merchant_key \
    WHERE r.user_id = ?1 AND r.logo_url IS NOT NULL";

/// When the user chose the logo of the merchant whose id is `id`; empty if a source sent it, and NULL
/// without one. The user is `?1`. [`logo`] reads it.
fn logo_since(id: &str) -> String {
    format!(
        "COALESCE((SELECT saved_at FROM merchant_logos WHERE merchant_id = {id}), \
         CASE WHEN {id} IN (SELECT a.target_id {LOGOS}) THEN '' END)"
    )
}

fn logo(merchant_id: &str, since: Option<String>) -> Option<Logo> {
    let since = since?;
    let url = format!("/api/labels/merchants/{merchant_id}/logo");
    Some(if since.is_empty() {
        Logo { url, chosen: false }
    } else {
        Logo {
            url: format!("{url}?since={since}"),
            chosen: true,
        }
    })
}

/// The note of a transaction of [`LEDGER`]: the user's, else the sources', else what a store's email said
/// was bought. The user clears it with an empty one.
const NOTE: &str = "COALESCE(t.user_note, t.note, \
    (SELECT group_concat(p.description, '; ') FROM purchases p \
     WHERE p.transaction_id = t.id OR p.second_transaction_id = t.id))";

fn columns() -> String {
    format!(
        "t.id, t.date, t.amount_cents, t.pending, \
         COALESCE(t.user_description, m.name, t.description), {NOTE}, acc.name, \
         m.id, m.name, c.id, c.name, e.id, e.name, \
         CASE WHEN c.id IS NULL THEN (SELECT r.category_key FROM transaction_reports r \
             WHERE r.transaction_id = t.id AND r.source = 'plaid' AND r.removed_at IS NULL \
             ORDER BY r.id DESC LIMIT 1) END, \
         t.user_description, t.user_note, t.user_merchant_id, t.user_category_id, t.user_envelope_id, \
         t.time, {}, t.exempt, \
         {TRANSFER}, t.user_transfer, (SELECT a.name FROM transactions o JOIN accounts a ON a.id = o.account_id \
             WHERE o.id = t.transfer_with AND {TRANSFER})",
        logo_since("m.id")
    )
}

/// The label whose id is in column `i` and its name in the next, if there is one.
pub(super) fn label(r: &Row, i: usize) -> Res<Option<LabelRef>> {
    Ok(match (r.opt_str(i)?, r.opt_str(i + 1)?) {
        (Some(id), Some(name)) => Some(LabelRef { id, name }),
        _ => None,
    })
}

fn transaction(r: &Row) -> Res<Transaction> {
    let merchant = label(r, 7)?;
    let since = r.opt_str(20)?;
    Ok(Transaction {
        id: r.str(0)?,
        date: r.str(1)?,
        amount_cents: r.i64(2)?,
        pending: r.bool(3)?,
        description: r.str(4)?,
        note: r.opt_str(5)?.filter(|n| !n.is_empty()),
        account: r.str(6)?,
        logo: merchant.as_ref().and_then(|m| logo(&m.id, since)),
        merchant,
        category: label(r, 9)?,
        envelope: label(r, 11)?,
        plaid_category: r.opt_str(13)?,
        edits: Edits {
            description: r.opt_str(14)?,
            note: r.opt_str(15)?,
            merchant_id: r.opt_str(16)?,
            category_id: r.opt_str(17)?,
            envelope_id: r.opt_str(18)?,
            exempt: r.bool(21)?,
            transfer: r.opt_i64(23)?.map(|v| v != 0),
        },
        time: r.opt_str(19)?,
        transfer: r.bool(22)?,
        transfer_account: r.opt_str(24)?,
    })
}

/// Work out every transaction of the user from its reports. Plaid decides the facts, because it
/// follows a transaction as it changes; Beacon decides the descriptions and labels, because the user
/// corrected them there. The day is the earliest that any report gave, also a pending one that has
/// posted since: that's when the user paid, and some banks only tell Plaid when it posted.
fn resolve(user_id: &str) -> Vec<Stmt> {
    let report = "FROM transaction_reports r WHERE r.transaction_id = transactions.id AND r.removed_at IS NULL";
    let label = |kind: &str| {
        format!(
            "(SELECT a.target_id FROM transaction_reports r JOIN aliases a ON a.user_id = r.user_id \
             AND a.source = r.source AND a.kind = '{kind}' AND a.external_key = r.{kind}_key \
             WHERE r.transaction_id = transactions.id AND r.removed_at IS NULL \
             ORDER BY r.source = 'beacon' DESC, r.id DESC LIMIT 1)"
        )
    };
    let merchant = label("merchant");
    // When most of a merchant's transactions turn out to be another one's, because Beacon renamed it
    // or taught us what Plaid's is called, what the user chose for it goes along: its rows in `table`,
    // with these `columns`. One that has its own keeps them.
    let moved = |table: &str| {
        format!(
            "SELECT merchant_id AS was, now, n FROM ( \
               SELECT merchant_id, {merchant} AS now, COUNT(*) AS n, \
                 SUM(COUNT(*)) OVER (PARTITION BY merchant_id) AS total \
               FROM transactions WHERE user_id = ?1 AND live = 1 \
                 AND merchant_id IN (SELECT merchant_id FROM {table} WHERE user_id = ?1) \
               GROUP BY 1, 2) \
             WHERE now <> merchant_id AND n * 2 > total"
        )
    };
    let follow = |table: &str, columns: &str| {
        format!(
            "INSERT INTO {table} (user_id, merchant_id, {columns}) \
             SELECT user_id, moved.now, {columns} FROM {table} d JOIN ( \
               SELECT was, now, MAX(n) FROM ({}) \
               WHERE now NOT IN (SELECT merchant_id FROM {table} WHERE user_id = ?1) \
               GROUP BY now) moved ON moved.was = d.merchant_id \
             WHERE d.user_id = ?1",
            moved(table)
        )
    };
    [
        format!("UPDATE transactions SET live = EXISTS (SELECT 1 {report}) WHERE user_id = ?1"),
        follow("merchant_defaults", "since, category_id"),
        follow("merchant_logos", "image, saved_at"),
        follow("merchant_envelopes", "since, envelope_id"),
        // So that its deposits still fund the envelopes.
        format!(
            "UPDATE funding_schedules SET merchant_id = moved.now FROM ({}) moved \
             WHERE user_id = ?1 AND merchant_id = moved.was",
            moved("funding_schedules")
        ),
        format!(
            "UPDATE transactions SET \
             (date, time) = (SELECT r.date, r.time FROM transaction_reports r WHERE r.transaction_id = transactions.id \
                ORDER BY r.date, r.time IS NULL, r.id DESC LIMIT 1), \
             (posted_date, amount_cents, pending) = (SELECT r.posted_date, r.amount_cents, r.pending \
                {report} ORDER BY r.source = 'plaid' DESC, r.id DESC LIMIT 1), \
             (description, note) = (SELECT r.description, r.note \
                {report} ORDER BY r.source = 'beacon' DESC, r.id DESC LIMIT 1), \
             merchant_id = {merchant}, category_id = {}, envelope_id = {} \
             WHERE user_id = ?1 AND live = 1",
            label("category"),
            label("envelope"),
        ),
    ]
    .into_iter()
    .map(|sql| Stmt::new(sql, params![user_id]))
    .collect()
}

/// Learn what Plaid's merchants and categories are called here, from the transactions Beacon
/// reported too: whatever most of them have. So a new transaction only Plaid has reported is filed
/// like the older ones.
fn learn(user_id: &str) -> Vec<Stmt> {
    let mut stmts = vec![Stmt::new(
        "DELETE FROM aliases WHERE user_id = ? AND source = 'plaid' AND kind = 'category'",
        params![user_id],
    )];
    for kind in ["merchant", "category"] {
        stmts.push(Stmt::new(
            format!(
                "INSERT INTO aliases (user_id, source, kind, external_key, target_id) \
                 SELECT ?, 'plaid', '{kind}', external_key, target_id FROM ( \
                   SELECT p.{kind}_key AS external_key, COALESCE(t.user_{kind}_id, a.target_id) AS target_id, \
                     COUNT(*) AS n, SUM(COUNT(*)) OVER (PARTITION BY p.{kind}_key) AS total \
                   FROM transaction_reports p \
                   JOIN transactions t ON t.id = p.transaction_id \
                   JOIN transaction_reports b ON b.transaction_id = p.transaction_id \
                     AND b.source = 'beacon' AND b.removed_at IS NULL \
                   JOIN aliases a ON a.user_id = b.user_id AND a.source = 'beacon' AND a.kind = '{kind}' \
                     AND a.external_key = b.{kind}_key \
                   WHERE p.user_id = ? AND p.source = 'plaid' AND p.removed_at IS NULL \
                     AND p.{kind}_key IS NOT NULL \
                   GROUP BY 1, 2) \
                 WHERE n * 2 > total \
                 ON CONFLICT DO UPDATE SET target_id = excluded.target_id"
            ),
            params![user_id, user_id],
        ));
    }
    stmts
}

/// Make sure a source's name for a merchant or envelope means one of ours: the one it already means,
/// else the one with the same name, else a new one.
fn name_label(user_id: &str, source: &str, kind: LabelKind, label: &Named) -> [Stmt; 2] {
    let (table, alias, _) = table(kind);
    [
        Stmt::new(
            format!(
                "INSERT INTO {table} (id, user_id, name) SELECT ?, ?, ? WHERE NOT EXISTS \
                 (SELECT 1 FROM aliases WHERE user_id = ? AND source = ? AND kind = '{alias}' AND external_key = ?) \
                 ON CONFLICT DO NOTHING"
            ),
            params![id(), user_id, &label.name, user_id, source, &label.key],
        ),
        Stmt::new(
            format!(
                "INSERT INTO aliases (user_id, source, kind, external_key, target_id) \
                 SELECT user_id, ?, '{alias}', ?, id FROM {table} WHERE user_id = ? AND name = ? \
                 ON CONFLICT DO NOTHING"
            ),
            params![source, &label.key, user_id, &label.name],
        ),
    ]
}

fn name_category(
    user_id: &str,
    source: &str,
    key: &str,
    (folder, name): &(String, String),
) -> [Stmt; 2] {
    [
        Stmt::new(
            "INSERT INTO categories (id, user_id, folder, name) SELECT ?, ?, ?, ? WHERE NOT EXISTS \
             (SELECT 1 FROM aliases WHERE user_id = ? AND source = ? AND kind = 'category' AND external_key = ?) \
             ON CONFLICT DO NOTHING",
            params![id(), user_id, folder, name, user_id, source, key],
        ),
        Stmt::new(
            "INSERT INTO aliases (user_id, source, kind, external_key, target_id) \
             SELECT user_id, ?, 'category', ?, id FROM categories WHERE user_id = ? AND folder = ? AND name = ? \
             ON CONFLICT DO NOTHING",
            params![source, key, user_id, folder, name],
        ),
    ]
}

impl Database {
    // ---- importing --------------------------------------------------------------------------

    /// Take in what a source delivered. If it has an account that isn't assigned to one of ours, the
    /// account is remembered for the user to assign and nothing else is stored.
    ///
    /// A newer Beacon export doesn't change the accounts that Plaid reports by now. The first one does: it
    /// has the years before Plaid's.
    pub async fn take_in(&self, user_id: &str, mut delivery: Delivery<'_>) -> Res<Imported> {
        let _one_at_a_time = self.writing.lock().await;
        let source = delivery.source;
        self.exec(
            delivery
                .accounts
                .iter()
                .map(|a| {
                    Stmt::new(
                        "INSERT INTO account_sources (id, user_id, source, external_key, name, institution, type, mask, sandbox, item_id) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                         ON CONFLICT (user_id, source, external_key) DO UPDATE SET item_id = excluded.item_id",
                        params![
                            id(), user_id, source, &a.external_key, &a.name, a.institution.as_ref(),
                            a.kind.as_ref(), a.mask.as_ref(), delivery.sandbox, delivery.cursor.map(|(item, _)| item)
                        ],
                    )
                })
                .collect(),
        )
        .await?;
        // The source's name for an account -> (its row, our account).
        let mut accounts = HashMap::new();
        // The source's name for an account that's left out -> ours.
        let mut covered = HashMap::new();
        for r in self
            .db
            .query(Stmt::new(
                "SELECT s.external_key, s.id, s.account_id, a.name, s.source = 'beacon' \
                   AND EXISTS (SELECT 1 FROM transaction_reports r WHERE r.account_source_id = s.id) \
                   AND EXISTS (SELECT 1 FROM account_sources p JOIN transaction_reports r ON r.account_source_id = p.id \
                     WHERE p.account_id = s.account_id AND p.source = 'plaid') \
                 FROM account_sources s LEFT JOIN accounts a ON a.id = s.account_id \
                 WHERE s.user_id = ? AND s.source = ?",
                params![user_id, source],
            ))
            .await?
        {
            let key = r.str(0)?;
            if r.bool(4)? {
                covered.insert(key.clone(), r.str(3)?);
            }
            accounts.insert(key, (r.str(1)?, r.opt_str(2)?));
        }
        if delivery
            .accounts
            .iter()
            .any(|a| accounts.get(&a.external_key).is_none_or(|a| a.1.is_none()))
        {
            return Ok(Imported {
                needs_accounts: true,
                ..Default::default()
            });
        }

        delivery
            .reports
            .retain(|r| !covered.contains_key(&r.account_key));
        let mut by_account: HashMap<&str, Vec<&NewReport>> = HashMap::new();
        for r in &delivery.reports {
            by_account.entry(&r.account_key).or_default().push(r);
        }
        let mut done = Imported {
            left_out: delivery
                .accounts
                .iter()
                .filter_map(|a| covered.get(&a.external_key).cloned())
                .collect(),
            ..Default::default()
        };
        let mut stmts = Self::label_stmts(user_id, source, &delivery.reports);
        // Where the reports we already had are in `stmts`.
        let mut seen_at = vec![];
        for (key, reports) in by_account {
            let Some((account_source, Some(account))) = accounts.get(key) else {
                return Err(StoreError::NotFound);
            };
            let known = self.known_reports(user_id, account_source).await?;
            let (seen, new): (Vec<&NewReport>, Vec<&NewReport>) = reports
                .into_iter()
                .partition(|r| known.contains_key(&r.external_id));
            for r in seen {
                seen_at.push(stmts.len());
                stmts.push(save_report(
                    user_id,
                    source,
                    account_source,
                    &known[&r.external_id],
                    r,
                ));
            }
            // A posted transaction joins its pending one, so the user's edits stay with it.
            let (replacing, new): (Vec<&NewReport>, Vec<&NewReport>) = new
                .into_iter()
                .partition(|r| r.replaces.as_ref().is_some_and(|p| known.contains_key(p)));
            let mut replaced = HashSet::new();
            for r in replacing {
                let transaction = &known[r.replaces.as_ref().expect("partitioned on it")];
                replaced.insert(transaction.clone());
                stmts.push(save_report(user_id, source, account_source, transaction, r));
                done.updated += 1;
            }

            // Plaid can't always say which pending one it was. Settled ones choose first, and also from
            // those that disappeared in an earlier fetch.
            let (pending, posted): (Vec<&NewReport>, Vec<&NewReport>) =
                new.into_iter().partition(|r| r.pending);
            let (mut unsettled, mut entries_left) = (vec![], vec![]);
            for (new, earlier) in [(posted, true), (pending, false)] {
                let entries: Vec<Entry> = new
                    .iter()
                    .map(|r| {
                        Ok(Entry {
                            day: need_day(&r.date)?,
                            amount_cents: r.amount_cents,
                            texts: texts(&r.raw_description, r.name.as_deref()),
                        })
                    })
                    .collect::<Res<_>>()?;
                let removed = &delivery.removed;
                let (was, withdrawn) = self
                    .withdrawn(user_id, account_source, removed, earlier, &replaced)
                    .await?;
                let settled = matching::settled(&entries, &withdrawn);
                for ((r, entry), found) in new.into_iter().zip(entries).zip(settled) {
                    if let Some(o) = found {
                        stmts.push(save_report(user_id, source, account_source, &was[o], r));
                        replaced.insert(was[o].clone());
                        done.updated += 1;
                    } else {
                        unsettled.push(r);
                        entries_left.push(entry);
                    }
                }
            }

            // What a new charge could be the same purchase as, though it's another transaction: a pending one that
            // is gone, and that the user was notified about.
            let mut gone = vec![];
            // An account's first transactions are its history.
            let notify = source == PLAID && !delivery.sandbox && !known.is_empty();
            if notify && !unsettled.is_empty() {
                let queued = self.queued_charges(user_id).await?;
                let removed = &delivery.removed;
                let (ids, entries) = self
                    .withdrawn(user_id, account_source, removed, true, &replaced)
                    .await?;
                gone.extend(ids.into_iter().zip(entries));
                gone.retain(|(id, _)| queued.contains(id));
            }

            let (ids, old) = self.matchable(user_id, account, account_source).await?;
            for ((r, entry), found) in unsettled
                .iter()
                .zip(&entries_left)
                .zip(matching::pair(&entries_left, &old))
            {
                let transaction = match found {
                    Some(o) => {
                        done.matched += 1;
                        ids[o].clone()
                    }
                    None => {
                        done.added += 1;
                        let t = id();
                        stmts.push(Stmt::new(
                            "INSERT INTO transactions (id, user_id, account_id, date, amount_cents, description) \
                             VALUES (?, ?, ?, ?, ?, ?)",
                            params![&t, user_id, account, &r.date, r.amount_cents, &r.description],
                        ));
                        if notify && r.amount_cents < 0 {
                            let same =
                                |(_, was): &(String, Entry)| matching::same_purchase(entry, was);
                            stmts.push(match gone.iter().position(same) {
                                Some(i) => move_charge(user_id, &gone.remove(i).0, &t),
                                None => queue_charge(user_id, &t, &r.date),
                            });
                        }
                        t
                    }
                };
                stmts.push(save_report(
                    user_id,
                    source,
                    account_source,
                    &transaction,
                    r,
                ));
            }
        }
        for r in &delivery.removed {
            stmts.push(Stmt::new(
                format!(
                    "UPDATE transaction_reports SET removed_at = {NOW} \
                     WHERE user_id = ? AND source = ? AND external_id = ? AND removed_at IS NULL"
                ),
                params![user_id, source, r],
            ));
        }
        if let Some((item, cursor)) = delivery.cursor {
            stmts.push(Stmt::new(
                "UPDATE plaid_items SET sync_cursor = ? WHERE id = ? AND user_id = ?",
                params![cursor, item, user_id],
            ));
        }
        stmts.extend(learn(user_id));
        stmts.extend(resolve(user_id));
        let changed = self.exec(stmts).await?;
        self.find_transfers(user_id).await?;
        self.match_purchases(user_id).await?;
        self.fund(user_id).await?;
        done.updated += seen_at.into_iter().filter(|i| changed[*i] > 0).count();
        Ok(done)
    }

    /// Work out which of the user's transactions are internal transfers, from what the sources say and
    /// the user's own answers. Call it after a change to either, holding `writing`. It's apart from that
    /// change's batch, because it reads the result; if the server stops in between, `open` does it.
    pub(super) async fn find_transfers(&self, user_id: &str) -> Res<()> {
        // What the user says isn't one can't be another's other side either.
        let mut stmts = vec![Stmt::new(
            "UPDATE transactions SET transfer = 0, transfer_with = NULL \
             WHERE user_id = ? AND transfer = 1 AND (live = 0 OR user_transfer = 0)",
            params![user_id],
        )];
        // Made-up accounts have no transfers with real ones.
        for sandbox in [false, true] {
            // Each one's id, and what's stored.
            let mut stored = Vec::<(String, bool, Option<String>)>::new();
            let mut entries = Vec::<transfers::Entry>::new();
            for r in self
                .db
                .query(Stmt::new(
                    "SELECT t.id, t.transfer, t.transfer_with, t.account_id, t.date, t.amount_cents, t.user_transfer, \
                       r.raw_description, CASE WHEN r.source = 'plaid' THEN r.category_key END \
                     FROM transactions t JOIN accounts a ON a.id = t.account_id \
                     JOIN transaction_reports r ON r.transaction_id = t.id AND r.removed_at IS NULL \
                     WHERE t.user_id = ? AND a.sandbox = ? AND t.live = 1 AND t.user_transfer IS NOT 0 ORDER BY t.id",
                    params![user_id, sandbox],
                ))
                .await?
            {
                let id = r.str(0)?;
                let amount_cents = r.i64(5)?;
                let mut clue = transfers::clue(amount_cents, &r.str(7)?, r.opt_str(8)?.as_deref());
                if r.opt_i64(6)?.is_some() {
                    clue = clue.max(Clue::Sure);
                }
                if stored.last().is_some_and(|(last, ..)| *last == id) {
                    let entry = entries.last_mut().expect("one per id");
                    entry.clue = entry.clue.max(clue);
                    continue;
                }
                stored.push((id, r.bool(1)?, r.opt_str(2)?));
                entries.push(transfers::Entry {
                    account: r.str(3)?,
                    day: need_day(&r.str(4)?)?,
                    amount_cents,
                    clue,
                });
            }
            for ((id, was, was_with), (is, with)) in stored.iter().zip(transfers::find(&entries)) {
                let with = with.map(|other| &stored[other].0);
                if (*was, was_with.as_ref()) != (is, with) {
                    stmts.push(Stmt::new(
                        "UPDATE transactions SET transfer = ?, transfer_with = ? WHERE id = ? AND user_id = ?",
                        params![is, with, id, user_id],
                    ));
                }
            }
        }
        self.exec(stmts).await?;
        Ok(())
    }

    fn label_stmts(user_id: &str, source: &str, reports: &[NewReport]) -> Vec<Stmt> {
        let mut stmts = vec![];
        for (kind, labels) in [
            (
                LabelKind::Merchants,
                reports
                    .iter()
                    .filter_map(|r| r.merchant.as_ref())
                    .collect::<HashSet<_>>(),
            ),
            (
                LabelKind::Envelopes,
                reports.iter().filter_map(|r| r.envelope.as_ref()).collect(),
            ),
        ] {
            for label in labels {
                stmts.extend(name_label(user_id, source, kind, label));
            }
        }
        let categories: HashSet<_> = reports.iter().filter_map(|r| r.category.as_ref()).collect();
        for c in categories {
            if let Some(names) = &c.folder_and_name {
                stmts.extend(name_category(user_id, source, &c.key, names));
            }
        }
        stmts
    }

    /// The transaction of each report this source account has made, by the source's id.
    async fn known_reports(
        &self,
        user_id: &str,
        account_source: &str,
    ) -> Res<HashMap<String, String>> {
        self.db
            .query(Stmt::new(
                "SELECT external_id, transaction_id FROM transaction_reports WHERE user_id = ? AND account_source_id = ?",
                params![user_id, account_source],
            ))
            .await?
            .iter()
            .map(|r| Ok((r.str(0)?, r.str(1)?)))
            .collect()
    }

    /// This source account's pending transactions that are among `removed` and not `replaced`. With
    /// `earlier`, also those that disappeared before and that nothing replaced.
    ///
    /// Not a deposit whose funding another one took over (`fund`), as its settled copy: a report that
    /// joins it now is the next deposit, and it has to fund.
    async fn withdrawn(
        &self,
        user_id: &str,
        account_source: &str,
        removed: &[String],
        earlier: bool,
        replaced: &HashSet<String>,
    ) -> Res<(Vec<String>, Vec<Entry>)> {
        let (mut ids, mut entries) = (vec![], vec![]);
        for r in self
            .db
            .query(Stmt::new(
                "SELECT r.external_id, r.transaction_id, r.date, r.amount_cents, r.raw_description, \
                   json_extract(r.payload, '$.name'), r.removed_at IS NOT NULL \
                 FROM transaction_reports r JOIN transactions t ON t.id = r.transaction_id \
                 WHERE r.user_id = ? AND r.account_source_id = ? AND r.pending = 1 AND (r.removed_at IS NULL \
                   OR (? AND t.live = 0 AND NOT EXISTS (SELECT 1 FROM funding_deposits d \
                     JOIN fundings f ON f.schedule_id = d.schedule_id AND f.date = d.date \
                     WHERE d.transaction_id = t.id AND f.transaction_id <> t.id))) ORDER BY r.id",
                params![user_id, account_source, earlier],
            ))
            .await?
        {
            let transaction = r.str(1)?;
            let withdrawn = r.bool(6)? || removed.contains(&r.str(0)?);
            if withdrawn && !replaced.contains(&transaction) && !ids.contains(&transaction) {
                ids.push(transaction);
                entries.push(Entry {
                    day: need_day(&r.str(2)?)?,
                    amount_cents: r.i64(3)?,
                    texts: texts(&r.str(4)?, r.opt_str(5)?.as_deref()),
                });
            }
        }
        Ok((ids, entries))
    }

    /// The account's transactions that this source account hasn't reported.
    async fn matchable(
        &self,
        user_id: &str,
        account: &str,
        account_source: &str,
    ) -> Res<(Vec<String>, Vec<Entry>)> {
        let (mut ids, mut entries) = (vec![], Vec::<Entry>::new());
        for r in self
            .db
            .query(Stmt::new(
                "SELECT t.id, t.date, t.amount_cents, r.raw_description, \
                   CASE WHEN r.source = 'plaid' THEN json_extract(r.payload, '$.name') END \
                 FROM transactions t JOIN transaction_reports r ON r.transaction_id = t.id AND r.removed_at IS NULL \
                 WHERE t.user_id = ? AND t.account_id = ? AND t.live = 1 AND NOT EXISTS \
                   (SELECT 1 FROM transaction_reports x WHERE x.transaction_id = t.id AND x.account_source_id = ?) \
                 ORDER BY t.id",
                params![user_id, account, account_source],
            ))
            .await?
        {
            let id = r.str(0)?;
            let texts = texts(&r.str(3)?, r.opt_str(4)?.as_deref());
            if ids.last() == Some(&id) {
                entries.last_mut().expect("one per id").texts.extend(texts);
                continue;
            }
            entries.push(Entry {
                day: need_day(&r.str(1)?)?,
                amount_cents: r.i64(2)?,
                texts,
            });
            ids.push(id);
        }
        Ok((ids, entries))
    }

    // ---- accounts ---------------------------------------------------------------------------

    pub async fn accounts(&self, user_id: &str, sandbox: bool) -> Res<Vec<Account>> {
        self.db
            .query(Stmt::new(
                format!(
                    "SELECT a.id, a.name, a.institution, a.mask, \
                     (SELECT COUNT(*) FROM transactions t WHERE t.user_id = a.user_id AND t.account_id = a.id AND t.live = 1), {KIND}, \
                     e.id, e.name, a.pending_taken_out FROM accounts a LEFT JOIN envelopes e ON e.id = \
                       (SELECT cd.envelope_id FROM card_envelopes cd WHERE cd.account_id = a.id ORDER BY cd.since DESC LIMIT 1) \
                     WHERE a.user_id = ? AND a.sandbox <= ? ORDER BY a.institution, a.name, a.id"
                ),
                params![user_id, sandbox],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(Account {
                    id: r.str(0)?,
                    name: r.str(1)?,
                    institution: r.opt_str(2)?,
                    mask: r.opt_str(3)?,
                    kind: kind(&r.str(5)?),
                    pending_taken_out: r.bool(8)?,
                    envelope: label(r, 6)?,
                    transactions: r.u64(4)?,
                })
            })
            .collect()
    }

    /// Accounts at a source that wait for the user to say which of ours they are. A made-up account
    /// can only be another made-up one.
    pub async fn unassigned_accounts(
        &self,
        user_id: &str,
        sandbox: bool,
    ) -> Res<Vec<UnassignedAccount>> {
        let real = self.accounts(user_id, false).await?;
        let all = self.accounts(user_id, true).await?;
        self.db
            .query(Stmt::new(
                "SELECT s.id, s.source, s.name, s.institution, s.mask, s.sandbox, \
                 (SELECT o.account_id FROM account_sources o WHERE o.user_id = s.user_id AND o.source = s.source \
                    AND o.sandbox = s.sandbox AND o.account_id IS NOT NULL AND o.name = s.name \
                    AND o.institution IS s.institution AND o.mask = s.mask ORDER BY o.id LIMIT 1) \
                 FROM account_sources s \
                 WHERE s.user_id = ? AND s.sandbox <= ? AND s.account_id IS NULL ORDER BY s.institution, s.name, s.id",
                params![user_id, sandbox],
            ))
            .await?
            .iter()
            .map(|r| {
                let choices = if r.bool(5)? {
                    all.iter().filter(|a| !real.contains(a)).cloned().collect()
                } else {
                    real.clone()
                };
                Ok(UnassignedAccount {
                    id: r.str(0)?,
                    source: r.str(1)?,
                    name: r.str(2)?,
                    institution: r.opt_str(3)?,
                    mask: r.opt_str(4)?,
                    choices,
                    suggested: r.opt_str(6)?,
                })
            })
            .collect()
    }

    /// Say which of our accounts each source account is. One that already has an answer keeps it.
    pub async fn assign_accounts(&self, user_id: &str, assign: &[AssignAccount]) -> Res<()> {
        let mut stmts = vec![];
        for a in assign {
            let account = match &a.account_id {
                Some(existing) => existing.clone(),
                None => {
                    let new = id();
                    stmts.push(Stmt::new(
                        "INSERT INTO accounts (id, user_id, name, institution, type, mask, sandbox) \
                         SELECT ?, user_id, name, institution, type, mask, sandbox FROM account_sources \
                         WHERE id = ? AND user_id = ? AND account_id IS NULL",
                        params![&new, &a.id, user_id],
                    ));
                    new
                }
            };
            stmts.push(Stmt::new(
                "UPDATE account_sources SET account_id = ? WHERE id = ? AND user_id = ? AND account_id IS NULL \
                 AND EXISTS (SELECT 1 FROM accounts a WHERE a.id = ? AND a.user_id = account_sources.user_id \
                   AND a.sandbox = account_sources.sandbox)",
                params![&account, &a.id, user_id, &account],
            ));
        }
        let changed = self.exec(stmts).await?;
        if changed.contains(&0) {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    // ---- merchants, categories and envelopes --------------------------------------------------

    pub async fn labels(&self, user_id: &str, kind: LabelKind, sandbox: bool) -> Res<Vec<Label>> {
        let (table, _, column) = table(kind);
        let (folder, last_set_at, order) = match kind {
            LabelKind::Categories => ("l.folder", "l.last_set_at", "l.folder, l.name"),
            LabelKind::Envelopes => ("l.group_name", "NULL", "l.name"),
            LabelKind::Merchants => ("NULL", "NULL", "l.name"),
        };
        let label = match kind {
            LabelKind::Merchants => format!("COALESCE(t.user_{column}, t.{column})"),
            LabelKind::Categories => CATEGORY.into(),
            LabelKind::Envelopes => ENVELOPE.into(),
        };
        let archived = if kind == LabelKind::Envelopes {
            "l.archived"
        } else {
            "0"
        };
        let since = if kind == LabelKind::Merchants {
            logo_since("l.id")
        } else {
            "NULL".into()
        };
        self.db
            .query(Stmt::new(
                format!(
                    "SELECT l.id, l.name, {folder}, COALESCE(s.n, 0), COALESCE(s.total, 0), {since}, {last_set_at}, {archived} FROM {table} l \
                     LEFT JOIN (SELECT {label} AS label, COUNT(*) AS n, SUM(t.amount_cents) AS total \
                       FROM transactions t JOIN accounts a ON a.id = t.account_id \
                       WHERE t.user_id = ?1 AND t.live = 1 AND a.sandbox <= ?2 GROUP BY 1) s ON s.label = l.id \
                     WHERE l.user_id = ?1 ORDER BY {order}"
                ),
                params![user_id, sandbox],
            ))
            .await?
            .iter()
            .map(|r| {
                let id = r.str(0)?;
                Ok(Label {
                    logo: logo(&id, r.opt_str(5)?),
                    id,
                    name: r.str(1)?,
                    folder: r.opt_str(2)?,
                    transactions: r.u64(3)?,
                    total_cents: r.i64(4)?,
                    last_set_at: r.opt_str(6)?,
                    archived: r.bool(7)?,
                })
            })
            .collect()
    }

    /// The logo the user chose for a merchant, in base64.
    pub async fn chosen_logo(&self, user_id: &str, merchant_id: &str) -> Res<Option<String>> {
        self.q1(Stmt::new(
            "SELECT image FROM merchant_logos WHERE user_id = ? AND merchant_id = ?",
            params![user_id, merchant_id],
        ))
        .await?
        .map(|r| Ok(r.str(0)?))
        .transpose()
    }

    /// Give a merchant the logo the user chose, in base64, or with `None` go back to the source's.
    /// Returns the merchant's logo from now on.
    pub async fn choose_logo(
        &self,
        user_id: &str,
        merchant_id: &str,
        image: Option<&str>,
    ) -> Res<Option<Logo>> {
        self.exec(vec![match image {
            Some(image) => Stmt::new(
                "INSERT INTO merchant_logos (merchant_id, user_id, image) \
                 SELECT id, user_id, ? FROM merchants WHERE id = ? AND user_id = ? \
                 ON CONFLICT DO UPDATE SET image = excluded.image, saved_at = excluded.saved_at",
                params![image, merchant_id, user_id],
            ),
            None => Stmt::new(
                "DELETE FROM merchant_logos WHERE merchant_id = ? AND user_id = ?",
                params![merchant_id, user_id],
            ),
        }])
        .await?;
        let r = self
            .q1(Stmt::new(
                format!(
                    "SELECT {} FROM merchants m WHERE m.user_id = ?1 AND m.id = ?2",
                    logo_since("m.id")
                ),
                params![user_id, merchant_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(logo(merchant_id, r.opt_str(0)?))
    }

    pub async fn merchant_name(&self, user_id: &str, merchant_id: &str) -> Res<String> {
        let r = self
            .q1(Stmt::new(
                "SELECT name FROM merchants WHERE user_id = ? AND id = ?",
                params![user_id, merchant_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(r.str(0)?)
    }

    /// The latest logo a source sent for a merchant: its address, and the image in base64 if it's
    /// saved. A saved one goes first, so a new address that can't be fetched doesn't hide the old.
    pub async fn logo(
        &self,
        user_id: &str,
        merchant_id: &str,
    ) -> Res<Option<(String, Option<String>)>> {
        self.q1(Stmt::new(
            format!(
                "SELECT r.logo_url, (SELECT l.image FROM logos l WHERE l.user_id = ?1 AND l.url = r.logo_url) AS image \
                 {LOGOS} AND a.target_id = ?2 ORDER BY image IS NULL, r.id DESC LIMIT 1"
            ),
            params![user_id, merchant_id],
        ))
        .await?
        .map(|r| Ok((r.str(0)?, r.opt_str(1)?)))
        .transpose()
    }

    /// Where the logos are that we haven't saved.
    pub async fn missing_logos(&self, user_id: &str) -> Res<Vec<String>> {
        self.db
            .query(Stmt::new(
                "SELECT DISTINCT logo_url FROM transaction_reports WHERE user_id = ?1 AND logo_url IS NOT NULL \
                 AND logo_url NOT IN (SELECT url FROM logos WHERE user_id = ?1)",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok(r.str(0)?))
            .collect()
    }

    /// Keep a logo's image, in base64.
    pub async fn save_logo(&self, user_id: &str, url: &str, image: &str) -> Res<()> {
        self.exec(vec![save_logo(user_id, url, image)]).await?;
        Ok(())
    }

    /// Give the merchants that Beacon reported their logos, and return how many got one.
    pub async fn take_in_beacon_logos(&self, user_id: &str, logos: &BeaconLogos) -> Res<usize> {
        let _one_at_a_time = self.writing.lock().await;
        let mut stmts: Vec<_> = logos
            .merchants
            .iter()
            .map(|(name, url)| {
                Stmt::new(
                    "UPDATE transaction_reports SET logo_url = ? \
                     WHERE user_id = ? AND source = 'beacon' AND merchant_key = ?",
                    params![url, user_id, name.trim()],
                )
            })
            .collect();
        stmts.extend(
            logos
                .images
                .iter()
                .map(|(url, image)| save_logo(user_id, url, image)),
        );
        let changed = self.exec(stmts).await?;
        let merchants = &changed[..logos.merchants.len()];
        Ok(merchants.iter().filter(|n| **n > 0).count())
    }

    /// The label with this name, made if there is none.
    pub async fn create_label(
        &self,
        user_id: &str,
        kind: LabelKind,
        label: &LabelName,
    ) -> Res<LabelRef> {
        let (table, ..) = table(kind);
        let (name, folder) = checked(kind, label)?;
        let (columns, values, same) = match folder {
            Some(_) => ("id, user_id, name, folder", "?, ?, ?, ?", " AND folder = ?"),
            None => ("id, user_id, name", "?, ?, ?", ""),
        };
        let mut insert = params![id(), user_id, name];
        let mut find = params![user_id, name];
        insert.extend(folder.map(SqlValue::from));
        find.extend(folder.map(SqlValue::from));
        self.exec(vec![Stmt::new(
            format!("INSERT INTO {table} ({columns}) VALUES ({values}) ON CONFLICT DO NOTHING"),
            insert,
        )])
        .await?;
        let r = self
            .q1(Stmt::new(
                format!("SELECT id, name FROM {table} WHERE user_id = ? AND name = ?{same}"),
                find,
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(LabelRef {
            id: r.str(0)?,
            name: r.str(1)?,
        })
    }

    pub async fn rename_label(
        &self,
        user_id: &str,
        kind: LabelKind,
        label_id: &str,
        label: &LabelName,
    ) -> Res<()> {
        let (table, ..) = table(kind);
        let (name, folder) = checked(kind, label)?;
        let (set, same) = match folder {
            Some(_) => ("name = ?, folder = ?", " AND o.folder = ?"),
            None => ("name = ?", ""),
        };
        let mut p = params![name];
        p.extend(folder.map(SqlValue::from));
        p.extend(params![label_id, user_id, name]);
        p.extend(folder.map(SqlValue::from));
        let changed = self
            .exec(vec![Stmt::new(
                format!(
                    "UPDATE {table} SET {set} WHERE id = ? AND user_id = ? AND NOT EXISTS \
                     (SELECT 1 FROM {table} o WHERE o.user_id = {table}.user_id AND o.id <> {table}.id AND o.name = ?{same})"
                ),
                p,
            )])
            .await?;
        if changed == [1] {
            return Ok(());
        }
        let exists = self
            .q1(Stmt::new(
                format!("SELECT 1 FROM {table} WHERE id = ? AND user_id = ?"),
                params![label_id, user_id],
            ))
            .await?;
        Err(match exists {
            Some(_) => StoreError::Invalid(format!("there is already one called {name}")),
            None => StoreError::NotFound,
        })
    }

    // ---- transactions -----------------------------------------------------------------------

    pub async fn transactions(
        &self,
        user_id: &str,
        sandbox: bool,
        filter: &Filter,
    ) -> Res<Transactions> {
        let mut conditions = String::new();
        let mut p = params![user_id, sandbox];
        let cards = filter.cards.as_deref() != Some("none");
        for (column, value, or) in [
            ("m.id", &filter.merchant, None),
            ("c.id", &filter.category, None),
            ("e.id", &filter.envelope, cards.then_some(CARD_ENVELOPE)),
            ("acc.id", &filter.account, None),
        ] {
            match value.as_deref() {
                None | Some("") => {}
                Some("none") => conditions.push_str(&format!(" AND {column} IS NULL")),
                Some(ids) => {
                    let ids: Vec<_> = ids.split(',').collect();
                    let marks = vec!["?"; ids.len()].join(", ");
                    let columns: Vec<_> = [Some(column), or].into_iter().flatten().collect();
                    let any = columns.iter().map(|c| format!("{c} IN ({marks})"));
                    conditions
                        .push_str(&format!(" AND ({})", any.collect::<Vec<_>>().join(" OR ")));
                    for _ in columns {
                        p.extend(ids.iter().copied().map(SqlValue::from));
                    }
                }
            }
        }
        match filter.transfer.as_deref() {
            Some("none") => conditions.push_str(&format!(" AND NOT {TRANSFER}")),
            Some("only") => conditions.push_str(&format!(" AND {TRANSFER}")),
            _ => {}
        }
        if filter.counted {
            conditions.push_str(&format!(" AND {}", counted()));
        }
        if !filter.period.is_empty() {
            conditions.push_str(&format!(" AND {IN_PERIOD}"));
            p.push(filter.period.as_str().into());
        }
        match filter.flow.as_deref() {
            Some("in") => conditions.push_str(" AND t.amount_cents > 0"),
            Some("out") => conditions.push_str(" AND t.amount_cents < 0"),
            _ => {}
        }
        let largest = match filter.sort.as_deref() {
            Some("amount") => "ABS(t.amount_cents) DESC, ",
            _ => "",
        };
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            conditions.push_str(&format!(
                " AND (instr(lower(COALESCE(t.user_description, m.name, t.description)), lower(?)) \
                 OR instr(lower(COALESCE({NOTE}, '')), lower(?)) OR EXISTS \
                 (SELECT 1 FROM transaction_reports r WHERE r.transaction_id = t.id AND instr(lower(r.raw_description), lower(?))))",
            ));
            p.extend(params![q, q, q]);
        }
        let sums = self
            .q1(Stmt::new(
                format!(
                    "SELECT COUNT(*), COALESCE(SUM(MAX(t.amount_cents, 0)), 0), COALESCE(SUM(MIN(t.amount_cents, 0)), 0) \
                     {LEDGER}{conditions}"
                ),
                p.clone(),
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        p.extend(params![PAGE, filter.offset]);
        let transactions = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT {} {LEDGER}{conditions} ORDER BY {largest}t.date DESC, t.time DESC, t.id DESC LIMIT ? OFFSET ?",
                    columns()
                ),
                p,
            ))
            .await?
            .iter()
            .map(transaction)
            .collect::<Res<_>>()?;
        Ok(Transactions {
            transactions,
            count: sums.u64(0)?,
            in_cents: sums.i64(1)?,
            out_cents: sums.i64(2)?,
        })
    }

    /// Where the money of a period came from and went, by category.
    pub async fn money_flow(&self, user_id: &str, sandbox: bool, period: &str) -> Res<MoneyFlow> {
        let flows = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT c.id, c.name, c.folder, SUM(t.amount_cents) {LEDGER} AND {} AND {IN_PERIOD} \
                     GROUP BY c.id, c.id IS NULL AND t.amount_cents > 0 \
                     HAVING SUM(t.amount_cents) <> 0 ORDER BY ABS(SUM(t.amount_cents)) DESC, c.id",
                    counted()
                ),
                params![user_id, sandbox, period],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(Flow {
                    category: label(r, 0)?,
                    folder: r.opt_str(2)?,
                    cents: r.i64(3)?,
                })
            })
            .collect::<Res<_>>()?;
        let since = self
            .q1(Stmt::new(
                format!("SELECT MIN(t.date) {LEDGER}"),
                params![user_id, sandbox],
            ))
            .await?
            .ok_or(StoreError::NotFound)?
            .opt_str(0)?;
        Ok(MoneyFlow { flows, since })
    }

    /// The user's new charges that no notification was sent for, in the order they were made.
    pub async fn untold_charges(&self, user_id: &str) -> Res<Vec<Transaction>> {
        self.db
            .query(Stmt::new(
                format!(
                    "SELECT {} {LEDGER} AND t.amount_cents < 0 AND NOT {TRANSFER} AND t.id IN \
                     (SELECT transaction_id FROM push_charges WHERE sent_at IS NULL \
                       AND queued_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 day')) \
                     ORDER BY t.date, t.time, t.id",
                    columns()
                ),
                params![user_id, false],
            ))
            .await?
            .iter()
            .map(transaction)
            .collect()
    }

    async fn transaction(&self, user_id: &str, id: &str) -> Res<Transaction> {
        let row = self
            .q1(Stmt::new(
                format!("SELECT {} {LEDGER} AND t.id = ?", columns()),
                params![user_id, true, id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        transaction(&row)
    }

    /// Replace the user's edits of a transaction.
    pub async fn edit_transaction(
        &self,
        user_id: &str,
        id: &str,
        edits: &Edits,
    ) -> Res<Transaction> {
        let _one_at_a_time = self.writing.lock().await;
        let was = self.transaction(user_id, id).await?.edits;
        let mine = |table| {
            format!("(? IS NULL OR EXISTS (SELECT 1 FROM {table} WHERE id = ? AND user_id = ?))")
        };
        let mut p = params![
            edits.description.as_ref(),
            edits.note.as_ref(),
            edits.merchant_id.as_ref(),
            edits.category_id.as_ref(),
            edits.envelope_id.as_ref(),
            edits.exempt,
            edits.transfer,
            id,
            user_id
        ];
        for label in [&edits.merchant_id, &edits.category_id, &edits.envelope_id] {
            p.extend(params![label.as_ref(), label.as_ref(), user_id]);
        }
        let changed = self
            .exec(vec![
                // Before the edit, so that only another category counts, and not saving something else
                // or keeping the one it has.
                Stmt::new(
                    format!(
                        "UPDATE categories SET last_set_at = {NOW} WHERE id = ? AND user_id = ? AND EXISTS \
                         (SELECT 1 FROM transactions t WHERE t.id = ? AND t.user_id = ? AND {CATEGORY} IS NOT ?)"
                    ),
                    params![
                        edits.category_id.as_ref(),
                        user_id,
                        id,
                        user_id,
                        edits.category_id.as_ref()
                    ],
                ),
                Stmt::new(
                format!(
                    "UPDATE transactions SET user_description = ?, user_note = ?, user_merchant_id = ?, \
                     user_category_id = ?, user_envelope_id = ?, exempt = ?, user_transfer = ? WHERE id = ? AND user_id = ? AND {} AND {} AND {}",
                    mine("merchants"),
                    mine("categories"),
                    mine("envelopes")
                ),
                p,
            )])
            .await?;
        if changed[1] == 0 {
            return Err(StoreError::NotFound);
        }
        if edits.transfer != was.transfer {
            self.find_transfers(user_id).await?;
        }
        self.fund(user_id).await?;
        self.transaction(user_id, id).await
    }

    /// The categories of the other transactions of this one's merchant.
    pub async fn merchant_categories(
        &self,
        user_id: &str,
        sandbox: bool,
        id: &str,
    ) -> Res<MerchantCategories> {
        let t = self.transaction(user_id, id).await?;
        let merchant = t.merchant.ok_or(StoreError::NotFound)?.id;
        let has_default = self
            .q1(Stmt::new(
                "SELECT 1 FROM merchant_defaults WHERE user_id = ? AND merchant_id = ? AND category_id IS NOT NULL",
                params![user_id, &merchant],
            ))
            .await?
            .is_some();
        let others = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT c.id, c.name, t.user_category_id IS NOT NULL, SUM(t.date <= ?3), SUM(t.date >= ?3), COUNT(*) \
                     {LEDGER} AND m.id = ?4 AND t.id <> ?5 GROUP BY 1, 3 ORDER BY 6 DESC, 2"
                ),
                params![user_id, sandbox, &t.date, &merchant, id],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(MerchantCategory {
                    category: label(r, 0)?,
                    own: r.bool(2)?,
                    earlier: r.u64(3)?,
                    later: r.u64(4)?,
                    all: r.u64(5)?,
                })
            })
            .collect::<Res<_>>()?;
        Ok(MerchantCategories {
            has_default,
            others,
        })
    }

    /// Give this transaction's merchant a default category. The transaction itself follows it from
    /// now on; the others that have a category of their own keep it.
    pub async fn set_merchant_default(
        &self,
        user_id: &str,
        id: &str,
        default: &MerchantDefault,
    ) -> Res<Transaction> {
        let _one_at_a_time = self.writing.lock().await;
        let t = self.transaction(user_id, id).await?;
        let merchant = &t.merchant.ok_or(StoreError::NotFound)?.id;
        let category = default.category_id.as_ref();
        if category.is_some() {
            self.q1(Stmt::new(
                "SELECT 1 FROM categories WHERE id = ? AND user_id = ?",
                params![category, user_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        }
        let mut stmts = vec![];
        let (since, replaced) = match default.reach {
            Reach::All => ("", "since >= ?"),
            Reach::Later => (t.date.as_str(), "since >= ?"),
            Reach::Earlier => {
                // The day after keeps what it has.
                stmts.push(Stmt::new(
                    "INSERT INTO merchant_defaults (user_id, merchant_id, since, category_id) \
                     SELECT ?1, ?2, date(?3, '+1 day'), (SELECT category_id FROM merchant_defaults \
                       WHERE merchant_id = ?2 AND since <= date(?3, '+1 day') ORDER BY since DESC LIMIT 1) \
                     WHERE true ON CONFLICT DO NOTHING",
                    params![user_id, merchant, &t.date],
                ));
                ("", "since <= ?")
            }
        };
        let edge = if default.reach == Reach::All {
            ""
        } else {
            &t.date
        };
        stmts.extend([
            Stmt::new(
                format!("DELETE FROM merchant_defaults WHERE user_id = ? AND merchant_id = ? AND {replaced}"),
                params![user_id, merchant, edge],
            ),
            Stmt::new(
                "INSERT INTO merchant_defaults (user_id, merchant_id, since, category_id) VALUES (?, ?, ?, ?)",
                params![user_id, merchant, since, category],
            ),
            Stmt::new(
                "UPDATE transactions SET user_category_id = NULL WHERE id = ? AND user_id = ?",
                params![id, user_id],
            ),
            Stmt::new(
                format!("UPDATE categories SET last_set_at = {NOW} WHERE id = ? AND user_id = ?"),
                params![category, user_id],
            ),
        ]);
        self.exec(stmts).await?;
        self.transaction(user_id, id).await
    }

    pub async fn reports(&self, user_id: &str, transaction_id: &str) -> Res<Vec<Report>> {
        self.db
            .query(Stmt::new(
                "SELECT id, source, date, amount_cents, raw_description FROM transaction_reports \
                 WHERE user_id = ? AND transaction_id = ? AND removed_at IS NULL ORDER BY source, id",
                params![user_id, transaction_id],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(Report {
                    id: r.str(0)?,
                    source: r.str(1)?,
                    date: r.str(2)?,
                    amount_cents: r.i64(3)?,
                    raw_description: r.str(4)?,
                })
            })
            .collect()
    }

    /// Undo a match: give one report a transaction of its own. The user's edits stay with the
    /// others.
    pub async fn separate_report(&self, user_id: &str, report_id: &str) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let old = self
            .q1(Stmt::new(
                "SELECT r.transaction_id FROM transaction_reports r WHERE r.id = ? AND r.user_id = ? \
                 AND r.removed_at IS NULL AND EXISTS (SELECT 1 FROM transaction_reports o \
                   WHERE o.transaction_id = r.transaction_id AND o.id <> r.id AND o.removed_at IS NULL)",
                params![report_id, user_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?
            .str(0)?;
        let new = id();
        let mut stmts = vec![
            Stmt::new(
                "INSERT INTO transactions (id, user_id, account_id, date, amount_cents, description) \
                 SELECT ?, user_id, account_id, date, amount_cents, description FROM transactions WHERE id = ? AND user_id = ?",
                params![&new, &old, user_id],
            ),
            Stmt::new(
                "UPDATE transaction_reports SET transaction_id = ? WHERE id = ? AND user_id = ?",
                params![&new, report_id, user_id],
            ),
            not_duplicates(user_id, &old, &new),
        ];
        stmts.extend(resolve(user_id));
        self.exec(stmts).await?;
        self.find_transfers(user_id).await?;
        self.match_purchases(user_id).await?;
        self.fund(user_id).await
    }

    // ---- possible duplicates ----------------------------------------------------------------

    /// Transactions that look alike, where no source reported both: the ones an import couldn't
    /// decide on.
    pub async fn duplicates(&self, user_id: &str, sandbox: bool) -> Res<Vec<Duplicate>> {
        let pairs = self
            .db
            .query(Stmt::new(
                "SELECT a.id, b.id FROM transactions a \
                 JOIN accounts acc ON acc.id = a.account_id AND acc.sandbox <= ? \
                 JOIN transactions b ON b.user_id = a.user_id AND b.account_id = a.account_id \
                   AND b.amount_cents = a.amount_cents AND b.id > a.id AND b.live = 1 \
                   AND ABS(julianday(a.date) - julianday(b.date)) <= ? \
                 WHERE a.user_id = ? AND a.live = 1 \
                   AND NOT EXISTS (SELECT 1 FROM transaction_reports x JOIN transaction_reports y \
                     ON y.transaction_id = b.id AND y.account_source_id = x.account_source_id AND y.removed_at IS NULL \
                     WHERE x.transaction_id = a.id AND x.removed_at IS NULL) \
                   AND NOT EXISTS (SELECT 1 FROM not_duplicates n WHERE n.user_id = a.user_id AND n.a = a.id AND n.b = b.id) \
                 ORDER BY a.date DESC, a.id, b.id LIMIT ?",
                params![sandbox, matching::WINDOW_DAYS, user_id, PAGE],
            ))
            .await?;
        let mut out = vec![];
        for r in pairs {
            out.push(Duplicate {
                a: self.transaction(user_id, &r.str(0)?).await?,
                b: self.transaction(user_id, &r.str(1)?).await?,
            });
        }
        Ok(out)
    }

    /// `a` and `b` are one transaction: `a` takes over `b`'s reports, and its edits where it has
    /// none itself.
    pub async fn merge_transactions(&self, user_id: &str, a: &str, b: &str) -> Res<()> {
        let _one_at_a_time = self.writing.lock().await;
        let same_account = self
            .q1(Stmt::new(
                "SELECT 1 FROM transactions a JOIN transactions b ON b.user_id = a.user_id \
                 AND b.account_id = a.account_id AND b.id <> a.id WHERE a.id = ? AND b.id = ? AND a.user_id = ?",
                params![a, b, user_id],
            ))
            .await?;
        if same_account.is_none() {
            return Err(StoreError::NotFound);
        }
        let mut stmts = vec![
            Stmt::new(
                "UPDATE transactions SET (user_description, user_note, user_merchant_id, user_category_id, user_envelope_id, exempt, user_transfer) = \
                 (SELECT COALESCE(transactions.user_description, b.user_description), COALESCE(transactions.user_note, b.user_note), \
                   COALESCE(transactions.user_merchant_id, b.user_merchant_id), COALESCE(transactions.user_category_id, b.user_category_id), \
                   COALESCE(transactions.user_envelope_id, b.user_envelope_id), MAX(transactions.exempt, b.exempt), \
                   COALESCE(transactions.user_transfer, b.user_transfer) FROM transactions b WHERE b.id = ? AND b.user_id = ?) \
                 WHERE id = ? AND user_id = ?",
                params![b, user_id, a, user_id],
            ),
            Stmt::new(
                "UPDATE transaction_reports SET transaction_id = ? WHERE transaction_id = ? AND user_id = ?",
                params![a, b, user_id],
            ),
            // `match_purchases` finds the two of a purchase again.
            Stmt::new(
                "UPDATE purchases SET transaction_id = NULL, second_transaction_id = NULL \
                 WHERE second_transaction_id IS NOT NULL AND user_id = ?",
                params![user_id],
            ),
            Stmt::new(
                "UPDATE purchases SET transaction_id = ? WHERE transaction_id = ? AND user_id = ?",
                params![a, b, user_id],
            ),
            Stmt::new(
                "UPDATE fundings SET transaction_id = ? WHERE transaction_id = ? AND user_id = ?",
                params![a, b, user_id],
            ),
            Stmt::new(
                "UPDATE OR IGNORE funding_deposits SET transaction_id = ? WHERE transaction_id = ? AND user_id = ?",
                params![a, b, user_id],
            ),
            Stmt::new(
                "DELETE FROM transactions WHERE id = ? AND user_id = ?",
                params![b, user_id],
            ),
        ];
        stmts.extend(learn(user_id));
        stmts.extend(resolve(user_id));
        self.exec(stmts).await?;
        self.find_transfers(user_id).await?;
        self.match_purchases(user_id).await?;
        self.fund(user_id).await
    }

    /// `a` and `b` are two transactions: don't ask again.
    pub async fn dismiss_duplicate(&self, user_id: &str, a: &str, b: &str) -> Res<()> {
        self.exec(vec![not_duplicates(user_id, a, b)]).await?;
        Ok(())
    }
}

fn save_logo(user_id: &str, url: &str, image: &str) -> Stmt {
    Stmt::new(
        "INSERT INTO logos (user_id, url, image) VALUES (?, ?, ?) \
         ON CONFLICT DO UPDATE SET image = excluded.image, saved_at = excluded.saved_at",
        params![user_id, url, image],
    )
}

fn not_duplicates(user_id: &str, a: &str, b: &str) -> Stmt {
    let (a, b) = if a < b { (a, b) } else { (b, a) };
    Stmt::new(
        "INSERT INTO not_duplicates (user_id, a, b) SELECT a.user_id, a.id, b.id FROM transactions a \
         JOIN transactions b ON b.user_id = a.user_id WHERE a.user_id = ? AND a.id = ? AND b.id = ? ON CONFLICT DO NOTHING",
        params![user_id, a, b],
    )
}

/// A label's name and folder, trimmed.
fn checked(kind: LabelKind, label: &LabelName) -> Res<(&str, Option<&str>)> {
    let need = |v: &str| StoreError::Invalid(format!("it needs a {v}"));
    let name = label.name.trim();
    if name.is_empty() {
        return Err(need("name"));
    }
    if kind != LabelKind::Categories {
        return Ok((name, None));
    }
    let folder = label.folder.as_deref().map(str::trim).unwrap_or_default();
    if folder.is_empty() {
        return Err(need("folder"));
    }
    Ok((name, Some(folder)))
}

fn save_report(
    user_id: &str,
    source: &str,
    account_source: &str,
    transaction: &str,
    r: &NewReport,
) -> Stmt {
    Stmt::new(
        "INSERT INTO transaction_reports (id, user_id, transaction_id, account_source_id, source, external_id, \
           date, posted_date, amount_cents, pending, raw_description, description, note, \
           merchant_key, category_key, envelope_key, payload, time, logo_url) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (account_source_id, external_id) DO UPDATE SET \
           date = excluded.date, posted_date = excluded.posted_date, amount_cents = excluded.amount_cents, \
           pending = excluded.pending, raw_description = excluded.raw_description, description = excluded.description, \
           note = excluded.note, merchant_key = excluded.merchant_key, category_key = excluded.category_key, \
           envelope_key = excluded.envelope_key, payload = excluded.payload, time = excluded.time, \
           logo_url = COALESCE(excluded.logo_url, logo_url), removed_at = NULL \
         WHERE payload <> excluded.payload OR removed_at IS NOT NULL",
        params![
            id(),
            user_id,
            transaction,
            account_source,
            source,
            &r.external_id,
            &r.date,
            r.posted_date.as_ref(),
            r.amount_cents,
            r.pending,
            &r.raw_description,
            &r.description,
            r.note.as_ref(),
            r.merchant.as_ref().map(|m| &m.key),
            r.category.as_ref().map(|c| &c.key),
            r.envelope.as_ref().map(|b| &b.key),
            &r.payload,
            r.time.as_ref(),
            r.logo_url.as_ref()
        ],
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const LINE: &str = "Checking";

    /// A report of `amount_cents` on `date` with the bank's text `raw`.
    pub fn report(external_id: &str, date: &str, amount_cents: i64, raw: &str) -> NewReport {
        NewReport {
            account_key: LINE.into(),
            external_id: external_id.into(),
            replaces: None,
            date: date.into(),
            time: None,
            posted_date: None,
            amount_cents,
            pending: false,
            raw_description: raw.into(),
            name: None,
            description: raw.into(),
            note: None,
            merchant: None,
            category: None,
            envelope: None,
            logo_url: None,
            payload: serde_json::json!([external_id, date, amount_cents]).to_string(),
        }
    }

    pub fn beacon(r: NewReport, merchant: &str, category: &str, envelope: &str) -> NewReport {
        let named = |name: &str| Named {
            key: name.into(),
            name: name.into(),
        };
        NewReport {
            description: merchant.into(),
            merchant: Some(named(merchant)),
            category: Some(NamedCategory {
                key: format!("Food › {category}"),
                folder_and_name: Some(("Food".into(), category.into())),
            }),
            envelope: Some(named(envelope)),
            payload: format!("{} {merchant} {category} {envelope}", r.payload),
            ..r
        }
    }

    fn plaid(r: NewReport, entity: &str, category: &str) -> NewReport {
        NewReport {
            merchant: Some(Named {
                key: entity.into(),
                name: format!("{entity} Inc"),
            }),
            category: Some(NamedCategory {
                key: category.into(),
                folder_and_name: None,
            }),
            ..r
        }
    }

    pub fn delivery(source: &'static str, reports: Vec<NewReport>) -> Delivery<'static> {
        Delivery {
            source,
            sandbox: false,
            accounts: vec![SourceAccount {
                external_key: LINE.into(),
                name: LINE.into(),
                institution: None,
                kind: None,
                mask: None,
            }],
            reports,
            removed: vec![],
            cursor: None,
        }
    }

    /// A user whose Beacon and Plaid accounts are the same one of ours.
    pub async fn setup() -> (Database, String) {
        let db = Database::in_memory().await;
        let user = db.local_user().await.unwrap();
        let mut account_id = None;
        for source in [BEACON, PLAID] {
            let first = db.take_in(&user, delivery(source, vec![])).await.unwrap();
            assert!(first.needs_accounts, "it asks which account it is");
            let waiting = db.unassigned_accounts(&user, false).await.unwrap();
            let assign = AssignAccount {
                id: waiting[0].id.clone(),
                account_id: account_id.clone(),
            };
            db.assign_accounts(&user, &[assign]).await.unwrap();
            account_id = Some(db.accounts(&user, false).await.unwrap()[0].id.clone());
        }
        (db, user)
    }

    pub async fn all(db: &Database, user: &str) -> Vec<Transaction> {
        db.transactions(user, false, &Filter::default())
            .await
            .unwrap()
            .transactions
    }

    pub fn name(l: &Option<LabelRef>) -> Option<&str> {
        l.as_ref().map(|l| l.name.as_str())
    }

    #[tokio::test]
    async fn a_newer_export_updates_beacons_values_but_not_the_users() {
        let (db, user) = setup().await;
        let row = || report("1", "2026-03-02", -450, "CAFE 12");
        let first = beacon(row(), "Cafe", "Coffee", "Fun");
        let done = db
            .take_in(&user, delivery(BEACON, vec![first.clone()]))
            .await
            .unwrap();
        assert_eq!((done.added, done.updated), (1, 0));
        let done = db
            .take_in(&user, delivery(BEACON, vec![first]))
            .await
            .unwrap();
        assert_eq!((done.added, done.updated), (0, 0), "nothing new");

        // The user renames a category, and moves the transaction to an envelope Beacon doesn't have.
        let coffee = db
            .labels(&user, LabelKind::Categories, false)
            .await
            .unwrap()
            .remove(0);
        let renamed = LabelName {
            name: "Coffee shops".into(),
            folder: Some("Going out".into()),
        };
        db.rename_label(&user, LabelKind::Categories, &coffee.id, &renamed)
            .await
            .unwrap();
        let mine = LabelName {
            name: "Mine".into(),
            folder: None,
        };
        let mine = db
            .create_label(&user, LabelKind::Envelopes, &mine)
            .await
            .unwrap();
        let id = all(&db, &user).await[0].id.clone();
        let edits = Edits {
            envelope_id: Some(mine.id.clone()),
            ..Default::default()
        };
        db.edit_transaction(&user, &id, &edits).await.unwrap();

        // In Beacon, the merchant and the envelope change.
        let changed = beacon(row(), "Cafe Twelve", "Coffee", "Food");
        let done = db
            .take_in(&user, delivery(BEACON, vec![changed]))
            .await
            .unwrap();
        assert_eq!((done.added, done.updated), (0, 1));
        let t = &all(&db, &user).await[0];
        assert_eq!(t.description, "Cafe Twelve", "Beacon's change");
        assert_eq!(name(&t.category), Some("Coffee shops"), "still renamed");
        assert_eq!(name(&t.envelope), Some("Mine"), "the user's edit wins");
        let categories = db
            .labels(&user, LabelKind::Categories, false)
            .await
            .unwrap();
        assert_eq!(categories.len(), 1, "the old name isn't made again");
        let t = db
            .edit_transaction(&user, &id, &Edits::default())
            .await
            .unwrap();
        assert_eq!(name(&t.envelope), Some("Food"), "without it, Beacon's");
    }

    #[tokio::test]
    async fn both_sources_make_one_transaction_and_teach_the_next() {
        let (db, user) = setup().await;
        let exported = vec![
            beacon(
                report("1", "2026-03-02", -450, "CAFE 12"),
                "Cafe",
                "Coffee",
                "Fun",
            ),
            beacon(
                report("2", "2026-03-02", -450, "CAFE 12"),
                "Cafe",
                "Coffee",
                "Fun",
            ),
        ];
        db.take_in(&user, delivery(BEACON, exported)).await.unwrap();
        let fetched = vec![
            plaid(
                report("a", "2026-03-04", -450, "Cafe  12"),
                "cafe-entity",
                "PLAID_COFFEE",
            ),
            plaid(
                report("b", "2026-03-20", -500, "CAFE 12"),
                "cafe-entity",
                "PLAID_COFFEE",
            ),
            plaid(
                report("c", "2026-03-21", -900, "OTHER"),
                "other",
                "PLAID_OTHER",
            ),
        ];
        let done = db.take_in(&user, delivery(PLAID, fetched)).await.unwrap();
        assert_eq!((done.added, done.matched), (2, 1));

        let list = all(&db, &user).await;
        assert_eq!(list.len(), 4, "the two equal coffees are still two");
        let new = &list[1];
        assert_eq!(new.date, "2026-03-20");
        assert_eq!(name(&new.merchant), Some("Cafe"), "Beacon's name for it");
        assert_eq!(name(&new.category), Some("Coffee"));
        assert_eq!(new.envelope, None, "Plaid has no envelopes");
        assert_eq!(list[0].plaid_category.as_deref(), Some("PLAID_OTHER"));
        for t in &list[2..] {
            assert_eq!(t.date, "2026-03-02", "not when Plaid says it posted");
            assert_eq!(name(&t.envelope), Some("Fun"), "Beacon's envelope");
        }

        let merchant = new.merchant.clone().unwrap().id;
        let filter = Filter {
            merchant: Some(merchant),
            ..Default::default()
        };
        let cafe = db.transactions(&user, false, &filter).await.unwrap();
        assert_eq!((cafe.count, cafe.out_cents), (3, -1400));
    }

    #[tokio::test]
    async fn a_merchants_logo_is_on_all_its_transactions_and_only_its_users() {
        let (db, user) = setup().await;
        let old = |id, date| beacon(report(id, date, -450, "CAFE 12"), "Cafe", "Coffee", "Fun");
        let other = report("3", "2026-01-05", -700, "OTHER");
        db.take_in(
            &user,
            delivery(
                BEACON,
                vec![
                    old("1", "2026-01-02"),
                    old("2", "2026-03-02"),
                    beacon(other, "Other", "Coffee", "Fun"),
                ],
            ),
        )
        .await
        .unwrap();
        let from_plaid = |id, time: &str| NewReport {
            time: Some(time.into()),
            logo_url: Some("https://logos.test/cafe.png".into()),
            ..plaid(report(id, "2026-03-02", -450, "CAFE 12"), "cafe", "COFFEE")
        };
        let new = vec![
            from_plaid("late", "2026-03-02T20:00:00Z"),
            from_plaid("early", "2026-03-02T09:00:00Z"),
        ];
        db.take_in(&user, delivery(PLAID, new)).await.unwrap();

        let list = all(&db, &user).await;
        let shown: Vec<_> = list
            .iter()
            .map(|t| (t.date.as_str(), t.time.as_deref(), t.logo.is_some()))
            .collect();
        assert_eq!(
            shown,
            [
                ("2026-03-02", Some("2026-03-02T20:00:00Z"), true),
                ("2026-03-02", Some("2026-03-02T09:00:00Z"), true),
                ("2026-01-05", None, false),
                ("2026-01-02", None, true),
            ],
            "newest first within a day, and a logo without a report from Plaid"
        );
        let cafe = list[3].merchant.clone().unwrap().id;
        let from_plaid = "https://logos.test/cafe.png".to_string();
        let logo = db.logo(&user, &cafe).await.unwrap();
        assert_eq!(logo, Some((from_plaid.clone(), None)));
        assert_eq!(
            db.missing_logos(&user).await.unwrap(),
            [from_plaid.as_str()]
        );
        db.save_logo(&user, &from_plaid, "UExBSUQ=").await.unwrap();
        assert!(db.missing_logos(&user).await.unwrap().is_empty());
        let logo = db.logo(&user, &cafe).await.unwrap();
        assert_eq!(logo, Some((from_plaid, Some("UExBSUQ=".into()))));
        let merchants = db.labels(&user, LabelKind::Merchants, false).await.unwrap();
        let logos: Vec<_> = merchants
            .iter()
            .filter(|m| m.transactions > 0)
            .map(|m| (m.name.as_str(), m.logo.is_some()))
            .collect();
        assert_eq!(logos, [("Cafe", true), ("Other", false)]);

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let someone = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert_eq!(db.logo(&someone, &cafe).await.unwrap(), None);
    }

    #[tokio::test]
    async fn logos_from_beacon_survive_the_next_import() {
        let (db, user) = setup().await;
        let row = |id, merchant, category| {
            beacon(
                report(id, "2026-01-02", -450, id),
                merchant,
                category,
                "Fun",
            )
        };
        let rows = vec![row("1", "Cafe", "Coffee"), row("2", "Other", "Coffee")];
        db.take_in(&user, delivery(BEACON, rows)).await.unwrap();
        let url = "https://logos.test/cafe.png".to_string();
        let logos = BeaconLogos {
            merchants: [
                ("Cafe".into(), url.clone()),
                ("Unknown".into(), url.clone()),
            ]
            .into(),
            images: [(url.clone(), "QkVBQ09O".into())].into(),
        };
        assert_eq!(db.take_in_beacon_logos(&user, &logos).await.unwrap(), 1);

        // Changed in Beacon since, in an export that has no logos.
        let rows = vec![row("1", "Cafe", "Lunch")];
        db.take_in(&user, delivery(BEACON, rows)).await.unwrap();
        let list = all(&db, &user).await;
        let shown = |name: &str| {
            let t = list.iter().find(|t| t.description == name).unwrap();
            (t.logo.is_some(), t.merchant.clone().unwrap().id)
        };
        let (logo, cafe) = shown("Cafe");
        assert!(logo);
        assert!(!shown("Other").0);
        assert_eq!(
            db.logo(&user, &cafe).await.unwrap(),
            Some((url, Some("QkVBQ09O".into())))
        );
    }

    #[tokio::test]
    async fn a_logo_the_user_chose_wins_and_stays_with_the_merchant() {
        let (db, user) = setup().await;
        let export = |cafe: &str, category: &str| {
            let row = |id, merchant| {
                let r = report(id, "2026-01-02", -450, id);
                beacon(r, merchant, category, "Fun")
            };
            delivery(BEACON, vec![row("1", cafe), row("2", "Other")])
        };
        db.take_in(&user, export("Cafe", "Coffee")).await.unwrap();
        let shown = async |merchant: &str| {
            let list = all(&db, &user).await;
            let t = list.iter().find(|t| t.description == merchant).unwrap();
            let merchants = db.labels(&user, LabelKind::Merchants, false).await.unwrap();
            let id = t.merchant.clone().unwrap().id;
            let listed = merchants.iter().find(|m| m.id == id).unwrap();
            assert_eq!(listed.logo, t.logo);
            (id, t.logo.clone())
        };
        let (cafe, none) = shown("Cafe").await;
        assert_eq!(none, None);
        let first = db.choose_logo(&user, &cafe, Some("T05F")).await.unwrap();
        assert!(first.as_ref().unwrap().chosen);
        assert_eq!(shown("Cafe").await.1, first);
        assert_eq!(shown("Other").await.1, None);

        // A source's doesn't replace it, but is there once the user takes theirs away.
        let url = "https://logos.test/cafe.png".to_string();
        let logos = BeaconLogos {
            merchants: [("Cafe".into(), url.clone())].into(),
            images: [(url, "QkVBQ09O".into())].into(),
        };
        db.take_in_beacon_logos(&user, &logos).await.unwrap();
        assert_eq!(shown("Cafe").await.1, first);
        let back = db.choose_logo(&user, &cafe, None).await.unwrap().unwrap();
        assert!(!back.chosen);
        assert_eq!(db.chosen_logo(&user, &cafe).await.unwrap(), None);

        // Another image has another address, or the browser would keep showing the first.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let second = db.choose_logo(&user, &cafe, Some("VFdP")).await.unwrap();
        assert_ne!(second, first);

        // Beacon calls the merchant something else from now on.
        db.take_in(&user, export("Cafe Twelve", "Lunch"))
            .await
            .unwrap();
        let (renamed, logo) = shown("Cafe Twelve").await;
        assert_ne!(renamed, cafe);
        assert!(logo.unwrap().chosen);
        let image = db.chosen_logo(&user, &renamed).await.unwrap();
        assert_eq!(image.as_deref(), Some("VFdP"));

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let someone = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert_eq!(db.chosen_logo(&someone, &renamed).await.unwrap(), None);
        for image in [Some("RVZJTA=="), None] {
            let e = db.choose_logo(&someone, &renamed, image).await;
            assert!(matches!(e, Err(StoreError::NotFound)));
        }
        let image = db.chosen_logo(&user, &renamed).await.unwrap();
        assert_eq!(
            image.as_deref(),
            Some("VFdP"),
            "untouched by the other user"
        );
    }

    #[tokio::test]
    async fn a_category_remembers_when_the_user_last_chose_it() {
        let (db, user) = setup().await;
        let row = |id, category| beacon(report(id, "2026-03-02", -450, id), id, category, "Fun");
        let rows = vec![row("1", "Coffee"), row("2", "Lunch"), row("3", "Snacks")];
        db.take_in(&user, delivery(BEACON, rows)).await.unwrap();
        // The names of those ever chosen, latest first.
        let recent = async || {
            let mut all = db
                .labels(&user, LabelKind::Categories, false)
                .await
                .unwrap();
            all.retain(|c| c.last_set_at.is_some());
            all.sort_by(|a, b| b.last_set_at.cmp(&a.last_set_at));
            all.into_iter().map(|c| c.name).collect::<Vec<_>>()
        };
        assert!(recent().await.is_empty(), "an import isn't a choice");

        let list = all(&db, &user).await;
        let of = |category: &str| {
            let found = list.iter().find(|t| name(&t.category) == Some(category));
            found.unwrap().clone()
        };
        let t = of("Snacks");
        let categories = db
            .labels(&user, LabelKind::Categories, false)
            .await
            .unwrap();
        let choose = async |name: &str, note: Option<&str>| {
            // The times have milliseconds.
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
            let category = categories.iter().find(|c| c.name == name).unwrap();
            let edits = Edits {
                category_id: Some(category.id.clone()),
                note: note.map(Into::into),
                ..Default::default()
            };
            db.edit_transaction(&user, &t.id, &edits).await.unwrap();
        };
        choose("Lunch", None).await;
        choose("Coffee", None).await;
        assert_eq!(recent().await, ["Coffee", "Lunch"]);
        let other = of("Coffee");
        let lunch = categories.iter().find(|c| c.name == "Lunch").unwrap();
        let edits = Edits {
            category_id: Some(lunch.id.clone()),
            ..Default::default()
        };
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        db.edit_transaction(&user, &other.id, &edits).await.unwrap();
        choose("Coffee", Some("only a note")).await;
        assert_eq!(recent().await, ["Lunch", "Coffee"], "a note isn't a choice");
        let third = of("Lunch");
        let keep = Edits {
            category_id: third.category.map(|c| c.id),
            ..Default::default()
        };
        choose("Snacks", None).await;
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        db.edit_transaction(&user, &third.id, &keep).await.unwrap();
        assert_eq!(
            recent().await,
            ["Snacks", "Lunch", "Coffee"],
            "keeping what it has isn't either"
        );
    }

    /// The description of each transaction, oldest first, with its category.
    async fn filed(db: &Database, user: &str) -> Vec<(String, String)> {
        let mut list = all(db, user).await;
        list.sort_by(|a, b| (&a.date, &a.account).cmp(&(&b.date, &b.account)));
        list.into_iter()
            .map(|t| {
                (
                    t.date[5..].to_string(),
                    t.category.map_or_else(String::new, |c| c.name),
                )
            })
            .collect()
    }

    /// The user gives the merchant of the transaction on `date` a default.
    async fn set_default(
        db: &Database,
        user: &str,
        date: &str,
        reach: Reach,
        category: Option<&str>,
    ) -> Transaction {
        let list = all(db, user).await;
        let t = list.iter().find(|t| t.date.ends_with(date)).unwrap();
        let category_id = match category {
            None => None,
            Some(name) => {
                let label = LabelName {
                    name: name.into(),
                    folder: Some("Food".into()),
                };
                let made = db.create_label(user, LabelKind::Categories, &label).await;
                Some(made.unwrap().id)
            }
        };
        let default = MerchantDefault { category_id, reach };
        db.set_merchant_default(user, &t.id, &default)
            .await
            .unwrap()
    }

    fn expect(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(date, category)| (date.to_string(), category.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn a_merchants_default_covers_its_days_and_spares_the_users_own_choices() {
        let (db, user) = setup().await;
        let row = |date: &str, merchant: &str, category: &str| {
            let r = report(date, &format!("2026-{date}"), -450, date);
            beacon(r, merchant, category, "Fun")
        };
        let mut rows = vec![
            row("01-31", "Cafe", "Coffee"),
            row("02-28", "Cafe", "Lunch"),
            row("03-01", "Cafe", "Coffee"),
            row("03-02", "Cafe", "Coffee"),
            row("03-03", "Other", "Coffee"),
        ];
        db.take_in(&user, delivery(BEACON, rows.clone()))
            .await
            .unwrap();

        // The user chooses for one alone, the same category that it has.
        let list = all(&db, &user).await;
        let own = list.iter().find(|t| t.date == "2026-01-31").unwrap();
        let edits = Edits {
            category_id: own.category.clone().map(|c| c.id),
            ..Default::default()
        };
        db.edit_transaction(&user, &own.id, &edits).await.unwrap();
        let clicked = list.iter().find(|t| t.date == "2026-02-28").unwrap();
        let found = db
            .merchant_categories(&user, false, &clicked.id)
            .await
            .unwrap();
        let counts: Vec<_> = found
            .others
            .iter()
            .map(|c| (name(&c.category), c.own, c.earlier, c.later, c.all))
            .collect();
        assert_eq!(
            counts,
            [
                (Some("Coffee"), false, 0, 2, 2),
                (Some("Coffee"), true, 1, 0, 1),
            ]
        );
        assert!(!found.has_default);

        let t = set_default(&db, &user, "02-28", Reach::All, Some("Treats")).await;
        assert_eq!(name(&t.category), Some("Treats"));
        let treats = [
            ("01-31", "Coffee"),
            ("02-28", "Treats"),
            ("03-01", "Treats"),
            ("03-02", "Treats"),
            ("03-03", "Coffee"),
        ];
        assert_eq!(filed(&db, &user).await, expect(&treats));
        // Every count of a category agrees with the list.
        let labels = db
            .labels(&user, LabelKind::Categories, false)
            .await
            .unwrap();
        let uses = |name: &str| labels.iter().find(|l| l.name == name).unwrap().transactions;
        assert_eq!((uses("Treats"), uses("Coffee"), uses("Lunch")), (3, 2, 0));
        let flow = db.money_flow(&user, false, "").await.unwrap();
        let cents: Vec<_> = flow
            .flows
            .iter()
            .map(|f| (name(&f.category), f.cents))
            .collect();
        assert_eq!(cents, [(Some("Treats"), -1350), (Some("Coffee"), -900)]);

        // The default changes for a part of the days, across the end of a month. The rest keeps it.
        set_default(&db, &user, "02-28", Reach::Earlier, Some("Early")).await;
        set_default(&db, &user, "03-02", Reach::Later, Some("Late")).await;
        // A newer import brings back Beacon's categories, and both sources new transactions.
        for r in &mut rows {
            r.payload += " changed";
        }
        rows.push(row("01-15", "Cafe", "Coffee"));
        rows.push(row("04-01", "Cafe", "Coffee"));
        db.take_in(&user, delivery(BEACON, rows)).await.unwrap();
        let fetched = vec![
            plaid(
                report("a", "2026-04-02", -450, "04-01"),
                "cafe",
                "PLAID_COFFEE",
            ),
            plaid(
                report("b", "2026-04-20", -900, "CAFE"),
                "cafe",
                "PLAID_COFFEE",
            ),
        ];
        db.take_in(&user, delivery(PLAID, fetched)).await.unwrap();
        let changed = [
            ("01-15", "Early"),
            ("01-31", "Coffee"),
            ("02-28", "Early"),
            ("03-01", "Treats"),
            ("03-02", "Late"),
            ("03-03", "Coffee"),
            ("04-01", "Late"),
            ("04-20", "Late"),
        ];
        assert_eq!(filed(&db, &user).await, expect(&changed));

        // Without their own choice, the transaction follows the default. Without the default, Beacon.
        db.edit_transaction(&user, &own.id, &Edits::default())
            .await
            .unwrap();
        assert_eq!(filed(&db, &user).await[1].1, "Early");
        set_default(&db, &user, "02-28", Reach::Later, None).await;
        let part: Vec<_> = filed(&db, &user).await.into_iter().take(4).collect();
        let imported = [
            ("01-15", "Early"),
            ("01-31", "Early"),
            ("02-28", "Lunch"),
            ("03-01", "Coffee"),
        ];
        assert_eq!(part, expect(&imported));
    }

    #[tokio::test]
    async fn a_merchants_default_follows_it_to_another_name() {
        let row = |id: &str, date: &str, cents| {
            plaid(
                report(id, date, cents, "CAFE 12"),
                "cafe-entity",
                "PLAID_COFFEE",
            )
        };
        let rows = vec![
            row("a", "2026-03-01", -100),
            row("b", "2026-03-02", -200),
            row("c", "2026-03-03", -300),
        ];
        let export = |merchant: &str| {
            let r = report("1", "2026-03-01", -100, "CAFE 12");
            delivery(BEACON, vec![beacon(r, merchant, "Coffee", "Fun")])
        };
        // Plaid's own merchant gets a default before Beacon says what the user calls it, or the user
        // renames it in Beacon.
        for (first, n) in [(delivery(PLAID, rows), 3), (export("Cafe"), 1)] {
            let (db, user) = setup().await;
            db.take_in(&user, first).await.unwrap();
            set_default(&db, &user, "03-01", Reach::All, Some("Treats")).await;
            db.take_in(&user, export("Cafe Twelve")).await.unwrap();
            let list = all(&db, &user).await;
            assert_eq!(list.len(), n);
            assert!(
                list.iter()
                    .all(|t| name(&t.merchant) == Some("Cafe Twelve"))
            );
            let filed = filed(&db, &user).await;
            assert!(filed.iter().all(|(_, c)| c == "Treats"), "{filed:?}");
        }
    }

    #[tokio::test]
    async fn a_posted_transaction_keeps_the_edits_of_its_pending_one() {
        // Plaid can't always say which pending one it was.
        for replaces in [Some("p".to_string()), None] {
            let (db, user) = setup().await;
            let pending = NewReport {
                pending: true,
                ..report("p", "2026-03-02", -2000, "DINER")
            };
            let withdrawn = report("w", "2026-03-02", -100, "HOLD");
            db.take_in(&user, delivery(PLAID, vec![pending, withdrawn]))
                .await
                .unwrap();
            let id = all(&db, &user)
                .await
                .iter()
                .find(|t| t.pending)
                .unwrap()
                .id
                .clone();
            let edits = Edits {
                note: Some("with Sam".into()),
                exempt: true,
                ..Default::default()
            };
            db.edit_transaction(&user, &id, &edits).await.unwrap();

            // It posts with the tip.
            let posted = NewReport {
                replaces,
                ..report("q", "2026-03-03", -2400, "DINER")
            };
            let done = db
                .take_in(
                    &user,
                    Delivery {
                        removed: vec!["p".into(), "w".into()],
                        ..delivery(PLAID, vec![posted])
                    },
                )
                .await
                .unwrap();
            assert_eq!((done.added, done.updated), (0, 1));
            let list = all(&db, &user).await;
            assert_eq!(list.len(), 1, "the withdrawn one is gone");
            assert_eq!((list[0].amount_cents, list[0].pending), (-2400, false));
            assert_eq!(list[0].date, "2026-03-02", "when it was still pending");
            assert_eq!(list[0].note.as_deref(), Some("with Sam"));
            assert!(list[0].edits.exempt);
        }
    }

    #[tokio::test]
    async fn a_newer_export_leaves_out_the_accounts_that_plaid_reports() {
        let (db, user) = setup().await;
        let fetched = vec![report("a", "2026-03-02", -450, "CAFE 12")];
        db.take_in(&user, delivery(PLAID, fetched)).await.unwrap();
        let broker = |r| NewReport {
            account_key: "Broker".into(),
            ..r
        };
        let export = |rows| {
            let mut d = delivery(BEACON, rows);
            d.accounts.push(SourceAccount {
                external_key: "Broker".into(),
                name: "Broker".into(),
                institution: None,
                kind: None,
                mask: None,
            });
            d
        };
        db.take_in(&user, export(vec![])).await.unwrap();
        let assign = AssignAccount {
            id: db.unassigned_accounts(&user, false).await.unwrap()[0]
                .id
                .clone(),
            account_id: None,
        };
        db.assign_accounts(&user, &[assign]).await.unwrap();

        let cafe = |category| {
            let r = report("1", "2026-03-02", -450, "CAFE 12");
            beacon(r, "Cafe", category, "Fun")
        };
        let first = vec![
            cafe("Coffee"),
            report("2", "2021-05-06", -700, "OLD SHOP"),
            broker(report("3", "2026-03-03", -800, "FUND")),
        ];
        let done = db.take_in(&user, export(first)).await.unwrap();
        assert_eq!((done.added, done.matched), (2, 1), "with the older years");
        assert!(done.left_out.is_empty());

        // What Plaid would report too, on a day too far away to recognize it.
        let newer = vec![
            cafe("Lunch"),
            report("4", "2026-03-20", -900, "OTHER"),
            broker(report("5", "2026-03-21", -600, "FUND")),
        ];
        let done = db.take_in(&user, export(newer)).await.unwrap();
        assert_eq!((done.added, done.matched, done.updated), (1, 0, 0));
        assert_eq!(done.left_out, [LINE]);
        let list = all(&db, &user).await;
        let days: Vec<_> = list.iter().map(|t| t.date.as_str()).collect();
        assert_eq!(
            days,
            ["2026-03-21", "2026-03-03", "2026-03-02", "2021-05-06"]
        );
        assert_eq!(name(&list[2].category), Some("Coffee"));
    }

    #[tokio::test]
    async fn a_settled_charge_finds_the_pending_one_that_an_earlier_fetch_lost() {
        let cafe = |id: &str, date: &str, pending| NewReport {
            pending,
            ..report(id, date, -450, "CAFE 12")
        };
        for (settles, found) in [("2026-03-10", true), ("2026-03-11", false)] {
            let (db, user) = setup().await;
            let first = vec![cafe("a", "2026-03-02", true)];
            db.take_in(&user, delivery(PLAID, first)).await.unwrap();
            let edits = Edits {
                note: Some("with Sam".into()),
                ..Default::default()
            };
            let id = all(&db, &user).await.remove(0).id;
            db.edit_transaction(&user, &id, &edits).await.unwrap();
            let gone = Delivery {
                removed: vec!["a".into()],
                ..delivery(PLAID, vec![])
            };
            db.take_in(&user, gone).await.unwrap();
            assert!(all(&db, &user).await.is_empty());

            // Another pending one is another purchase, also when it's the nearest.
            let both = vec![cafe("b", "2026-03-03", true), cafe("c", settles, false)];
            let done = db.take_in(&user, delivery(PLAID, both)).await.unwrap();
            assert_eq!(done.added, if found { 1 } else { 2 }, "{settles}");
            let noted: Vec<_> = all(&db, &user)
                .await
                .into_iter()
                .filter(|t| t.note.is_some())
                .map(|t| (t.id, t.date, t.pending))
                .collect();
            let expected = found.then_some((id, "2026-03-02".to_string(), false));
            assert_eq!(noted, Vec::from_iter(expected), "{settles}");

            // It's found once.
            let again = vec![cafe("d", "2026-03-04", false)];
            let done = db.take_in(&user, delivery(PLAID, again)).await.unwrap();
            assert_eq!(done.added, if found { 1 } else { 0 }, "{settles}");
        }
    }

    /// Two purchases of one amount, so only the text can tell which is which.
    #[tokio::test]
    async fn either_version_of_the_banks_text_recognizes_a_transaction() {
        let exported = || {
            vec![
                report("1", "2026-03-02", -999, "StreamCo"),
                report("2", "2026-03-03", -999, "Books & More"),
            ]
        };
        let fetched = || {
            [
                ("a", "BKS*MORE 0042", "Books & More"),
                ("b", "STRMCO 881", "StreamCo"),
            ]
            .map(|(id, raw, name)| NewReport {
                name: Some(name.into()),
                payload: serde_json::json!({ "name": name }).to_string(),
                ..report(id, "2026-03-03", -999, raw)
            })
            .to_vec()
        };
        for beacon_first in [true, false] {
            let (db, user) = setup().await;
            let mut deliveries = [delivery(BEACON, exported()), delivery(PLAID, fetched())];
            if !beacon_first {
                deliveries.reverse();
            }
            let [first, second] = deliveries;
            db.take_in(&user, first).await.unwrap();
            let done = db.take_in(&user, second).await.unwrap();
            assert_eq!((done.added, done.matched), (0, 2));
            for t in all(&db, &user).await {
                let raw = db.reports(&user, &t.id).await.unwrap();
                let raw: Vec<_> = raw.iter().map(|r| r.raw_description.as_str()).collect();
                assert!(
                    raw == ["StreamCo", "STRMCO 881"] || raw == ["Books & More", "BKS*MORE 0042"],
                    "{raw:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn unclear_pairs_are_settled_by_the_user() {
        let (db, user) = setup().await;
        let old = vec![
            report("1", "2026-03-02", -999, "STREAMCO 1"),
            report("2", "2026-03-03", -999, "BOOKS 9"),
        ];
        db.take_in(&user, delivery(BEACON, old)).await.unwrap();
        let new = vec![report("a", "2026-03-02", -999, "Stream Co")];
        let done = db.take_in(&user, delivery(PLAID, new)).await.unwrap();
        assert_eq!((done.added, done.matched), (1, 0));
        let pairs = db.duplicates(&user, false).await.unwrap();
        assert_eq!(pairs.len(), 2);
        let with = |text: &str| {
            let p = pairs.iter().find(|p| p.a.description == text).unwrap();
            (p.a.id.clone(), p.b.id.clone())
        };
        let (books, new) = with("BOOKS 9");
        db.dismiss_duplicate(&user, &new, &books).await.unwrap();
        let (stream, new) = with("STREAMCO 1");
        let exempt = Edits {
            exempt: true,
            transfer: Some(true),
            ..Default::default()
        };
        db.edit_transaction(&user, &new, &exempt).await.unwrap();
        db.merge_transactions(&user, &stream, &new).await.unwrap();
        let list = all(&db, &user).await;
        let exempt: Vec<_> = list.iter().filter(|t| t.edits.exempt).collect();
        assert!(
            exempt.len() == 1 && exempt[0].id == stream,
            "it stays exempt"
        );
        assert!(exempt[0].transfer, "and a transfer");
        assert!(db.duplicates(&user, false).await.unwrap().is_empty());
        assert_eq!(all(&db, &user).await.len(), 2);

        // Merged by mistake: they come apart, and aren't asked about again.
        let reports = db.reports(&user, &stream).await.unwrap();
        let from_plaid = reports.iter().find(|r| r.source == PLAID).unwrap();
        db.separate_report(&user, &from_plaid.id).await.unwrap();
        assert_eq!(all(&db, &user).await.len(), 3);
        let left = db.duplicates(&user, false).await.unwrap();
        assert!(left.iter().all(|p| p.a.id != stream && p.b.id != stream));
    }

    #[tokio::test]
    async fn transfers_are_found_unless_the_user_says_otherwise() {
        let (db, user) = setup().await;
        let savings = |r: NewReport| NewReport {
            account_key: "Savings".into(),
            ..r
        };
        let import = async |rows: Vec<NewReport>| {
            let mut d = delivery(BEACON, rows);
            d.accounts.push(SourceAccount {
                external_key: "Savings".into(),
                name: "Savings".into(),
                institution: None,
                kind: None,
                mask: None,
            });
            db.take_in(&user, d).await.unwrap()
        };
        assert!(import(vec![]).await.needs_accounts);
        let assign = AssignAccount {
            id: db.unassigned_accounts(&user, false).await.unwrap()[0]
                .id
                .clone(),
            account_id: None,
        };
        db.assign_accounts(&user, &[assign]).await.unwrap();
        let rows = || {
            vec![
                report("out", "2026-03-02", -100_000, "TRANSFER 1"),
                savings(report("in", "2026-03-04", 100_000, "DEPOSIT")),
                report("check", "2026-03-10", -7_000, "CHECK 5"),
                savings(report("credit", "2026-03-11", 7_000, "CREDIT")),
                report("lunch", "2026-03-12", -1_500, "LUNCH"),
            ]
        };
        import(rows()).await;
        // Each transfer, by its text, and the account on its other side.
        let transfers = async || {
            let mut found: Vec<_> = all(&db, &user).await;
            found.retain(|t| t.transfer);
            found
                .into_iter()
                .map(|t| (t.description, t.transfer_account.unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        let pair = |a: &str, b: &str| {
            [
                (a.to_string(), LINE.to_string()),
                (b.to_string(), "Savings".to_string()),
            ]
        };
        let found = pair("DEPOSIT", "TRANSFER 1");
        assert_eq!(transfers().await, found);
        let accounts = db.accounts(&user, false).await.unwrap();
        let checking = accounts.iter().find(|a| a.name == LINE).unwrap();
        let of_checking = |transfer: &str| Filter {
            account: Some(checking.id.clone()),
            transfer: Some(transfer.into()),
            ..Default::default()
        };
        let list = db
            .transactions(&user, false, &of_checking("none"))
            .await
            .unwrap();
        assert_eq!((list.count, list.out_cents), (2, -8_500));
        let list = db
            .transactions(&user, false, &of_checking("only"))
            .await
            .unwrap();
        assert_eq!((list.count, list.out_cents), (1, -100_000));

        let say = async |text: &str, transfer| {
            let list = all(&db, &user).await;
            let t = list.iter().find(|t| t.description == text).unwrap();
            let edits = Edits {
                transfer,
                ..Default::default()
            };
            db.edit_transaction(&user, &t.id, &edits).await.unwrap()
        };
        // The user's answer decides about the other side too, and an import doesn't change it.
        assert!(!say("TRANSFER 1", Some(false)).await.transfer);
        let marked = say("CHECK 5", Some(true)).await;
        assert_eq!(marked.transfer_account.as_deref(), Some("Savings"));
        let marked = pair("CREDIT", "CHECK 5");
        assert_eq!(transfers().await, marked);
        let mut newer = rows();
        for r in &mut newer {
            r.payload += " changed";
        }
        assert_eq!(import(newer).await.updated, 5);
        assert_eq!(transfers().await, marked);

        say("TRANSFER 1", None).await;
        say("CHECK 5", None).await;
        assert_eq!(transfers().await, found, "without them, ours");
    }

    #[tokio::test]
    async fn a_report_nets_each_category_and_its_list_adds_up() {
        let (db, user) = setup().await;
        let row = |id: &str, date, cents, category| {
            beacon(report(id, date, cents, id), id, category, "Fun")
        };
        let rows = vec![
            row("before", "2026-02-28", -9_000, "Lunch"),
            row("lunch", "2026-03-01", -3_000, "Lunch"),
            row("dinner", "2026-03-31", -5_000, "Lunch"),
            row("refund", "2026-03-15", 1_000, "Lunch"),
            row("small", "2026-03-04", -200, "Hotel"),
            row("cancelled", "2026-03-05", 4_200, "Hotel"),
            row("bought", "2026-03-06", -700, "Shoes"),
            row("returned", "2026-03-07", 700, "Shoes"),
            row("snack", "2026-03-08", -400, "Snacks"),
            row("exempt", "2026-03-09", -77_000, "Lunch"),
            row("TO SAVINGS 1", "2026-03-10", -88_000, "Lunch"),
            report("unfiled", "2026-03-11", -600, "UNFILED"),
            report("unfiled too", "2026-03-12", 250, "UNFILED TOO"),
        ];
        db.take_in(&user, delivery(BEACON, rows)).await.unwrap();
        let exempt = all(&db, &user).await;
        let exempt = exempt.iter().find(|t| t.description == "exempt").unwrap();
        let edits = Edits {
            exempt: true,
            ..Default::default()
        };
        db.edit_transaction(&user, &exempt.id, &edits)
            .await
            .unwrap();

        let march = db.money_flow(&user, false, "2026-03").await.unwrap();
        assert_eq!(march.since.as_deref(), Some("2026-02-28"));
        let flows: Vec<_> = march
            .flows
            .iter()
            .map(|f| (name(&f.category), f.cents))
            .collect();
        assert_eq!(
            flows,
            [
                (Some("Lunch"), -7_000),
                (Some("Hotel"), 4_000),
                (None, -600),
                (Some("Snacks"), -400),
                (None, 250),
            ]
        );
        let sum = async |period| {
            let report = db.money_flow(&user, false, period).await.unwrap();
            report.flows.iter().map(|f| f.cents).sum::<i64>()
        };
        assert_eq!(sum("2026-03").await, -3_750);
        assert_eq!(sum("2026").await, -12_750);
        assert_eq!(sum("").await, -12_750);
        assert_eq!(sum("2025").await, 0);

        // The transactions behind two categories, and behind what has none.
        let id = |i: usize| march.flows[i].category.clone().unwrap().id;
        let filter = |category: &str| Filter {
            category: Some(category.into()),
            counted: true,
            period: "2026-03".into(),
            sort: Some("amount".into()),
            ..Default::default()
        };
        let names = |t: &Transactions| -> Vec<_> {
            t.transactions
                .iter()
                .map(|t| t.description.clone())
                .collect()
        };
        let two = filter(&format!("{},{}", id(0), id(3)));
        let two = db.transactions(&user, false, &two).await.unwrap();
        assert_eq!(names(&two), ["dinner", "lunch", "refund", "snack"]);
        assert_eq!(two.in_cents + two.out_cents, -7_400);
        let none = Filter {
            flow: Some("out".into()),
            ..filter("none")
        };
        let none = db.transactions(&user, false, &none).await.unwrap();
        assert_eq!(names(&none), ["UNFILED"]);

        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        let theirs = db.money_flow(&other, false, "").await.unwrap();
        assert!(theirs.flows.is_empty() && theirs.since.is_none());
    }

    #[tokio::test]
    async fn a_user_reaches_only_their_own() {
        let (db, user) = setup().await;
        let row = beacon(
            report("1", "2026-03-02", -450, "CAFE 12"),
            "Cafe",
            "Coffee",
            "Fun",
        );
        db.take_in(&user, delivery(BEACON, vec![row]))
            .await
            .unwrap();
        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        let t = all(&db, &user).await.remove(0);
        let envelope = t.envelope.clone().unwrap().id;

        assert!(all(&db, &other).await.is_empty());
        assert!(db.accounts(&other, true).await.unwrap().is_empty());
        for kind in [
            LabelKind::Merchants,
            LabelKind::Categories,
            LabelKind::Envelopes,
        ] {
            assert!(db.labels(&other, kind, true).await.unwrap().is_empty());
        }
        assert!(db.reports(&other, &t.id).await.unwrap().is_empty());
        let none = Edits::default();
        assert!(db.edit_transaction(&other, &t.id, &none).await.is_err());
        let default = |of: &Transaction| MerchantDefault {
            category_id: of.category.clone().map(|c| c.id),
            reach: Reach::All,
        };
        let set = db.set_merchant_default(&other, &t.id, &default(&t)).await;
        assert!(set.is_err());
        let found = db.merchant_categories(&other, true, &t.id).await;
        assert!(found.is_err());
        let its_report = &db.reports(&user, &t.id).await.unwrap()[0].id;
        assert!(db.separate_report(&other, its_report).await.is_err());
        let label = LabelName {
            name: "x".into(),
            folder: None,
        };
        let renamed = db
            .rename_label(&other, LabelKind::Envelopes, &envelope, &label)
            .await;
        assert!(renamed.is_err());

        // Nor can they put their transactions in someone else's envelope or account.
        let row = plaid(report("1", "2026-03-02", -450, "CAFE 12"), "cafe", "COFFEE");
        db.take_in(&other, delivery(BEACON, vec![])).await.unwrap();
        let waiting = db.unassigned_accounts(&other, false).await.unwrap();
        assert!(waiting[0].choices.is_empty());
        let assign = |account_id| AssignAccount {
            id: waiting[0].id.clone(),
            account_id,
        };
        let theirs = db.accounts(&user, false).await.unwrap()[0].id.clone();
        assert!(
            db.assign_accounts(&other, &[assign(Some(theirs))])
                .await
                .is_err()
        );
        db.assign_accounts(&other, &[assign(None)]).await.unwrap();
        db.take_in(&other, delivery(BEACON, vec![row]))
            .await
            .unwrap();
        let mine = all(&db, &other).await.remove(0);
        let edits = Edits {
            envelope_id: Some(envelope),
            ..Default::default()
        };
        assert!(db.edit_transaction(&other, &mine.id, &edits).await.is_err());
        let set = db
            .set_merchant_default(&other, &mine.id, &default(&t))
            .await;
        assert!(set.is_err());
        assert_eq!(all(&db, &user).await.len(), 1);
    }
}
