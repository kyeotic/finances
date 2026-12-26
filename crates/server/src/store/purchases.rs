//! Purchases: what a store's emails say was bought, and which transaction paid for it
//! (docs/transactions.md, "Notes from Amazon").

use super::{Database, Res};
use finances_sql::{Sql, Stmt, params};
use std::collections::{HashMap, HashSet};

/// What one email says about one order.
#[derive(Debug, Clone, PartialEq)]
pub struct Purchase {
    pub store: &'static str,
    pub order_number: String,
    /// Negative is money out.
    pub amount_cents: i64,
    pub description: String,
    /// The email's, `YYYY-MM-DD`.
    pub day: String,
    /// The email is about a shipment, which is charged by itself. Otherwise it's about the whole order.
    pub shipped: bool,
}

/// The days a transaction `t` of purchase `p` may have. A bank dates it when the card was authorized or
/// charged, and an email's date may be a day ahead of the user's.
const IN_TIME: &str = "t.date BETWEEN date(p.first_day, '-2 days') AND date(p.last_day, '+5 days')";

/// Whether a transaction `t` with the merchant `m` is at the store of `p`.
const AT_STORE: &str = "p.store = 'amazon' AND (instr(lower(m.name), 'amazon') OR EXISTS \
    (SELECT 1 FROM transaction_reports r WHERE r.transaction_id = t.id AND r.removed_at IS NULL \
     AND (instr(lower(r.raw_description), 'amazon') OR instr(lower(r.raw_description), 'amzn'))))";

impl Database {
    /// Take in what the email `message_id`, in the webhook request `delivery`, said was bought. If either
    /// came before, nothing changes.
    pub async fn take_in_purchases(
        &self,
        user_id: &str,
        delivery: &str,
        message_id: Option<&str>,
        purchases: &[Purchase],
    ) -> Res<()> {
        if purchases.is_empty() {
            return Ok(());
        }
        let _one_at_a_time = self.writing.lock().await;
        let seen = Stmt::new(
            "SELECT 1 FROM webhook_deliveries WHERE user_id = ? AND (id = ? OR message_id = ?)",
            params![user_id, delivery, message_id],
        );
        if self.q1(seen).await?.is_some() {
            return Ok(());
        }
        let mut stmts = vec![Stmt::new(
            "INSERT INTO webhook_deliveries (user_id, id, message_id) VALUES (?, ?, ?)",
            params![user_id, delivery, message_id],
        )];
        for p in purchases {
            let (mut first_day, mut same, mut unshipped) = (p.day.clone(), false, None);
            for r in self
                .db
                .query(Stmt::new(
                    "SELECT id, first_day, amount_cents, shipped FROM purchases \
                     WHERE user_id = ? AND store = ? AND order_number = ? ORDER BY id",
                    params![user_id, p.store, &p.order_number],
                ))
                .await?
            {
                first_day = first_day.min(r.str(1)?);
                if r.i64(2)? == p.amount_cents {
                    same = true;
                    if !r.bool(3)? {
                        unshipped = Some(r.str(0)?);
                    }
                }
            }
            // This email may be older than those that came before it.
            stmts.push(Stmt::new(
                "UPDATE purchases SET first_day = ? WHERE user_id = ? AND store = ? AND order_number = ?",
                params![&first_day, user_id, p.store, &p.order_number],
            ));
            if let (true, Some(id)) = (p.shipped, unshipped) {
                // The whole order in one shipment.
                stmts.push(Stmt::new(
                    "UPDATE purchases SET shipped = 1, last_day = MAX(last_day, ?) WHERE id = ? AND user_id = ?",
                    params![&p.day, id, user_id],
                ));
            } else if p.shipped || !same {
                stmts.push(Stmt::new(
                    "INSERT INTO purchases (id, user_id, store, order_number, amount_cents, description, \
                       first_day, last_day, shipped) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        ulid::Ulid::new().to_string(),
                        user_id,
                        p.store,
                        &p.order_number,
                        p.amount_cents,
                        &p.description,
                        first_day,
                        &p.day,
                        p.shipped
                    ],
                ));
            }
        }
        self.exec(stmts).await?;
        self.match_purchases(user_id).await
    }

    /// Find the transactions of the purchases that wait for one. Call it after a change to either,
    /// holding `writing`.
    pub(super) async fn match_purchases(&self, user_id: &str) -> Res<()> {
        // A source may withdraw a transaction or change its amount.
        self.exec(vec![Stmt::new(
            "UPDATE purchases SET transaction_id = NULL WHERE user_id = ? AND transaction_id IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM transactions t WHERE t.id = purchases.transaction_id \
               AND t.live = 1 AND t.amount_cents = purchases.amount_cents)",
            params![user_id],
        )])
        .await?;
        let near = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT CAST(MIN(ABS(julianday(t.date) - julianday(p.first_day)), \
                       ABS(julianday(t.date) - julianday(p.last_day))) AS INTEGER), p.id, t.id \
                     FROM purchases p \
                     JOIN transactions t ON t.user_id = p.user_id AND t.amount_cents = p.amount_cents \
                       AND t.live = 1 AND {IN_TIME} \
                     JOIN accounts a ON a.id = t.account_id AND a.sandbox = 0 \
                     LEFT JOIN merchants m ON m.id = COALESCE(t.user_merchant_id, t.merchant_id) \
                     WHERE p.user_id = ? AND p.transaction_id IS NULL AND {AT_STORE} \
                       AND NOT EXISTS (SELECT 1 FROM purchases o WHERE o.transaction_id = t.id)"
                ),
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok((r.i64(0)?, r.str(1)?, r.str(2)?)))
            .collect::<Res<Vec<_>>>()?;
        self.exec(
            pair(near)
                .into_iter()
                .map(|(purchase, transaction)| {
                    Stmt::new(
                        "UPDATE purchases SET transaction_id = ? WHERE id = ? AND user_id = ?",
                        params![transaction, purchase, user_id],
                    )
                })
                .collect(),
        )
        .await?;
        Ok(())
    }

    /// How many purchases have no transaction yet.
    #[cfg(test)]
    pub async fn waiting_purchases(&self, user_id: &str) -> i64 {
        let count = "SELECT COUNT(*) FROM purchases WHERE user_id = ? AND transaction_id IS NULL";
        let row = self.q1(Stmt::new(count, params![user_id])).await.unwrap();
        row.unwrap().i64(0).unwrap()
    }
}

/// Pair purchases with transactions, given how many days apart each two are that could belong together.
/// The nearest go first. Where several are equally near, nothing tells them apart, so they get none.
fn pair(mut near: Vec<(i64, String, String)>) -> Vec<(String, String)> {
    near.sort_unstable();
    let (mut done, mut found) = (HashSet::new(), vec![]);
    for same_days in near.chunk_by(|a, b| a.0 == b.0) {
        let open: Vec<_> = same_days
            .iter()
            .filter(|(_, p, t)| !done.contains(p) && !done.contains(t))
            .collect();
        let mut rivals: HashMap<&str, usize> = HashMap::new();
        for (_, p, t) in &open {
            *rivals.entry(p).or_default() += 1;
            *rivals.entry(t).or_default() += 1;
        }
        for (_, p, t) in &open {
            if rivals[p.as_str()] == 1 && rivals[t.as_str()] == 1 {
                found.push((p.clone(), t.clone()));
            }
        }
        done.extend(open.iter().flat_map(|(_, p, t)| [p.clone(), t.clone()]));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::ledger::{Filter, PLAID, tests::*};
    use super::*;
    use finances_api::ledger::Edits;

    const SHOP: &str = "AMZN Mktp US*000";

    fn bought(order: &str, day: &str, cents: i64, what: &str) -> Purchase {
        Purchase {
            store: "amazon",
            order_number: order.into(),
            amount_cents: -cents,
            description: what.into(),
            day: format!("2026-03-{day}"),
            shipped: false,
        }
    }

    fn shipped(p: Purchase) -> Purchase {
        Purchase { shipped: true, ..p }
    }

    async fn email(db: &Database, user: &str, delivery: &str, p: Purchase) {
        db.take_in_purchases(user, delivery, None, &[p])
            .await
            .unwrap();
    }

    /// Import transactions of these days and cents at Amazon.
    async fn import(db: &Database, user: &str, rows: &[(&str, i64)]) {
        let rows = rows
            .iter()
            .map(|(day, cents)| {
                let id = format!("{day} {cents}");
                report(&id, &format!("2026-03-{day}"), -cents, SHOP)
            })
            .collect();
        db.take_in(user, delivery(PLAID, rows)).await.unwrap();
    }

    /// The day and note of each transaction, the newest first.
    async fn notes(db: &Database, user: &str) -> Vec<(String, String)> {
        let list = all(db, user).await;
        list.into_iter()
            .map(|t| (t.date[8..].to_string(), t.note.unwrap_or_default()))
            .collect()
    }

    fn expect(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(day, note)| (day.to_string(), note.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn an_email_waits_for_its_transaction_or_finds_it() {
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 1_000, "Office")).await;
        let elsewhere = report("cafe", "2026-03-02", -1_000, "CAFE 12");
        db.take_in(&user, delivery(PLAID, vec![elsewhere]))
            .await
            .unwrap();
        assert_eq!(notes(&db, &user).await, expect(&[("02", "")]));
        import(&db, &user, &[("03", 1_000), ("04", 1_001), ("05", 2_000)]).await;
        email(&db, &user, "2", bought("B", "05", 2_000, "Pantry")).await;
        let noted = [("05", "Pantry"), ("04", ""), ("03", "Office"), ("02", "")];
        assert_eq!(notes(&db, &user).await, expect(&noted));

        let filter = Filter {
            q: Some("pant".into()),
            ..Default::default()
        };
        let found = db.transactions(&user, false, &filter).await.unwrap();
        assert_eq!(found.count, 1, "a search finds the note");
        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        email(&db, &other, "1", bought("A", "04", 1_001, "Theirs")).await;
        assert_eq!(notes(&db, &user).await, expect(&noted));
    }

    #[tokio::test]
    async fn the_users_own_note_wins_even_an_empty_one() {
        let (db, user) = setup().await;
        import(&db, &user, &[("02", 1_000)]).await;
        let id = all(&db, &user).await[0].id.clone();
        email(&db, &user, "1", bought("A", "02", 1_000, "Office")).await;
        for (mine, shown) in [(Some("pens"), "pens"), (Some(""), ""), (None, "Office")] {
            let edits = Edits {
                note: mine.map(Into::into),
                ..Default::default()
            };
            let t = db.edit_transaction(&user, &id, &edits).await.unwrap();
            assert_eq!(t.note.unwrap_or_default(), shown);
        }
    }

    #[tokio::test]
    async fn each_shipment_finds_its_own_charge() {
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 5_000, "2 items: X, Y")).await;
        let first = shipped(bought("A", "03", 2_000, "X"));
        email(&db, &user, "2", first.clone()).await;
        email(&db, &user, "2", first).await; // sent again
        email(&db, &user, "3", shipped(bought("A", "12", 3_000, "Y"))).await;
        // Charged when it shipped, long after the order.
        email(&db, &user, "4", bought("B", "02", 700, "Z")).await;
        email(&db, &user, "5", shipped(bought("B", "20", 700, "Z"))).await;
        import(
            &db,
            &user,
            &[("03", 2_000), ("04", 2_000), ("13", 3_000), ("21", 700)],
        )
        .await;
        let noted = [("21", "Z"), ("13", "Y"), ("04", ""), ("03", "X")];
        assert_eq!(notes(&db, &user).await, expect(&noted));
    }

    #[tokio::test]
    async fn an_orders_email_may_come_after_its_shipments() {
        let (db, user) = setup().await;
        import(&db, &user, &[("02", 1_000)]).await;
        email(&db, &user, "1", shipped(bought("A", "09", 1_000, "Office"))).await;
        assert_eq!(notes(&db, &user).await, expect(&[("02", "")]));
        email(&db, &user, "2", bought("A", "02", 1_000, "Office")).await;
        assert_eq!(notes(&db, &user).await, expect(&[("02", "Office")]));
        assert_eq!(db.waiting_purchases(&user).await, 0, "it's one purchase");
    }

    #[tokio::test]
    async fn equal_amounts_go_to_the_nearest_day_or_nobody() {
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 1_000, "First")).await;
        email(&db, &user, "2", bought("B", "04", 1_000, "Second")).await;
        email(&db, &user, "3", bought("C", "20", 500, "Third")).await;
        import(&db, &user, &[("02", 1_000), ("04", 1_000)]).await;
        import(&db, &user, &[("19", 500), ("21", 500)]).await;
        let noted = [("21", ""), ("19", ""), ("04", "Second"), ("02", "First")];
        assert_eq!(notes(&db, &user).await, expect(&noted));
    }

    #[tokio::test]
    async fn a_note_moves_when_its_transaction_changes() {
        let (db, user) = setup().await;
        // Its text changes too, so nothing says that they are one.
        let mut held = report("held", "2026-03-02", -1_000, "Amazon hold");
        held.pending = true;
        db.take_in(&user, delivery(PLAID, vec![held]))
            .await
            .unwrap();
        email(&db, &user, "1", bought("A", "02", 1_000, "Office")).await;
        assert_eq!(notes(&db, &user).await, expect(&[("02", "Office")]));
        let mut posted = delivery(PLAID, vec![report("posted", "2026-03-04", -1_000, SHOP)]);
        posted.removed = vec!["held".into()];
        db.take_in(&user, posted).await.unwrap();
        assert_eq!(notes(&db, &user).await, expect(&[("04", "Office")]));

        // It stays when its transaction is merged into another.
        import(&db, &user, &[("05", 1_000)]).await;
        let list = all(&db, &user).await;
        db.merge_transactions(&user, &list[0].id, &list[1].id)
            .await
            .unwrap();
        let list = all(&db, &user).await;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].note.as_deref(), Some("Office"));
    }
}
