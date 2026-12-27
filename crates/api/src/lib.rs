//! JSON types shared by the server's API and the UI, so both sides agree at compile time.

use serde::{Deserialize, Serialize};

pub mod envelopes;
pub mod ledger;
pub mod plaid;
pub mod push;
pub mod spending;
pub mod webhooks;

/// The body of every error response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// `GET /api/me`: the logged-in user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Me {
    pub user_id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    /// `oidc`, `none` (local development) or `key` (the internal API).
    pub auth_mode: String,
    /// Claude can look for merchants' logos.
    pub claude: bool,
}

/// `1234567` as `1,234,567`.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut whole = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            whole.push(',');
        }
        whole.push(d);
    }
    whole
}

/// `-123456` as `−$1,234.56`.
pub fn money(cents: i64) -> String {
    let sign = if cents < 0 { "\u{2212}" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}${}.{:02}", count(cents / 100), cents % 100)
}
