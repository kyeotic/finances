//! `/api/webhooks`: the addresses where other services send us something.

use serde::{Deserialize, Serialize};

/// What processes the requests of a webhook. The user picks one for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Receiver {
    /// Notes on Amazon's transactions, from its emails, which Pigeon sends.
    Amazon,
    /// Keeps the requests as they are, to see what a service sends before there is a receiver for it.
    Debug,
}

impl Receiver {
    pub const ALL: [Receiver; 2] = [Receiver::Amazon, Receiver::Debug];

    /// As in JSON and in the database.
    pub fn key(self) -> &'static str {
        match self {
            Receiver::Amazon => "amazon",
            Receiver::Debug => "debug",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.key() == key)
    }
}

/// `GET /api/webhooks` lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Webhook {
    pub id: String,
    pub name: String,
    pub receiver: Receiver,
    /// Where the sender posts to.
    pub url: String,
    /// The sender's secret is saved. Without it, every request is refused.
    pub has_secret: bool,
    /// Of the last 30 days, the newest first.
    pub failures: Vec<Failure>,
    /// What [`Receiver::Debug`] kept, the newest first.
    pub requests: Vec<Kept>,
}

/// A request that was kept. `GET /api/webhooks/requests/{id}` is its body, as it was sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub id: String,
    /// The email's subject, or the request's type.
    pub about: Option<String>,
    /// Of the body.
    pub bytes: i64,
    /// In UTC.
    pub received_at: String,
}

/// A request that its receiver couldn't process. It's listed until a later try works.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    /// What it was about: an email's subject.
    pub about: Option<String>,
    /// For the user.
    pub why: String,
    /// How often the sender tried.
    pub tries: i64,
    /// The last try, in UTC.
    pub failed_at: String,
}

/// `POST /api/webhooks` makes one, and `PUT /api/webhooks/{id}` changes it. `DELETE` removes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookInput {
    pub name: String,
    pub receiver: Receiver,
}

/// `PUT /api/webhooks/{id}/secret`: what the sender signs with. It's never sent back.
#[derive(Clone, Serialize, Deserialize)]
pub struct WebhookSecret {
    /// `whsec_…`
    pub secret: String,
}
