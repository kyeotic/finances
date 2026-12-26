//! The users' webhooks, with their sealed secrets.

use super::{Database, NOW, Res, StoreError};
use finances_api::webhooks::{Failure, Kept, Receiver, WebhookInput};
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

/// How many requests the debug receiver keeps for each webhook.
const KEEP_REQUESTS: i64 = 50;

const OLD_FAILURE: &str = "failed_at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-30 days')";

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

    pub async fn update_webhook(&self, user_id: &str, id: &str, input: &WebhookInput) -> Res<()> {
        let name = checked(input)?;
        self.change_webhook(Stmt::new(
            "UPDATE webhooks SET name = ?, receiver = ? WHERE id = ? AND user_id = ?",
            params![name, input.receiver.key(), id, user_id],
        ))
        .await
    }

    pub async fn save_webhook_secret(&self, user_id: &str, id: &str, secret: &Sealed) -> Res<()> {
        self.change_webhook(Stmt::new(
            "UPDATE webhooks SET secret_sealed = ?, secret_key_id = ? WHERE id = ? AND user_id = ?",
            params![&secret.ct, &secret.key_id, id, user_id],
        ))
        .await
    }

    /// The purchases that came through it stay. The requests that were kept go.
    pub async fn delete_webhook(&self, user_id: &str, id: &str) -> Res<()> {
        self.change_webhook(Stmt::new(
            "DELETE FROM webhooks WHERE id = ? AND user_id = ?",
            params![id, user_id],
        ))
        .await
    }

    /// The recent failures of the user's webhooks, each with its webhook's id. The newest is first.
    pub async fn webhook_failures(&self, user_id: &str) -> Res<Vec<(String, Failure)>> {
        self.db
            .query(Stmt::new(
                format!(
                    "SELECT webhook_id, about, why, tries, failed_at FROM webhook_failures \
                     WHERE user_id = ? AND NOT {OLD_FAILURE} ORDER BY failed_at DESC"
                ),
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| {
                let failure = Failure {
                    about: r.opt_str(1)?,
                    why: r.str(2)?,
                    tries: r.i64(3)?,
                    failed_at: r.str(4)?,
                };
                Ok((r.str(0)?, failure))
            })
            .collect()
    }

    /// Note whether a webhook's request was processed, and if not, `why`. `message_id` is the email's, and
    /// recognizes one that was sent again as a new delivery.
    pub async fn webhook_outcome(
        &self,
        webhook: &WebhookRow,
        delivery: &str,
        message_id: Option<&str>,
        about: Option<&str>,
        why: Option<&str>,
    ) -> Res<()> {
        let mut stmts = vec![Stmt::new(
            format!(
                "DELETE FROM webhook_failures WHERE user_id = ? AND ({OLD_FAILURE} OR webhook_id = ? \
                 AND (message_id = ? OR delivery_id = ?) AND (? OR delivery_id <> ?))"
            ),
            params![
                &webhook.user_id,
                &webhook.id,
                message_id,
                delivery,
                why.is_none(),
                delivery
            ],
        )];
        if let Some(why) = why {
            stmts.push(Stmt::new(
                format!(
                    "INSERT INTO webhook_failures \
                       (webhook_id, user_id, delivery_id, message_id, about, why, failed_at) \
                     VALUES (?, ?, ?, ?, ?, ?, {NOW}) \
                     ON CONFLICT (webhook_id, delivery_id) DO UPDATE SET \
                       why = excluded.why, tries = tries + 1, failed_at = excluded.failed_at"
                ),
                params![
                    &webhook.id,
                    &webhook.user_id,
                    delivery,
                    message_id,
                    about,
                    why
                ],
            ));
        }
        self.exec(stmts).await?;
        Ok(())
    }

    /// Keep a request as it was sent, in place of the webhook's oldest. One that's already kept stays.
    pub async fn keep_request(
        &self,
        webhook: &WebhookRow,
        delivery: &str,
        about: Option<&str>,
        body: &str,
    ) -> Res<()> {
        self.exec(vec![
            Stmt::new(
                "INSERT INTO webhook_requests (id, webhook_id, user_id, delivery_id, about, body) \
                 VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (webhook_id, delivery_id) DO NOTHING",
                params![
                    ulid::Ulid::new().to_string(),
                    &webhook.id,
                    &webhook.user_id,
                    delivery,
                    about,
                    body
                ],
            ),
            Stmt::new(
                "DELETE FROM webhook_requests WHERE webhook_id = ? AND rowid NOT IN \
                 (SELECT rowid FROM webhook_requests WHERE webhook_id = ? ORDER BY rowid DESC LIMIT ?)",
                params![&webhook.id, &webhook.id, KEEP_REQUESTS],
            ),
        ])
        .await?;
        Ok(())
    }

    /// The requests that were kept for the user's webhooks, each with its webhook's id. The newest is first.
    pub async fn kept_requests(&self, user_id: &str) -> Res<Vec<(String, Kept)>> {
        self.db
            .query(Stmt::new(
                "SELECT webhook_id, id, about, octet_length(body), received_at FROM webhook_requests \
                 WHERE user_id = ? ORDER BY rowid DESC",
                params![user_id],
            ))
            .await?
            .iter()
            .map(|r| {
                let kept = Kept {
                    id: r.str(1)?,
                    about: r.opt_str(2)?,
                    bytes: r.i64(3)?,
                    received_at: r.str(4)?,
                };
                Ok((r.str(0)?, kept))
            })
            .collect()
    }

    /// A kept request's body.
    pub async fn kept_body(&self, user_id: &str, id: &str) -> Res<String> {
        let row = self
            .q1(Stmt::new(
                "SELECT body FROM webhook_requests WHERE id = ? AND user_id = ?",
                params![id, user_id],
            ))
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(row.str(0)?)
    }

    async fn change_webhook(&self, stmt: Stmt) -> Res<()> {
        if self.exec(vec![stmt]).await? == [0] {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }
}
