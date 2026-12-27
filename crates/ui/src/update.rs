//! Replaces the running app with a new version once one is deployed. An app on an iPhone's home screen has
//! no way to reload, and iOS can keep it in memory for days.

use crate::api;
use gloo_net::http::Request;
use js_sys::Date;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos::wasm_bindgen::JsCast;
use leptos_router::hooks::use_location;
use std::time::Duration;
use web_sys::{
    Document, DomParser, Element, HtmlInputElement, RequestRedirect, ResponseType, SupportedType,
    UrlSearchParams,
};

/// How often to try again when the server can't be reached, and after how long: right after iOS brings the
/// app back, there may be no network yet.
const RETRIES: u32 = 2;
const RETRY_AFTER: Duration = Duration::from_secs(3);
/// On the page while the user is in the middle of something that a reload would lose.
const EDITING: &str = "dialog[open], form.edit, form.names, td input, .assign, .plan, .asking, \
    input[placeholder]:not(:placeholder-shown, form.search *)";
/// Where the browser keeps the version that this app last reloaded for, so that it can't do so forever.
const RELOADED_FOR: &str = "finances-reloaded-for";
/// How far down the page was, for the page after the reload.
const SCROLLED: &str = "finances-scrolled";

/// Looks for a new version when the app starts, when the user comes back to it and when they go to another
/// page, and never in between. Reloads the page for one if that interrupts nothing.
#[component]
pub fn Updates() -> impl IntoView {
    let state = StoredValue::new(State::default());

    look(state);
    // The first is a phone's app or a tab that's shown again, the second a window that was in view all along.
    window_event_listener(ev::visibilitychange, move |_| look(state));
    window_event_listener(ev::focus, move |_| look(state));
    let location = use_location();
    Effect::new(move |before: Option<()>| {
        // `track` alone wouldn't do: a memo that nobody has read yet never changes.
        let _ = (location.pathname.get(), location.search.get());
        if before.is_some() {
            // Once the page before is gone, with what was typed there.
            set_timeout(move || look(state), Duration::ZERO);
        }
    });

    let touched = move || state.update_value(|s| s.touched_at = Date::now());
    window_event_listener(ev::pointerdown, move |_| touched());
    window_event_listener(ev::keydown, move |_| touched());
    window_event_listener(ev::wheel, move |_| touched());
    // A file was chosen, or the page is leaving for the bank's login. The window can get its focus back just
    // before either.
    window_event_listener(ev::change, move |_| touched());
    window_event_listener(ev::beforeunload, move |_| touched());

    if let Ok(Some(storage)) = window().session_storage() {
        let to = storage.get_item(SCROLLED).ok().flatten();
        let _ = storage.remove_item(SCROLLED);
        if let Some(to) = to.and_then(|to| to.parse().ok()) {
            scroll_back(to, state, Date::now());
        }
    }
}

#[derive(Default)]
struct State {
    /// The version to reload for.
    new: Option<String>,
    /// When there was last a reason to look for one.
    looked_at: f64,
    /// When the user last did something.
    touched_at: f64,
}

fn look(state: StoredValue<State>) {
    if document().hidden() {
        return;
    }
    let now = Date::now();
    let before = state.with_value(|s| s.looked_at);
    state.update_value(|s| s.looked_at = now);
    // Coming back can be two events.
    if now - before > 1_000.0 || state.with_value(|s| s.new.is_some()) {
        check(state, RETRIES);
    }
}

fn check(state: StoredValue<State>, retries: u32) {
    if document().hidden() {
        return;
    }
    spawn_local(async move {
        if state.with_value(|s| s.new.is_none()) {
            match find().await {
                Ok(new) => state.update_value(|s| s.new = new),
                Err(()) if retries > 0 => {
                    set_timeout(move || check(state, retries - 1), RETRY_AFTER);
                    return;
                }
                Err(()) => return,
            }
        }
        // Once the user has started on something, it waits for the next time.
        if state.with_value(|s| s.touched_at <= s.looked_at) {
            reload(&state.with_value(|s| s.new.clone()));
        }
    });
}

/// Scroll to where the page was before the reload, once it's long enough again. Safari doesn't by itself.
/// Gives up after 5 seconds, or once the user does something.
fn scroll_back(to: f64, state: StoredValue<State>, started: f64) {
    if state.with_value(|s| s.touched_at) > started || Date::now() - started > 5_000.0 {
        return;
    }
    let page = document().document_element();
    if page.is_some_and(|p| f64::from(p.scroll_height() - p.client_height()) >= to) {
        window().scroll_to_with_x_and_y(0.0, to);
        return;
    }
    let again = move || scroll_back(to, state, started);
    set_timeout(again, Duration::from_millis(100));
}

/// Whether the user is in the middle of something that a reload would lose.
pub fn editing() -> bool {
    let find = |what| document().query_selector(what).ok().flatten();
    // What the list of transactions was searched for is in the address, so only a search that is still
    // being typed would be lost.
    let search = find("form.search input:focus").is_some_and(|field| {
        let sent = window().location().search().unwrap_or_default();
        let sent = UrlSearchParams::new_with_str(&sent).ok();
        let sent = sent.and_then(|sent| sent.get("q")).unwrap_or_default();
        field.unchecked_into::<HtmlInputElement>().value() != sent
    });
    search || find(EDITING).is_some()
}

/// Reload for the version `new`, unless the user is in the middle of something.
fn reload(new: &Option<String>) {
    let (Some(new), Ok(Some(storage))) = (new, window().session_storage()) else {
        return;
    };
    if document().hidden() || editing() || api::saving() {
        return;
    }
    if storage.set_item(RELOADED_FOR, new).is_ok() {
        let scrolled = window().scroll_y().unwrap_or_default();
        let _ = storage.set_item(SCROLLED, &scrolled.to_string());
        let _ = window().location().reload();
    }
}

/// The version on the server, if it isn't the running one. An error if it can't be told, or isn't all there.
async fn find() -> Result<Option<String>, ()> {
    let page = Request::get("/")
        .redirect(RequestRedirect::Manual)
        .send()
        .await
        .map_err(drop)?;
    let storage = window().session_storage().ok().flatten().ok_or(())?;
    let is_new = |version: &String| {
        let tried = storage.get_item(RELOADED_FOR).ok().flatten();
        tried.as_ref() != Some(version)
    };
    if page.type_() == ResponseType::Opaqueredirect {
        // Cloudflare Access wants a login, which only a page load leads to. Until then nothing works.
        return Ok(Some("login".to_string()).filter(is_new));
    }
    if !page.ok() {
        return Err(());
    }
    let html = page.text().await.map_err(drop)?;
    let html = DomParser::new()
        .and_then(|p| p.parse_from_string(&html, SupportedType::TextHtml))
        .map_err(drop)?;
    let files = files(&html);
    if files.is_empty() || files == self::files(&document()) {
        let _ = storage.remove_item(RELOADED_FOR);
        return Ok(None);
    }
    let Some(version) = Some(files.join(" ")).filter(is_new) else {
        return Ok(None);
    };
    // Into the browser's cache, so that the reload is quick and doesn't end on an empty page.
    for file in &files {
        let file = Request::get(file).send().await.map_err(drop)?;
        if !file.ok() {
            return Err(());
        }
        file.binary().await.map_err(drop)?;
    }
    Ok(Some(version))
}

/// The files a page is made of. Their names change with their contents.
fn files(page: &Document) -> Vec<String> {
    let Ok(links) = page.query_selector_all("link[integrity]") else {
        return vec![];
    };
    (0..links.length())
        .filter_map(|i| {
            links
                .item(i)?
                .dyn_into::<Element>()
                .ok()?
                .get_attribute("href")
        })
        .collect()
}
