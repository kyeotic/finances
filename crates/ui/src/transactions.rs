//! `/transactions`: the ledger, filtered by the page's query, with the user's edits.

use crate::ledger::{Choose, Known, Ledger, category_name};
use crate::{Amount, Logo, Nav, api, count, when};
use finances_api::ledger::{Duplicate, Pair, Transaction, Transactions};
use leptos::prelude::*;
use leptos_router::hooks::{use_navigate, use_query_map};

const FILTERS: [&str; 6] = ["merchant", "category", "bucket", "account", "transfer", "q"];

#[component]
pub fn TransactionsPage() -> impl IntoView {
    let query = use_query_map();
    let filter = move |name: &str| query.read().get(name).unwrap_or_default();
    // The page's query with some of it changed. Changing a filter goes back to the first page.
    let with = move |changes: &[(&str, &str)]| {
        let mut params = leptos_router::params::ParamsMap::new();
        for name in FILTERS {
            let value = changes
                .iter()
                .find(|(n, _)| *n == name)
                .map_or_else(|| filter(name), |(_, v)| v.to_string());
            if !value.is_empty() {
                params.insert(name, value);
            }
        }
        if let Some((_, offset)) = changes.iter().find(|(n, _)| *n == "offset") {
            params.insert("offset", offset.to_string());
        }
        params.to_query_string()
    };
    let list = LocalResource::new(move || {
        let offset = filter("offset");
        let url = format!(
            "/api/transactions{}",
            with(&[("offset", if offset.is_empty() { "0" } else { &offset })])
        );
        async move { api::get::<Transactions>(&url).await }
    });
    let known = Known::load();
    let duplicates = LocalResource::new(|| api::get::<Vec<Duplicate>>("/api/duplicates"));
    let refresh = move || {
        list.refetch();
        known.refetch();
        duplicates.refetch();
    };
    let navigate = use_navigate();
    let go = Callback::new(move |(name, value): (&'static str, String)| {
        navigate(
            &format!("/transactions{}", with(&[(name, &value)])),
            Default::default(),
        );
    });

    view! {
        <Nav />
        <main class="page">
            <div class="head">
                <h1>"Transactions"</h1>
                {move || {
                    list.get()
                        .and_then(Result::ok)
                        .map(|found| {
                            view! {
                                <dl class="summary">
                                    <div>
                                        <dt>"Transactions"</dt>
                                        <dd>{count(found.count)}</dd>
                                    </div>
                                    <div>
                                        <dt>"Money in"</dt>
                                        <dd><Amount cents=found.in_cents /></dd>
                                    </div>
                                    <div>
                                        <dt>"Money out"</dt>
                                        <dd><Amount cents=found.out_cents /></dd>
                                    </div>
                                </dl>
                            }
                        })
                }}
            </div>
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
                            label="All buckets"
                            none=Some("No bucket")
                            current=filter("bucket")
                            options=k.buckets.iter().map(|l| (l.id.clone(), l.name.clone())).collect()
                            on_change=move |v| go.run(("bucket", v))
                        />
                        <Choose
                            label="With transfers"
                            none=Some("No transfers")
                            current=filter("transfer")
                            options=vec![("only".into(), "Only transfers".into())]
                            on_change=move |v| go.run(("transfer", v))
                        />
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
                    </div>
                }
            }}
            <Ledger
                list
                known
                offset=Signal::derive(move || filter("offset").parse().unwrap_or(0))
                page=move |to: u64| format!("/transactions{}", with(&[("offset", &to.to_string())]))
                refresh
                picked=move |was: &Transaction, now: &Transaction| {
                    // It may have changed the transfer's other side, in another row.
                    if now.edits.transfer != was.edits.transfer {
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
                <Logo name=t.description.clone() merchant=t.merchant.as_ref().filter(|_| t.logo).map(|m| m.id.clone()) />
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
