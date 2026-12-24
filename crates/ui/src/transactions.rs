//! `/transactions`: the ledger, filtered by the page's query, with the user's edits.

use crate::{Amount, Logo, Nav, api, count, money, source_name, when};
use finances_api::ledger::{
    Account, Duplicate, Edits, Label, LabelName, LabelRef, Pair, Report, Transaction, Transactions,
};
use leptos::prelude::*;
use leptos_router::hooks::{use_navigate, use_query_map};
use std::collections::HashMap;

const PAGE: u64 = 100;
/// How many recently chosen categories the picker offers first.
const RECENT: usize = 5;
const FILTERS: [&str; 6] = ["merchant", "category", "bucket", "account", "transfer", "q"];

/// What the edit form and the filters choose from.
#[derive(Clone, Default)]
struct Choices {
    merchants: Vec<Label>,
    categories: Vec<Label>,
    buckets: Vec<Label>,
    accounts: Vec<Account>,
}

/// All but the categories, which are loaded apart: choosing one changes which are recent.
async fn choices() -> Result<Choices, String> {
    Ok(Choices {
        merchants: api::get("/api/labels/merchants").await?,
        categories: vec![],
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

/// Each folder's hue. The golden angle keeps folders next to each other in the list far apart in color,
/// however many there are.
fn hues(categories: &[Label]) -> HashMap<Option<String>, u32> {
    let mut hues = HashMap::new();
    for c in categories {
        let next = (hues.len() as f64 * 137.508 + 250.0) % 360.0;
        hues.entry(c.folder.clone()).or_insert(next as u32);
    }
    hues
}

/// What a transfer says under its name.
fn transfer_text(t: &Transaction) -> Option<String> {
    let way = if t.amount_cents < 0 { "to" } else { "from" };
    t.transfer.then(|| match &t.transfer_account {
        Some(account) => format!("Transfer {way} {account}"),
        None => "Internal transfer".into(),
    })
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
    let categories = LocalResource::new(|| api::get::<Vec<Label>>("/api/labels/categories"));
    let duplicates = LocalResource::new(|| api::get::<Vec<Duplicate>>("/api/duplicates"));
    let editing = RwSignal::new(None::<String>);
    let refresh = move || {
        editing.set(None);
        list.refetch();
        choices.refetch();
        categories.refetch();
        duplicates.refetch();
    };
    let navigate = use_navigate();
    let go = Callback::new(move |(name, value): (&'static str, String)| {
        navigate(
            &format!("/transactions{}", with(&[(name, &value)])),
            Default::default(),
        );
    });
    let known_categories = move || categories.get().and_then(Result::ok).unwrap_or_default();
    let known = move || Choices {
        categories: known_categories(),
        ..choices.get().and_then(Result::ok).unwrap_or_default()
    };
    // For what shouldn't start over when only the recent categories change.
    let loaded = Memo::new(move |_| choices.get().is_some() && categories.get().is_some());
    let hue_of = Memo::new(move |_| {
        let categories = known_categories();
        let hues = hues(&categories);
        categories
            .into_iter()
            .map(|c| (c.id, hues[&c.folder]))
            .collect::<HashMap<_, _>>()
    });

    let row = move |t: Transaction| {
        let id = t.id.clone();
        let open_id = t.id.clone();
        let link = |kind: &str, l: &LabelRef| {
            view! { <a href=format!("/transactions?{kind}={}", l.id)>{l.name.clone()}</a> }
        };
        let logo = t.merchant.as_ref().filter(|_| t.logo).map(|m| m.id.clone());
        // Saving a note or anything in the category picker changes it here, for the edit form too.
        let current = RwSignal::new(t.clone());
        let details = move || {
            let t = current.get();
            let details: Vec<_> = [
                t.time.as_ref().and_then(|time| when::clock(time, &t.date)),
                t.pending.then(|| "Pending".into()),
                transfer_text(&t),
                t.edits.exempt.then(|| "Exempt".into()),
            ]
            .into_iter()
            .flatten()
            .collect();
            (!details.is_empty()).then(|| view! { <small>{details.join(" · ")}</small> })
        };
        // Where the category picker opens, while it's open.
        let picking = RwSignal::new(None::<(i32, i32)>);
        let was_transfer = t.edits.transfer;
        let done_picking = move || {
            picking.set(None);
            // It may have changed the transfer's other side, in another row.
            if current.with_untracked(|t| t.edits.transfer != was_transfer) {
                list.refetch();
            }
        };
        let pick = move |e: leptos::ev::MouseEvent| {
            e.prevent_default();
            picking.set(Some((e.client_x(), e.client_y())));
        };
        let category = move || {
            let t = current.get();
            match (t.category, t.plaid_category) {
                (Some(c), _) => {
                    let hue = hue_of.with(|h| h.get(&c.id).copied());
                    view! {
                        <a
                            href=format!("/transactions?category={}", c.id)
                            title="Right-click to change"
                            class:tinted=hue.is_some()
                            style=hue.map(|h| format!("--hue: {h}"))
                            on:click=move |e| {
                                // A finger has no right button, and the filter above does the same.
                                if touch() {
                                    pick(e);
                                }
                            }
                        >
                            {c.name}
                        </a>
                    }
                    .into_any()
                }
                (None, Some(p)) => {
                    let name = plaid_name(&p);
                    view! {
                        <button title=format!("Plaid's category: {name}. Click to change") on:click=pick>
                            {name.clone()}
                        </button>
                    }
                        .into_any()
                }
                _ => view! {
                    <button class="add" on:click=pick>
                        "Add category"
                    </button>
                }
                .into_any(),
            }
        };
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
                        {details}
                    </div>
                </td>
                <td class="note"><Note t=current /></td>
                <td class="category" on:contextmenu=pick>
                    {category}
                    {move || {
                        picking
                            .get()
                            .map(|at| {
                                view! {
                                    <Pick
                                        t=current
                                        categories=untrack(known_categories)
                                        at
                                        picked=move || categories.refetch()
                                        close=done_picking
                                    />
                                }
                            })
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
                (editing.get().as_ref() == Some(&id) && loaded.get())
                    .then(|| {
                        view! {
                            <tr class="editing">
                                <td colspan="7">
                                    <Edit
                                        // Starts over when the row itself saves something, or
                                        // saving the form would put the old value back.
                                        t=current.get()
                                        choices=untrack(known)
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

/// Whether the screen is one to touch, without a mouse.
fn touch() -> bool {
    let query = window().match_media("(hover: none)");
    query.ok().flatten().is_some_and(|q| q.matches())
}

/// Every category at once, so that one click changes the transaction's. It opens at the pointer, with
/// the ones the user chose last on top. A phone shows it as a sheet at the bottom. The checkboxes save
/// too, but leave it open.
#[component]
fn Pick(
    t: RwSignal<Transaction>,
    categories: Vec<Label>,
    at: (i32, i32),
    /// Called once another category is saved.
    picked: impl Fn() + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    Effect::new(move || {
        let Some(d) = dialog.get() else { return };
        let _ = d.show_modal();
        let Some(window) = document().document_element() else {
            return;
        };
        // Down and right of the pointer, or as far as it fits in the window.
        let fit = |at: i32, size: i32, window: i32| at.min(window - size - 8).max(8);
        let x = fit(at.0, d.offset_width(), window.client_width());
        let y = fit(at.1, d.offset_height(), window.client_height());
        let _ = d.set_attribute("style", &format!("--x: {x}px; --y: {y}px"));
    });
    // Closing the dialog puts the focus back, then `on:close` takes it off the page.
    let shut = move || {
        if let Some(d) = dialog.get_untracked() {
            d.close();
        }
    };
    let exempt = RwSignal::new(t.with_untracked(|t| t.edits.exempt));
    let transfer = RwSignal::new(t.with_untracked(|t| t.transfer));
    let save = Action::new_local(move |edits: &Edits| {
        let was = t.get_untracked();
        let edits = edits.clone();
        async move {
            let saved = api::put(&format!("/api/transactions/{}/edits", was.id), &edits).await;
            t.set(saved.inspect_err(|_| {
                exempt.set(was.edits.exempt);
                transfer.set(was.transfer);
            })?);
            if edits.category_id != was.edits.category_id {
                picked();
                shut();
            }
            Ok::<_, String>(())
        }
    });

    let hues = hues(&categories);
    let current = t.with_untracked(|t| t.category.as_ref().map(|c| c.id.clone()));
    let choice = |c: &Label| {
        let id = c.id.clone();
        let is_current = current.as_ref() == Some(&c.id);
        view! {
            <button
                aria-current=is_current.then_some("true")
                style=format!("--hue: {}", hues[&c.folder])
                disabled=move || save.pending().get()
                on:click=move |_| {
                    if is_current {
                        return shut();
                    }
                    save.dispatch_local(Edits {
                        category_id: Some(id.clone()),
                        ..t.get_untracked().edits
                    });
                }
            >
                {c.name.clone()}
            </button>
        }
    };
    let mut recent: Vec<_> = categories
        .iter()
        .filter(|c| c.last_set_at.is_some())
        .collect();
    recent.sort_by(|a, b| b.last_set_at.cmp(&a.last_set_at));
    recent.truncate(RECENT);
    let recent = (!recent.is_empty()).then(|| {
        view! {
            <section class="recent" aria-label="Recent">
                {recent.into_iter().map(choice).collect_view()}
            </section>
        }
    });
    // The server sorts by folder.
    let folders = categories
        .chunk_by(|a, b| a.folder == b.folder)
        .map(|folder| {
            view! {
                <section style=format!("--hue: {}", hues[&folder[0].folder])>
                    <h3>{folder[0].folder.clone()}</h3>
                    {folder.iter().map(choice).collect_view()}
                </section>
            }
        })
        .collect_view();
    let title = t.with_untracked(|t| t.description.clone());
    let cents = t.with_untracked(|t| t.amount_cents);
    view! {
        <dialog
            node_ref=dialog
            class="pick"
            aria-label=format!("Category of {title}")
            on:close=move |_| close()
            on:click=move |e| {
                // On the dialog itself, not in it: that's the backdrop, as it has no padding.
                if e.target() == e.current_target() {
                    shut();
                }
            }
            on:contextmenu=move |e| {
                e.prevent_default();
                e.stop_propagation();
                if e.target() == e.current_target() {
                    shut();
                }
            }
        >
            <header>
                <strong>{title.clone()}</strong>
                <label class="check">
                    <input
                        type="checkbox"
                        bind:checked=exempt
                        disabled=move || save.pending().get()
                        on:change=move |e| {
                            save.dispatch_local(Edits {
                                exempt: event_target_checked(&e),
                                ..t.get_untracked().edits
                            });
                        }
                    />
                    "Exempt from analysis"
                </label>
                <label class="check">
                    <input
                        type="checkbox"
                        bind:checked=transfer
                        disabled=move || save.pending().get()
                        on:change=move |e| {
                            save.dispatch_local(Edits {
                                transfer: Some(event_target_checked(&e)),
                                ..t.get_untracked().edits
                            });
                        }
                    />
                    "Internal transfer"
                </label>
                <Amount cents />
            </header>
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {recent}
            <div class="tree">{folders}</div>
        </dialog>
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
    let exempt = RwSignal::new(t.edits.exempt);
    let transfer = RwSignal::new(t.transfer);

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
                    exempt: exempt.get_untracked(),
                    transfer: if transfer.get_untracked() == was.transfer {
                        was.edits.transfer
                    } else {
                        Some(transfer.get_untracked())
                    },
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
    // A field's name, marked if its value is the user's instead of a source's.
    let named = |name: &'static str, edit: &Option<String>| {
        let edited = edit.is_some();
        view! { <span>{name} {edited.then(|| view! { " " <em>"Edited"</em> })}</span> }
    };

    view! {
        <form
            class="edit"
            on:submit=move |e| {
                e.prevent_default();
                save.dispatch_local(false);
            }
        >
            <label>{named("Name", &t.edits.description)} <input bind:value=description /></label>
            <label>{named("Merchant", &t.edits.merchant_id)} <input list="merchants" bind:value=merchant /></label>
            <datalist id="merchants">
                {choices.merchants.iter().map(|m| view! { <option value=m.name.clone()></option> }).collect_view()}
            </datalist>
            <label>
                {named("Category", &t.edits.category_id)}
                <Choose
                    label="From the source"
                    none=None
                    current=category.get_untracked()
                    options=choices.categories.iter().map(|l| (l.id.clone(), category_name(l))).collect()
                    on_change=move |v| category.set(v)
                />
            </label>
            <label>
                {named("Bucket", &t.edits.bucket_id)}
                <Choose
                    label="From the source"
                    none=None
                    current=bucket.get_untracked()
                    options=choices.buckets.iter().map(|l| (l.id.clone(), l.name.clone())).collect()
                    on_change=move |v| bucket.set(v)
                />
            </label>
            <label>{named("Note", &t.edits.note)} <input bind:value=note /></label>
            <label class="check">
                <input type="checkbox" bind:checked=exempt />
                "Exempt from analysis"
            </label>
            <label class="check">
                <input type="checkbox" bind:checked=transfer />
                <span>
                    "Internal transfer" {t.edits.transfer.map(|_| view! { " " <em>"Edited"</em> })}
                </span>
            </label>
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
