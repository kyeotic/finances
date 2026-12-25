//! Asks Claude where a merchant's logo is (docs/transactions.md, "Logos"). It searches the web and names
//! pages; [`crate::web`] fetches the images from them, and the user picks one.

use anyhow::{Context, Result, bail};
use clap::Args;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const API: &str = "https://api.anthropic.com/v1/messages";
/// The cheapest one. Its mistakes cost little, as the user sees each image before it's saved.
const MODEL: &str = "claude-haiku-5-5";
/// Each costs 1 cent, more than all the tokens.
const MAX_SEARCHES: u32 = 3;
/// How often to continue an answer that the API paused.
const MAX_PAUSES: usize = 3;
/// For the whole answer. Cloudflare gives up on a request after 100 seconds.
const TIMEOUT: Duration = Duration::from_secs(70);

/// Claude. Off unless `ANTHROPIC_API_KEY` is set.
#[derive(Args, Clone)]
pub struct ClaudeArgs {
    /// A key from the Claude Console. Every user's searches are billed to it.
    #[arg(long, env = "ANTHROPIC_API_KEY", hide_env_values = true)]
    pub anthropic_api_key: Option<String>,
}

impl ClaudeArgs {
    pub fn client(&self) -> Result<Option<Claude>> {
        let key = self.anthropic_api_key.as_deref().map(str::trim);
        key.filter(|k| !k.is_empty())
            .map(|key| Claude::new(API, key))
            .transpose()
    }
}

pub struct Claude {
    http: reqwest::Client,
    url: String,
}

#[derive(Deserialize)]
struct Message {
    content: Vec<Value>,
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct Pages {
    pages: Vec<String>,
}

impl Claude {
    fn new(url: &str, key: &str) -> Result<Self> {
        let mut key = HeaderValue::from_str(key).context("ANTHROPIC_API_KEY")?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", key);
        headers.insert("anthropic-version", HeaderValue::from_static("2026-10-21"));
        Ok(Self {
            http: reqwest::Client::builder()
                .default_headers(headers)
                .build()?,
            url: url.into(),
        })
    }

    /// The addresses of web pages whose icon or preview image is probably the merchant's logo, the best
    /// first. Empty if Claude can't tell who the merchant is. The error is for the user.
    pub async fn logo_pages(&self, merchant: &str) -> Result<Vec<String>> {
        tokio::time::timeout(TIMEOUT, self.ask(merchant))
            .await
            .context("it took too long.")?
    }

    async fn ask(&self, merchant: &str) -> Result<Vec<String>> {
        let question = format!(
            "A budget app shows a logo next to each merchant in the user's bank transactions. Find web \
             pages that have the logo of this one:\n\n<merchant>{merchant}</merchant>\n\n\
             The name comes from a bank statement, so it can be shortened, or have a city or a store \
             number in it. Search the web to find out which business it is. For one branch of a chain, \
             use the chain.\n\n\
             Answer with up to 4 page addresses, the best first. The app takes each page's icon and its \
             preview image. The business's own home page is best. Then come pages whose preview image is \
             the logo, such as its app in Apple's App Store or its Wikipedia article. If the name fits \
             several businesses, give the home page of each, and the user picks one. If you can't tell \
             which business it is, answer with an empty list."
        );
        let mut messages = vec![json!({ "role": "user", "content": question })];
        for _ in 0..=MAX_PAUSES {
            let resp = self
                .http
                .post(&self.url)
                .json(&json!({
                    "model": MODEL,
                    "max_tokens": 8000,
                    "messages": messages,
                    "tools": [{
                        "type": "web_search_20250305",
                        "name": "web_search",
                        "max_uses": MAX_SEARCHES,
                    }],
                    "output_config": { "format": { "type": "json_schema", "schema": {
                        "type": "object",
                        "properties": {
                            "pages": { "type": "array", "items": { "type": "string" } },
                        },
                        "required": ["pages"],
                        "additionalProperties": false,
                    } } },
                }))
                .send()
                .await
                .map_err(|_| anyhow::anyhow!("its API can't be reached."))?;
            let status = resp.status();
            let answer: Value = resp
                .json()
                .await
                .with_context(|| format!("its API answered with {status}."))?;
            if !status.is_success() {
                // Such as a wrong key or no credit left.
                bail!("{}", answer["error"]["message"].as_str().unwrap_or("error"));
            }
            let answer: Message = serde_json::from_value(answer).context("not a message")?;
            match answer.stop_reason.as_deref() {
                Some("pause_turn") => {
                    messages.push(json!({ "role": "assistant", "content": answer.content }));
                }
                Some("end_turn") => {
                    // It may write something before it searches.
                    let last = answer.content.iter().rev().find_map(|b| b["text"].as_str());
                    let pages: Pages = serde_json::from_str(last.unwrap_or_default())
                        .context("its answer has no pages.")?;
                    return Ok(pages.pages.into_iter().take(4).collect());
                }
                other => bail!("it stopped early ({}).", other.unwrap_or("no reason")),
            }
        }
        bail!("it took too long.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Json;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;

    /// Pauses once, then answers. Wants the paused part back.
    async fn fake(headers: HeaderMap, Json(req): Json<Value>) -> (StatusCode, Json<Value>) {
        if headers["x-api-key"] != "good" {
            let error = json!({ "type": "error", "error": { "message": "invalid x-api-key" } });
            return (StatusCode::UNAUTHORIZED, Json(error));
        }
        let messages = req["messages"].as_array().unwrap();
        assert!(
            messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("<merchant>Cafe 12</merchant>")
        );
        let search =
            json!({ "type": "server_tool_use", "id": "s", "name": "web_search", "input": {} });
        let answer = if messages.len() == 1 {
            json!({ "content": [search], "stop_reason": "pause_turn" })
        } else {
            assert_eq!(
                messages[1],
                json!({ "role": "assistant", "content": [search] })
            );
            json!({ "stop_reason": "end_turn", "content": [
                { "type": "text", "text": "Let me see." },
                { "type": "web_search_tool_result", "tool_use_id": "s", "content": [] },
                { "type": "text", "text": "{\"pages\":[\"https://cafe.test/\"]}" },
            ] })
        };
        (StatusCode::OK, Json(answer))
    }

    #[tokio::test]
    async fn it_finishes_a_paused_answer_and_passes_errors_on() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().route("/", post(fake));
        tokio::spawn(async move { axum::serve(listener, app).await });

        let claude = Claude::new(&url, "good").unwrap();
        assert_eq!(
            claude.logo_pages("Cafe 12").await.unwrap(),
            ["https://cafe.test/"]
        );
        let e = Claude::new(&url, "bad")
            .unwrap()
            .logo_pages("Cafe 12")
            .await;
        assert_eq!(e.unwrap_err().to_string(), "invalid x-api-key");
    }
}
