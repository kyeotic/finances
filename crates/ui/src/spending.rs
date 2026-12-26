//! `/`: how much money is safe to spend, and what that's made of.

use crate::accounts::full_name;
use crate::{Nav, api, money, when};
use finances_api::ledger::Imported;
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

#[component]
pub fn SpendingPage() -> impl IntoView {
    let safe = LocalResource::new(|| async {
        api::get::<SafeToSpend>(&format!("/api/safe-to-spend?day={}", when::today())).await
    });
    let refresh = Action::new_local(move |_: &()| async move {
        let done = api::post::<_, Imported>("/api/plaid/sync", &()).await;
        safe.refetch();
        done
    });
    view! {
        <Nav />
        <main class="page narrow">
            <h1 class="what">"Safe to spend"</h1>
            {move || match safe.get() {
                None => view! { <p>"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(safe)) => {
                    // The number is as old as the oldest balance in it.
                    let as_of = safe.checking.iter().filter_map(|a| a.as_of.as_deref()).min().map(when::lately);
                    let old = safe.checking.iter().any(is_old);
                    view! {
                        <p
                            class="safe"
                            class:out=safe.cents.is_some_and(|c| c < 0)
                            class:unsure=old || safe.cents.is_none()
                        >
                            {safe.cents.map_or("Not known yet".into(), money)}
                        </p>
                        <div class="bar as-of">
                            {as_of.map(|at| view! { <span>"Balance from " {at}</span> })}
                            <button
                                disabled=move || refresh.pending().get()
                                on:click=move |_| {
                                    refresh.dispatch_local(());
                                }
                            >
                                {move || if refresh.pending().get() { "Refreshing…" } else { "Refresh" }}
                            </button>
                        </div>
                        {move || refresh.value().get().map(outcome)}
                        <Notices safe=safe.clone() />
                        <Parts safe />
                    }
                        .into_any()
                }
            }}
        </main>
    }
}

/// What went wrong with a refresh, if anything.
fn outcome(done: Result<Imported, String>) -> impl IntoView {
    let (failed, needs_accounts) = match done {
        Ok(done) => (
            [done.failed, done.balances_failed].concat(),
            done.needs_accounts,
        ),
        Err(e) => (vec![e], false),
    };
    view! {
        {failed.into_iter().map(|e| view! { <p role="alert">{e}</p> }).collect_view()}
        {needs_accounts
            .then(|| {
                view! {
                    <p class="notice">
                        "A bank has an account that's new here. Say which one it is under " <a href="/accounts">"Accounts"</a>
                        "."
                    </p>
                }
            })}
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
                        <a href="/envelopes">{unset}</a> ", so what you want to set aside there still looks free."
                    </p>
                }
            })}
    }
}

#[component]
fn Parts(safe: SafeToSpend) -> impl IntoView {
    // Unknown if every one is.
    let there = safe
        .checking
        .iter()
        .filter_map(|a| a.cents)
        .reduce(|a, b| a + b);
    let known = |cents: Option<i64>| cents.map_or("Unknown".into(), money);
    let set_aside: i64 = safe.envelopes.iter().map(|e| e.cents.max(0)).sum();
    let checking = safe
        .checking
        .into_iter()
        .map(|a| {
            view! {
                <li>
                    <a href=format!("/transactions?account={}", a.id)>{name(&a)}</a>
                    <span class="number">{known(a.cents)}</span>
                </li>
            }
        })
        .collect_view();
    let envelopes = safe
        .envelopes
        .into_iter()
        .map(|e| {
            let over = (e.cents < 0).then(|| format!("{} overspent", money(-e.cents)));
            view! {
                <li>
                    <a href=format!("/transactions?envelope={}", e.id)>{e.name}</a>
                    <small>{over}</small>
                    <span class="number">{money(-e.cents.max(0))}</span>
                </li>
            }
        })
        .collect_view();
    view! {
        <div class="list parts">
            <Group label="In checking" total=known(there)>
                {checking}
            </Group>
            <Group label="In envelopes" total=money(-set_aside)>
                {envelopes}
            </Group>
        </div>
    }
}

/// A sum with its parts, which one can fold away.
#[component]
fn Group(label: &'static str, total: String, children: Children) -> impl IntoView {
    view! {
        <details open>
            <summary>
                <span>{label}</span>
                <span class="number">{total}</span>
            </summary>
            <ul>{children()}</ul>
        </details>
    }
}
