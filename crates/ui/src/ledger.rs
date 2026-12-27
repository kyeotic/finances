//! A list of transactions with the user's edits, for every page that shows one.

use crate::logo::{Logo, MerchantLogo, place};
use crate::{Amount, api, count, money, source_name, when};
use finances_api::envelopes::group_order;
use finances_api::ledger::{
    Account, Edits, Label, LabelName, LabelRef, MerchantCategories, MerchantDefault, Reach, Report,
    Transaction, Transactions,
};
use leptos::prelude::*;
use std::collections::HashMap;

const PAGE: u64 = 100;
/// How many recently chosen categories the picker offers first.
const RECENT: usize = 5;
/// What the edit form and the filters choose from.
#[derive(Clone, Default)]
pub struct Choices {
    pub merchants: Vec<Label>,
    pub categories: Vec<Label>,
    pub envelopes: Vec<Label>,
    pub accounts: Vec<Account>,
}

/// All but the categories, which are loaded apart: choosing one changes which are recent.
async fn choices() -> Result<Choices, String> {
    Ok(Choices {
        merchants: api::get("/api/labels/merchants").await?,
        categories: vec![],
        envelopes: api::get("/api/labels/envelopes").await?,
        accounts: api::get("/api/accounts").await?,
    })
}

async fn categories() -> Result<Vec<Label>, String> {
    api::get("/api/labels/categories").await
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

pub fn category_name(l: &Label) -> String {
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

/// The [`Choices`] of a page, and the color of each category.
#[derive(Clone, Copy)]
pub struct Known {
    choices: LocalResource<Result<Choices, String>>,
    categories: LocalResource<Result<Vec<Label>, String>>,
    loaded: Memo<bool>,
    hues: Memo<HashMap<String, u32>>,
}

impl Known {
    pub fn load() -> Self {
        let categories = LocalResource::new(categories);
        let choices = LocalResource::new(choices);
        Self {
            choices,
            categories,
            loaded: Memo::new(move |_| choices.get().is_some() && categories.get().is_some()),
            hues: Memo::new(move |_| {
                let categories = categories.get().and_then(Result::ok).unwrap_or_default();
                let hues = hues(&categories);
                categories
                    .into_iter()
                    .map(|c| (c.id, hues[&c.folder]))
                    .collect()
            }),
        }
    }

    pub fn refetch(self) {
        self.choices.refetch();
        self.categories.refetch();
    }

    /// For [`Self::set`].
    pub async fn fetch() -> Result<(Choices, Vec<Label>), String> {
        Ok((choices().await?, categories().await?))
    }

    pub fn set(self, (choices, categories): (Choices, Vec<Label>)) {
        self.choices.set(Some(Ok(choices)));
        self.categories.set(Some(Ok(categories)));
    }

    pub fn categories(self) -> Vec<Label> {
        self.categories
            .get()
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    /// Each category's, by its id.
    pub fn hues(self) -> Memo<HashMap<String, u32>> {
        self.hues
    }

    /// For a form, which shouldn't start over whenever the choices are loaded again.
    pub fn loaded(self) -> Memo<bool> {
        self.loaded
    }

    pub fn choices(self) -> Choices {
        Choices {
            categories: self.categories(),
            ..self.choices.get().and_then(Result::ok).unwrap_or_default()
        }
    }
}

/// What a transfer says under its name.
fn transfer_text(t: &Transaction) -> Option<String> {
    let way = if t.amount_cents < 0 { "to" } else { "from" };
    t.transfer.then(|| match &t.transfer_account {
        Some(account) => format!("Transfer {way} {account}"),
        None => "Internal transfer".into(),
    })
}

/// A list of transactions, each to be edited in place: its note, its category, its envelope and, in a
/// form, the rest.
#[component]
pub fn Ledger(
    list: LocalResource<Result<Transactions, String>>,
    known: Known,
    /// Where in the whole list `list` starts.
    offset: Signal<u64>,
    /// The address of the page that starts at another offset.
    page: impl Fn(u64) -> String + Copy + Send + 'static,
    /// The edit form changed a transaction: load everything again.
    refresh: impl Fn() + Copy + Send + Sync + 'static,
    /// The picker of categories or of envelopes closed: what the transaction was before, and is now, and whether other
    /// transactions may have changed with it.
    picked: impl Fn(&Transaction, &Transaction, bool) + Copy + Send + 'static,
    /// The largest amounts come first, instead of the latest days. Then each row has its date.
    #[prop(optional, into)]
    by_amount: Signal<bool>,
    /// The list isn't all of the page, so its links to another part of it don't scroll to the top.
    #[prop(optional)]
    keep_scroll: bool,
    /// What an empty list says.
    #[prop(into)]
    empty: ViewFn,
) -> impl IntoView {
    let editing = RwSignal::new(None::<String>);
    let refresh = move || {
        editing.set(None);
        refresh();
    };
    let loaded = known.loaded();

    // Without any, there's nothing to pick.
    let has_envelopes = move || {
        let choices = known.choices.read();
        matches!(&*choices, Some(Ok(c)) if c.envelopes.iter().any(|e| !e.archived))
    };

    let row = move |t: Transaction| {
        let id = t.id.clone();
        let open_id = t.id.clone();
        let logo = match t.merchant.clone() {
            Some(merchant) => {
                view! { <MerchantLogo name=t.description.clone() merchant logo=t.logo.clone() /> }
                    .into_any()
            }
            None => view! { <Logo name=t.description.clone() logo=None /> }.into_any(),
        };
        // Saving a note or anything in the category picker changes it here, for the edit form too.
        let current = RwSignal::new(t.clone());
        let details = move || {
            let t = current.get();
            let details: Vec<_> = [
                by_amount.get_untracked().then(|| when::short(&t.date)),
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
        // Where the picker of categories or of envelopes opens, while it's open.
        let picking = RwSignal::new(None::<(i32, i32)>);
        let picking_envelope = RwSignal::new(None::<(i32, i32)>);
        let before_picking = StoredValue::new(t.clone());
        let done_picking = move |others| {
            picking.set(None);
            picking_envelope.set(None);
            before_picking.with_value(|was| current.with_untracked(|now| picked(was, now, others)));
        };
        let open = move |e: leptos::ev::MouseEvent, picking: RwSignal<Option<(i32, i32)>>| {
            e.prevent_default();
            before_picking.set_value(current.get_untracked());
            picking.set(Some((e.client_x(), e.client_y())));
        };
        let pick = move |e| open(e, picking);
        let pick_envelope = move |e| {
            if untrack(has_envelopes) {
                open(e, picking_envelope);
            }
        };
        let category = move || {
            let t = current.get();
            match (t.category, t.plaid_category) {
                (Some(c), _) => {
                    let hue = known.hues.with(|h| h.get(&c.id).copied());
                    view! {
                        <a
                            href=format!("/?category={}", c.id)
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
        let envelope = move || match current.get().envelope {
            Some(e) => view! {
                <a
                    href=format!("/?envelope={}", e.id)
                    title="Right-click to change"
                    on:click=move |e| {
                        if touch() {
                            pick_envelope(e);
                        }
                    }
                >
                    {e.name}
                </a>
            }
            .into_any(),
            None => has_envelopes()
                .then(|| {
                    view! {
                        <button class="add" on:click=pick_envelope>
                            "Add envelope"
                        </button>
                    }
                })
                .into_any(),
        };
        view! {
            <tr class="row" class:pending=t.pending>
                <td class="name">
                    {logo}
                    <div>
                        {match &t.merchant {
                            Some(m) => {
                                view! { <a href=format!("/?merchant={}", m.id)>{t.description.clone()}</a> }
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
                                        categories=untrack(move || known.categories())
                                        at
                                        picked=move || known.categories.refetch()
                                        close=done_picking
                                    />
                                }
                            })
                    }}
                </td>
                <td class="envelope" on:contextmenu=pick_envelope>
                    {envelope}
                    {move || {
                        picking_envelope
                            .get()
                            .map(|at| {
                                view! {
                                    <PickEnvelope
                                        t=current
                                        envelopes=untrack(move || known.choices()).envelopes
                                        at
                                        close=move || done_picking(false)
                                    />
                                }
                            })
                    }}
                </td>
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
                                        choices=untrack(move || known.choices())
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
        if by_amount.get_untracked() {
            let rows = transactions.into_iter().map(row).collect_view();
            return view! { <tbody>{rows}</tbody> }.into_any();
        }
        transactions
            .chunk_by(|a, b| a.date == b.date)
            .map(|day| {
                let date = &day[0].date;
                view! {
                    <tbody>
                        <tr class="heading">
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
            .into_any()
    };

    move || match list.get() {
        None => view! { <p class="empty">"Loading…"</p> }.into_any(),
        Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
        Some(Ok(found)) if found.count == 0 => {
            view! { <p class="empty">{empty.run()}</p> }.into_any()
        }
        Some(Ok(found)) => {
            let offset = offset.get_untracked();
            let noscroll = keep_scroll.then_some("");
            let (back, on) = if by_amount.get_untracked() {
                ("← Larger", "Smaller →")
            } else {
                ("← Newer", "Older →")
            };
            view! {
                <table class="ledger">
                    <thead>
                        <tr>
                            <th class="name">"Name"</th>
                            <th class="note">"Note"</th>
                            <th class="category">"Category"</th>
                            <th>"Envelope"</th>
                            <th>"Account"</th>
                            <th class="number">"Amount"</th>
                            <th class="tools"></th>
                        </tr>
                    </thead>
                    {days(found.transactions)}
                </table>
                <div class="bar pages">
                    {(offset > 0)
                        .then(|| view! { <a class="button" data-noscroll=noscroll href=untrack(|| page(offset.saturating_sub(PAGE)))>{back}</a> })}
                    {(offset + PAGE < found.count)
                        .then(|| view! { <a class="button" data-noscroll=noscroll href=untrack(|| page(offset + PAGE))>{on}</a> })}
                </div>
            }
            .into_any()
        }
    }
}

/// A `<select>` whose first option, with an empty value, is `label`.
#[component]
pub fn Choose(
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

/// What the category picker saves.
enum Change {
    Edits(Edits),
    Default(MerchantDefault),
}

/// What a click on a category does to the other transactions of `merchant`: without a `reach`,
/// nothing. `date` is the transaction's.
fn explain(reach: Option<Reach>, known: &MerchantCategories, merchant: &str, date: &str) -> String {
    let Some(reach) = reach else {
        return format!("The others from {merchant} stay as they are.");
    };
    let mut kept = 0;
    let mut changed = 0;
    let mut names = vec![];
    for c in &known.others {
        let n = match reach {
            Reach::Earlier => c.earlier,
            Reach::Later => c.later,
            Reach::All => c.all,
        };
        if c.own {
            kept += n;
        } else if n > 0 {
            changed += n;
            let name = c.category.as_ref().map_or("No category", |c| &c.name);
            names.push(format!("{} {name}", count(n)));
        }
    }
    let others = match changed {
        0 => "no others".into(),
        1 => "1 other".into(),
        n => format!("{} others", count(n)),
    };
    let when = when::short(date);
    let mut text = match reach {
        Reach::Earlier => format!("Changes this and {others} from {merchant} up to {when}"),
        Reach::Later => format!("Changes this and {others} from {merchant} since {when}"),
        Reach::All => format!("Changes this and {others} from {merchant}"),
    };
    if !names.is_empty() {
        text += &format!(" (now {})", names.join(", "));
    }
    if reach != Reach::Earlier {
        text += ", and new ones";
    }
    text += ".";
    match kept {
        0 => {}
        1 => text += " 1 with a category of its own keeps it.",
        n => text += &format!(" {} with a category of their own keep it.", count(n)),
    }
    text
}

/// Every category at once, so that one click changes the transaction's. It opens at the pointer, with
/// the ones the user chose last on top. A phone shows it as a sheet at the bottom. The checkboxes save
/// too, but leave it open. The click can also give other transactions of the merchant the category, if
/// the user says so first.
#[component]
fn Pick(
    t: RwSignal<Transaction>,
    categories: Vec<Label>,
    at: (i32, i32),
    /// Called once another category is saved.
    picked: impl Fn() + Copy + 'static,
    /// Called with whether other transactions may have changed too.
    close: impl Fn(bool) + Copy + 'static,
) -> impl IntoView {
    let dialog = NodeRef::new();
    let shut = move || shut(dialog);
    let exempt = RwSignal::new(t.with_untracked(|t| t.edits.exempt));
    let transfer = RwSignal::new(t.with_untracked(|t| t.transfer));
    let others = StoredValue::new(false);
    let save = Action::new_local(move |change: &Change| {
        let was = t.get_untracked();
        let url = format!("/api/transactions/{}", was.id);
        // Whether the user chose a category, so that this is done.
        let (saving, chose) = match change {
            Change::Edits(edits) => {
                let had = was.category.as_ref().map(|c| &c.id);
                let chose = edits.category_id.is_some() && edits.category_id.as_ref() != had;
                (Ok(edits.clone()), chose)
            }
            Change::Default(default) => (Err(default.clone()), true),
        };
        async move {
            let saved: Result<Transaction, String> = match &saving {
                Ok(edits) => api::put(&format!("{url}/edits"), edits).await,
                Err(default) => api::put(&format!("{url}/merchant-default"), default).await,
            };
            let now = saved.inspect_err(|_| {
                exempt.set(was.edits.exempt);
                transfer.set(was.transfer);
            })?;
            // A transfer has another side.
            if saving.is_err() || now.edits.transfer != was.edits.transfer {
                others.set_value(true);
            }
            t.set(now);
            if chose {
                picked();
                shut();
            }
            Ok::<_, String>(())
        }
    });

    let hues = hues(&categories);
    // Which of the merchant's other transactions a click changes. `None`: none of them.
    let reach = RwSignal::new(None::<Reach>);
    let choice = |c: &Label| {
        let id = StoredValue::new(c.id.clone());
        let is_current = move || {
            t.with(|t| id.with_value(|id| t.category.as_ref().is_some_and(|c| c.id == *id)))
        };
        view! {
            <button
                aria-current=move || is_current().then_some("true")
                style=format!("--hue: {}", hues[&c.folder])
                disabled=move || save.pending().get()
                on:click=move |_| {
                    let category_id = Some(id.get_value());
                    if let Some(reach) = reach.get_untracked() {
                        save.dispatch_local(Change::Default(MerchantDefault { category_id, reach }));
                        return;
                    }
                    if untrack(is_current) {
                        return shut();
                    }
                    save.dispatch_local(Change::Edits(Edits {
                        category_id,
                        ..t.get_untracked().edits
                    }));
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
    let merchant = t.with_untracked(|t| t.merchant.clone()).map(|m| {
        let (id, date) = t.with_untracked(|t| (t.id.clone(), t.date.clone()));
        let found = LocalResource::new(move || {
            let url = format!("/api/transactions/{id}/merchant-categories");
            async move { api::get::<MerchantCategories>(&url).await }
        });
        // Nothing but this transaction can change before it says what would.
        let ready = Memo::new(move |_| found.with(|f| matches!(f, Some(Ok(_)))));
        let option = |to: Option<Reach>, name: &'static str| {
            view! {
                <label class="check">
                    <input
                        type="radio"
                        name="reach"
                        prop:checked=move || reach.get() == to
                        disabled=move || to.is_some() && !ready.get()
                        on:change=move |_| reach.set(to)
                    />
                    {name}
                </label>
            }
        };
        let text = move || match found.get() {
            None => view! { <p>"Loading…"</p> }.into_any(),
            Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
            Some(Ok(found)) => {
                view! { <p aria-live="polite" class:others=reach.get().is_some()>{explain(reach.get(), &found, &m.name, &date)}</p> }
                    .into_any()
            }
        };
        let back = move || {
            let reach = reach.get()?;
            found
                .with(|f| matches!(f, Some(Ok(f)) if f.has_default))
                .then(|| {
                    view! {
                        <button
                            disabled=move || save.pending().get()
                            on:click=move |_| {
                                let default = MerchantDefault { category_id: None, reach };
                                save.dispatch_local(Change::Default(default));
                            }
                        >
                            "Back to imported categories"
                        </button>
                    }
                })
        };
        view! {
            <div class="reach">
                <div role="radiogroup" aria-label="Which transactions to change">
                    {option(None, "Only this one")} {option(Some(Reach::All), "All")}
                    {option(Some(Reach::Earlier), "Earlier too")} {option(Some(Reach::Later), "Later too")}
                </div>
                {back}
                {text}
            </div>
        }
    });
    let title = t.with_untracked(|t| t.description.clone());
    let cents = t.with_untracked(|t| t.amount_cents);
    view! {
        <Sheet
            dialog
            class="sheet pick"
            label=format!("Category of {title}")
            at
            close=move || close(others.get_value())
        >
            <header>
                <strong>{title.clone()}</strong>
                <label class="check">
                    <input
                        type="checkbox"
                        bind:checked=exempt
                        disabled=move || save.pending().get()
                        on:change=move |e| {
                            save.dispatch_local(Change::Edits(Edits {
                                exempt: event_target_checked(&e),
                                ..t.get_untracked().edits
                            }));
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
                            save.dispatch_local(Change::Edits(Edits {
                                transfer: Some(event_target_checked(&e)),
                                ..t.get_untracked().edits
                            }));
                        }
                    />
                    "Internal transfer"
                </label>
                <Amount cents />
            </header>
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {merchant}
            {recent}
            <div class="tree">{folders}</div>
        </Sheet>
    }
}

/// Every envelope at once, by group, so that one click puts the transaction in it.
#[component]
fn PickEnvelope(
    t: RwSignal<Transaction>,
    mut envelopes: Vec<Label>,
    at: (i32, i32),
    close: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let dialog = NodeRef::new();
    let current = t.with_untracked(|t| t.envelope.as_ref().map(|e| e.id.clone()));
    let save = Action::new_local(move |id: &String| {
        let was = t.get_untracked();
        let edits = Edits {
            envelope_id: Some(id.clone()),
            ..was.edits
        };
        async move {
            t.set(api::put(&format!("/api/transactions/{}/edits", was.id), &edits).await?);
            shut(dialog);
            Ok::<_, String>(())
        }
    });
    envelopes.retain(|e| !e.archived || Some(&e.id) == current.as_ref());
    // As on the Envelopes page.
    envelopes.sort_by_cached_key(|e| (e.folder.is_none(), e.folder.as_deref().map(group_order)));
    let grouped = envelopes.iter().any(|e| e.folder.is_some());
    let choice = |e: &Label| {
        let id = e.id.clone();
        let is_current = Some(&id) == current.as_ref();
        view! {
            <button
                aria-current=is_current.then_some("true")
                disabled=move || save.pending().get()
                on:click=move |_| {
                    if is_current {
                        return shut(dialog);
                    }
                    save.dispatch_local(id.clone());
                }
            >
                {e.name.clone()}
            </button>
        }
    };
    let groups = envelopes
        .chunk_by(|a, b| a.folder == b.folder)
        .map(|group| {
            let name = group[0].folder.clone().unwrap_or("No group".into());
            view! {
                <section>
                    {grouped.then(|| view! { <h3>{name}</h3> })}
                    {group.iter().map(choice).collect_view()}
                </section>
            }
        })
        .collect_view();
    let title = t.with_untracked(|t| t.description.clone());
    let cents = t.with_untracked(|t| t.amount_cents);
    view! {
        <Sheet
            dialog
            class="sheet pick pick-envelope"
            label=format!("Envelope of {title}")
            at
            close
        >
            <header>
                <strong>{title.clone()}</strong>
                <Amount cents />
            </header>
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            <div class="tree">{groups}</div>
        </Sheet>
    }
}

/// Closing the dialog puts the focus back, then its `on:close` takes it off the page.
fn shut(dialog: NodeRef<leptos::html::Dialog>) {
    if let Some(d) = dialog.get_untracked() {
        d.close();
    }
}

/// A picker's dialog, at the pointer. A click outside closes it.
#[component]
fn Sheet(
    dialog: NodeRef<leptos::html::Dialog>,
    class: &'static str,
    label: String,
    at: (i32, i32),
    close: impl Fn() + 'static,
    children: Children,
) -> impl IntoView {
    Effect::new(move || {
        let Some(d) = dialog.get() else { return };
        let _ = d.show_modal();
        place(&d, at);
    });
    view! {
        <dialog
            node_ref=dialog
            class=class
            aria-label=label
            on:close=move |_| close()
            on:click=move |e| {
                // On the dialog itself, not in it: that's the backdrop, as it has no padding.
                if e.target() == e.current_target() {
                    shut(dialog);
                }
            }
            on:contextmenu=move |e| {
                e.prevent_default();
                e.stop_propagation();
                if e.target() == e.current_target() {
                    shut(dialog);
                }
            }
        >
            {children()}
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
    let envelope = RwSignal::new(label(&t.envelope));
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
                    envelope_id: chosen(
                        envelope.get_untracked(),
                        &was.envelope,
                        was.edits.envelope_id,
                    ),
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
                    label="Default"
                    none=None
                    current=category.get_untracked()
                    options=choices.categories.iter().map(|l| (l.id.clone(), category_name(l))).collect()
                    on_change=move |v| category.set(v)
                />
            </label>
            <label>
                {named("Envelope", &t.edits.envelope_id)}
                <Choose
                    label="Default"
                    none=None
                    current=envelope.get_untracked()
                    options=choices
                        .envelopes
                        .iter()
                        .filter(|l| !l.archived || l.id == envelope.get_untracked())
                        .map(|l| (l.id.clone(), l.name.clone())).collect()
                    on_change=move |v| envelope.set(v)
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
