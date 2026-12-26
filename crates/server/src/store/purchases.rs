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
    /// The email is about a shipment, which is charged by itself. Otherwise it's about the whole order. A
    /// shipment with the order's total is stored as the order.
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
            // Those of the same amount.
            let (mut order, mut shipment) = (None, None);
            let mut first_day = p.day.clone();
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
                    let same = if r.bool(3)? {
                        &mut shipment
                    } else {
                        &mut order
                    };
                    *same = Some(r.str(0)?);
                }
            }
            // This email may be older than those that came before it.
            stmts.push(Stmt::new(
                "UPDATE purchases SET first_day = ? WHERE user_id = ? AND store = ? AND order_number = ?",
                params![&first_day, user_id, p.store, &p.order_number],
            ));
            // The order's email may come after its shipment's.
            let same = order.or(shipment.filter(|_| !p.shipped));
            if let Some(id) = same {
                stmts.push(Stmt::new(
                    "UPDATE purchases SET shipped = 0, last_day = MAX(last_day, ?) WHERE id = ? AND user_id = ?",
                    params![&p.day, id, user_id],
                ));
            } else {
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
             AND second_transaction_id IS NULL \
             AND NOT EXISTS (SELECT 1 FROM transactions t WHERE t.id = purchases.transaction_id \
               AND t.live = 1 AND t.amount_cents = purchases.amount_cents)",
            params![user_id],
        )])
        .await?;
        // Two transactions are only the best guess so far, so those purchases count as waiting.
        let open = format!(
            "FROM purchases p \
             JOIN transactions t ON t.user_id = p.user_id AND t.live = 1 AND {IN_TIME} \
             JOIN accounts a ON a.id = t.account_id AND a.sandbox = 0 \
             LEFT JOIN merchants m ON m.id = COALESCE(t.user_merchant_id, t.merchant_id) \
             WHERE p.user_id = ? AND (p.transaction_id IS NULL OR p.second_transaction_id IS NOT NULL) \
               AND {AT_STORE} AND NOT EXISTS (SELECT 1 FROM purchases o \
                 WHERE o.transaction_id = t.id AND o.second_transaction_id IS NULL)"
        );
        let near = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT CAST(MIN(ABS(julianday(t.date) - julianday(p.first_day)), \
                       ABS(julianday(t.date) - julianday(p.last_day))) AS INTEGER), p.id, t.id \
                     {open} AND t.amount_cents = p.amount_cents"
                ),
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok((r.i64(0)?, r.str(1)?, r.str(2)?)))
            .collect::<Res<Vec<_>>>()?;
        // An order isn't charged as a whole if there is a shipment with another total.
        let sums = self
            .db
            .query(Stmt::new(
                format!(
                    "WITH part AS (SELECT p.id AS purchase, p.amount_cents AS total, t.id, t.account_id, \
                       t.amount_cents {open} AND t.amount_cents < 0 AND (p.shipped = 1 OR NOT EXISTS \
                         (SELECT 1 FROM purchases o WHERE o.user_id = p.user_id AND o.store = p.store \
                          AND o.order_number = p.order_number AND o.id <> p.id))) \
                     SELECT a.purchase, a.id, b.id FROM part a JOIN part b ON b.purchase = a.purchase \
                       AND b.account_id = a.account_id AND b.id > a.id \
                       AND a.amount_cents + b.amount_cents = a.total"
                ),
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok([r.str(0)?, r.str(1)?, r.str(2)?]))
            .collect::<Res<Vec<_>>>()?;
        let single = pair(near);
        let double = only_sums(sums, &single);
        let mut stmts = vec![Stmt::new(
            "UPDATE purchases SET transaction_id = NULL, second_transaction_id = NULL \
             WHERE user_id = ? AND second_transaction_id IS NOT NULL",
            params![user_id],
        )];
        let found = single.into_iter().map(|(p, t)| (p, t, None));
        for (purchase, first, second) in
            found.chain(double.into_iter().map(|[p, a, b]| (p, a, Some(b))))
        {
            stmts.push(Stmt::new(
                "UPDATE purchases SET transaction_id = ?, second_transaction_id = ? WHERE id = ? AND user_id = ?",
                params![first, second, purchase, user_id],
            ));
        }
        self.exec(stmts).await?;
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

/// Of purchases with two transactions that add up to them, those where nothing else is possible: the
/// purchase has no other two, and neither transaction could belong to another purchase. A `single`
/// transaction of the whole amount goes first.
fn only_sums(mut sums: Vec<[String; 3]>, single: &[(String, String)]) -> Vec<[String; 3]> {
    let done: HashSet<&String> = single.iter().flat_map(|(p, t)| [p, t]).collect();
    sums.retain(|ids| !ids.iter().any(|id| done.contains(id)));
    let mut uses: HashMap<String, usize> = HashMap::new();
    for id in sums.iter().flatten() {
        *uses.entry(id.clone()).or_default() += 1;
    }
    sums.retain(|ids| ids.iter().all(|id| uses[id] == 1));
    sums
}

#[cfg(test)]
mod tests {
    use super::super::ledger::{Filter, PLAID, tests::*};
    use super::*;
    use finances_api::ledger::{AssignAccount, Edits};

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
    async fn two_charges_that_add_up_share_a_note() {
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 6_000, "Lamps")).await;
        import(&db, &user, &[("02", 5_000), ("05", 999)]).await;
        assert_eq!(notes(&db, &user).await, expect(&[("05", ""), ("02", "")]));
        import(&db, &user, &[("03", 1_000)]).await;
        let both = [("05", ""), ("03", "Lamps"), ("02", "Lamps")];
        assert_eq!(notes(&db, &user).await, expect(&both));

        // Another two are possible.
        import(&db, &user, &[("04", 1_000)]).await;
        assert_eq!(db.waiting_purchases(&user).await, 1);
        // The whole amount leaves no doubt.
        import(&db, &user, &[("06", 6_000)]).await;
        let whole = [
            ("06", "Lamps"),
            ("05", ""),
            ("04", ""),
            ("03", ""),
            ("02", ""),
        ];
        assert_eq!(notes(&db, &user).await, expect(&whole));
    }

    #[tokio::test]
    async fn the_whole_amount_replaces_two_charges() {
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 3_000, "Lamps")).await;
        import(&db, &user, &[("02", 1_000), ("03", 2_000)]).await;
        let both = [("03", "Lamps"), ("02", "Lamps")];
        assert_eq!(notes(&db, &user).await, expect(&both));
        import(&db, &user, &[("04", 3_000)]).await;
        let whole = [("04", "Lamps"), ("03", ""), ("02", "")];
        assert_eq!(notes(&db, &user).await, expect(&whole));
        // One of the two was another order's all along.
        email(&db, &user, "2", bought("B", "03", 2_000, "Pens")).await;
        let own = [("04", "Lamps"), ("03", "Pens"), ("02", "")];
        assert_eq!(notes(&db, &user).await, expect(&own));
    }

    #[tokio::test]
    async fn two_charges_are_not_a_guess() {
        // Of two orders.
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 3_000, "Lamps")).await;
        email(&db, &user, "2", bought("B", "02", 3_000, "Pens")).await;
        import(&db, &user, &[("02", 1_000), ("03", 2_000)]).await;
        assert_eq!(notes(&db, &user).await, expect(&[("03", ""), ("02", "")]));

        // Too late, or elsewhere.
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 3_000, "Lamps")).await;
        import(&db, &user, &[("02", 1_000), ("08", 2_000)]).await;
        let elsewhere = report("cafe", "2026-03-02", -2_000, "CAFE 12");
        db.take_in(&user, delivery(PLAID, vec![elsewhere]))
            .await
            .unwrap();
        assert_eq!(db.waiting_purchases(&user).await, 1);

        // With another card.
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 3_000, "Lamps")).await;
        import(&db, &user, &[("02", 1_000)]).await;
        let other = || {
            let mut other = delivery(PLAID, vec![report("x", "2026-03-02", -2_000, SHOP)]);
            other.accounts[0].external_key = "other".into();
            other.reports[0].account_key = "other".into();
            other
        };
        assert!(db.take_in(&user, other()).await.unwrap().needs_accounts);
        let waiting = db.unassigned_accounts(&user, false).await.unwrap();
        let assign = AssignAccount {
            id: waiting[0].id.clone(),
            account_id: None,
        };
        db.assign_accounts(&user, &[assign]).await.unwrap();
        db.take_in(&user, other()).await.unwrap();
        assert_eq!(all(&db, &user).await.len(), 2);
        assert_eq!(db.waiting_purchases(&user).await, 1);
    }

    #[tokio::test]
    async fn shipments_decide_how_an_order_is_charged() {
        // One is known, so the rest of the order isn't a guess.
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 5_000, "2 items: X, Y")).await;
        email(&db, &user, "2", shipped(bought("A", "03", 2_000, "X"))).await;
        import(&db, &user, &[("02", 1_000), ("03", 4_000), ("04", 2_000)]).await;
        let noted = [("04", "X"), ("03", ""), ("02", "")];
        assert_eq!(notes(&db, &user).await, expect(&noted));

        // Each says the order's total, in any order.
        for order_comes in [0, 1] {
            let (db, user) = setup().await;
            let mut emails = vec![shipped(bought("A", "03", 5_000, "Lamps"))];
            emails.insert(order_comes, bought("A", "02", 5_000, "Lamps"));
            emails.push(shipped(bought("A", "20", 5_000, "Lamps")));
            for (i, e) in emails.into_iter().enumerate() {
                email(&db, &user, &i.to_string(), e).await;
            }
            import(&db, &user, &[("03", 2_000), ("21", 3_000)]).await;
            let both = [("21", "Lamps"), ("03", "Lamps")];
            assert_eq!(notes(&db, &user).await, expect(&both), "{order_comes}");
        }
    }

    #[tokio::test]
    async fn two_charges_keep_their_note_when_they_settle() {
        let row = |id, date, cents| report(id, date, cents, SHOP);
        // The bank links the settled one to the pending one, or doesn't. Its day may be later.
        for linked in [true, false] {
            let (db, user) = setup().await;
            email(&db, &user, "1", bought("A", "02", 6_000, "Lamps")).await;
            let mut tip = row("tip", "2026-03-03", -1_000);
            tip.pending = true;
            let order = row("order", "2026-03-02", -5_000);
            db.take_in(&user, delivery(PLAID, vec![order, tip]))
                .await
                .unwrap();
            assert_eq!(db.waiting_purchases(&user).await, 0);
            let mut settled = row("settled", "2026-03-05", -1_000);
            settled.replaces = linked.then(|| "tip".into());
            let mut settled = delivery(PLAID, vec![settled]);
            settled.removed = vec!["tip".into()];
            db.take_in(&user, settled).await.unwrap();
            let list = all(&db, &user).await;
            assert_eq!(list.len(), 2);
            for t in list {
                assert!(!t.pending);
                assert_eq!(t.note.as_deref(), Some("Lamps"), "{linked}");
            }
        }
    }

    #[tokio::test]
    async fn merging_one_of_two_charges_keeps_the_note() {
        let (db, user) = setup().await;
        email(&db, &user, "1", bought("A", "02", 3_000, "Lamps")).await;
        import(&db, &user, &[("02", 1_000), ("03", 2_000)]).await;
        import(&db, &user, &[("04", 2_000)]).await;
        let list = all(&db, &user).await;
        assert_eq!(db.waiting_purchases(&user).await, 1, "either could be it");
        db.merge_transactions(&user, &list[0].id, &list[1].id)
            .await
            .unwrap();
        // And one of the two that have it, into another.
        import(&db, &user, &[("05", 1_001)]).await;
        let list = all(&db, &user).await;
        let first = list.iter().find(|t| t.amount_cents == -1_000).unwrap();
        assert_eq!(first.note.as_deref(), Some("Lamps"));
        db.merge_transactions(&user, &list[0].id, &first.id)
            .await
            .unwrap();
        assert_eq!(all(&db, &user).await.len(), 2);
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
