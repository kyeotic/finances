//! Back and forward buttons for the app on an iPhone's home screen, where iOS shows none of the browser's own.

use js_sys::Reflect;
use leptos::prelude::*;
use leptos::wasm_bindgen::JsValue;
use leptos_router::NavigateOptions;
use leptos_router::hooks::{use_location, use_navigate};
use std::time::Duration;

/// Only on an iPhone or iPad. Browsers have these buttons, as has an app on a Mac, and Android has its own way back.
#[component]
pub fn BackForward() -> impl IntoView {
    let navigator = window().navigator();
    // Only Safari has `standalone`. The standard `display-mode` says "browser" in an app that was installed
    // without a manifest, as Kyeeper is.
    let installed = flag(&navigator, "standalone") == Some(true);
    (installed && navigator.max_touch_points() > 0).then(|| view! { <Buttons /> })
}

#[component]
fn Buttons() -> impl IntoView {
    let location = use_location();
    let navigate = use_navigate();
    let (back, forward) = (RwSignal::new(false), RwSignal::new(false));
    Effect::new(move || {
        let home = location.pathname.get() == "/" && location.search.get().is_empty();
        // The router changes the history only after the location.
        let look = move || {
            back.set(!home || can("canGoBack"));
            forward.set(can("canGoForward"));
        };
        set_timeout(look, Duration::ZERO);
    });
    let go_back = move |_| {
        if can("canGoBack") {
            let _ = window().history().and_then(|h| h.back());
            return;
        }
        // The app was opened on this page. Replaced, or the next click would lead here again.
        let options = NavigateOptions {
            replace: true,
            ..Default::default()
        };
        let in_budget = location.pathname.get_untracked().starts_with("/budget/");
        navigate(if in_budget { "/budget" } else { "/" }, options);
    };
    let go_forward = move |_| {
        let _ = window().history().and_then(|h| h.forward());
    };
    view! {
        <div class="back-forward" hidden=move || !back.get() && !forward.get()>
            <button aria-label="Back" disabled=move || !back.get() on:click=go_back>
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d="m12.5 4-6 6 6 6" />
                </svg>
            </button>
            <button aria-label="Forward" disabled=move || !forward.get() on:click=go_forward>
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d="m7.5 4 6 6-6 6" />
                </svg>
            </button>
        </div>
    }
}

/// Whether Kyeeper has a page in that direction. iOS before 26.2 can't tell. The history's length is the best
/// there is then, though it counts both directions and the login's pages.
fn can(go: &str) -> bool {
    let navigation = Reflect::get(&window(), &"navigation".into()).unwrap_or_default();
    flag(&navigation, go)
        .unwrap_or_else(|| window().history().and_then(|h| h.length()).unwrap_or(0) > 1)
}

fn flag(of: &JsValue, name: &str) -> Option<bool> {
    Reflect::get(of, &name.into()).ok()?.as_bool()
}
