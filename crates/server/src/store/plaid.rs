//! Plaid's tables: Link sessions in progress, and the linked items with their sealed access tokens.

use super::{Database, NOW, Res};
use finances_api::plaid::LinkedItem;
use finances_crypto::Sealed;
use finances_sql::{Sql, Stmt, params};

/// A Link session whose result hasn't been collected yet.
pub struct OpenLink {
    pub id: String,
    pub link_token: String,
}

pub struct NewItem<'a> {
    pub user_id: &'a str,
    pub environment: &'a str,
    pub item_id: &'a str,
    pub institution_id: Option<&'a str>,
    pub institution_name: Option<&'a str>,
    pub access_token: Sealed,
}

/// A linked item to fetch transactions of.
pub struct SyncItem {
    pub id: String,
    pub item_id: String,
    pub institution: Option<String>,
    pub access_token: Sealed,
    /// `None`: never synced.
    pub cursor: Option<String>,
}

impl Database {
    /// Remember a Link session until `expires_at`, and forget the user's expired ones.
    pub async fn start_plaid_link(
        &self,
        user_id: &str,
        environment: &str,
        link_token: &str,
        expires_at: i64,
        now: i64,
    ) -> Res<()> {
        self.exec(vec![
            Stmt::new(
                "DELETE FROM plaid_links WHERE user_id = ? AND expires_at <= ?",
                params![user_id, now],
            ),
            Stmt::new(
                "INSERT INTO plaid_links (id, user_id, environment, link_token, expires_at) VALUES (?, ?, ?, ?, ?)",
                params![ulid::Ulid::new().to_string(), user_id, environment, link_token, expires_at],
            ),
        ])
        .await?;
        Ok(())
    }

    pub async fn open_plaid_links(
        &self,
        user_id: &str,
        environment: &str,
        now: i64,
    ) -> Res<Vec<OpenLink>> {
        self.db
            .query(Stmt::new(
                "SELECT id, link_token FROM plaid_links \
                 WHERE user_id = ? AND environment = ? AND finished_at IS NULL AND expires_at > ? ORDER BY id",
                params![user_id, environment, now],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(OpenLink {
                    id: r.str(0)?,
                    link_token: r.str(1)?,
                })
            })
            .collect()
    }

    pub async fn finish_plaid_link(&self, user_id: &str, id: &str) -> Res<()> {
        self.exec(vec![Stmt::new(
            format!("UPDATE plaid_links SET finished_at = {NOW} WHERE id = ? AND user_id = ?"),
            params![id, user_id],
        )])
        .await?;
        Ok(())
    }

    /// Store a linked item. One we already have (its link was collected twice) gets the new token.
    pub async fn save_plaid_item(&self, item: NewItem<'_>) -> Res<()> {
        self.exec(vec![Stmt::new(
            "INSERT INTO plaid_items (id, user_id, environment, item_id, institution_id, institution_name, \
             access_token_sealed, access_token_key_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (item_id) DO UPDATE SET access_token_sealed = excluded.access_token_sealed, \
             access_token_key_id = excluded.access_token_key_id WHERE user_id = excluded.user_id",
            params![
                ulid::Ulid::new().to_string(),
                item.user_id,
                item.environment,
                item.item_id,
                item.institution_id,
                item.institution_name,
                item.access_token.ct,
                item.access_token.key_id
            ],
        )])
        .await?;
        Ok(())
    }

    /// The user's items in one Plaid environment. A local copy of production's database also holds
    /// production's items, which a sandbox server can't use.
    pub async fn plaid_items(&self, user_id: &str, environment: &str) -> Res<Vec<LinkedItem>> {
        self.db
            .query(Stmt::new(
                "SELECT id, institution_name, created_at, fetched_at, fetch_failed, \
                   last_successful_update, needs_login FROM plaid_items \
                 WHERE user_id = ? AND environment = ? AND removed_at IS NULL ORDER BY id",
                params![user_id, environment],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(LinkedItem {
                    id: r.str(0)?,
                    institution: r.opt_str(1)?,
                    linked_at: r.str(2)?,
                    fetched_at: r.opt_str(3)?,
                    failed: r.opt_str(4)?,
                    checked_at: r.opt_str(5)?,
                    needs_login: r.bool(6)?,
                })
            })
            .collect()
    }

    pub async fn plaid_items_to_sync(
        &self,
        user_id: &str,
        environment: &str,
    ) -> Res<Vec<SyncItem>> {
        self.db
            .query(Stmt::new(
                "SELECT id, item_id, institution_name, access_token_sealed, access_token_key_id, sync_cursor \
                 FROM plaid_items WHERE user_id = ? AND environment = ? AND removed_at IS NULL ORDER BY id",
                params![user_id, environment],
            ))
            .await?
            .iter()
            .map(|r| {
                Ok(SyncItem {
                    id: r.str(0)?,
                    item_id: r.str(1)?,
                    institution: r.opt_str(2)?,
                    access_token: Sealed {
                        ct: r.str(3)?,
                        key_id: r.str(4)?,
                    },
                    cursor: r.opt_str(5)?,
                })
            })
            .collect()
    }

    pub async fn users_with_plaid_items(&self, environment: &str) -> Res<Vec<String>> {
        self.db
            .query(Stmt::new(
                "SELECT DISTINCT user_id FROM plaid_items WHERE environment = ? AND removed_at IS NULL",
                params![environment],
            ))
            .await?
            .iter()
            .map(|r| Ok(r.str(0)?))
            .collect()
    }

    /// Remember that an item's transactions were stored just now, or why they weren't.
    pub async fn save_plaid_fetch(&self, user_id: &str, id: &str, failed: Option<&str>) -> Res<()> {
        self.exec(vec![Stmt::new(
            format!(
                "UPDATE plaid_items SET fetch_failed = ?1, \
                 fetched_at = CASE WHEN ?1 IS NULL THEN {NOW} ELSE fetched_at END WHERE id = ?2 AND user_id = ?3"
            ),
            params![failed, id, user_id],
        )])
        .await?;
        Ok(())
    }

    /// Whether the user has linked this account, at a bank that isn't removed. Plaid gives an account
    /// another id each time it's linked, so this goes by its name and last digits.
    pub async fn plaid_account_linked(
        &self,
        user_id: &str,
        environment: &str,
        institution_id: Option<&str>,
        name: Option<&str>,
        mask: Option<&str>,
    ) -> Res<bool> {
        Ok(self
            .q1(Stmt::new(
                "SELECT 1 FROM account_sources s JOIN plaid_items i ON i.id = s.item_id \
                 WHERE i.user_id = ? AND i.environment = ? AND i.removed_at IS NULL AND i.institution_id IS ? \
                 AND s.name = ? AND s.mask IS ? LIMIT 1",
                params![user_id, environment, institution_id, name, mask],
            ))
            .await?
            .is_some())
    }

    /// Forget an item that Plaid has removed, its balances, and its accounts that still waited to be
    /// assigned. The others keep their transactions.
    pub async fn remove_plaid_item(&self, user_id: &str, id: &str) -> Res<()> {
        self.exec(vec![
            Stmt::new(
                "DELETE FROM account_sources WHERE item_id = ? AND user_id = ? AND account_id IS NULL",
                params![id, user_id],
            ),
            Stmt::new(
                "UPDATE account_sources SET balance_cents = NULL WHERE item_id = ? AND user_id = ?",
                params![id, user_id],
            ),
            Stmt::new(
                format!(
                    "UPDATE plaid_items SET removed_at = {NOW}, access_token_sealed = '' WHERE id = ? AND user_id = ?"
                ),
                params![id, user_id],
            ),
        ])
        .await?;
        Ok(())
    }
}
