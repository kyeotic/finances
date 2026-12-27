//! Looks for logos on the web, at addresses that the user or Claude gives.
//!
//! The server sits in the home network, so an address must never lead to another machine there. Each
//! connection is https on its usual port, to a host with a name and a public IPv4 address, and so is
//! every redirect. The addresses checked are the ones connected to, so a name can't change its answer
//! in between.

use crate::logos;
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use finances_api::ledger::MAX_LOGO;
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// How many of a page's images to try, and how many to offer from all pages.
const PER_PAGE: usize = 8;
const OFFERED: usize = 12;

/// The images at `address` that could be a logo, the best first, as `data:` URLs: the image itself, or
/// the icons and the preview image of a page. An address that is a `data:` URL already holds its image.
/// The error is for the user.
pub async fn look_up(address: &str) -> Result<Vec<String>> {
    let address = address.trim();
    if let Some(data) = address.strip_prefix("data:") {
        let image = inline(data)?;
        logos::check(&image)?;
        return Ok(vec![data_url(&image)]);
    }
    let address = match address.split_once("://") {
        Some(("http" | "https", rest)) => rest,
        Some(_) => bail!("It isn't a web address."),
        None => address,
    };
    let url = Url::parse(&format!("https://{address}"))
        .map_err(|_| anyhow!("It isn't a web address."))?;
    ensure!(allowed(&url), "It isn't a public web address.");
    let front = url.path() == "/";
    let (url, body) = get(url).await?;
    if logos::content_type(&body).is_some() {
        logos::check(&body)?;
        return Ok(vec![data_url(&body)]);
    }
    let tries: Vec<_> = images(&url, front, &String::from_utf8_lossy(&body))
        .into_iter()
        .map(|image| tokio::spawn(get(image)))
        .collect();
    let mut found = vec![];
    for image in tries {
        if let Ok(Ok((_, image))) = image.await
            && logos::check(&image).is_ok()
        {
            let image = data_url(&image);
            if !found.contains(&image) {
                found.push(image);
            }
        }
    }
    Ok(found)
}

/// [`look_up`] for the pages that Claude named. One that fails is left out. If one isn't a site's front
/// page, only its best image counts: the others are the site's, such as Apple's on an app's page.
pub async fn look_up_all(addresses: &[String]) -> Vec<String> {
    let tries: Vec<_> = addresses
        .iter()
        .cloned()
        .map(|address| {
            tokio::spawn(async move {
                let mut found = look_up(&address).await?;
                if Url::parse(&address).is_ok_and(|url| url.path() != "/") {
                    found.truncate(1);
                }
                anyhow::Ok(found)
            })
        })
        .collect();
    let mut found = vec![];
    for images in tries {
        for image in images.await.ok().and_then(Result::ok).unwrap_or_default() {
            if !found.contains(&image) {
                found.push(image);
            }
        }
    }
    found.truncate(OFFERED);
    found
}

/// The file in a `data:` URL, from after its scheme.
fn inline(url: &str) -> Result<Vec<u8>> {
    let incomplete = "The image's data isn't complete. Copy all of it.";
    let (kind, data) = url.split_once(',').context(incomplete)?;
    let data: Vec<u8> = percent_encoding::percent_decode_str(data).collect();
    if !kind.ends_with(";base64") {
        // Text, as an SVG often is.
        return Ok(data);
    }
    // Some leave out the padding.
    let end = data.iter().rposition(|b| *b != b'=').map_or(0, |i| i + 1);
    STANDARD_NO_PAD.decode(&data[..end]).context(incomplete)
}

fn data_url(image: &[u8]) -> String {
    let kind = logos::content_type(image).unwrap_or("application/octet-stream");
    format!("data:{kind};base64,{}", STANDARD.encode(image))
}

/// What's at `url`, and where that was after redirects. No more than one byte over [`MAX_LOGO`]: enough
/// to tell that an image is too large, and for the head of a page.
async fn get(url: Url) -> Result<(Url, Vec<u8>)> {
    static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(PublicOnly))
            .redirect(Policy::custom(|to| {
                if to.previous().len() > 5 || !allowed(to.url()) {
                    to.stop()
                } else {
                    to.follow()
                }
            }))
            .timeout(Duration::from_secs(10))
            // Wikipedia, for one, refuses a client that only pretends to be a browser.
            .user_agent("Mozilla/5.0 (compatible; Kyeeper/0.1)")
            .build()
            .expect("the client's settings are fixed")
    });
    ensure!(allowed(&url), "It isn't a public web address.");
    let failed = "The site didn't answer.";
    let mut resp = HTTP.get(url).send().await.context(failed)?;
    let status = resp.status();
    ensure!(status.is_success(), "The site answered with {status}.");
    let mut body = vec![];
    while let Some(chunk) = resp.chunk().await.context(failed)? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_LOGO {
            body.truncate(MAX_LOGO + 1);
            break;
        }
    }
    Ok((resp.url().clone(), body))
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https" && url.port().is_none() && url.domain().is_some()
}

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|a| public(a.ip())).collect();
            if public.is_empty() {
                return Err("no public address".into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// Whether an address is out on the internet. No IPv6 one counts, because machines at home can have
/// public ones.
fn public(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip else { return false };
    let within = |net: [u8; 4], bits: u32| {
        (u32::from(ip) ^ u32::from(Ipv4Addr::from(net))) >> (32 - bits) == 0
    };
    // https://www.iana.org/assignments/iana-ipv4-special-registry
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || within([0, 0, 0, 0], 8)
        || within([100, 64, 0, 0], 10) // carriers' and Tailscale's
        || within([192, 0, 0, 0], 24)
        || within([198, 18, 0, 0], 15)
        || within([224, 0, 0, 0], 3))
}

/// Where the images that stand for a page are, the best first: its icons by size, its preview image, then
/// where icons are by convention. A site's front page has the preview after the icons, as it's often a
/// wide picture. Any other page has it first: the icons there are the site's, such as Wikipedia's on an
/// article.
fn images(page: &Url, front: bool, html: &str) -> Vec<Url> {
    let mut icons = vec![];
    let mut previews = vec![];
    for (at, _) in html.match_indices('<') {
        let tag = &html[at + 1..];
        let name = tag.get(..5).unwrap_or_default().to_ascii_lowercase();
        if !matches!(name.trim_end(), "link" | "meta") {
            continue;
        }
        let attributes = attributes(&tag[4..]);
        let get = |name: &str| attributes.get(name).map_or("", String::as_str);
        if name.starts_with("link") {
            let rel = get("rel").to_ascii_lowercase();
            let usual = if rel.contains("apple-touch-icon") {
                180
            } else if rel.split_whitespace().any(|r| r == "icon") {
                // An SVG is sharp at any size.
                if get("type").contains("svg") { 180 } else { 32 }
            } else {
                continue;
            };
            let size = get("sizes").split(['x', 'X', ' ']).next();
            let size = size.and_then(|s| s.parse().ok()).unwrap_or(usual);
            icons.push((size, get("href").to_string()));
        } else if get("property") == "og:image" || get("name") == "twitter:image" {
            previews.push(get("content").to_string());
        }
    }
    icons.sort_by_key(|(size, _): &(u32, _)| std::cmp::Reverse(*size));
    let icons = icons.into_iter().map(|(_, href)| href).take(PER_PAGE - 3);
    let mut addresses: Vec<String> = icons.collect();
    let at = if front { addresses.len() } else { 0 };
    addresses.splice(at..at, previews.into_iter().take(1));
    addresses.extend(["/apple-touch-icon.png".into(), "/favicon.ico".into()]);
    let mut found = vec![];
    for address in addresses.iter().filter(|a| !a.is_empty()) {
        let Ok(mut url) = page.join(address) else {
            continue;
        };
        // Shops made with Shopify say http for images that they have on https too.
        if url.scheme() == "http" {
            let _ = url.set_scheme("https");
        }
        if !found.contains(&url) {
            found.push(url);
        }
    }
    found
}

/// The attributes of an HTML tag, from after its name.
fn attributes(tag: &str) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))
            .unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        if name.is_empty() {
            return found;
        }
        rest = after.trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, rest) = match quote {
                Some(quote) => after[1..].split_once(quote).unwrap_or((&after[1..], "")),
                None => after.split_at(
                    after
                        .find(|c: char| c.is_whitespace() || c == '>')
                        .unwrap_or(after.len()),
                ),
            };
        }
        found
            .entry(name.to_ascii_lowercase())
            .or_insert_with(|| value.trim().replace("&amp;", "&"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_address_never_leads_into_the_home_network() {
        for address in [
            "192.168.0.20/a.png",
            "https://127.0.0.1",
            "https://2130706433/", // 127.0.0.1 as one number
            "https://[::1]/",
            "https://example.com:8443/",
            "https://user@10.0.0.1/",
        ] {
            let e = look_up(address).await.unwrap_err();
            assert_eq!(e.to_string(), "It isn't a public web address.", "{address}");
        }
        let e = look_up("file:///etc/passwd").await.unwrap_err();
        assert_eq!(e.to_string(), "It isn't a web address.");
        // A name that leads to one of our own machines.
        let e = look_up("localhost").await.unwrap_err();
        assert!(format!("{e:?}").contains("no public address"), "{e:?}");
    }

    #[tokio::test]
    async fn an_address_can_be_the_image_itself() {
        // The bytes 89 50 4e 47 fb fe, whose base64 has both special characters.
        let png = "data:image/png;base64,iVBOR/v+";
        for address in [png, " data:image/png;base64,iVBOR%2Fv%2B\n"] {
            assert_eq!(look_up(address).await.unwrap(), [png], "{address}");
        }
        let padded = "data:image/png;base64,iVBORw==";
        for address in [
            padded,
            "data:;base64,iVBORw",
            "data:image/png;base64,iVBORw%3D%3D",
        ] {
            assert_eq!(look_up(address).await.unwrap(), [padded], "{address}");
        }
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' fill='#fff'/>";
        let escaped = svg.replace('<', "%3C").replace('#', "%23");
        for svg_address in [
            format!("data:image/svg+xml,{escaped}"),
            format!("data:image/svg+xml;utf8,{svg}"),
        ] {
            let found = look_up(&svg_address).await.unwrap();
            assert_eq!(found, [data_url(svg.as_bytes())], "{svg_address}");
        }
        for (address, why) in [
            ("data:image/png;base64", "isn't complete"),
            ("data:image/png;base64,iVBORw0KG…AAA", "isn't complete"),
            ("data:text/html,<p>Hello", "isn't a PNG"),
        ] {
            let e = look_up(address).await.unwrap_err().to_string();
            assert!(e.contains(why), "{address}: {e}");
        }
    }

    #[test]
    fn only_public_addresses_count() {
        for ip in [
            "10.1.2.3",
            "172.31.0.1",
            "192.168.0.20",
            "127.0.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "100.127.255.255",
            "198.19.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::ffff:192.168.0.20",
            "2606:4700:4700::1111",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "172.32.0.1",
            "198.20.0.1",
            "223.255.255.255",
        ] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_pages_icons_come_before_its_preview_image() {
        let html = r#"<HTML><head><link rel="stylesheet" href="/s.css">
            <meta content='http://cdn.test/wide.jpg?a=1&amp;b=2' property="og:image"/>
            <link href=/small.png rel="shortcut icon">
            <LINK REL="icon" sizes="192x192" href="big.png"/>
            <link rel="apple-touch-icon" href="//cdn.test/touch.png" >
            <link rel="mask-icon" href="/mask.svg"><link"#;
        let page = Url::parse("https://shop.test/us/").unwrap();
        let found = |front| {
            let found = images(&page, front, html);
            found.iter().map(Url::to_string).collect::<Vec<_>>()
        };
        assert_eq!(
            found(true),
            [
                "https://shop.test/us/big.png",
                "https://cdn.test/touch.png",
                "https://shop.test/small.png",
                "https://cdn.test/wide.jpg?a=1&b=2",
                "https://shop.test/apple-touch-icon.png",
                "https://shop.test/favicon.ico",
            ]
        );
        assert_eq!(found(false)[0], "https://cdn.test/wide.jpg?a=1&b=2");
    }
}
