//! Calls to the server's `/api`.

use finances_api::{ApiError, Me};
use gloo_net::http::{Request, RequestBuilder, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Every mutating call carries this header (the server's CSRF check).
fn csrf(r: RequestBuilder) -> RequestBuilder {
    r.header("x-requested-with", "finances-ui")
}

#[allow(dead_code)] // no page needs it yet
/// Who's logged in; `None` means go to `/auth/login?to=<path>` (a full page load, not a route).
///
/// `None` covers a 401 from the server and a redirect, which is Cloudflare Access sending a lapsed
/// session to its login (followed, it would fail as a cross-origin fetch).
pub async fn me() -> Result<Option<Me>, String> {
    let resp = Request::get("/api/me")
        .redirect(web_sys::RequestRedirect::Manual)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.type_() == web_sys::ResponseType::Opaqueredirect || resp.status() == 401 {
        return Ok(None);
    }
    decode(resp).await.map(Some)
}

pub async fn get<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    decode(Request::get(url).send().await.map_err(|e| e.to_string())?).await
}

pub async fn post<B: Serialize, T: DeserializeOwned>(url: &str, body: &B) -> Result<T, String> {
    let req = csrf(Request::post(url))
        .json(body)
        .map_err(|e| e.to_string())?;
    decode(req.send().await.map_err(|e| e.to_string())?).await
}

pub async fn put<B: Serialize, T: DeserializeOwned>(url: &str, body: &B) -> Result<T, String> {
    let req = csrf(Request::put(url))
        .json(body)
        .map_err(|e| e.to_string())?;
    decode(req.send().await.map_err(|e| e.to_string())?).await
}

pub async fn delete<T: DeserializeOwned>(url: &str) -> Result<T, String> {
    let req = csrf(Request::delete(url));
    decode(req.send().await.map_err(|e| e.to_string())?).await
}

/// `file` is one the user picked, or bytes.
pub async fn put_file<T: DeserializeOwned>(
    url: &str,
    file: impl Into<leptos::wasm_bindgen::JsValue>,
) -> Result<T, String> {
    let req = csrf(Request::put(url))
        .body(file)
        .map_err(|e| e.to_string())?;
    decode(req.send().await.map_err(|e| e.to_string())?).await
}

pub async fn post_file<T: DeserializeOwned>(url: &str, file: web_sys::File) -> Result<T, String> {
    let req = csrf(Request::post(url))
        .body(file)
        .map_err(|e| e.to_string())?;
    decode(req.send().await.map_err(|e| e.to_string())?).await
}

async fn decode<T: DeserializeOwned>(resp: Response) -> Result<T, String> {
    if resp.ok() {
        return resp.json().await.map_err(|e| e.to_string());
    }
    let status = resp.status();
    match resp.json::<ApiError>().await {
        Ok(e) => Err(e.error),
        Err(_) => Err(format!("HTTP {status}")),
    }
}
