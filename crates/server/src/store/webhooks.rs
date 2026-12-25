//! The users' webhooks, with their sealed secrets.

use super::{Database, Res, StoreError};
use finances_api::webhooks::{Receiver, WebhookInput};
use finances_crypto::Sealed;
use finances_sql::{Row, Sql, Stmt, params};

pub struct WebhookRow {
    /// In its address.
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub receiver: Receiver,
    /// `None` until the user saves it.
    pub secret: Option<Sealed>,
}

const COLUMNS: &str = "id, user_id, name, receiver, secret_sealed, secret_key_id";

fn webhook(r: &Row) -> Res<WebhookRow> {
    let receiver = r.str(3)?;
    Ok(WebhookRow {
        id: r.str(0)?,
        user_id: r.str(1)?,
        name: r.str(2)?,
        receiver: Receiver::from_key(&receiver)
            .ok_or_else(|| StoreError::Invalid(format!("unknown receiver {receiver}")))?,
        secret: match (r.opt_str(4)?, r.opt_str(5)?) {
            (Some(ct), Some(key_id)) => Some(Sealed { ct, key_id }),
            _ => None,
        },
    })
}

fn checked(input: &WebhookInput) -> Res<&str> {
    match input.name.trim() {
        "" => Err(StoreError::Invalid("it needs a name".into())),
        name => Ok(name),
    }
}

impl Database {
    pub async fn webhooks(&self, user_id: &str) -> Res<Vec<WebhookRow>> {
        self.db
            .query(Stmt::new(
                format!("SELECT {COLUMNS} FROM webhooks WHERE user_id = ? ORDER BY id"),
                params![user_id],
            ))
            .await?
            .iter()
            .map(webhook)
            .collect()
    }

    /// The webhook with this id, whoever's it is: the signature decides about the request.
    pub async fn webhook_at(&self, id: &str) -> Res<WebhookRow> {
        let row = self
            .q1(Stmt::new(
                format!("SELECT {COLUMNS} FROM webhooks WHERE id = ?"),
                params![id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        webhook(&row)
    }

    pub async fn create_webhook(&self, user_id: &str, input: &WebhookInput) -> Res<WebhookRow> {
        let name = checked(input)?;
        let id = ulid::Ulid::new().to_string();
        self.exec(vec![Stmt::new(
            "INSERT INTO webhooks (id, user_id, name, receiver) VALUES (?, ?, ?, ?)",
            params![&id, user_id, name, input.receiver.key()],
        )])
        .await?;
        self.webhook_at(&id).await
    }

    pub async fn update_webhook(
        &self,
        user_id: &str,
        id: &str,
        input: &WebhookInput,
    ) -> Res<WebhookRow> {
        let name = checked(input)?;
        self.change_webhook(Stmt::new(
            "UPDATE webhooks SET name = ?, receiver = ? WHERE id = ? AND user_id = ?",
            params![name, input.receiver.key(), id, user_id],
        ))
        .await?;
        self.webhook_at(id).await
    }

    pub async fn save_webhook_secret(&self, user_id: &str, id: &str, secret: &Sealed) -> Res<()> {
        self.change_webhook(Stmt::new(
            "UPDATE webhooks SET secret_sealed = ?, secret_key_id = ? WHERE id = ? AND user_id = ?",
            params![&secret.ct, &secret.key_id, id, user_id],
        ))
        .await
    }

    /// What came through it stays.
    pub async fn delete_webhook(&self, user_id: &str, id: &str) -> Res<()> {
        self.change_webhook(Stmt::new(
            "DELETE FROM webhooks WHERE id = ? AND user_id = ?",
            params![id, user_id],
        ))
        .await
    }

    async fn change_webhook(&self, stmt: Stmt) -> Res<()> {
        if self.exec(vec![stmt]).await? == [0] {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }
}
