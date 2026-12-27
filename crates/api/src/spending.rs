//! How much money is safe to spend, and what that's made of.

use serde::{Deserialize, Serialize};

/// `GET /api/safe-to-spend?day=YYYY-MM-DD`, with the day it is for the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafeToSpend {
    /// What's in checking, less what's in envelopes. `None` if no checking account has a balance.
    pub cents: Option<i64>,
    pub checking: Vec<AccountBalance>,
    /// Those that have a balance, without archived ones.
    pub envelopes: Vec<EnvelopeBalance>,
    /// How many more there are that have no balance.
    pub envelopes_unset: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountBalance {
    pub id: String,
    pub name: String,
    pub institution: Option<String>,
    /// Its last digits.
    pub mask: Option<String>,
    /// Without pending charges. `None` if Kyeeper doesn't know it.
    pub cents: Option<i64>,
    /// When the bank gave the balance, in UTC.
    pub as_of: Option<String>,
    /// The bank gives no new balance until the user logs in again.
    pub needs_login: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeBalance {
    pub id: String,
    pub name: String,
    /// Below zero if it's overspent. It then counts as zero.
    pub cents: i64,
}
