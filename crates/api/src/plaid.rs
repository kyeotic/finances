//! `/api/plaid`: linking bank logins through Plaid.

use serde::{Deserialize, Serialize};

/// `POST /api/plaid/link`: a new Link session. `POST /api/plaid/items/{id}/link`: one to log in at that
/// bank again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkStarted {
    /// Plaid's page, to send the browser to. It comes back to `/accounts`.
    pub url: String,
}

/// `POST /api/plaid/link/finish`: what the user's open Link sessions brought.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkFinished {
    /// How many bank logins were stored just now. 0 when the user cancelled.
    pub linked: usize,
}

/// `GET /api/plaid/items` lists these: a linked bank login (a Plaid Item). `DELETE
/// /api/plaid/items/{id}` removes one, which ends its monthly fee and keeps its transactions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedItem {
    pub id: String,
    /// The bank's name, if Plaid gave one.
    pub institution: Option<String>,
    pub linked_at: String,
    /// When its transactions were last stored.
    pub fetched_at: Option<String>,
    /// Why the last fetch stored nothing.
    pub failed: Option<String>,
    /// When Plaid itself last heard from the bank.
    pub checked_at: Option<String>,
    pub needs_login: bool,
}
