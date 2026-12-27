//! Who gets notifications, and about which charges (docs/notifications.md).

use super::{Database, NOW, Res, StoreError};
use finances_api::push::{Device, DeviceKeys};
use finances_sql::{Sql, Stmt, params};
use std::collections::HashSet;

/// Notify about a transaction that was just added, if the user has a device for it. An older one isn't news:
/// it comes with a bank's history, or after a login that had expired.
pub(super) fn queue_charge(user_id: &str, transaction: &str, date: &str) -> Stmt {
    Stmt::new(
        "INSERT INTO push_charges (transaction_id, user_id) SELECT ?1, ?2 \
         WHERE ?3 >= date('now', '-7 days') AND EXISTS (SELECT 1 FROM push_devices WHERE user_id = ?2)",
        params![transaction, user_id, date],
    )
}

/// The purchase of transaction `from` is `to` now, so it isn't news again.
pub(super) fn move_charge(user_id: &str, from: &str, to: &str) -> Stmt {
    Stmt::new(
        "UPDATE push_charges SET transaction_id = ? WHERE transaction_id = ? AND user_id = ?",
        params![to, from, user_id],
    )
}

impl Database {
    /// The transactions that the user was notified about, or will be.
    pub(super) async fn queued_charges(&self, user_id: &str) -> Res<HashSet<String>> {
        self.db
            .query(Stmt::new(
                "SELECT transaction_id FROM push_charges WHERE user_id = ?",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| Ok(r.str(0)?))
            .collect()
    }

    pub async fn charge_told(&self, user_id: &str, transaction: &str) -> Res<()> {
        self.exec(vec![Stmt::new(
            format!(
                "UPDATE push_charges SET sent_at = {NOW} WHERE transaction_id = ? AND user_id = ?"
            ),
            params![transaction, user_id],
        )])
        .await?;
        Ok(())
    }

    /// The server's private key for push services: the stored one, or `new` if there is none yet.
    pub async fn push_key(&self, new: &str) -> Res<String> {
        self.exec(vec![Stmt::new(
            "INSERT INTO push_key (id, private_key) VALUES (1, ?) ON CONFLICT DO NOTHING",
            params![new],
        )])
        .await?;
        let r = self
            .q1(Stmt::new("SELECT private_key FROM push_key", vec![]))
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(r.str(0)?)
    }

    pub async fn push_devices(&self, user_id: &str) -> Res<Vec<(Device, Option<String>)>> {
        self.db
            .query(Stmt::new(
                "SELECT endpoint, p256dh, auth, origin FROM push_devices WHERE user_id = ? ORDER BY created_at",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| {
                let device = Device {
                    endpoint: r.str(0)?,
                    keys: DeviceKeys {
                        p256dh: r.str(1)?,
                        auth: r.str(2)?,
                    },
                };
                Ok((device, r.opt_str(3)?))
            })
            .collect()
    }

    /// A device belongs to whoever turned notifications on last.
    pub async fn add_push_device(
        &self,
        user_id: &str,
        device: &Device,
        origin: Option<&str>,
    ) -> Res<()> {
        self.exec(vec![Stmt::new(
            "INSERT INTO push_devices (endpoint, user_id, p256dh, auth, origin) VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT DO UPDATE SET user_id = excluded.user_id, p256dh = excluded.p256dh, \
             auth = excluded.auth, origin = excluded.origin",
            params![
                &device.endpoint,
                user_id,
                &device.keys.p256dh,
                &device.keys.auth,
                origin
            ],
        )])
        .await?;
        Ok(())
    }

    pub async fn remove_push_device(&self, user_id: &str, endpoint: &str) -> Res<()> {
        self.exec(vec![Stmt::new(
            "DELETE FROM push_devices WHERE endpoint = ? AND user_id = ?",
            params![endpoint, user_id],
        )])
        .await?;
        Ok(())
    }
}
