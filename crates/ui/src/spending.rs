//! How much money is safe to spend, and what that's made of: the top of `/`, and a card on `/budget`.

use crate::accounts::full_name;
use crate::{api, money, when};
use finances_api::spending::{AccountBalance, SafeToSpend};
use leptos::prelude::*;

/// Banks send a new balance about once a day. Older than this, the number may be wrong.
const OLD_HOURS: f64 = 48.0;

fn is_old(a: &AccountBalance) -> bool {
    a.as_of
        .as_ref()
        .is_some_and(|at| when::hours_since(at) > OLD_HOURS)
}

fn name(a: &AccountBalance) -> String {
    full_name(&a.name, &a.institution, &a.mask)
}

pub async fn load() -> Result<SafeToSpend, String> {
    api::get(&format!("/api/safe-to-spend?day={}", when::today())).await
}

/// The number itself.
fn number(safe: &SafeToSpend) -> impl IntoView + use<> {
    let old = safe.checking.iter().any(is_old);
    view! {
        <p
            class="safe"
            class:out=safe.cents.is_some_and(|c| c < 0)
            class:unsure=old || safe.cents.is_none()
        >
            {safe.cents.map_or("Not known yet".into(), money)}
        </p>
    }
}

/// A small card with only the number, to watch while the envelopes change.
#[component]
pub fn SafeNow(safe: LocalResource<Result<SafeToSpend, String>>) -> impl IntoView {
    view! {
        <div class="safe-now">
            <div role="status">
                <span>"Safe to spend"</span>
                {move || match safe.get() {
                    None => view! { <p class="safe unsure">"…"</p> }.into_any(),
                    Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                    Some(Ok(safe)) => number(&safe).into_any(),
                }}
            </div>
        </div>
    }
}

/// A panel with the number, and what it's made of folded away under it.
#[component]
pub fn Spending(safe: LocalResource<Result<SafeToSpend, String>>) -> impl IntoView {
    // Out here, so that it stays as it is when the number is loaded again.
    let open = RwSignal::new(false);
    view! {
        // All of it is the button's target, as the arrow is small for a finger. The button's own click,
        // also from the keyboard, ends up here too.
        <section class="spending" on:click=move |_| open.update(|o| *o = !*o)>
            <h1 class="what">"Safe to spend"</h1>
            {move || match safe.get() {
                None => view! { <p class="safe unsure">"…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(safe)) => {
                    // The number is as old as the oldest balance in it.
                    let as_of = safe.checking.iter().filter_map(|a| a.as_of.as_deref()).min().map(when::lately);
                    view! {
                        {number(&safe)}
                        <button
                            class="icon fold"
                            title="What it's made of"
                            aria-label="What it's made of"
                            aria-expanded=move || open.get().to_string()
                        />
                        {as_of.map(|at| view! { <p class="as-of">"Balance from " {at}</p> })}
                        <dl class="parts" hidden=move || !open.get()>
                            {parts(&safe)}
                        </dl>
                        <Notices safe />
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

/// Why the number may be wrong.
#[component]
fn Notices(safe: SafeToSpend) -> impl IntoView {
    let accounts = safe
        .checking
        .iter()
        // At first none has a balance, and the page says so already.
        .filter(|_| safe.cents.is_some())
        .filter_map(|a| {
            let name = name(a);
            let accounts = || view! { <a href="/accounts">"Accounts"</a> };
            Some(if a.cents.is_none() {
                view! {
                    <p class="notice">
                        {name} " has no balance here, so it isn't counted. If it's savings, say so under " {accounts()} "."
                    </p>
                }
                .into_any()
            } else if a.needs_login {
                view! {
                    <p class="notice">
                        {name} " gets no new balance until you log in at the bank again, under " {accounts()} "."
                    </p>
                }
                .into_any()
            } else if is_old(a) {
                view! { <p class="notice">{name} " has an old balance, so the number may be wrong."</p> }.into_any()
            } else {
                return None;
            })
        })
        .collect_view();
    let unset = match safe.envelopes_unset {
        0 => None,
        1 => Some("1 envelope has no balance yet".to_string()),
        n => Some(format!("{n} envelopes have no balance yet")),
    };
    view! {
        {accounts}
        {unset
            .map(|unset| {
                view! {
                    <p class="notice">
                        <a href="/budget">{unset}</a> ", so what you want to set aside there still looks free."
                    </p>
                }
            })}
    }
}

/// The two sums that the number is the difference of.
fn parts(safe: &SafeToSpend) -> impl IntoView + use<> {
    // Unknown if every one is.
    let there = safe
        .checking
        .iter()
        .filter_map(|a| a.cents)
        .reduce(|a, b| a + b);
    let set_aside = -safe.envelopes.iter().map(|e| e.cents.max(0)).sum::<i64>();
    let sum = |cents: Option<i64>| {
        view! {
            <dd class:in=cents.is_some_and(|c| c > 0) class:out=cents.is_some_and(|c| c < 0)>
                {cents.map_or("Unknown".into(), money)}
            </dd>
        }
    };
    // Without this, the sum looks wrong next to the one on `/budget`.
    let overspent = match safe.envelopes.iter().filter(|e| e.cents < 0).count() {
        0 => None,
        1 => Some("1 overspent envelope counts as zero".to_string()),
        n => Some(format!("{n} overspent envelopes count as zero")),
    };
    view! {
        <div>
            <dt>"In checking"</dt>
            {sum(there)}
        </div>
        <div>
            <dt>"In envelopes" {overspent.map(|text| view! { <small>{text}</small> })}</dt>
            {sum(Some(set_aside))}
        </div>
    }
}
