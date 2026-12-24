//! `/transactions`: the ledger, filtered by the page's query, with the user's edits.

use crate::{Amount, Logo, Nav, api, count, money, source_name, when};
use finances_api::ledger::{
    Account, Duplicate, Edits, Label, LabelName, LabelRef, Pair, Report, Transaction, Transactions,
};
use leptos::prelude::*;
use leptos_router::hooks::{use_navigate, use_query_map};

const PAGE: u64 = 100;
const FILTERS: [&str; 5] = ["merchant", "category", "bucket", "account", "q"];

/// What the edit form and the filters choose from.
#[derive(Clone, Default)]
struct Choices {
    merchants: Vec<Label>,
    categories: Vec<Label>,
    buckets: Vec<Label>,
    accounts: Vec<Account>,
}

async fn choices() -> Result<Choices, String> {
    Ok(Choices {
        merchants: api::get("/api/labels/merchants").await?,
        categories: api::get("/api/labels/categories").await?,
        buckets: api::get("/api/labels/buckets").await?,
        accounts: api::get("/api/accounts").await?,
    })
}

/// `FOOD_AND_DRINK_COFFEE` as `Food and drink coffee`.
fn plaid_name(category: &str) -> String {
    let words = category.replace('_', " ").to_lowercase();
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn category_name(l: &Label) -> String {
    match &l.folder {
        Some(folder) => format!("{folder}: {}", l.name),
        None => l.name.clone(),
    }
}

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
    let choices = LocalResource::new(choices);
    let duplicates = LocalResource::new(|| api::get::<Vec<Duplicate>>("/api/duplicates"));
    let editing = RwSignal::new(None::<String>);
    let refresh = move || {
        editing.set(None);
        list.refetch();
        choices.refetch();
        duplicates.refetch();
    };
    let navigate = use_navigate();
    let go = Callback::new(move |(name, value): (&'static str, String)| {
        navigate(
            &format!("/transactions{}", with(&[(name, &value)])),
            Default::default(),
        );
    });
    let known = move || choices.get().and_then(Result::ok).unwrap_or_default();

    let row = move |t: Transaction| {
        let id = t.id.clone();
        let open_id = t.id.clone();
        let link = |kind: &str, l: &LabelRef| {
            view! { <a href=format!("/transactions?{kind}={}", l.id)>{l.name.clone()}</a> }
        };
        // The note has its own column, so it alone doesn't count as an edit worth pointing out.
        let edited = Edits {
            note: None,
            ..t.edits.clone()
        } != Edits::default();
        let details: Vec<_> = [
            t.time.as_ref().and_then(|time| when::clock(time, &t.date)),
            t.pending.then(|| "Pending".into()),
            edited.then(|| "Edited".into()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let logo = t.merchant.as_ref().filter(|_| t.logo).map(|m| m.id.clone());
        // Saving a note changes it here, for the edit form too.
        let current = RwSignal::new(t.clone());
        view! {
            <tr class="row" class:pending=t.pending>
                <td class="name">
                    <Logo name=t.description.clone() merchant=logo />
                    <div>
                        {match &t.merchant {
                            Some(m) => {
                                view! { <a href=format!("/transactions?merchant={}", m.id)>{t.description.clone()}</a> }
                                    .into_any()
                            }
                            None => t.description.clone().into_any(),
                        }}
                        {(!details.is_empty()).then(|| view! { <small>{details.join(" · ")}</small> })}
                    </div>
                </td>
                <td class="note"><Note t=current /></td>
                <td class="category">
                    {match (&t.category, &t.plaid_category) {
                        (Some(c), _) => link("category", c).into_any(),
                        (None, Some(p)) => {
                            {
                            let name = plaid_name(p);
                            view! { <span title=format!("Plaid's category: {name}")>{name.clone()}</span> }
                        }.into_any()
                        }
                        _ => ().into_any(),
                    }}
                </td>
                <td class="bucket">{t.bucket.as_ref().map(|b| link("bucket", b))}</td>
                <td class="account">{t.account.clone()}</td>
                <td class="number"><Amount cents=t.amount_cents /></td>
                <td class="tools">
                    <button
                        class="icon"
                        title="Edit"
                        aria-label=format!("Edit {}", t.description)
                        on:click=move |_| {
                            editing.update(|e| *e = (e.as_ref() != Some(&open_id)).then(|| open_id.clone()))
                        }
                    >
                        <svg viewBox="0 0 20 20" aria-hidden="true">
                            <path d="M4 16l.7-3.3L13.4 4a1.4 1.4 0 0 1 2 0l.6.6a1.4 1.4 0 0 1 0 2L7.3 15.3z" />
                        </svg>
                    </button>
                </td>
            </tr>
            {move || {
                (editing.get().as_ref() == Some(&id))
                    .then(|| {
                        view! {
                            <tr class="editing">
                                <td colspan="7">
                                    <Edit
                                        t=current.get_untracked()
                                        choices=known()
                                        refresh
                                        cancel=move || editing.set(None)
                                    />
                                </td>
                            </tr>
                        }
                    })
            }}
        }
    };
    // Each day's transactions under a heading. The server sorts by date, so a day is one run.
    let days = move |transactions: Vec<Transaction>| {
        transactions
            .chunk_by(|a, b| a.date == b.date)
            .map(|day| {
                let date = &day[0].date;
                view! {
                    <tbody>
                        <tr class="day">
                            <th colspan="7" scope="rowgroup">
                                {when::day(date)}
                                {when::relative(date).map(|r| view! { <span>{r}</span> })}
                            </th>
                        </tr>
                        {day.iter().cloned().map(row).collect_view()}
                    </tbody>
                }
            })
            .collect_view()
    };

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
                let k = known();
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
            {move || match list.get() {
                None => view! { <p class="empty">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(found)) if found.count == 0 => {
                    view! { <p class="empty">"No transactions. " <a href="/accounts">"Import some"</a></p> }.into_any()
                }
                Some(Ok(found)) => {
                    let offset: u64 = filter("offset").parse().unwrap_or(0);
                    let page = move |to: u64| {
                        format!("/transactions{}", with(&[("offset", &to.to_string())]))
                    };
                    view! {
                        <table class="ledger">
                            <thead>
                                <tr>
                                    <th class="name">"Name"</th>
                                    <th class="note">"Note"</th>
                                    <th class="category">"Category"</th>
                                    <th>"Bucket"</th>
                                    <th>"Account"</th>
                                    <th class="number">"Amount"</th>
                                    <th class="tools"></th>
                                </tr>
                            </thead>
                            {days(found.transactions)}
                        </table>
                        <div class="bar pages">
                            {(offset > 0)
                                .then(|| view! { <a class="button" href=page(offset.saturating_sub(PAGE))>"← Newer"</a> })}
                            {(offset + PAGE < found.count)
                                .then(|| view! { <a class="button" href=page(offset + PAGE)>"Older →"</a> })}
                        </div>
                    }
                        .into_any()
                }
            }}
        </main>
    }
}

/// A `<select>` whose first option, with an empty value, is `label`.
#[component]
fn Choose(
    label: &'static str,
    /// An option for `none`.
    none: Option<&'static str>,
    current: String,
    options: Vec<(String, String)>,
    on_change: impl Fn(String) + 'static,
) -> impl IntoView {
    let none = none.map(|n| ("none".to_string(), n.to_string()));
    view! {
        <select aria-label=label class:chosen=!current.is_empty() on:change=move |e| on_change(event_target_value(&e))>
            <option value="">{label}</option>
            {none
                .into_iter()
                .chain(options)
                .map(|(id, name)| {
                    let selected = id == current;
                    view! {
                        <option value=id selected=selected>
                            {name}
                        </option>
                    }
                })
                .collect_view()}
        </select>
    }
}

/// The note, which turns into a text field when clicked. Leaving the field saves it; Escape doesn't.
#[component]
fn Note(t: RwSignal<Transaction>) -> impl IntoView {
    let note = move || t.with(|t| t.note.clone()).unwrap_or_default();
    let editing = RwSignal::new(false);
    let text = RwSignal::new(String::new());
    let input = NodeRef::<leptos::html::Input>::new();
    // Every time it opens: `NodeRef::on_load` only works once.
    Effect::new(move || {
        if let Some(field) = input.get() {
            let _ = field.focus();
        }
    });
    let save = Action::new_local(move |_: &()| async move {
        let now = text.get_untracked().trim().to_string();
        if now != untrack(note) {
            let was = t.get_untracked();
            let edits = Edits {
                note: Some(now),
                ..was.edits
            };
            t.set(api::put(&format!("/api/transactions/{}/edits", was.id), &edits).await?);
        }
        editing.set(false);
        Ok::<_, String>(())
    });
    let open = move |_| {
        text.set(untrack(note));
        editing.set(true);
    };
    move || {
        if !editing.get() {
            let note = note();
            let (class, shown) = if note.is_empty() {
                ("add", "Add note".to_string())
            } else {
                ("", note)
            };
            return view! {
                <button class=class title="Edit the note" on:click=open>
                    {shown}
                </button>
            }
            .into_any();
        }
        view! {
            <input
                node_ref=input
                aria-label="Note"
                placeholder="Add note"
                bind:value=text
                on:blur=move |_| {
                    save.dispatch_local(());
                }
                on:keydown=move |e| {
                    match e.key().as_str() {
                        "Enter" => {
                            if let Some(field) = input.get_untracked() {
                                let _ = field.blur();
                            }
                        }
                        "Escape" => {
                            text.set(untrack(note));
                            editing.set(false);
                        }
                        _ => {}
                    }
                }
            />
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
        }
        .into_any()
    }
}

#[component]
fn Edit(
    t: Transaction,
    choices: Choices,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
    cancel: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let id = t.id.clone();
    let label = |l: &Option<LabelRef>| l.as_ref().map(|l| l.id.clone()).unwrap_or_default();
    let description = RwSignal::new(t.description.clone());
    let merchant = RwSignal::new(t.merchant.clone().map(|m| m.name).unwrap_or_default());
    let category = RwSignal::new(label(&t.category));
    let bucket = RwSignal::new(label(&t.bucket));
    let note = RwSignal::new(t.note.clone().unwrap_or_default());

    let was = t.clone();
    let save = Action::new_local(move |undo: &bool| {
        let (undo, was) = (*undo, was.clone());
        async move {
            let edits = if undo {
                Edits::default()
            } else {
                // Only a field that changed becomes an edit: the sources keep the others.
                let changed = |now: String, before: String, edit: Option<String>| {
                    if now == before { edit } else { Some(now) }
                };
                let chosen = |now: String, before: &Option<LabelRef>, edit: Option<String>| {
                    changed(now, label(before), edit).filter(|id| !id.is_empty())
                };
                let name = merchant.get_untracked().trim().to_string();
                let before = was.merchant.clone().map(|m| m.name).unwrap_or_default();
                let merchant_id = if name == before {
                    was.edits.merchant_id
                } else if name.is_empty() {
                    None
                } else {
                    let new = LabelName { name, folder: None };
                    Some(
                        api::post::<_, LabelRef>("/api/labels/merchants", &new)
                            .await?
                            .id,
                    )
                };
                Edits {
                    description: changed(
                        description.get_untracked().trim().to_string(),
                        was.description,
                        was.edits.description,
                    )
                    .filter(|d| !d.is_empty()),
                    note: changed(
                        note.get_untracked().trim().to_string(),
                        was.note.unwrap_or_default(),
                        was.edits.note,
                    ),
                    merchant_id,
                    category_id: chosen(
                        category.get_untracked(),
                        &was.category,
                        was.edits.category_id,
                    ),
                    bucket_id: chosen(bucket.get_untracked(), &was.bucket, was.edits.bucket_id),
                }
            };
            let url = format!("/api/transactions/{}/edits", was.id);
            api::put::<_, Transaction>(&url, &edits).await?;
            refresh();
            Ok::<_, String>(())
        }
    });
    let reports = LocalResource::new(move || {
        let url = format!("/api/transactions/{id}/reports");
        async move { api::get::<Vec<Report>>(&url).await }
    });
    let separate = Action::new_local(move |report: &String| {
        let url = format!("/api/reports/{report}/separate");
        async move {
            api::post::<_, ()>(&url, &()).await?;
            refresh();
            Ok::<_, String>(())
        }
    });
    let failed = move || {
        save.value()
            .get()
            .and_then(Result::err)
            .or_else(|| separate.value().get().and_then(Result::err))
    };

    view! {
        <form
            class="edit"
            on:submit=move |e| {
                e.prevent_default();
                save.dispatch_local(false);
            }
        >
            <label>"Name" <input bind:value=description /></label>
            <label>"Merchant" <input list="merchants" bind:value=merchant /></label>
            <datalist id="merchants">
                {choices.merchants.iter().map(|m| view! { <option value=m.name.clone()></option> }).collect_view()}
            </datalist>
            <label>
                "Category"
                <Choose
                    label="From the source"
                    none=None
                    current=category.get_untracked()
                    options=choices.categories.iter().map(|l| (l.id.clone(), category_name(l))).collect()
                    on_change=move |v| category.set(v)
                />
            </label>
            <label>
                "Bucket"
                <Choose
                    label="From the source"
                    none=None
                    current=bucket.get_untracked()
                    options=choices.buckets.iter().map(|l| (l.id.clone(), l.name.clone())).collect()
                    on_change=move |v| bucket.set(v)
                />
            </label>
            <label>"Note" <input bind:value=note /></label>
            <div class="bar">
                <button class="primary">"Save"</button>
                {(t.edits != Edits::default())
                    .then(|| {
                        view! {
                            <button
                                type="button"
                                class="quiet"
                                on:click=move |_| {
                                    save.dispatch_local(true);
                                }
                            >
                                "Undo my edits"
                            </button>
                        }
                    })}
                <button type="button" class="quiet" on:click=move |_| cancel()>
                    "Cancel"
                </button>
            </div>
            {move || failed().map(|e| view! { <p role="alert">{e}</p> })}
            {move || {
                let reports = reports.get().and_then(Result::ok).unwrap_or_default();
                let several = reports.len() > 1;
                view! {
                    <ul class="reports">
                        {reports
                            .into_iter()
                            .map(|r| {
                                view! {
                                    <li>
                                        <small>
                                            {source_name(&r.source).to_string()} " · " {when::short(&r.date)} " · " {money(r.amount_cents)} " · "
                                            {r.raw_description}
                                        </small>
                                        {several
                                            .then(|| {
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="quiet"
                                                        on:click=move |_| {
                                                            separate.dispatch_local(r.id.clone());
                                                        }
                                                    >
                                                        "Not the same transaction"
                                                    </button>
                                                }
                                            })}
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
            }}
        </form>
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
