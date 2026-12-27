//! The webhooks on `/accounts`: addresses where other services send something, and what Kyeeper does with it.

use crate::{api, when};
use finances_api::webhooks::{Failure, Kept, Receiver, Webhook, WebhookInput, WebhookSecret};
use leptos::prelude::*;

/// A receiver's name, and what it does.
fn about(receiver: Receiver) -> (&'static str, &'static str) {
    match receiver {
        Receiver::Amazon => (
            "Amazon orders",
            "Reads Amazon's order and shipping emails, sent by Pigeon, and notes on each Amazon transaction what was bought. Its other emails are skipped.",
        ),
        Receiver::Debug => (
            "Debug",
            "Keeps the last 50 requests exactly as they were sent, to see what a service sends before Kyeeper has a receiver for it. Nothing else happens with them.",
        ),
    }
}

#[component]
pub fn Webhooks() -> impl IntoView {
    let webhooks = LocalResource::new(|| api::get::<Vec<Webhook>>("/api/webhooks"));
    // The one whose form is open.
    let editing = RwSignal::new(None::<String>);
    let adding = RwSignal::new(false);
    let row = move |w: Webhook| {
        let id = StoredValue::new(w.id.clone());
        let open = move || editing.get().as_ref() == Some(&id.get_value());
        let count = |n: usize, what: &str| match n {
            0 => String::new(),
            n => format!(" · {n} {what}"),
        };
        let state = if w.has_secret {
            count(w.requests.len(), "kept") + &count(w.failures.len(), "failed")
        } else {
            " · Needs a secret".into()
        };
        let shown = w.clone();
        view! {
            <li>
                <span>{w.name.clone()}</span>
                <small>{about(w.receiver).0} {state}</small>
                <button
                    class="quiet"
                    aria-expanded=move || open().to_string()
                    on:click=move |_| {
                        adding.set(false);
                        editing.update(|e| *e = (e.as_ref() != Some(&id.get_value())).then(|| id.get_value()));
                    }
                >
                    "Edit"
                </button>
                {move || {
                    open()
                        .then(|| {
                            view! {
                                <Edit
                                    webhook=shown.clone()
                                    done=move || {
                                        editing.set(None);
                                        webhooks.refetch();
                                    }
                                />
                            }
                        })
                }}
            </li>
        }
    };
    view! {
        <h2>"Webhooks"</h2>
        <p>"A webhook is an address where another service sends something to Kyeeper. Its receiver decides what happens with it."</p>
        {move || match webhooks.get() {
            None => view! { <p>"Loading…"</p> }.into_any(),
            Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
            Some(Ok(all)) if all.is_empty() => view! { <p class="empty">"No webhooks yet."</p> }.into_any(),
            Some(Ok(all)) => view! { <ul class="list webhooks">{all.into_iter().map(row).collect_view()}</ul> }.into_any(),
        }}
        {move || {
            if !adding.get() {
                return view! {
                    <button on:click=move |_| {
                        editing.set(None);
                        adding.set(true);
                    }>"New webhook"</button>
                }
                    .into_any();
            }
            view! {
                <New
                    cancel=move || adding.set(false)
                    // Its form has the address to copy and the field for the secret.
                    done=move |id| {
                        adding.set(false);
                        editing.set(Some(id));
                        webhooks.refetch();
                    }
                />
            }
                .into_any()
        }}
    }
}

/// The name and the receiver.
#[component]
fn Fields(name: RwSignal<String>, receiver: RwSignal<Receiver>) -> impl IntoView {
    view! {
        <label>"Name" <input required placeholder="Pigeon" bind:value=name /></label>
        <label>
            "Receiver"
            <select on:change=move |e| {
                if let Some(chosen) = Receiver::from_key(&event_target_value(&e)) {
                    receiver.set(chosen);
                }
            }>
                {Receiver::ALL
                    .into_iter()
                    .map(|r| {
                        view! {
                            <option value=r.key() selected=r == receiver.get_untracked()>
                                {about(r).0}
                            </option>
                        }
                    })
                    .collect_view()}
            </select>
        </label>
        <p><small>{move || about(receiver.get()).1}</small></p>
    }
}

#[component]
fn New(
    cancel: impl Fn() + Copy + 'static,
    done: impl Fn(String) + Copy + 'static,
) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let receiver = RwSignal::new(Receiver::ALL[0]);
    let create = Action::new_local(move |_: &()| async move {
        let input = WebhookInput {
            name: name.get_untracked(),
            receiver: receiver.get_untracked(),
        };
        let made: Webhook = api::post("/api/webhooks", &input).await?;
        done(made.id);
        Ok::<_, String>(())
    });
    view! {
        <form
            class="edit new-webhook"
            on:submit=move |e| {
                e.prevent_default();
                create.dispatch_local(());
            }
        >
            <Fields name receiver />
            <div class="bar">
                <button class="primary" disabled=move || create.pending().get()>"Create"</button>
                <button type="button" class="quiet" on:click=move |_| cancel()>"Cancel"</button>
            </div>
            {move || create.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
        </form>
    }
}

#[component]
fn Edit(webhook: Webhook, done: impl Fn() + Copy + 'static) -> impl IntoView {
    let name = RwSignal::new(webhook.name.clone());
    let receiver = RwSignal::new(webhook.receiver);
    let secret = RwSignal::new(String::new());
    let copied = RwSignal::new(false);
    let api_url = StoredValue::new(format!("/api/webhooks/{}", webhook.id));
    let address = StoredValue::new(webhook.url.clone());
    let save = Action::new_local(move |_: &()| async move {
        // First, as it's the one that can be wrong.
        let secret = secret.get_untracked().trim().to_string();
        if !secret.is_empty() {
            let url = format!("{}/secret", api_url.get_value());
            api::put::<_, ()>(&url, &WebhookSecret { secret }).await?;
        }
        let input = WebhookInput {
            name: name.get_untracked(),
            receiver: receiver.get_untracked(),
        };
        api::put::<_, ()>(&api_url.get_value(), &input).await?;
        done();
        Ok::<_, String>(())
    });
    let remove = Action::new_local(move |_: &()| async move {
        api::delete::<()>(&api_url.get_value()).await?;
        done();
        Ok::<_, String>(())
    });
    let busy = move || save.pending().get() || remove.pending().get();
    let failed = move || {
        let removed = remove.value().get().and_then(Result::err);
        removed.or(save.value().get().and_then(Result::err))
    };
    let rest = match webhook.requests.len() {
        0 => "What it sent so far stays.",
        _ => "The requests kept under it are deleted too.",
    };
    let question = format!("Delete the webhook {}? {rest}", webhook.name);
    let (hint, placeholder) = if webhook.has_secret {
        (
            "A secret is saved. Paste another one only to replace it.",
            "Saved",
        )
    } else {
        (
            "Create a webhook with this address in the other service, then paste the secret it shows you.",
            "whsec_…",
        )
    };
    view! {
        <form
            class="edit"
            on:submit=move |e| {
                e.prevent_default();
                save.dispatch_local(());
            }
        >
            <Fields name receiver />
            <label class="wide">
                "Address"
                <span class="bar">
                    <input readonly value=webhook.url />
                    <button
                        type="button"
                        on:click=move |_| {
                            let _ = window().navigator().clipboard().write_text(&address.get_value());
                            copied.set(true);
                        }
                    >
                        {move || if copied.get() { "Copied" } else { "Copy" }}
                    </button>
                </span>
            </label>
            <label class="wide">
                "Secret"
                <input type="password" autocomplete="off" placeholder=placeholder bind:value=secret />
                <small>{hint}</small>
            </label>
            <div class="bar">
                <button class="primary" disabled=busy>"Save"</button>
                <button type="button" class="quiet" on:click=move |_| done()>"Cancel"</button>
                <button
                    type="button"
                    class="quiet delete"
                    disabled=busy
                    on:click=move |_| {
                        if window().confirm_with_message(&question).unwrap_or_default() {
                            remove.dispatch_local(());
                        }
                    }
                >
                    "Delete"
                </button>
            </div>
            {move || failed().map(|e| view! { <p role="alert">{e}</p> })}
            <Failures failures=webhook.failures />
            <Requests requests=webhook.requests />
        </form>
    }
}

/// What the debug receiver kept. Each opens as the JSON that was sent.
#[component]
fn Requests(requests: Vec<Kept>) -> impl IntoView {
    let row = |r: Kept| {
        view! {
            <li>
                <a href=format!("/api/webhooks/requests/{}", r.id) target="_blank">
                    {r.about.unwrap_or_else(|| "No subject".into())}
                </a>
                <small>{when::moment(&r.received_at)} {format!(" · {} KB", (r.bytes + 1023) / 1024)}</small>
            </li>
        }
    };
    (!requests.is_empty()).then(|| {
        view! {
            <section class="requests">
                <h3>"Kept requests"</h3>
                <ul>{requests.into_iter().map(row).collect_view()}</ul>
                <small>"Only the last 50 are kept. Deleting the webhook deletes them."</small>
            </section>
        }
    })
}

/// What the receiver couldn't process lately.
#[component]
fn Failures(failures: Vec<Failure>) -> impl IntoView {
    let row = |f: Failure| {
        let tries = (f.tries > 1).then(|| format!(" · tried {} times", f.tries));
        view! {
            <li>
                <b>{f.about.unwrap_or_else(|| "No subject".into())}</b>
                <span>{f.why}</span>
                <small>{when::moment(&f.failed_at)} {tries}</small>
            </li>
        }
    };
    (!failures.is_empty()).then(|| {
        view! {
            <section class="requests">
                <h3>"Failed in the last 30 days"</h3>
                <ul>{failures.into_iter().map(row).collect_view()}</ul>
                <small>"Each one leaves this list once it's sent again and works."</small>
            </section>
        }
    })
}
