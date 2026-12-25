//! Merchants' logos (docs/transactions.md): fetched from Plaid, imported from Beacon Budget or chosen by
//! the user, then served from the database. [`crate::web`] looks for ones to choose from.

use crate::store::Database;
use anyhow::{Context, Result, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use finances_api::ledger::MAX_LOGO;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

/// Where Plaid keeps logos, the only hosts we fetch from.
const PLAID_HOSTS: [&str; 2] = [
    "plaid-merchant-logos.plaid.com",
    "plaid-counterparty-logos.plaid.com",
];

/// What `crates/ui/src/beacon-logos.js` saves from Beacon's web app.
#[derive(Deserialize)]
pub struct BeaconLogos {
    /// A merchant's name in Beacon, and its logo's address.
    pub merchants: HashMap<String, String>,
    /// Each address's file, in base64.
    pub images: HashMap<String, String>,
}

/// Read the file, without the images that a browser can't show and the merchants they belong to.
pub fn read_beacon(file: &[u8]) -> Result<BeaconLogos> {
    let mut logos: BeaconLogos =
        serde_json::from_slice(file).context("this isn't a file of logos from Beacon")?;
    logos
        .images
        .retain(|_, image| STANDARD.decode(image).is_ok_and(|i| usable(&i)));
    logos
        .merchants
        .retain(|_, url| logos.images.contains_key(url));
    Ok(logos)
}

fn usable(image: &[u8]) -> bool {
    check(image).is_ok()
}

/// Whether we can keep this file as a logo. The error is for the user.
pub fn check(image: &[u8]) -> Result<()> {
    ensure!(image.len() <= MAX_LOGO, "It's larger than 1 MB.");
    ensure!(
        content_type(image).is_some(),
        "It isn't a PNG, JPEG, GIF, WebP or ICO image."
    );
    Ok(())
}

/// The type of an image from its first bytes. Only bitmaps: an SVG can hold scripts.
pub fn content_type(image: &[u8]) -> Option<&'static str> {
    match image {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [0, 0, 1, 0, ..] => Some("image/x-icon"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// A merchant's logo: the user's choice, else a source's. One that isn't saved yet is fetched and saved
/// first.
pub async fn logo(db: &Database, user_id: &str, merchant_id: &str) -> Result<Option<Vec<u8>>> {
    if let Some(image) = db.chosen_logo(user_id, merchant_id).await? {
        return Ok(Some(STANDARD.decode(image).context("a chosen logo")?));
    }
    let Some((url, image)) = db.logo(user_id, merchant_id).await? else {
        return Ok(None);
    };
    Ok(Some(match image {
        Some(image) => STANDARD.decode(image).context("a saved logo")?,
        None => save(db, user_id, &url).await?,
    }))
}

/// Save every logo that isn't yet, so that none depends on its source later. One that fails is tried
/// again the next time, or when a page asks for it.
pub async fn save_missing(db: Database, user_id: String) {
    let urls = match db.missing_logos(&user_id).await {
        Ok(urls) => urls,
        Err(e) => return tracing::warn!(error = %e, "listing missing logos"),
    };
    for url in urls {
        if let Err(e) = save(&db, &user_id, &url).await {
            tracing::warn!(error = %format!("{e:#}"), "merchant logo");
        }
    }
}

async fn save(db: &Database, user_id: &str, url: &str) -> Result<Vec<u8>> {
    let image = fetch(url).await?;
    db.save_logo(user_id, url, &STANDARD.encode(&image)).await?;
    Ok(image)
}

async fn fetch(url: &str) -> Result<Vec<u8>> {
    static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("the client's settings are fixed")
    });
    let url = reqwest::Url::parse(url)?;
    ensure!(
        url.scheme() == "https" && url.host_str().is_some_and(|h| PLAID_HOSTS.contains(&h)),
        "it isn't at Plaid"
    );
    let resp = HTTP.get(url).send().await?.error_for_status()?;
    ensure!(
        resp.content_length().is_some_and(|n| n <= MAX_LOGO as u64),
        "it's too large"
    );
    let image = resp.bytes().await?.to_vec();
    ensure!(usable(&image), "it isn't an image we can show");
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_from_beacon_loses_what_a_browser_shouldnt_show() {
        let png = STANDARD.encode(b"\x89PNG\r\n\x1a\nrest");
        let svg = STANDARD.encode(b"<svg onload='alert(1)'/>");
        let file = serde_json::json!({
            "merchants": { "Cafe": "https://a.test/1", "Bad": "https://a.test/2", "Gone": "https://a.test/3" },
            "images": { "https://a.test/1": png, "https://a.test/2": svg },
        });
        let read = read_beacon(file.to_string().as_bytes()).unwrap();
        assert_eq!(read.merchants.keys().collect::<Vec<_>>(), ["Cafe"]);
        assert_eq!(read.images.keys().collect::<Vec<_>>(), ["https://a.test/1"]);
        assert!(read_beacon(b"Date,Amount").is_err());
    }

    #[tokio::test]
    async fn nothing_is_fetched_from_elsewhere() {
        for url in [
            "http://plaid-merchant-logos.plaid.com/a.png",
            "https://192.168.0.20/a.png",
            "https://plaid-merchant-logos.plaid.com.evil.test/a.png",
        ] {
            let e = fetch(url).await.unwrap_err();
            assert_eq!(e.to_string(), "it isn't at Plaid", "{url}");
        }
    }
}
