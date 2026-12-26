//! Incoming webhooks: requests signed as Standard Webhooks does (https://www.standardwebhooks.com), and
//! the emails that Pigeon sends in them (docs/deployment.md, "Webhooks").

use crate::store::WebhookRow;
use anyhow::{Context, Result};
use axum::http::HeaderMap;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use clap::Args;
use finances_api::webhooks::{Failure, Kept, Webhook};
use finances_crypto::Keyring;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

/// How far the sender's clock may be from ours. An older request may be a recorded one, sent again.
const TOLERANCE_SECS: u64 = 5 * 60;

#[derive(Args, Clone)]
pub struct WebhookArgs {
    /// Where the services that send webhooks reach this server, e.g. http://finances:8080 on a Docker
    /// network they share. Not the public address: Cloudflare Access is in the way there. Unset: BIND's.
    #[arg(long, env = "WEBHOOK_ORIGIN")]
    pub webhook_origin: Option<String>,
}

/// What it takes to show webhooks and to check their requests.
#[derive(Clone)]
pub struct Webhooks {
    /// Seals their secrets in the database. `None`: none can be made.
    pub keys: Option<Keyring>,
    origin: String,
}

impl Webhooks {
    pub fn new(keys: Option<Keyring>, origin: &str) -> Self {
        Self {
            keys,
            origin: origin.trim_end_matches('/').into(),
        }
    }

    /// What a sealed secret is bound to, so it can't be passed off as another webhook's.
    pub fn aad(id: &str) -> Vec<u8> {
        format!("webhooks/secret/v1/{id}").into_bytes()
    }

    pub fn view(
        &self,
        webhook: &WebhookRow,
        failures: Vec<Failure>,
        requests: Vec<Kept>,
    ) -> Webhook {
        Webhook {
            id: webhook.id.clone(),
            name: webhook.name.clone(),
            receiver: webhook.receiver,
            url: format!("{}/webhooks/{}", self.origin, webhook.id),
            has_secret: webhook.secret.is_some(),
            failures,
            requests,
        }
    }

    /// `None` until the user saves it.
    pub fn secret(&self, webhook: &WebhookRow) -> Result<Option<Secret>> {
        let Some(sealed) = &webhook.secret else {
            return Ok(None);
        };
        let keys = self.keys.as_ref().context("PLAID_TOKEN_KEY isn't set")?;
        let secret = keys.open(sealed, &Self::aad(&webhook.id))?;
        let secret = Secret::parse(std::str::from_utf8(&secret)?).map_err(anyhow::Error::msg)?;
        Ok(Some(secret))
    }
}

/// The key a sender signs with.
pub struct Secret(Vec<u8>);

impl Secret {
    /// `whsec_` and the key in base64. The error is for the user.
    pub fn parse(secret: &str) -> Result<Self, &'static str> {
        secret
            .strip_prefix("whsec_")
            .and_then(|s| B64.decode(s).ok())
            .filter(|key| key.len() >= 24)
            .map(Self)
            .ok_or("That isn't a webhook's secret. It starts with whsec_.")
    }

    /// The request's id, the same each time the sender tries, if the signature is right. The error says
    /// what's wrong.
    pub fn check<'a>(
        &self,
        headers: &'a HeaderMap,
        body: &[u8],
        now: u64,
    ) -> Result<&'a str, &'static str> {
        let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
        let (Some(id), Some(timestamp), Some(signatures)) = (
            header("webhook-id"),
            header("webhook-timestamp"),
            header("webhook-signature"),
        ) else {
            return Err("not signed");
        };
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("any length is a key");
        mac.update(format!("{id}.{timestamp}.").as_bytes());
        mac.update(body);
        // More than one while the sender changes its secret.
        let signed = signatures
            .split(' ')
            .filter_map(|s| B64.decode(s.strip_prefix("v1,")?).ok())
            .any(|s| mac.clone().verify_slice(&s).is_ok());
        if !signed {
            return Err("wrong signature");
        }
        match timestamp.parse::<u64>() {
            Ok(t) if t.abs_diff(now) <= TOLERANCE_SECS => Ok(id),
            _ => Err("too old, or the clocks differ"),
        }
    }
}

/// What Pigeon sends. It has more fields than these.
#[derive(Deserialize)]
pub struct Request {
    /// `email.matched`, `webhook.test` about a made-up email, or one we don't know yet.
    #[serde(rename = "type")]
    pub kind: String,
    /// When its rule matched.
    pub timestamp: String,
    /// [`Data`] for `email.matched`.
    pub data: serde_json::Value,
}

#[derive(Deserialize)]
pub struct Data {
    pub email: Email,
}

#[derive(Deserialize)]
pub struct Email {
    /// The sender chooses it. Without `<>`.
    pub message_id: Option<String>,
    /// When it reached the mailbox, RFC 3339 in UTC.
    pub received_at: Option<String>,
    /// The `Date` that the sender wrote, RFC 3339.
    pub date: Option<String>,
    pub subject: Option<String>,
    pub from: Vec<Person>,
    pub text: Option<String>,
    /// `None` too if Pigeon's webhook is set to send only the text.
    pub html: Option<String>,
}

#[derive(Deserialize)]
pub struct Person {
    pub address: Option<String>,
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A valid secret to sign test requests with. It's built at runtime so that the source holds nothing that
    /// looks like a credential.
    pub fn secret() -> String {
        format!("whsec_{}", B64.encode([5; 32]))
    }

    pub fn signed(id: &str, timestamp: u64, signatures: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("webhook-id", id.parse().unwrap());
        h.insert("webhook-timestamp", timestamp.into());
        h.insert("webhook-signature", signatures.parse().unwrap());
        h
    }

    pub fn sign(id: &str, timestamp: u64, body: &str) -> HeaderMap {
        let mut mac = Hmac::<Sha256>::new_from_slice(&Secret::parse(&secret()).unwrap().0).unwrap();
        mac.update(format!("{id}.{timestamp}.{body}").as_bytes());
        let signature = format!("v1,{}", B64.encode(mac.finalize().into_bytes()));
        signed(id, timestamp, &signature)
    }

    #[test]
    fn only_a_fresh_request_signed_with_the_secret_passes() {
        let secret = Secret::parse(&secret()).unwrap();
        // From Python: hmac.new(bytes([5] * 32), b'd1.1000000.{"a":1}', 'sha256')
        let right = "v1,pafAk7TuWq8trSltwnd0g1Feijh9nylCZYnHAu+YJw0=";
        let body = br#"{"a":1}"#;
        let check =
            |h: HeaderMap, body: &[u8], now| secret.check(&h, body, now).map(str::to_string);
        let ok = Ok("d1".to_string());
        assert_eq!(check(signed("d1", 1_000_000, right), body, 1_000_300), ok);
        let both = format!("v1,AAAA {right}");
        assert_eq!(check(signed("d1", 1_000_000, &both), body, 999_700), ok);

        let wrong = Err("wrong signature");
        assert_eq!(
            check(signed("d2", 1_000_000, right), body, 1_000_000),
            wrong
        );
        assert_eq!(
            check(signed("d1", 1_000_001, right), body, 1_000_000),
            wrong
        );
        let h = signed("d1", 1_000_000, right);
        assert_eq!(check(h.clone(), br#"{"a":2}"#, 1_000_000), wrong);
        let h2 = signed("d1", 1_000_000, "v1,");
        assert_eq!(check(h2, body, 1_000_000), wrong);
        assert!(check(h.clone(), body, 1_000_301).is_err(), "too old");
        assert!(check(h, body, 999_699).is_err(), "from the future");
        assert_eq!(check(HeaderMap::new(), body, 1_000_000), Err("not signed"));
    }

    #[test]
    fn a_secret_is_a_long_enough_key() {
        let short = format!("whsec_{}", B64.encode("short"));
        for bad in ["", "whsec_", &short, "whsec_???", &secret()[6..]] {
            assert!(Secret::parse(bad).is_err(), "{bad}");
        }
    }
}
