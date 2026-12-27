//! Notifications for new charges (docs/notifications.md), sent as web pushes: the text is encrypted for the
//! device (RFC 8291) and signed with this server's key (RFC 8292), then Apple delivers it.
//!
//! The text is a "declarative" message, which Safari shows by itself. So Kyeeper needs no service worker, and
//! its updates work as before.

use crate::auth;
use crate::store::Database;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64;
use finances_api::envelopes::Envelope;
use finances_api::ledger::Transaction;
use finances_api::money;
use finances_api::push::Device;
use finances_api::spending::SafeToSpend;
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use reqwest::{StatusCode, Url};
use serde_json::json;
use sha2::Sha256;
use std::sync::LazyLock;
use std::time::Duration;
use time::format_description::well_known::Rfc3339;
use time::{Duration as Span, OffsetDateTime};

/// How long Apple keeps a notification for a phone that is off.
const KEEP_SECS: u32 = 24 * 3600;
/// A signature is the same for this long, because Apple refuses new ones that come too often.
const SIGNATURE_SECS: u64 = 6 * 3600;
/// Banks send a new balance about once a day. The app grays the number out after as long.
const OLD_BALANCE: Span = Span::hours(48);

/// Notify a user's devices about the charges that are new, with what the app shows now. `url` is the app's
/// address. Call it once a sync has all of the banks' transactions and balances. What can't be sent stays for
/// the next sync, for up to a day.
pub async fn tell_charges(db: &Database, user_id: &str, url: &str) -> Result<()> {
    let charges = db.untold_charges(user_id).await?;
    if charges.is_empty() {
        return Ok(());
    }
    let now = OffsetDateTime::now_utc();
    // The day matters for targets, and not for what envelopes hold.
    let day = now.date().to_string();
    let safe = db.safe_to_spend(user_id, false, &day).await?;
    let envelopes = db.envelopes(user_id, &day, None).await?.envelopes;
    let key = key(db).await?;
    for charge in charges {
        let (title, body) = text(&charge, &safe, &envelopes, now);
        let mut failed = None;
        let mut sent = false;
        for (device, origin) in db.push_devices(user_id).await? {
            let url = origin.as_deref().unwrap_or(url);
            let message = message(&title, &body, url);
            match send(&key, &device, &message, url).await {
                Ok(true) => sent = true,
                Ok(false) => db.remove_push_device(user_id, &device.endpoint).await?,
                Err(e) => failed = Some(e),
            }
        }
        match failed {
            Some(e) if !sent => return Err(e),
            _ => db.charge_told(user_id, &charge.id).await?,
        }
    }
    Ok(())
}

/// Turn notifications on for a device and send it the first one, which shows that they arrive. The error is for
/// the user.
pub async fn turn_on(db: &Database, user_id: &str, device: &Device, url: &str) -> Result<()> {
    // The server is in the home network, so a device can't have it send anywhere else.
    let to = Url::parse(&device.endpoint).ok();
    let apples = to.as_ref().is_some_and(|to| {
        to.scheme() == "https"
            && to.port().is_none()
            && to.domain().is_some_and(|d| d.ends_with(".push.apple.com"))
    });
    ensure!(apples, "Notifications only work on Apple's devices.");
    let message = message(
        "Notifications are on",
        "You'll get one here for each new charge.",
        url,
    );
    ensure!(
        send(&key(db).await?, device, &message, url).await?,
        "Apple doesn't know this device any more. Try again."
    );
    db.add_push_device(user_id, device, Some(url)).await?;
    Ok(())
}

/// The public half of the server's key, as a browser takes it.
pub async fn public_key(db: &Database) -> Result<String> {
    Ok(BASE64.encode(point(&key(db).await?.public_key())))
}

async fn key(db: &Database) -> Result<SecretKey> {
    let stored = db.push_key(&BASE64.encode(new_key().to_bytes())).await?;
    let bytes = BASE64.decode(stored).context("the push key")?;
    SecretKey::from_slice(&bytes).context("the push key")
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("OS RNG");
    bytes
}

fn new_key() -> SecretKey {
    // Hardly any 32 bytes aren't a key.
    loop {
        if let Ok(key) = SecretKey::from_slice(&random::<32>()) {
            return key;
        }
    }
}

fn point(key: &PublicKey) -> Vec<u8> {
    key.to_encoded_point(false).as_bytes().to_vec()
}

/// The title, and what's left where the money came from: its envelope, or else safe to spend.
fn text(
    charge: &Transaction,
    safe: &SafeToSpend,
    envelopes: &[Envelope],
    now: OffsetDateTime,
) -> (String, String) {
    let title = format!("{} · {}", money(-charge.amount_cents), charge.description);
    // Safe to spend doesn't count an envelope without a balance. Nor is Beacon's Free-to-Spend among these: it's the
    // money that is in no envelope.
    let its = charge.envelope.as_ref();
    let its = its.and_then(|its| envelopes.iter().find(|e| e.id == its.id));
    if let Some((e, cents)) = its.and_then(|e| Some((e, e.balance_cents?))) {
        let left = if cents < 0 { "overspent" } else { "left" };
        return (title, format!("{}: {} {left}", e.name, money(cents.abs())));
    }
    let old = safe.checking.iter().any(|a| {
        let at = a.as_of.as_deref();
        at.and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
            .is_some_and(|at| now - at > OLD_BALANCE)
    });
    let body = match safe.cents {
        Some(cents) if old => format!("Safe to spend: {} (old balance)", money(cents)),
        Some(cents) => format!("Safe to spend: {}", money(cents)),
        None => "Safe to spend: not known yet".into(),
    };
    (title, body)
}

fn message(title: &str, body: &str, url: &str) -> String {
    let notification = json!({ "title": title, "body": body, "navigate": format!("{url}/") });
    json!({ "web_push": 8030, "notification": notification }).to_string()
}

/// Send a message to a device. False if it no longer takes any: the app was removed, or notifications were
/// turned off.
async fn send(key: &SecretKey, device: &Device, message: &str, url: &str) -> Result<bool> {
    static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("the client's settings are fixed")
    });
    let body = encrypt(device, message.as_bytes(), &new_key(), random())?;
    let to = Url::parse(&device.endpoint).context("the device's address")?;
    let resp = HTTP
        .post(to.clone())
        .header("ttl", KEEP_SECS)
        .header("urgency", "high")
        .header("content-encoding", "aes128gcm")
        .header("content-type", "application/octet-stream")
        .header("authorization", signature(key, &to, url, auth::now()))
        .body(body)
        .send()
        .await
        // Whoever knows the address can bother the device, so it stays out of the log.
        .map_err(|e| anyhow!(e.without_url()).context("can't reach Apple's push service"))?;
    match resp.status() {
        status if status.is_success() => Ok(true),
        StatusCode::NOT_FOUND | StatusCode::GONE => Ok(false),
        status => {
            let why = resp.text().await.unwrap_or_default();
            let why: String = why.chars().take(200).collect();
            Err(anyhow!("Apple's push service answered {status}: {why}"))
        }
    }
}

/// The header that proves who sends (RFC 8292). `url` says whom to contact about it.
fn signature(key: &SecretKey, to: &Url, url: &str, now: u64) -> String {
    let claims = json!({
        "aud": to.origin().ascii_serialization(),
        "exp": (now / SIGNATURE_SECS + 2) * SIGNATURE_SECS,
        "sub": url,
    });
    let header = json!({ "typ": "JWT", "alg": "ES256" });
    let signed = [header, claims]
        .map(|part| BASE64.encode(part.to_string()))
        .join(".");
    let signature: Signature = SigningKey::from(key).sign(signed.as_bytes());
    format!(
        "vapid t={signed}.{}, k={}",
        BASE64.encode(signature.to_bytes()),
        BASE64.encode(point(&key.public_key()))
    )
}

/// Encrypt a message for a device (RFC 8291), with a key and a salt that are only used once.
fn encrypt(device: &Device, message: &[u8], key: &SecretKey, salt: [u8; 16]) -> Result<Vec<u8>> {
    let invalid = "the device's keys aren't valid";
    let theirs = BASE64.decode(&device.keys.p256dh).context(invalid)?;
    let secret = BASE64.decode(&device.keys.auth).context(invalid)?;
    let their_key = PublicKey::from_sec1_bytes(&theirs).context(invalid)?;
    let ours = point(&key.public_key());

    let shared = p256::ecdh::diffie_hellman(key.to_nonzero_scalar(), their_key.as_affine());
    let derive = |salt: &[u8], from: &[u8], info: &[u8], to: &mut [u8]| {
        Hkdf::<Sha256>::new(Some(salt), from)
            .expand(info, to)
            .expect("a short output")
    };
    let mut both = [0; 32];
    let info = [b"WebPush: info\0", &theirs[..], &ours].concat();
    derive(&secret, shared.raw_secret_bytes(), &info, &mut both);
    let (mut content_key, mut nonce) = ([0; 16], [0; 12]);
    derive(
        &salt,
        &both,
        b"Content-Encoding: aes128gcm\0",
        &mut content_key,
    );
    derive(&salt, &both, b"Content-Encoding: nonce\0", &mut nonce);

    // The 2 marks the end of the last record, and there's only one.
    let sealed = Aes128Gcm::new(&content_key.into())
        .encrypt(Nonce::from_slice(&nonce), &[message, &[2]].concat()[..])
        .map_err(|_| anyhow!("can't encrypt the message"))?;
    let length = [ours.len() as u8];
    Ok([&salt[..], &4096u32.to_be_bytes(), &length, &ours, &sealed].concat())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use finances_api::push::DeviceKeys;
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    /// A stand-in for a phone and its push service, which answers with `status`.
    pub struct Phone {
        key: SecretKey,
        pub device: Device,
        got: Arc<Mutex<Got>>,
    }
    struct Got {
        status: StatusCode,
        requests: Vec<(HeaderMap, Vec<u8>)>,
    }

    impl Phone {
        pub async fn new() -> Phone {
            let status = StatusCode::CREATED;
            let got = Arc::new(Mutex::new(Got {
                status,
                requests: vec![],
            }));
            let take = |State(got): State<Arc<Mutex<Got>>>,
                        headers: HeaderMap,
                        body: axum::body::Bytes| async move {
                let mut got = got.lock().unwrap();
                got.requests.push((headers, body.to_vec()));
                got.status
            };
            let app = axum::Router::new()
                .route("/device", post(take))
                .with_state(got.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/device", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await });
            let key = new_key();
            let keys = DeviceKeys {
                p256dh: BASE64.encode(point(&key.public_key())),
                auth: BASE64.encode(random::<16>()),
            };
            Phone {
                key,
                device: Device { endpoint, keys },
                got,
            }
        }

        pub fn answer(&self, status: u16) {
            self.got.lock().unwrap().status = StatusCode::from_u16(status).unwrap();
        }

        /// The title and body of each notification since the last time, decrypted as a phone does.
        pub fn shown(&self, navigate: &str) -> Vec<(String, String)> {
            let requests = std::mem::take(&mut self.got.lock().unwrap().requests);
            let read = |(_, body): (HeaderMap, Vec<u8>)| {
                let message: Value = serde_json::from_slice(&self.decrypt(&body)).unwrap();
                assert_eq!(message["web_push"], 8030);
                let n = &message["notification"];
                assert_eq!(n["navigate"], navigate);
                let part = |name: &str| n[name].as_str().unwrap().to_string();
                (part("title"), part("body"))
            };
            requests.into_iter().map(read).collect()
        }

        fn decrypt(&self, body: &[u8]) -> Vec<u8> {
            let (salt, rest) = body.split_at(16);
            assert_eq!(rest[..5], [0, 0, 16, 0, 65]);
            let (sender, sealed) = rest[5..].split_at(65);
            let sender_key = PublicKey::from_sec1_bytes(sender).unwrap();
            let shared =
                p256::ecdh::diffie_hellman(self.key.to_nonzero_scalar(), sender_key.as_affine());
            let auth = BASE64.decode(&self.device.keys.auth).unwrap();
            let own = point(&self.key.public_key());
            let info = [b"WebPush: info\0", &own[..], sender].concat();
            let mut both = [0; 32];
            let hkdf = Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes());
            hkdf.expand(&info, &mut both).unwrap();
            let hkdf = Hkdf::<Sha256>::new(Some(salt), &both);
            let (mut key, mut nonce) = ([0; 16], [0; 12]);
            hkdf.expand(b"Content-Encoding: aes128gcm\0", &mut key)
                .unwrap();
            hkdf.expand(b"Content-Encoding: nonce\0", &mut nonce)
                .unwrap();
            let mut text = Aes128Gcm::new(&key.into())
                .decrypt(Nonce::from_slice(&nonce), sealed)
                .unwrap();
            assert_eq!(text.pop(), Some(2));
            text
        }
    }

    #[test]
    fn it_encrypts_as_the_standards_example() {
        // RFC 8291, section 5. The keys are published there.
        let device = Device {
            endpoint: String::new(),
            keys: DeviceKeys {
                p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4".into(),
                auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
            },
        };
        let sender = BASE64
            .decode("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")
            .unwrap();
        let salt = BASE64.decode("DGv6ra1nlYgDCS1FRnbzlw").unwrap();
        let sealed = encrypt(
            &device,
            b"When I grow up, I want to be a watermelon",
            &SecretKey::from_slice(&sender).unwrap(),
            salt.try_into().unwrap(),
        );
        assert_eq!(
            BASE64.encode(sealed.unwrap()),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn a_signature_is_for_one_push_service_and_changes_rarely() {
        use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
        let key = new_key();
        let to = Url::parse("https://web.push.apple.com/some/device").unwrap();
        let now = auth::now();
        let header = signature(&key, &to, "https://app.test", now);
        let (token, public) = header
            .strip_prefix("vapid t=")
            .and_then(|h| h.split_once(", k="))
            .unwrap();
        let public = BASE64.decode(public).unwrap();
        assert_eq!(public, point(&key.public_key()));
        let mut rules = Validation::new(Algorithm::ES256);
        rules.set_audience(&["https://web.push.apple.com"]);
        let (x, y) = (
            BASE64.encode(&public[1..33]),
            BASE64.encode(&public[33..65]),
        );
        let verifier = DecodingKey::from_ec_components(&x, &y).unwrap();
        let claims = decode::<Value>(token, &verifier, &rules).unwrap().claims;
        assert_eq!(claims["sub"], "https://app.test");
        let left = claims["exp"].as_u64().unwrap() - now;
        assert!(left > 3600 && left < 24 * 3600, "Apple takes up to a day");

        let start = now / SIGNATURE_SECS * SIGNATURE_SECS;
        let at = |now| signature(&key, &to, "https://app.test", now);
        assert_eq!(at(start), at(start + SIGNATURE_SECS - 1));
    }

    #[tokio::test]
    async fn only_apples_push_service_gets_requests() {
        let db = Database::in_memory().await;
        let user = db.local_user().await.unwrap();
        let mut device = Phone::new().await.device;
        for endpoint in [
            device.endpoint.clone(),
            "https://192.168.1.1/".into(),
            "https://push.apple.com.example.com/x".into(),
            "https://evilpush.apple.com/x".into(),
            "https://web.push.apple.com:8443/x".into(),
            "http://web.push.apple.com/x".into(),
        ] {
            device.endpoint = endpoint;
            let refused = turn_on(&db, &user, &device, "https://app.test").await;
            assert!(refused.unwrap_err().to_string().contains("Apple's devices"));
        }
        assert!(db.push_devices(&user).await.unwrap().is_empty());
    }
}
