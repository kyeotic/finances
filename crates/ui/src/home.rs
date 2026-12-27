//! `/`: what's safe to spend, or what's in the envelope it's filtered by, and the ledger, filtered by the page's query, with the user's edits.

use crate::envelopes::OneEnvelope;
use crate::ledger::{Choose, Known, Ledger, category_name};
use crate::logo::Logo;
use crate::pull::Pull;
use crate::spending::{self, Spending};
use crate::{Amount, Nav, api, update, when};
use finances_api::envelopes::Envelopes;
use finances_api::ledger::{Duplicate, Pair, Transaction, Transactions};
use futures_util::future::try_join5;
use leptos::prelude::*;
use leptos_router::hooks::{use_navigate, use_query_map};

const FILTERS: [&str; 7] = [
    "merchant", "category", "envelope", "cards", "account", "transfer", "q",
];
/// Those behind the button with the funnel.
const FOLDED: [&str; 4] = ["category", "envelope", "account", "transfer"];

#[component]
pub fn Home() -> impl IntoView {
    let query = use_query_map();
    let filter = move |name: &str| query.read().get(name).unwrap_or_default();
    // The page's query with some of it changed. Changing a filter goes back to the first page, and another
    // envelope lists its card's transactions again.
    let with = move |changes: &[(&str, &str)]| {
        let mut params = leptos_router::params::ParamsMap::new();
        for name in FILTERS {
            let change = |name| changes.iter().find(|(n, _)| *n == name);
            let value = match change(name) {
                Some((_, v)) => v.to_string(),
                None if name == "cards" && change("envelope").is_some() => String::new(),
                None => filter(name),
            };
            if !value.is_empty() {
                params.insert(name, value);
            }
        }
        if let Some((_, offset)) = changes.iter().find(|(n, _)| *n == "offset") {
            params.insert("offset", offset.to_string());
        }
        params.to_query_string()
    };
    let safe = LocalResource::new(spending::load);
    let list_url = move || {
        let offset = filter("offset");
        format!(
            "/api/transactions{}",
            with(&[("offset", if offset.is_empty() { "0" } else { &offset })])
        )
    };
    let load_list = |url: String| async move { api::get::<Transactions>(&url).await };
    let list = LocalResource::new(move || load_list(list_url()));
    let known = Known::load();
    let envelope_id = Memo::new(move |_| filter("envelope"));
    let by_envelope = Memo::new(move |_| envelope_id.with(|id| !id.is_empty() && id != "none"));
    let load_envelopes = |wanted: bool| async move {
        if !wanted {
            return Ok(None);
        }
        let url = format!("/api/envelopes?day={}", when::today());
        api::get::<Envelopes>(&url).await.map(Some)
    };
    let envelopes = LocalResource::new(move || load_envelopes(by_envelope.get()));
    // The envelope that the list is filtered by. `None`: it's loading. `Ok(None)`: there's none, or it's
    // Beacon's Free-to-Spend, which holds nothing.
    let envelope = Memo::new(move |_| {
        if !by_envelope.get() {
            return Some(Ok(None));
        }
        envelopes
            .get()?
            .map(|all| {
                let id = envelope_id.read();
                all.map(|all| all.envelopes.into_iter().find(|e| e.id == *id))
            })
            .transpose()
    });
    let editing = RwSignal::new(None::<String>);
    let load_duplicates = || api::get::<Vec<Duplicate>>("/api/duplicates");
    let duplicates = LocalResource::new(load_duplicates);
    let refresh = move || {
        safe.refetch();
        envelopes.refetch();
        list.refetch();
        known.refetch();
        duplicates.refetch();
    };
    // The same, for changes made elsewhere: all of it or, if some can't be loaded, none.
    let reload = move || async move {
        let url = untrack(list_url);
        let saved = api::saved();
        let (new_safe, new_list, new_known, new_envelopes, new_duplicates) = try_join5(
            spending::load(),
            load_list(url.clone()),
            Known::fetch(),
            load_envelopes(by_envelope.get_untracked()),
            load_duplicates(),
        )
        .await?;
        // It may lack what was just saved, and showing it would close a form or a picker.
        if update::editing() || api::saving() || api::saved() != saved {
            return Err("Something was being changed here.".to_string());
        }
        // With other filters by now, the page loads these two by itself.
        if untrack(list_url) == url {
            list.set(Some(Ok(new_list)));
            envelopes.set(Some(Ok(new_envelopes)));
        }
        safe.set(Some(Ok(new_safe)));
        known.set(new_known);
        duplicates.set(Some(Ok(new_duplicates)));
        Ok(())
    };
    let navigate = use_navigate();
    let go = Callback::new(move |(name, value): (&'static str, String)| {
        navigate(&format!("/{}", with(&[(name, &value)])), Default::default());
    });

    let chosen = Memo::new(move |_| {
        // An envelope with a panel is in plain sight.
        let seen = envelope.with(|e| !matches!(e, Some(Ok(None))));
        let hidden = FOLDED.iter().filter(|f| !(seen && **f == "envelope"));
        hidden.filter(|f| !filter(f).is_empty()).count()
    });
    // A link to some of the transactions shows what it chose.
    let open = RwSignal::new(false);
    Effect::new(move || {
        if chosen.get() > 0 {
            open.set(true);
        }
    });

    view! {
        <Nav />
        <main class="page">
            <Pull refresh=reload />
            {move || match envelope.get() {
                None => {
                    view! { <section class="one-envelope"><p class="safe unsure">"…"</p></section> }.into_any()
                }
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(None)) => view! { <Spending safe /> }.into_any(),
                Some(Ok(Some(e))) => {
                    let all = envelopes.get_untracked().and_then(Result::ok).flatten();
                    all.map(|all| {
                            view! {
                                <OneEnvelope
                                    e
                                    all
                                    known
                                    editing
                                    refresh
                                    cards=Signal::derive(move || filter("cards") != "none")
                                    show_cards=move |on| {
                                        go.run(("cards", if on { "" } else { "none" }.into()))
                                    }
                                />
                            }
                        })
                        .into_any()
                }
            }}
            {move || {
                duplicates
                    .get()
                    .and_then(Result::ok)
                    .filter(|d| !d.is_empty())
                    .map(|d| view! { <Duplicates pairs=d refresh /> })
            }}
            {move || {
                let k = known.choices();
                let merchant = filter("merchant");
                // How many are on, in case they are folded away.
                let on = Some(chosen.get()).filter(|n| *n > 0);
                view! {
                    <div class="bar filters">
                        <form class="search" on:submit=|e| e.prevent_default()>
                            <input
                                type="search"
                                placeholder="Search"
                                aria-label="Search"
                                prop:value=filter("q")
                                on:change=move |e| go.run(("q", event_target_value(&e)))
                            />
                        </form>
                        <button
                            class="funnel"
                            class:chosen=on.is_some()
                            aria-label=on.map_or("Filter".into(), |n| format!("Filter, {n} on"))
                            aria-expanded=move || open.get().to_string()
                            on:click=move |_| open.update(|o| *o = !*o)
                        >
                            <svg viewBox="0 0 20 20" aria-hidden="true">
                                <path d="M3 4h14l-5.4 6.6v5.2l-3.2-1.6v-3.6z" />
                            </svg>
                            {on}
                        </button>
                        {k
                            .merchants
                            .iter()
                            .find(|m| m.id == merchant)
                            .map(|m| {
                                view! {
                                    <button
                                        class="chip"
                                        aria-label=format!("Stop showing only {}", m.name)
                                        on:click=move |_| go.run(("merchant", String::new()))
                                    >
                                        {m.name.clone()}
                                        <span aria-hidden="true">"×"</span>
                                    </button>
                                }
                            })}
                        <div class="bar choices" hidden=move || !open.get()>
                            <Choose
                                label="All accounts"
                                none=None
                                current=filter("account")
                                options=k.accounts.iter().map(|a| (a.id.clone(), a.name.clone())).collect()
                                on_change=move |v| go.run(("account", v))
                            />
                            <Choose
                                label="All categories"
                                none=Some("No category")
                                current=filter("category")
                                options=k.categories.iter().map(|l| (l.id.clone(), category_name(l))).collect()
                                on_change=move |v| go.run(("category", v))
                            />
                            <Choose
                                label="All envelopes"
                                none=Some("No envelope")
                                current=filter("envelope")
                                options=k.envelopes.iter().map(|l| (l.id.clone(), l.name.clone())).collect()
                                on_change=move |v| go.run(("envelope", v))
                            />
                            <Choose
                                label="With transfers"
                                none=Some("No transfers")
                                current=filter("transfer")
                                options=vec![("only".into(), "Only transfers".into())]
                                on_change=move |v| go.run(("transfer", v))
                            />
                        </div>
                    </div>
                }
            }}
            <Ledger
                list
                known
                offset=Signal::derive(move || filter("offset").parse().unwrap_or(0))
                page=move |to: u64| format!("/{}", with(&[("offset", &to.to_string())]))
                refresh
                picked=move |_: &Transaction, _: &Transaction, others| {
                    safe.refetch();
                    envelopes.refetch();
                    if others {
                        list.refetch();
                    }
                }
                empty=|| view! { "No transactions. " <a href="/accounts">"Import some"</a> }
            />
        </main>
    }
}

/// The pairs an import couldn't decide on.
#[component]
fn Duplicates(
    pairs: Vec<Duplicate>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let settle = Action::new_local(move |(same, pair): &(bool, Pair)| {
        let url = if *same {
            "/api/duplicates/merge"
        } else {
            "/api/duplicates/dismiss"
        };
        let pair = pair.clone();
        async move {
            api::post::<_, ()>(url, &pair).await?;
            refresh();
            Ok::<_, String>(())
        }
    });
    let one = |t: &Transaction| {
        view! {
            <div>
                <Logo name=t.description.clone() logo=t.logo.clone() />
                <span>
                    {t.description.clone()} <small>{when::short(&t.date)} " · " {t.account.clone()}</small>
                </span>
                <Amount cents=t.amount_cents />
            </div>
        }
    };
    view! {
        <details class="duplicates" open>
            <summary>{pairs.len()} " possible duplicates"</summary>
            {move || settle.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            <ul>
                {pairs
                    .into_iter()
                    .map(|d| {
                        let pair = Pair { a: d.a.id.clone(), b: d.b.id.clone() };
                        let other = pair.clone();
                        view! {
                            <li>
                                <div>{one(&d.a)} {one(&d.b)}</div>
                                <button class="primary" on:click=move |_| {
                                    settle.dispatch_local((true, pair.clone()));
                                }>"Same transaction"</button>
                                <button
                                    class="quiet"
                                    on:click=move |_| {
                                        settle.dispatch_local((false, other.clone()));
                                    }
                                >
                                    "Two transactions"
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </details>
    }
}
