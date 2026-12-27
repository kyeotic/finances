//! Notifications for new charges, on `/accounts`: turning them on and off for this device.
//!
//! Safari has a push manager outside of service workers, and in an installed app on iOS. No other browser does.

use crate::api;
use finances_api::push::{Device, DeviceOff, Push};
use js_sys::{JSON, Reflect};
use leptos::prelude::*;
use leptos::wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Notification, NotificationPermission, PushManager, PushSubscription,
    PushSubscriptionOptionsInit,
};

#[derive(Clone)]
enum State {
    Unsupported,
    /// The user said no, which only the phone's settings can change.
    Blocked,
    Off(Start),
    On,
}

/// What it takes to turn them on.
#[derive(Clone)]
struct Start {
    public_key: String,
    /// The device has a subscription that the server doesn't know, perhaps with another key.
    stale: bool,
}

fn manager() -> Option<PushManager> {
    let of_window = |name: &str| Reflect::get(&window(), &name.into()).unwrap_or_default();
    let manager = of_window("pushManager");
    (manager.is_object() && of_window("Notification").is_function())
        .then(|| manager.unchecked_into())
}

fn text(e: JsValue) -> String {
    let error = e.dyn_ref::<js_sys::Error>();
    error.map_or("this device refused".into(), |e| e.message().into())
}

/// What this device is subscribed with, which the server may not know about.
async fn subscription(manager: &PushManager) -> Result<Option<PushSubscription>, String> {
    let found = JsFuture::from(manager.get_subscription().map_err(text)?);
    let found = found.await.map_err(text)?;
    Ok(found.is_object().then(|| found.unchecked_into()))
}

async fn unsubscribe(manager: &PushManager) -> Result<(), String> {
    if let Some(old) = subscription(manager).await? {
        let done = JsFuture::from(old.unsubscribe().map_err(text)?);
        done.await.map_err(text)?;
    }
    Ok(())
}

async fn load() -> Result<State, String> {
    let Some(manager) = manager() else {
        return Ok(State::Unsupported);
    };
    if Notification::permission() == NotificationPermission::Denied {
        return Ok(State::Blocked);
    }
    let Push {
        public_key,
        devices,
    } = api::get("/api/push").await?;
    let subscribed = subscription(&manager).await?;
    let on = subscribed
        .as_ref()
        .is_some_and(|s| devices.contains(&s.endpoint()));
    Ok(if on {
        State::On
    } else {
        State::Off(Start {
            public_key,
            stale: subscribed.is_some(),
        })
    })
}

/// iOS only asks the user right after a tap, so nothing here comes before that. With a stale subscription it
/// has asked already.
async fn turn_on(start: &Start) -> Result<(), String> {
    let manager = manager().ok_or("this browser can't")?;
    if start.stale {
        unsubscribe(&manager).await?;
    }
    let options = PushSubscriptionOptionsInit::new();
    options.set_user_visible_only(true);
    options.set_application_server_key(&start.public_key.as_str().into());
    let asked = manager.subscribe_with_options(&options).map_err(text)?;
    let new = JsFuture::from(asked).await.map_err(text)?;
    let device = JSON::stringify(&new).map_err(text)?;
    let device: Device = serde_json::from_str(&String::from(device)).map_err(|e| e.to_string())?;
    api::put("/api/push", &device).await
}

async fn turn_off() -> Result<(), String> {
    let manager = manager().ok_or("this browser can't")?;
    if let Some(on) = subscription(&manager).await? {
        let endpoint = on.endpoint();
        api::post::<_, ()>("/api/push/off", &DeviceOff { endpoint }).await?;
    }
    unsubscribe(&manager).await
}

#[component]
pub fn Notifications() -> impl IntoView {
    let state = LocalResource::new(load);
    let turn = Action::new_local(move |start: &Option<Start>| {
        let start = start.clone();
        async move {
            let done = match start {
                Some(start) => turn_on(&start).await,
                None => turn_off().await,
            };
            state.refetch();
            done
        }
    });
    let busy = turn.pending();
    let button = move |label: &'static str, class: &'static str, start: Option<Start>| {
        view! {
            <button
                class=class
                disabled=busy
                on:click=move |_| {
                    turn.dispatch_local(start.clone());
                }
            >
                {label}
            </button>
        }
    };
    view! {
        // While the phone asks, a new version of the app mustn't reload the page (`update.rs`).
        <section class:asking=busy>
            <h2>"Notifications"</h2>
            <p>
                "Get one for each new charge, with its amount and what's left in its envelope, or what's safe to spend \
                if it has none. It comes when Kyeeper learns of the charge, which is often hours later."
            </p>
            {move || match state.get() {
                None => view! { <p>"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(State::Unsupported)) => {
                    view! {
                        <p class="empty">
                            "This browser can't show them. On an iPhone, open Kyeeper from the Home Screen to turn them on."
                        </p>
                    }
                        .into_any()
                }
                Some(Ok(State::Blocked)) => {
                    view! {
                        <p class="notice">
                            "This device blocks them. On an iPhone, allow them in Settings, under Notifications and Kyeeper, \
                            and open this page again."
                        </p>
                    }
                        .into_any()
                }
                Some(Ok(State::Off(start))) => {
                    button("Turn on notifications", "primary", Some(start)).into_any()
                }
                Some(Ok(State::On)) => {
                    view! {
                        <p>"They are on for this device."</p>
                        {button("Turn off", "", None)}
                    }
                        .into_any()
                }
            }}
            {move || {
                turn.value()
                    .get()
                    .and_then(Result::err)
                    .filter(|_| !busy.get())
                    .map(|e| view! { <p role="alert">"That didn't work: " {e}</p> })
            }}
        </section>
    }
}
