//! What's in the accounts, and how much of it is safe to spend (docs/safe-to-spend.md).

use super::{Database, Res, StoreError};
use finances_api::ledger::{AccountKind, AccountSettings};
use finances_api::spending::{AccountBalance, EnvelopeBalance, SafeToSpend};
use finances_sql::{Sql, Stmt, params};

/// What the bank says about an account.
pub struct Balance {
    /// `account_sources.external_key`.
    pub account_key: String,
    pub kind: AccountKind,
    pub cents: Option<i64>,
}

/// What an account `a` is. The user's word wins, except that a card is always one.
pub(super) const KIND: &str = "\
    CASE WHEN EXISTS (SELECT 1 FROM account_sources k WHERE k.account_id = a.id AND k.kind = 'card') THEN 'card' \
    ELSE COALESCE(a.user_kind, (SELECT k.kind FROM account_sources k WHERE k.account_id = a.id AND k.kind IS NOT NULL \
      ORDER BY k.id DESC LIMIT 1), 'checking') END";

pub(super) fn kind(name: &str) -> AccountKind {
    match name {
        "card" => AccountKind::Card,
        "savings" => AccountKind::Savings,
        _ => AccountKind::Checking,
    }
}

fn kind_name(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Checking => "checking",
        AccountKind::Savings => "savings",
        AccountKind::Card => "card",
    }
}

impl Database {
    pub async fn set_account(
        &self,
        user_id: &str,
        account_id: &str,
        to: &AccountSettings,
    ) -> Res<()> {
        if to.kind == AccountKind::Card {
            return Err(StoreError::Invalid(
                "an account is either checking or savings".into(),
            ));
        }
        let changed = self
            .exec(vec![Stmt::new(
                "UPDATE accounts SET user_kind = ?, pending_taken_out = ? WHERE id = ? AND user_id = ?",
                params![
                    kind_name(to.kind),
                    to.pending_taken_out,
                    account_id,
                    user_id
                ],
            )])
            .await?;
        if changed == [0] {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    pub async fn save_needs_login(
        &self,
        user_id: &str,
        item_id: &str,
        needs_login: bool,
    ) -> Res<()> {
        self.exec(vec![Stmt::new(
            "UPDATE plaid_items SET needs_login = ? WHERE id = ? AND user_id = ?",
            params![needs_login, item_id, user_id],
        )])
        .await?;
        Ok(())
    }

    /// Save the balances of all of a Plaid item's accounts, and when the bank gave them.
    pub async fn save_balances(
        &self,
        user_id: &str,
        item_id: &str,
        updated: Option<&str>,
        balances: &[Balance],
    ) -> Res<()> {
        let mut stmts = vec![
            Stmt::new(
                "UPDATE plaid_items SET last_successful_update = ? WHERE id = ? AND user_id = ?",
                params![updated, item_id, user_id],
            ),
            // One that the bank no longer lists would look as new as the others.
            Stmt::new(
                "UPDATE account_sources SET balance_cents = NULL WHERE item_id = ? AND user_id = ?",
                params![item_id, user_id],
            ),
        ];
        stmts.extend(balances.iter().map(|b| {
            Stmt::new(
                "UPDATE account_sources SET kind = ?, item_id = ?, balance_cents = ? \
                 WHERE user_id = ? AND source = 'plaid' AND external_key = ?",
                params![kind_name(b.kind), item_id, b.cents, user_id, &b.account_key],
            )
        }));
        self.exec(stmts).await?;
        Ok(())
    }

    pub async fn safe_to_spend(&self, user_id: &str, sandbox: bool, day: &str) -> Res<SafeToSpend> {
        let (mut envelopes, mut envelopes_unset) = (vec![], 0);
        for e in self.envelopes(user_id, day, None).await?.envelopes {
            match e.balance_cents {
                _ if e.archived => {}
                Some(cents) => envelopes.push(EnvelopeBalance {
                    id: e.id,
                    name: e.name,
                    cents,
                }),
                None => envelopes_unset += 1,
            }
        }
        let checking: Vec<AccountBalance> = self
            .db
            .query(Stmt::new(
                format!(
                    "SELECT a.id, a.name, a.institution, a.mask, \
                       s.balance_cents + CASE WHEN a.pending_taken_out THEN 0 ELSE \
                         (SELECT COALESCE(SUM(t.amount_cents), 0) FROM transactions t WHERE t.user_id = a.user_id \
                            AND t.account_id = a.id AND t.live = 1 AND t.pending = 1 AND t.amount_cents < 0) END, \
                       COALESCE(i.last_successful_update, i.created_at), COALESCE(i.needs_login, 0) \
                     FROM accounts a \
                     LEFT JOIN account_sources s ON s.id = (SELECT b.id FROM account_sources b \
                       WHERE b.account_id = a.id AND b.balance_cents IS NOT NULL ORDER BY b.id DESC LIMIT 1) \
                     LEFT JOIN plaid_items i ON i.id = s.item_id \
                     WHERE a.user_id = ? AND a.sandbox <= ? AND {KIND} = 'checking' ORDER BY a.institution, a.name, a.id"
                ),
                params![user_id, sandbox],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(AccountBalance {
                    id: r.str(0)?,
                    name: r.str(1)?,
                    institution: r.opt_str(2)?,
                    mask: r.opt_str(3)?,
                    cents: r.opt_i64(4)?,
                    as_of: r.opt_str(5)?,
                    needs_login: r.bool(6)?,
                })
            })
            .collect::<Res<_>>()?;
        let there = checking.iter().filter_map(|a| a.cents).reduce(|a, b| a + b);
        // What an overspent envelope lacks has left the account already: below zero, it would come back.
        let set_aside: i64 = envelopes.iter().map(|e| e.cents.max(0)).sum();
        Ok(SafeToSpend {
            cents: there.map(|there| there - set_aside),
            checking,
            envelopes,
            envelopes_unset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::NewItem;
    use super::super::ledger::tests::report;
    use super::super::ledger::{BEACON, Delivery, Filter, Named, NewReport, PLAID, SourceAccount};
    use super::*;
    use finances_api::envelopes::{CardEnvelope, EnvelopeSettings};
    use finances_api::ledger::AssignAccount;
    use finances_crypto::Sealed;

    const DAY: &str = "2026-03-10";

    /// Add an account that a source tells about.
    async fn add(db: &Database, user: &str, source: &'static str, account: &str) {
        let delivery = Delivery {
            source,
            sandbox: false,
            accounts: vec![SourceAccount {
                external_key: account.into(),
                name: account.into(),
                institution: None,
                kind: None,
                mask: None,
            }],
            reports: vec![],
            removed: vec![],
            cursor: None,
        };
        db.take_in(user, delivery).await.unwrap();
        let waiting = db.unassigned_accounts(user, false).await.unwrap();
        let assign = AssignAccount {
            id: waiting[0].id.clone(),
            account_id: None,
        };
        db.assign_accounts(user, &[assign]).await.unwrap();
    }

    /// A user with a linked bank that has a checking account, a card and a savings account.
    async fn setup() -> (Database, String, String) {
        let db = Database::in_memory().await;
        let user = db.local_user().await.unwrap();
        db.save_plaid_item(NewItem {
            user_id: &user,
            environment: "production",
            item_id: "item-1",
            institution_id: None,
            institution_name: Some("Bank"),
            access_token: Sealed {
                ct: String::new(),
                key_id: String::new(),
            },
        })
        .await
        .unwrap();
        let item = db.plaid_items(&user, "production").await.unwrap()[0]
            .id
            .clone();
        for account in ["Checking", "Card", "Savings"] {
            add(&db, &user, PLAID, account).await;
        }
        (db, user, item)
    }

    async fn bank_says(db: &Database, user: &str, item: &str, checking: i64) {
        let balances = [
            ("Checking", AccountKind::Checking, Some(checking)),
            ("Card", AccountKind::Card, None),
            ("Savings", AccountKind::Savings, Some(900_000)),
        ]
        .map(|(key, kind, cents)| Balance {
            account_key: key.into(),
            kind,
            cents,
        });
        db.save_balances(user, item, Some("2026-03-10T15:00:00Z"), &balances)
            .await
            .unwrap();
    }

    async fn safe(db: &Database, user: &str) -> Option<i64> {
        db.safe_to_spend(user, false, DAY).await.unwrap().cents
    }

    #[tokio::test]
    async fn envelopes_are_set_aside_unless_overspent_or_archived() {
        let (db, user, item) = setup().await;
        bank_says(&db, &user, &item, 100_000).await;
        for (name, balance_cents, archived) in [
            ("Rent", 70_000, false),
            ("Eating out", -2_000, false),
            ("Old goal", 5_000, true),
        ] {
            let made = db
                .create_envelope(&user, name, None, "2026-03-01")
                .await
                .unwrap();
            let settings = EnvelopeSettings {
                name: name.into(),
                group: None,
                archived,
                categories: vec![],
                merchants: vec![],
                target: None,
                funding: None,
                balance_cents: Some(balance_cents),
                day: "2026-03-01".into(),
            };
            db.set_envelope(&user, &made.id, &settings).await.unwrap();
        }
        assert_eq!(safe(&db, &user).await, Some(30_000));
        bank_says(&db, &user, &item, 60_000).await;
        assert_eq!(safe(&db, &user).await, Some(-10_000));
    }

    async fn envelope(db: &Database, user: &str, name: &str, cents: i64) -> String {
        let day = "2026-03-01";
        let id = db.create_envelope(user, name, None, day).await.unwrap().id;
        let settings = EnvelopeSettings {
            name: name.into(),
            group: None,
            archived: false,
            categories: vec![],
            merchants: vec![],
            target: None,
            funding: None,
            balance_cents: Some(cents),
            day: day.into(),
        };
        db.set_envelope(user, &id, &settings).await.unwrap();
        id
    }

    /// Say which envelope is for an account's bill, from the end of a day in March on.
    async fn link(db: &Database, user: &str, account: &str, to: Option<&str>, day: u8) -> Res<()> {
        let all = db.accounts(user, false).await.unwrap();
        let account = all.into_iter().find(|a| a.name == account);
        let to = CardEnvelope {
            envelope_id: to.map(Into::into),
            day: format!("2026-03-{day:02}"),
        };
        let id = account.map_or("none".into(), |a| a.id);
        db.set_card_envelope(user, &id, &to).await
    }

    /// A transaction in an account on a day in March.
    fn on(account: &str, day: u8, cents: i64, text: &str, envelope: Option<&str>) -> NewReport {
        let envelope = envelope.map(|name| Named {
            key: name.into(),
            name: name.into(),
        });
        NewReport {
            account_key: account.into(),
            envelope,
            ..report(text, &format!("2026-03-{day:02}"), cents, text)
        }
    }

    async fn take_in(db: &Database, user: &str, r: NewReport) {
        let account = SourceAccount {
            external_key: r.account_key.clone(),
            name: r.account_key.clone(),
            institution: None,
            kind: None,
            mask: None,
        };
        let delivery = Delivery {
            source: PLAID,
            sandbox: false,
            accounts: vec![account],
            reports: vec![r],
            removed: vec![],
            cursor: None,
        };
        db.take_in(user, delivery).await.unwrap();
    }

    /// The balances of envelopes, in the order of their names.
    async fn held(db: &Database, user: &str) -> Vec<i64> {
        let safe = db.safe_to_spend(user, false, DAY).await.unwrap();
        safe.envelopes.iter().map(|e| e.cents).collect()
    }

    const PAID: &str = "Payment Thank You";
    const BILL: &str = "TESTBANK CREDIT CRD AUTOPAY";

    #[tokio::test]
    async fn a_cards_envelope_holds_the_money_for_its_bill() {
        let (db, user, item) = setup().await;
        bank_says(&db, &user, &item, 100_000).await;
        let groceries = envelope(&db, &user, "Groceries", 20_000).await;
        let bill = envelope(&db, &user, "The bill", 0).await;
        link(&db, &user, "Card", Some(&bill), 1).await.unwrap();
        assert_eq!(safe(&db, &user).await, Some(80_000));

        let food = Some("Groceries");
        let pending = NewReport {
            pending: true,
            ..on("Card", 3, -4_000, "store 1", food)
        };
        for (r, checking, groceries, bill, expected) in [
            // It's in what the card owed at first.
            (on("Card", 1, -900, "old", food), 100_000, 20_000, 0, 80_000),
            (pending, 100_000, 16_000, 4_000, 80_000),
            (
                on("Card", 3, -5_000, "store 1", food),
                100_000,
                15_000,
                5_000,
                80_000,
            ),
            (
                on("Card", 4, -3_000, "gift", None),
                100_000,
                15_000,
                8_000,
                77_000,
            ),
            (
                on("Card", 5, -17_000, "store 2", food),
                100_000,
                -2_000,
                25_000,
                75_000,
            ),
            (
                on("Card", 6, 3_000, "gift back", None),
                100_000,
                -2_000,
                22_000,
                78_000,
            ),
            // The card shows the payment first. Beacon had it in another envelope.
            (
                on("Card", 7, 12_000, PAID, None),
                100_000,
                -2_000,
                22_000,
                78_000,
            ),
            (
                on("Checking", 9, -12_000, BILL, food),
                88_000,
                -2_000,
                10_000,
                78_000,
            ),
        ] {
            let what = r.raw_description.clone();
            take_in(&db, &user, r).await;
            bank_says(&db, &user, &item, checking).await;
            assert_eq!(held(&db, &user).await, [groceries, bill], "{what}");
            assert_eq!(safe(&db, &user).await, Some(expected), "{what}");
        }

        // Its list has what changed it. A payment is there once, from the paying side.
        let on_card = ["gift back", "store 2", "gift", "store 1"];
        for (envelope, cards, expected) in [
            (&bill, None, [&[BILL], &on_card[..]].concat()),
            (&bill, Some("none"), vec![BILL]),
            (&groceries, None, vec!["store 2", "store 1", "old"]),
        ] {
            let filter = Filter {
                envelope: Some(envelope.clone()),
                cards: cards.map(Into::into),
                ..Default::default()
            };
            let list = db.transactions(&user, false, &filter).await.unwrap();
            let texts: Vec<_> = list.transactions.iter().map(|t| &t.description).collect();
            assert_eq!(texts, expected, "{cards:?}");
            assert_eq!(list.count, expected.len() as u64);
        }
    }

    #[tokio::test]
    async fn a_card_can_pay_another_and_change_its_envelope() {
        let (db, user, item) = setup().await;
        add(&db, &user, PLAID, "Other card").await;
        let cards = ["Card", "Other card"].map(|name| Balance {
            account_key: name.into(),
            kind: AccountKind::Card,
            cents: None,
        });
        db.save_balances(&user, &item, None, &cards).await.unwrap();
        let first = envelope(&db, &user, "1", 50_000).await;
        let other = envelope(&db, &user, "2", 0).await;
        let new = envelope(&db, &user, "3", 0).await;
        link(&db, &user, "Card", Some(&first), 1).await.unwrap();
        link(&db, &user, "Other card", Some(&other), 1)
            .await
            .unwrap();

        take_in(&db, &user, on("Other card", 3, -30_000, BILL, None)).await;
        take_in(&db, &user, on("Card", 3, 30_000, PAID, None)).await;
        assert_eq!(held(&db, &user).await, [20_000, 30_000, 0]);

        // What was charged by the end of that day stays where it was.
        take_in(&db, &user, on("Card", 5, -1_000, "a", None)).await;
        link(&db, &user, "Card", None, 5).await.unwrap();
        link(&db, &user, "Card", Some(&new), 5).await.unwrap();
        take_in(&db, &user, on("Card", 6, -200, "b", None)).await;
        assert_eq!(held(&db, &user).await, [21_000, 30_000, 200]);
        link(&db, &user, "Card", None, 6).await.unwrap();
        take_in(&db, &user, on("Card", 7, -400, "c", None)).await;
        assert_eq!(held(&db, &user).await, [21_000, 30_000, 200]);
    }

    #[tokio::test]
    async fn only_the_users_own_card_gets_their_envelope() {
        let (db, user, item) = setup().await;
        bank_says(&db, &user, &item, 100_000).await;
        let bill = envelope(&db, &user, "The bill", 0).await;
        assert!(link(&db, &user, "Checking", Some(&bill), 1).await.is_err());
        db.upsert_oidc_user("a", None, None).await.unwrap(); // claims the local user
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        let theirs = envelope(&db, &other, "Theirs", 0).await;
        assert!(link(&db, &user, "Card", Some(&theirs), 1).await.is_err());
        let all = db.accounts(&user, false).await.unwrap();
        let card = all.iter().find(|a| a.name == "Card").unwrap();
        let to = CardEnvelope {
            envelope_id: None,
            day: DAY.into(),
        };
        let not_theirs = db.set_card_envelope(&other, &card.id, &to).await;
        assert!(not_theirs.is_err());

        link(&db, &user, "Card", Some(&bill), 1).await.unwrap();
        let all = db.accounts(&user, false).await.unwrap();
        let names: Vec<_> = all.iter().filter_map(|a| a.envelope.as_ref()).collect();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].name, "The bill");
    }

    #[tokio::test]
    async fn pending_charges_are_taken_out_if_the_bank_doesnt() {
        let (db, user, item) = setup().await;
        bank_says(&db, &user, &item, 100_000).await;
        envelope(&db, &user, "Groceries", 20_000).await;
        let pending = |account, cents, text, envelope| NewReport {
            pending: true,
            ..on(account, 9, cents, text, envelope)
        };
        for r in [
            pending("Checking", -3_000, "store", Some("Groceries")),
            pending("Checking", -500, "cafe", None),
            pending("Checking", 40_000, "refund", None),
            pending("Savings", -7_000, "fee", None),
            on("Checking", 8, -900, "posted", None),
        ] {
            take_in(&db, &user, r).await;
        }
        assert_eq!(safe(&db, &user).await, Some(83_000), "the bank did");

        let all = db.accounts(&user, false).await.unwrap();
        let checking = all.iter().find(|a| a.name == "Checking").unwrap();
        assert!(checking.pending_taken_out);
        let to = AccountSettings {
            kind: AccountKind::Checking,
            pending_taken_out: false,
        };
        db.set_account(&user, &checking.id, &to).await.unwrap();
        assert_eq!(safe(&db, &user).await, Some(79_500));

        // It posts, and now the balance is without it.
        let posted = NewReport {
            replaces: Some("store".into()),
            ..on("Checking", 9, -3_000, "store posted", Some("Groceries"))
        };
        take_in(&db, &user, posted).await;
        bank_says(&db, &user, &item, 97_000).await;
        assert_eq!(safe(&db, &user).await, Some(79_500));
    }

    #[tokio::test]
    async fn a_removed_banks_balance_no_longer_counts() {
        let (db, user, item) = setup().await;
        bank_says(&db, &user, &item, 100_000).await;
        db.remove_plaid_item(&user, &item).await.unwrap();
        let safe = db.safe_to_spend(&user, false, DAY).await.unwrap();
        assert_eq!(safe.cents, None);
        assert_eq!(safe.checking.len(), 1, "it's still there, as unknown");
    }

    #[tokio::test]
    async fn only_the_users_checking_counts() {
        let (db, user, item) = setup().await;
        assert_eq!(safe(&db, &user).await, None, "no balance yet");
        bank_says(&db, &user, &item, 100_000).await;
        // It isn't linked, so it has no balance.
        add(&db, &user, BEACON, "Brokerage").await;
        assert_eq!(safe(&db, &user).await, Some(100_000));

        let kinds = async || -> Vec<_> {
            let all = db.accounts(&user, false).await.unwrap();
            all.into_iter().map(|a| (a.name, a.kind)).collect()
        };
        use AccountKind::{Card, Checking, Savings};
        let expect = |brokerage, savings| {
            [
                ("Brokerage", brokerage),
                ("Card", Card),
                ("Checking", Checking),
                ("Savings", savings),
            ]
            .map(|(name, kind)| (name.to_string(), kind))
        };
        assert_eq!(kinds().await, expect(Checking, Savings));

        let all = db.accounts(&user, false).await.unwrap();
        let set = async |user: &str, i: usize, kind| {
            let to = AccountSettings {
                kind,
                pending_taken_out: true,
            };
            db.set_account(user, &all[i].id, &to).await
        };
        set(&user, 0, Savings).await.unwrap();
        set(&user, 3, Checking).await.unwrap();
        bank_says(&db, &user, &item, 100_000).await;
        assert_eq!(
            kinds().await,
            expect(Savings, Checking),
            "the bank's word loses"
        );
        assert_eq!(safe(&db, &user).await, Some(1_000_000));

        assert!(set(&user, 0, Card).await.is_err());
        db.upsert_oidc_user("a", None, None).await.unwrap();
        let other = db.upsert_oidc_user("b", None, None).await.unwrap();
        assert!(set(&other, 0, Checking).await.is_err(), "not theirs");
        let theirs = db.safe_to_spend(&other, false, DAY).await.unwrap();
        assert!(theirs.checking.is_empty() && theirs.cents.is_none());
    }
}
