//! `/budget`: the income, what's in each envelope, and how the first fills the second.

use crate::buckets::BeaconBuckets;
use crate::ledger::{Choices, Choose, Known, category_name};
use crate::spending::{self, SafeNow};
use crate::{Amount, Nav, api, money, when};
use finances_api::envelopes::{
    Deposit, Entry, EntryKind, Envelope, EnvelopeFunding, EnvelopeNames, EnvelopeSettings,
    Envelopes, Frequency, FundNow, Group, GroupName, Move, NewEnvelope, Nothing, Payer, Repeat,
    Rule, Schedule, ScheduleSettings, Target, ToGroup,
};
use finances_api::ledger::{Label, LabelName, LabelRef};
use finances_api::spending::SafeToSpend;
use futures_util::future::try_join;
use leptos::ev::{MouseEvent, PointerEvent};
use leptos::prelude::*;
use leptos_router::NavigateOptions;
use leptos_router::hooks::{use_navigate, use_params_map, use_query_map};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use web_sys::Element;

fn frequency_name(f: Frequency) -> &'static str {
    match f {
        Frequency::Weekly => "Every week",
        Frequency::EveryTwoWeeks => "Every 2 weeks",
        Frequency::TwiceAMonth => "Twice a month",
        Frequency::Monthly => "Once a month",
    }
}

const REPEATS: [Repeat; 8] = [
    Repeat::Weeks(1),
    Repeat::Weeks(2),
    Repeat::Months(1),
    Repeat::Months(2),
    Repeat::Months(3),
    Repeat::Months(6),
    Repeat::Months(12),
    Repeat::Months(24),
];

fn repeat_name(repeat: Repeat) -> String {
    let (n, unit) = match repeat {
        Repeat::Weeks(n) => (n, "week"),
        Repeat::Months(n) if n % 12 == 0 => (n / 12, "year"),
        Repeat::Months(n) => (n, "month"),
    };
    match n {
        1 => format!("Every {unit}"),
        _ => format!("Every {n} {unit}s"),
    }
}

/// `$1,234.5` as 123450.
fn cents(text: &str) -> Result<i64, String> {
    let wrong = || format!("{text:?} isn't an amount");
    let plain: String = text
        .chars()
        .filter(|c| !matches!(c, '$' | ',' | ' '))
        .map(|c| if c == '\u{2212}' { '-' } else { c })
        .collect();
    let (sign, digits) = match plain.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, plain.as_str()),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let all = format!("{whole}{part:0<2}");
    if part.len() > 2 || digits.is_empty() || !all.bytes().all(|b| b.is_ascii_digit()) {
        return Err(wrong());
    }
    all.parse::<i64>().map(|n| sign * n).map_err(|_| wrong())
}

/// An amount as one types it, without the dollar sign.
fn typed(cents: i64) -> String {
    money(cents).replace('$', "")
}

/// An envelope's rule, as short as it can be. The form has the full names.
pub fn rule_name(rule: &Rule) -> String {
    let (what, stop) = match rule {
        Rule::Fixed { stop_cents } => ("Fixed", stop_cents),
        Rule::ReadyBy => ("Target", &None),
        Rule::CatchUp { stop_cents } => ("Catch up", stop_cents),
        Rule::Total { .. } => ("Total", &None),
    };
    let stop = stop.map(|s| format!(", max {}", money(s)));
    format!("{what}{}", stop.unwrap_or_default())
}

/// An envelope's target, and a bar for how much of it is there.
fn target_view(e: &Envelope) -> Option<impl IntoView + use<>> {
    let t = e.target.as_ref()?;
    let due = e.next_due.as_deref();
    let due = due.map(|due| format!(" by {}", when::short(due)));
    let saved = e.saved_cents.unwrap_or(0);
    let part = saved.clamp(0, t.cents) * 100 / t.cents.max(1);
    // The balance above is only what's left of it.
    let total = matches!(&e.funding, Some(f) if matches!(f.rule, Rule::Total { .. }));
    let saved = total.then(|| view! { <small>{format!("{} saved", money(saved))}</small> });
    Some(view! {
        {saved}
        <small>{format!("of {}{}", money(t.cents), due.unwrap_or_default())}</small>
        <span class="fill" style=format!("--part: {part}%")></span>
    })
}

/// How what's in an envelope with a total target, what was spent and what's still to save add up to the
/// target. `None` for one with another rule: it's only about the balance.
fn total_sum(e: &Envelope) -> Option<impl IntoView + use<>> {
    let Rule::Total { from } = &e.funding.as_ref()?.rule else {
        return None;
    };
    let (t, balance, saved) = (e.target.as_ref()?, e.balance_cents?, e.saved_cents?);
    let part = saved.clamp(0, t.cents) * 100 / t.cents.max(1);
    let row = |name: &'static str, more: Option<String>, cents: i64| {
        view! {
            <dt>{name} {more.map(|more| view! { <small>{more}</small> })}</dt>
            <dd class:out=cents < 0>{money(cents)}</dd>
        }
    };
    let missing = t.cents - saved;
    let rest = if missing < 0 {
        "More than the target"
    } else {
        "Still to save"
    };
    let due = e.next_due.as_deref();
    let due = due.map(|due| format!("By {}", when::short(due)));
    Some(view! {
        <span class="fill" style=format!("--part: {part}%")></span>
        <dl class="parts">
            <div>{row("In the envelope now", None, balance)}</div>
            <div>{row("Spent", Some(format!("Since {}", when::short(from))), saved - balance)}</div>
            <div>{row(rest, Some(format!("{} saved so far", money(saved))), missing)}</div>
            <div class="sum">{row("Total target", due, t.cents)}</div>
        </dl>
    })
}

/// The page's envelopes and schedules, all categories and all merchants.
type Everything = StoredValue<(Envelopes, Vec<Label>, Vec<Label>)>;

/// The groups whose envelopes are folded away: whether it's among the archived ones, and its name.
type Folded = Vec<(bool, Option<String>)>;
/// Where the browser keeps them.
const FOLDED: &str = "finances-folded-groups";

fn folded_groups() -> RwSignal<Folded> {
    let storage = window().local_storage().ok().flatten();
    let saved = storage.as_ref().and_then(|s| s.get_item(FOLDED).ok()?);
    let saved = saved.and_then(|saved| serde_json::from_str(&saved).ok());
    let folded = RwSignal::new(saved.unwrap_or_default());
    Effect::new(move || {
        if let (Some(storage), Ok(now)) = (&storage, serde_json::to_string(&*folded.read())) {
            let _ = storage.set_item(FOLDED, &now);
        }
    });
    folded
}

/// What has a name field while the page is in edit mode.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Named {
    /// By its id.
    Envelope(String),
    /// By the name it has.
    Group(String),
}

/// The names that were changed and not saved yet. `None`: the page isn't in edit mode.
type NewNames = RwSignal<Option<HashMap<Named, String>>>;

/// A group with archived envelopes has two of these, which change together.
#[component]
fn NameField(names: NewNames, of: Named, was: String) -> impl IntoView {
    let label = format!("Name of {was}");
    let (this, now) = (of.clone(), was.clone());
    let value = move || {
        let new = names.with(|names| names.as_ref()?.get(&this).cloned());
        new.unwrap_or_else(|| now.clone())
    };
    view! {
        <input
            form="names"
            aria-label=label
            prop:value=value
            on:input=move |e| {
                let name = event_target_value(&e);
                names
                    .update(|names| {
                        let Some(names) = names else { return };
                        if name == was {
                            names.remove(&of);
                        } else {
                            names.insert(of.clone(), name);
                        }
                    });
            }
        />
    }
}

#[component]
pub fn BudgetPage() -> impl IntoView {
    let list = LocalResource::new(|| async {
        api::get::<Envelopes>(&format!("/api/envelopes?day={}", when::today())).await
    });
    let categories = LocalResource::new(|| api::get::<Vec<Label>>("/api/labels/categories"));
    let merchants = LocalResource::new(|| api::get::<Vec<Label>>("/api/labels/merchants"));
    let safe = LocalResource::new(spending::load);
    let refresh = move || {
        list.refetch();
        safe.refetch();
    };
    let open = RwSignal::new(None::<String>);
    let folded = folded_groups();
    let adding = RwSignal::new(false);
    // The id of what was just made, until it's in the list, and where that is on the page.
    let made = StoredValue::new(None::<(String, String)>);
    let added = move |new: LabelRef, kind: Kind, group: Option<String>| {
        let at = match kind {
            // Its form is what comes next.
            Kind::Envelope => {
                open.set(Some(new.id.clone()));
                ".envelopes .editing".into()
            }
            Kind::Group => format!("[data-group=\"{}\"]", new.id),
        };
        folded.update(|all| all.retain(|(archived, other)| *archived || *other != group));
        made.set_value(Some((new.id, at)));
        refresh();
    };
    Effect::new(move || {
        let Some(Ok(all)) = list.get() else { return };
        let mut ids = all.envelopes.iter().map(|e| &e.id);
        let mut groups = all.groups.iter().map(|g| &g.id);
        let Some((id, at)) = made.get_value() else {
            return;
        };
        if !ids.any(|i| *i == id) && !groups.any(|i| *i == id) {
            return;
        }
        made.set_value(None);
        // It may be far down.
        request_animation_frame(move || {
            if let Ok(Some(new)) = document().query_selector(&at) {
                new.scroll_into_view();
            }
        });
    });
    let names = NewNames::new(None);
    let renaming = Memo::new(move |_| names.with(Option::is_some));
    let rename = Action::new_local(move |_: &()| async move {
        let mut new = EnvelopeNames::default();
        for (named, name) in names.get_untracked().into_iter().flatten() {
            match named {
                Named::Envelope(id) => new.envelopes.push(LabelRef { id, name }),
                Named::Group(from) => new.groups.push(GroupName { from, to: name }),
            }
        }
        if new != EnvelopeNames::default() {
            api::put::<_, ()>("/api/envelopes/names", &new).await?;
            // A folded group stays folded.
            folded.update(|all| {
                for (_, group) in all {
                    let new = new.groups.iter().find(|g| group.as_ref() == Some(&g.from));
                    if let Some(new) = new {
                        *group = Some(new.to.trim().into());
                    }
                }
            });
            refresh();
        }
        names.set(None);
        Ok::<_, String>(())
    });

    view! {
        <Nav />
        <main class="page budget">
            <h1>"Budget"</h1>
            <SafeNow safe />
            {move || match list.get() {
                None => view! { <p class="empty">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(all)) => {
                    let held: i64 = all.envelopes.iter().filter(|e| !e.archived).filter_map(|e| e.balance_cents).sum();
                    let categories = categories.get().and_then(Result::ok).unwrap_or_default();
                    let merchants = merchants.get().and_then(Result::ok).unwrap_or_default();
                    let everything = StoredValue::new((all.clone(), categories, merchants));
                    // What each schedule's next funding adds.
                    let mut adds = HashMap::<String, i64>::new();
                    for e in &all.envelopes {
                        if let Some(f) = &e.funding {
                            *adds.entry(f.schedule_id.clone()).or_default() += e.next_cents;
                        }
                    }
                    let schedules = all.schedules.clone();
                    let any = !all.envelopes.is_empty() || !all.groups.is_empty();
                    let used: HashSet<_> = all.envelopes.iter().filter_map(|e| e.group.clone()).collect();
                    let (archived, rest): (Vec<_>, Vec<_>) = all.envelopes.into_iter().partition(|e| e.archived);
                    // One without any envelopes is among those in use, where one can drag some to it.
                    let sections = move |rows: Vec<Envelope>, archived: bool| {
                        let groups = all.groups.iter().cloned().map(Some).chain([None]);
                        let its = groups.map(|group| {
                            let name = group.as_ref().map(|g| &g.name);
                            let rows = rows.iter().filter(|e| e.group.as_ref() == name);
                            let rows: Vec<_> = rows.cloned().collect();
                            (group, rows)
                        });
                        let shown = its.filter(|(group, rows)| {
                            let empty = group.as_ref().is_some_and(|g| !used.contains(&g.name));
                            !rows.is_empty() || (empty && !archived)
                        });
                        shown.collect::<Vec<_>>()
                    };
                    let (rest, archived) = (sections(rest, false), sections(archived, true));
                    let none = rest.is_empty();
                    let table = move |sections: Vec<Section>, archived: bool| {
                        (!sections.is_empty())
                            .then(|| {
                                view! { <Table sections archived everything open folded names renaming refresh /> }
                            })
                    };
                    view! {
                        <Schedules schedules adds refresh />
                        <div class="head section">
                            <div>
                                <h2>"Envelopes"</h2>
                                <p class="held" class:out=held < 0>
                                    {money(held)}
                                </p>
                            </div>
                            <div class="bar actions" hidden=move || renaming.get()>
                                {any
                                    .then(|| {
                                        view! {
                                            // Not over an open form, which would be lost.
                                            <button
                                                class="icon"
                                                title="Edit names"
                                                aria-label="Edit names"
                                                disabled=move || open.get().is_some()
                                                on:click=move |_| {
                                                    rename.clear();
                                                    names.set(Some(HashMap::new()));
                                                }
                                            >
                                                <svg viewBox="0 0 20 20" aria-hidden="true">
                                                    <path d="M4 16l.7-3.3L13.4 4a1.4 1.4 0 0 1 2 0l.6.6a1.4 1.4 0 0 1 0 2L7.3 15.3z" />
                                                </svg>
                                            </button>
                                        }
                                    })}
                                <button
                                    class="icon"
                                    title="New envelope or group"
                                    aria-label="New envelope or group"
                                    on:click=move |_| adding.set(true)
                                >
                                    <svg viewBox="0 0 20 20" aria-hidden="true">
                                        <path d="M10 4v12M4 10h12" />
                                    </svg>
                                </button>
                            </div>
                        </div>
                        {none.then(|| view! { <p class="empty">"None yet."</p> })}
                        {table(rest, false)}
                        {(!archived.is_empty())
                            .then(|| {
                                view! {
                                    <details class="archived">
                                        <summary>"Archived"</summary>
                                        {table(archived, true)}
                                    </details>
                                }
                            })}
                        {move || {
                            renaming
                                .get()
                                .then(|| {
                                    view! {
                                        <form
                                            id="names"
                                            class="bar names"
                                            on:submit=move |e| {
                                                e.prevent_default();
                                                rename.dispatch_local(());
                                            }
                                        >
                                            <button class="primary" disabled=move || rename.pending().get()>
                                                "Save names"
                                            </button>
                                            <button type="button" class="quiet" on:click=move |_| names.set(None)>
                                                "Cancel"
                                            </button>
                                            {move || {
                                                rename.value().get().and_then(Result::err).map(|e| view! { <span role="alert">{e}</span> })
                                            }}
                                        </form>
                                    }
                                })
                        }}
                    }
                        .into_any()
                }
            }}
            {move || {
                adding
                    .get()
                    .then(|| {
                        let all = list.get_untracked().and_then(Result::ok);
                        let groups = all.map(|all| all.groups).unwrap_or_default();
                        view! { <Add groups added close=move || adding.set(false) /> }
                    })
            }}
            <BeaconBuckets list refresh />
        </main>
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Envelope,
    Group,
}

/// A dialog that makes an envelope or a group.
#[component]
fn Add(
    groups: Vec<Group>,
    /// Called with what was made, and the group to show it in.
    added: impl Fn(LabelRef, Kind, Option<String>) + Copy + 'static,
    close: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    Effect::new(move || {
        if let Some(d) = dialog.get() {
            let _ = d.show_modal();
        }
    });
    // Closing the dialog puts the focus back, then `on:close` takes it off the page.
    let shut = move || {
        if let Some(d) = dialog.get_untracked() {
            d.close();
        }
    };
    let kind = RwSignal::new(Kind::Envelope);
    let name = RwSignal::new(String::new());
    let group = RwSignal::new(String::new());
    let field = NodeRef::<leptos::html::Input>::new();
    let create = Action::new_local(move |_: &()| async move {
        let (kind, name) = (kind.get_untracked(), name.get_untracked());
        let (made, group) = match kind {
            Kind::Envelope => {
                let group = Some(group.get_untracked()).filter(|g| !g.is_empty());
                let new = NewEnvelope {
                    name,
                    group: group.clone(),
                    day: when::today(),
                };
                (
                    api::post::<_, LabelRef>("/api/envelopes", &new).await?,
                    group,
                )
            }
            Kind::Group => {
                let new = LabelName { name, folder: None };
                let made: LabelRef = api::post("/api/envelopes/groups", &new).await?;
                let group = Some(made.name.clone());
                (made, group)
            }
        };
        shut();
        added(made, kind, group);
        Ok::<_, String>(())
    });
    let tab = move |its: Kind, text: &'static str| {
        view! {
            <button
                type="button"
                aria-pressed=move || (kind.get() == its).to_string()
                on:click=move |_| {
                    create.clear();
                    kind.set(its);
                    if let Some(field) = field.get_untracked() {
                        let _ = field.focus();
                    }
                }
            >
                {text}
            </button>
        }
    };
    let options = groups.into_iter();
    let options = options.map(|g| view! { <option value=g.name.clone()>{g.name.clone()}</option> });
    let options = options.collect_view();
    view! {
        <dialog
            node_ref=dialog
            class="sheet add-envelope"
            aria-label="New envelope or group"
            on:close=move |_| close()
            on:click=move |e| {
                // On the dialog itself, not in it: that's the backdrop, as it has no padding.
                if e.target() == e.current_target() {
                    shut();
                }
            }
        >
            <form
                class="edit"
                on:submit=move |e| {
                    e.prevent_default();
                    create.dispatch_local(());
                }
            >
                <div class="either" role="group" aria-label="What to add">
                    {tab(Kind::Envelope, "Envelope")}
                    {tab(Kind::Group, "Group")}
                </div>
                <label>"Name" <input node_ref=field autofocus required bind:value=name /></label>
                // Both are as high, so that the tabs stay under the pointer.
                <div class="group">
                    <label hidden=move || kind.get() != Kind::Envelope>
                        "Group"
                        <span class="clearable">
                            <select bind:value=group>
                                <option value="">"No group"</option>
                                {options}
                            </select>
                            <button
                                type="button"
                                class="icon"
                                title="No group"
                                aria-label="No group"
                                hidden=move || group.with(String::is_empty)
                                on:click=move |_| group.set(String::new())
                            >
                                <svg viewBox="0 0 20 20" aria-hidden="true">
                                    <path d="M5 5l10 10M15 5L5 15" />
                                </svg>
                            </button>
                        </span>
                    </label>
                    <small hidden=move || kind.get() != Kind::Group>
                        "It starts empty. Drag envelopes into it by the dots before their names."
                    </small>
                </div>
                <div class="bar">
                    <button class="primary" disabled=move || create.pending().get()>
                        {move || if kind.get() == Kind::Envelope { "Add envelope" } else { "Add group" }}
                    </button>
                    <button type="button" class="quiet" on:click=move |_| shut()>
                        "Cancel"
                    </button>
                </div>
                {move || create.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            </form>
        </dialog>
    }
}

/// A group and its envelopes in one table. `None`: those in no group.
type Section = (Option<Group>, Vec<Envelope>);

/// An envelope on its way to another group.
#[derive(Clone)]
struct Drag {
    envelope: LabelRef,
    /// The groups' ids, empty for no group.
    from: String,
    /// `None`: the pointer is over none.
    over: Option<String>,
    /// Where the pointer is in the window.
    at: (i32, i32),
}

/// How close to the edge of the window the page scrolls during a drag, and how far each time.
const EDGE: f64 = 80.0;
const SCROLL: f64 = 9.0;

/// The id of the group at this place in the window.
fn group_at((x, y): (i32, i32)) -> Option<String> {
    let there = document().element_from_point(x as f32, y as f32)?;
    let group = there.closest("[data-group]").ok().flatten()?;
    group.get_attribute("data-group")
}

#[component]
fn Table(
    sections: Vec<Section>,
    archived: bool,
    everything: Everything,
    open: RwSignal<Option<String>>,
    folded: RwSignal<Folded>,
    names: NewNames,
    renaming: Memo<bool>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let act = Action::new_local(move |to: &(String, Option<ToGroup>)| {
        let (url, to) = to.clone();
        async move {
            match to {
                Some(to) => api::put::<_, ()>(&url, &to).await?,
                None => api::delete::<()>(&url).await?,
            }
            refresh();
            Ok::<_, String>(())
        }
    });
    let drag = RwSignal::new(None::<Drag>);
    let dragged = Memo::new(move |_| drag.with(|d| d.as_ref().map(|d| d.envelope.id.clone())));
    // The group that would take it, if that isn't its own.
    let target = Memo::new(move |_| {
        drag.with(|d| {
            let d = d.as_ref()?;
            d.over.clone().filter(|to| *to != d.from)
        })
    });
    let scrolling = StoredValue::new(None::<IntervalHandle>);
    let stop = move || {
        if let Some(timer) = scrolling.try_update_value(Option::take).flatten() {
            timer.clear();
        }
    };
    on_cleanup(stop);
    let follow = move |at: (i32, i32)| {
        drag.update(|d| {
            if let Some(d) = d {
                d.at = at;
                d.over = group_at(at);
            }
        });
    };
    let start = move |e: PointerEvent, envelope: LabelRef, from: String| {
        if e.button() != 0 {
            return;
        }
        e.prevent_default();
        // The events keep coming here, wherever the pointer goes.
        let _ = event_target::<Element>(&e).set_pointer_capture(e.pointer_id());
        let at = (e.client_x(), e.client_y());
        let over = Some(from.clone());
        drag.set(Some(Drag {
            envelope,
            from,
            over,
            at,
        }));
        let scroll = move || {
            let Some(at) = drag.with_untracked(|d| d.as_ref().map(|d| d.at)) else {
                return;
            };
            let height = window().inner_height().ok().and_then(|h| h.as_f64());
            let by = match f64::from(at.1) {
                y if y < EDGE => -SCROLL,
                y if y > height.unwrap_or(f64::MAX) - EDGE => SCROLL,
                _ => return,
            };
            window().scroll_by_with_x_and_y(0.0, by);
            follow(at);
        };
        stop();
        scrolling.set_value(set_interval_with_handle(scroll, Duration::from_millis(16)).ok());
    };
    let drop_it = move || {
        stop();
        let to = target.get_untracked();
        if let (Some(d), Some(to)) = (drag.get_untracked(), to) {
            let url = format!("/api/envelopes/{}/group", d.envelope.id);
            let group_id = Some(to).filter(|id| !id.is_empty());
            act.dispatch_local((url, Some(ToGroup { group_id })));
        }
        drag.set(None);
    };
    let grouped = sections.iter().any(|(group, _)| group.is_some());
    let ungrouped = sections.iter().any(|(group, _)| group.is_none());
    let movable = grouped && !archived;
    let row = move |e: Envelope, group: String| {
        let id = StoredValue::new(e.id.clone());
        let this = LabelRef {
            id: e.id.clone(),
            name: e.name.clone(),
        };
        let grip = move || {
            let (this, group) = (this.clone(), group.clone());
            view! {
                <span
                    class="grip"
                    title="Drag to another group"
                    on:pointerdown=move |e| start(e, this.clone(), group.clone())
                    on:pointermove=move |e| {
                        if dragged.get_untracked().is_some() {
                            follow((e.client_x(), e.client_y()));
                        }
                    }
                    on:pointerup=move |_| drop_it()
                    on:pointercancel=move |_| {
                        stop();
                        drag.set(None);
                    }
                >
                    <svg viewBox="0 0 10 16" aria-hidden="true">
                        <path d="M2.5 3h.01M7.5 3h.01M2.5 8h.01M7.5 8h.01M2.5 13h.01M7.5 13h.01" />
                    </svg>
                </span>
            }
        };
        let is_open = move || open.get() == Some(id.get_value());
        let labels = e.merchants.iter().chain(&e.categories);
        let labels: Vec<_> = labels.map(|l| l.name.clone()).collect();
        let target = target_view(&e);
        let reaches = matches!(&e.funding, Some(f) if f.rule == Rule::ReadyBy);
        let form = e.clone();
        view! {
            <tr class:dragged=move || dragged.with(|d| d.as_ref() == Some(&id.get_value()))>
                <td class="name">
                    {move || (movable && !renaming.get()).then(&grip)}
                    {move || {
                        let (id, name) = (id.get_value(), e.name.clone());
                        if renaming.get() {
                            view! { <NameField names was=name of=Named::Envelope(id) /> }.into_any()
                        } else {
                            view! { <a href=format!("/?envelope={id}")>{name}</a> }.into_any()
                        }
                    }}
                </td>
                <td class="holds">{labels.join(", ")}</td>
                <td class="how">
                    {e.funding.map(|f| rule_name(&f.rule))}
                    {(e.next_cents > 0 && !reaches).then(|| view! { <small>{format!("+{} next", money(e.next_cents))}</small> })}
                </td>
                <td class="number">
                    {match e.balance_cents {
                        Some(b) => view! { <span class="amount" class:out=b < 0>{money(b)}</span> }.into_any(),
                        None => view! { <small>"Not set"</small> }.into_any(),
                    }}
                    {target}
                </td>
                <td class="tools">
                    <button
                        class="quiet"
                        hidden=move || renaming.get()
                        aria-expanded=move || is_open().to_string()
                        on:click=move |_| open.set((!is_open()).then(|| id.get_value()))
                    >
                        {if e.balance_cents.is_some() { "Edit" } else { "Set up" }}
                    </button>
                </td>
            </tr>
            {move || {
                is_open()
                    .then(|| {
                        let e = form.clone();
                        view! {
                            <tr class="editing">
                                <td colspan="5">
                                    <EditEnvelope e everything refresh close=move || open.set(None) />
                                </td>
                            </tr>
                        }
                    })
            }}
        }
    };
    // Each group under a heading, like the days of the transactions.
    let groups = sections
        .into_iter()
        .map(|(group, rows)| {
            let its = group.as_ref().map(|g| g.name.clone());
            let color = group.as_ref().and_then(|g| g.color.clone());
            let color = color.map(|c| format!("--group: {c}"));
            let group_id = group.map(|g| g.id).unwrap_or_default();
            let id = StoredValue::new(group_id.clone());
            let empty = rows.is_empty();
            let sum = |cents: fn(&Envelope) -> Option<i64>| rows.iter().filter_map(cents).reduce(|a, b| a + b);
            let balance = sum(|e| e.balance_cents);
            let targets = sum(|e| e.target.as_ref().map(|t| t.cents));
            // Not "$580 of $500", as an envelope without a target is only in the first.
            let totals = move || {
                view! {
                    <span class="totals">
                        {balance.map(|b| view! { <b class="amount" class:out=b < 0>{money(b)}</b> })}
                        {targets.map(|t| view! { <small>{format!("Targets {}", money(t))}</small> })}
                    </span>
                }
            };
            let key = StoredValue::new((archived, its.clone()));
            let is_folded = move || key.with_value(|key| folded.read().contains(key));
            let fold = move |e: MouseEvent| {
                folded.update(|all| {
                    let key = key.get_value();
                    match all.iter().position(|group| *group == key) {
                        Some(i) => drop(all.remove(i)),
                        None => all.push(key),
                    }
                });
                // The heading sticks to the top while its group scrolls by. Without the group, it would be
                // further up, out of sight.
                let group = event_target::<Element>(&e).closest("tbody").ok().flatten();
                if let Some(group) = group.filter(|g| g.get_bounding_client_rect().top() < 0.0) {
                    group.scroll_into_view();
                }
            };
            view! {
                <tbody
                    data-group=movable.then(|| group_id.clone())
                    class:folded=move || grouped && is_folded()
                    class:target=move || target.with(|to| to.as_ref() == Some(&id.get_value()))
                >
                    {grouped
                        .then(|| {
                            view! {
                                <tr class="heading" class:colored=color.is_some() style=color.clone()>
                                    <th colspan="5" scope="rowgroup">
                                        {move || {
                                            let expanded = move || (!is_folded()).to_string();
                                            match its.clone().filter(|_| renaming.get()) {
                                                Some(was) => {
                                                    let label = format!("Envelopes in {was}");
                                                    view! {
                                                        <div>
                                                            <NameField names was=was.clone() of=Named::Group(was) />
                                                            <button aria-label=label aria-expanded=expanded on:click=fold>
                                                                {totals()}
                                                            </button>
                                                        </div>
                                                    }
                                                        .into_any()
                                                }
                                                None => {
                                                    let name = its.clone().unwrap_or("No group".into());
                                                    view! {
                                                        <button aria-expanded=expanded on:click=fold>
                                                            {name}
                                                            {totals()}
                                                        </button>
                                                    }
                                                        .into_any()
                                                }
                                            }
                                        }}
                                    </th>
                                </tr>
                            }
                        })}
                    {rows.into_iter().map(|e| row(e, group_id.clone())).collect_view()}
                    {empty
                        .then(|| {
                            view! {
                                <tr class="nothing">
                                    <td colspan="5">
                                        <small>"Nothing in it yet"</small>
                                        <button
                                            class="quiet"
                                            hidden=move || renaming.get()
                                            on:click=move |_| {
                                                let url = format!("/api/envelopes/groups/{}", id.get_value());
                                                act.dispatch_local((url, None));
                                            }
                                        >
                                            "Remove"
                                        </button>
                                    </td>
                                </tr>
                            }
                        })}
                </tbody>
            }
        })
        .collect_view();
    view! {
        {move || act.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
        // A move loads the list again, and with it a form that is open.
        <table class="labels envelopes" class:still=move || open.get().is_some()>
            <thead>
                <tr>
                    <th>"Name"</th>
                    <th>"Spending"</th>
                    <th>"Funding"</th>
                    <th class="number">"Balance"</th>
                    <th class="tools"></th>
                </tr>
            </thead>
            {groups}
            // To take one out of its group when all are in one.
            {move || {
                (!ungrouped && dragged.with(Option::is_some))
                    .then(|| {
                        view! {
                            <tbody data-group="" class:target=move || target.with(|to| to.as_deref() == Some(""))>
                                <tr class="heading">
                                    <th colspan="5" scope="rowgroup">
                                        <button aria-expanded="true">"No group"</button>
                                    </th>
                                </tr>
                            </tbody>
                        }
                    })
            }}
        </table>
        {move || {
            let Drag { envelope, at: (x, y), .. } = drag.get()?;
            Some(view! { <div class="ghost" style=format!("left: {x}px; top: {y}px")>{envelope.name}</div> })
        }}
    }
}

/// A panel with all about one envelope, above its transactions on `/`.
#[component]
pub fn OneEnvelope(
    e: Envelope,
    all: Envelopes,
    known: Known,
    /// The id of the envelope whose form is open. The page has it, as a change makes a new panel.
    editing: RwSignal<Option<String>>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
    /// Whether the list has the transactions of the cards whose bill this envelope is for.
    cards: Signal<bool>,
    show_cards: impl Fn(bool) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let id = StoredValue::new(e.id.clone());
    let is_open = move || editing.get() == Some(id.get_value());
    let has_card = Memo::new(move |_| {
        let accounts = known.choices().accounts;
        let mut held = accounts.iter().filter_map(|a| a.envelope.as_ref());
        held.any(|e| id.with_value(|id| e.id == *id))
    });
    let labels: Vec<_> = e.merchants.iter().chain(&e.categories).collect();
    let labels: Vec<_> = labels.iter().map(|l| l.name.as_str()).collect();
    let funding = e.funding.as_ref().map(|f| rule_name(&f.rule));
    let next = (e.next_cents > 0).then(|| format!("+{} next", money(e.next_cents)));
    let row = |name: &'static str, what: String| {
        (!what.is_empty()).then(|| view! { <div><dt>{name}</dt><dd>{what}</dd></div> })
    };
    let form = e.clone();
    view! {
        <section class="one-envelope">
            <p class="where">
                <a href="/budget">"Budget"</a>
                {e.group.as_ref().map(|group| format!(" · {group}"))}
                {e.archived.then_some(" · Archived")}
            </p>
            <h1 class="what">{e.name.clone()}</h1>
            <button
                class="icon"
                title="Edit"
                aria-label=format!("Edit {}", e.name)
                aria-expanded=move || is_open().to_string()
                on:click=move |_| editing.set((!is_open()).then(|| id.get_value()))
            >
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d="M4 16l.7-3.3L13.4 4a1.4 1.4 0 0 1 2 0l.6.6a1.4 1.4 0 0 1 0 2L7.3 15.3z" />
                </svg>
            </button>
            <p class="safe" class:out=e.balance_cents.is_some_and(|b| b < 0) class:unsure=e.balance_cents.is_none()>
                {e.balance_cents.map_or("Not set".into(), money)}
            </p>
            {match total_sum(&e) {
                Some(sum) => sum.into_any(),
                None => target_view(&e).into_any(),
            }}
            <dl>
                {row("Funding", funding.into_iter().chain(next).collect::<Vec<_>>().join(", "))}
                {row("Spending", labels.join(", "))}
            </dl>
            {move || {
                has_card
                    .get()
                    .then(|| {
                        view! {
                            <label class="check">
                                <input
                                    type="checkbox"
                                    prop:checked=cards
                                    on:change=move |e| show_cards(event_target_checked(&e))
                                />
                                "Include linked credit card transactions"
                            </label>
                        }
                    })
            }}
            {move || {
                (is_open() && known.loaded().get())
                    .then(|| {
                        let Choices { categories, merchants, .. } = untrack(move || known.choices());
                        let everything = StoredValue::new((all.clone(), categories, merchants));
                        let e = form.clone();
                        view! {
                            <div class="form">
                                <EditEnvelope e everything refresh close=move || editing.set(None) />
                            </div>
                        }
                    })
            }}
        </section>
    }
}

#[component]
fn EditEnvelope(
    e: Envelope,
    everything: Everything,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
    close: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let id = StoredValue::new(e.id.clone());
    let name = RwSignal::new(e.name.clone());
    let group = RwSignal::new(e.group.clone().unwrap_or_default());
    let had = e.balance_cents;
    let balance = RwSignal::new(had.map(typed).unwrap_or_default());
    let ids = |labels: &[LabelRef]| labels.iter().map(|l| l.id.clone()).collect::<Vec<_>>();
    let categories = RwSignal::new(ids(&e.categories));
    let merchants = RwSignal::new(ids(&e.merchants));
    let target = e.target.clone();
    let due = target.as_ref().and_then(|t| t.due.clone());
    let due = RwSignal::new(due.unwrap_or_default());
    let repeat = RwSignal::new(target.as_ref().and_then(|t| t.repeat));
    let target = RwSignal::new(target.map(|t| typed(t.cents)).unwrap_or_default());

    let schedules = everything.with_value(|(all, ..)| all.schedules.clone());
    let first = schedules.first().map(|s| s.id.clone()).unwrap_or_default();
    let schedule = RwSignal::new(e.funding.as_ref().map_or(first, |f| f.schedule_id.clone()));
    let (was, stop, from) = match e.funding.map(|f| f.rule) {
        None => ("", None, None),
        Some(Rule::Fixed { stop_cents }) => ("fixed", stop_cents, None),
        Some(Rule::ReadyBy) => ("ready_by", None, None),
        Some(Rule::CatchUp { stop_cents }) => ("catch_up", stop_cents, None),
        // Once its day is over, the next target starts over.
        Some(Rule::Total { from }) => ("total", None, e.next_due.is_some().then_some(from)),
    };
    let kind = RwSignal::new(was.to_string());
    let stop = RwSignal::new(stop.map(typed).unwrap_or_default());
    let from = RwSignal::new(from.unwrap_or_else(when::today));

    let save = Action::new_local(move |archived: &bool| {
        let archived = *archived;
        async move {
            // An empty field is no amount.
            let maybe = |field: RwSignal<String>| match field.get_untracked().trim() {
                "" => Ok(None),
                text => cents(text).map(Some),
            };
            let target = maybe(target)?.map(|cents| {
                let due = Some(due.get_untracked()).filter(|due| !due.is_empty());
                Target {
                    cents,
                    repeat: repeat.get_untracked().filter(|_| due.is_some()),
                    due,
                }
            });
            let rule = match kind.get_untracked().as_str() {
                "fixed" => Some(Rule::Fixed {
                    stop_cents: maybe(stop)?,
                }),
                "ready_by" => Some(Rule::ReadyBy),
                "catch_up" => Some(Rule::CatchUp {
                    stop_cents: maybe(stop)?,
                }),
                "total" => Some(Rule::Total {
                    from: from.get_untracked(),
                }),
                _ => None,
            };
            let balance = balance.get_untracked();
            let balance_cents = match balance.trim() {
                "" => None,
                text => Some(cents(text)?).filter(|b| Some(*b) != had),
            };
            let settings = EnvelopeSettings {
                name: name.get_untracked(),
                group: Some(group.get_untracked()),
                archived,
                categories: categories.get_untracked(),
                merchants: merchants.get_untracked(),
                target,
                funding: rule.map(|rule| EnvelopeFunding {
                    schedule_id: schedule.get_untracked(),
                    rule,
                }),
                balance_cents,
                day: when::today(),
            };
            let url = format!("/api/envelopes/{}", id.get_value());
            api::put::<_, ()>(&url, &settings).await?;
            close();
            refresh();
            Ok::<_, String>(())
        }
    });

    // One in another envelope says so, as it leaves that one.
    let options =
        |labels: &[Label], its: fn(&Envelope) -> &[LabelRef], name: fn(&Label) -> String| {
            everything.with_value(|(all, ..)| {
                let others = all.envelopes.iter().filter(|e| e.id != id.get_value());
                let from: HashMap<_, _> = others
                    .flat_map(|e| its(e).iter().map(|l| (l.id.as_str(), &e.name)))
                    .collect();
                let option = |l: &Label| {
                    let from = from.get(l.id.as_str());
                    let from = from.map(|name| format!(" (now in {name})"));
                    (l.id.clone(), name(l), from.unwrap_or_default())
                };
                labels.iter().map(option).collect::<Vec<_>>()
            })
        };
    let (all_categories, all_merchants) = everything.with_value(|(_, categories, merchants)| {
        (
            options(categories, |e| &e.categories, category_name),
            options(merchants, |e| &e.merchants, |l| l.name.clone()),
        )
    });
    let text = |label: &'static str, value: RwSignal<String>, placeholder: &'static str| {
        view! { <label>{label} <input inputmode="decimal" placeholder=placeholder bind:value=value /></label> }
    };
    let no_schedule = schedules.is_empty();
    let frequencies: HashMap<_, _> = schedules
        .iter()
        .map(|s| (s.id.clone(), s.frequency))
        .collect();
    // What a fixed amount is, with the target as it's typed now.
    let each_time = Memo::new(move |_| {
        let target = Target {
            cents: cents(&target.read()).ok()?,
            due: None,
            repeat: repeat.get(),
        };
        target.each_time(*frequencies.get(&*schedule.read())?)
    });
    let schedules: Vec<_> = schedules.into_iter().map(|s| (s.id, s.name)).collect();
    let funding = move || {
        let kind = kind.get();
        if kind.is_empty() {
            return None;
        }
        let pick = view! {
            <label>
                "Funded by"
                <select on:change=move |ev| schedule.set(event_target_value(&ev))>
                    {schedules
                        .iter()
                        .map(|(id, name)| {
                            let selected = *id == schedule.get_untracked();
                            view! { <option value=id.clone() selected=selected>{name.clone()}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
        };
        let explain = match kind.as_str() {
            "fixed" => {
                "Splits the target evenly over the deposits until it's needed again, as if the envelope were empty every time."
            }
            "ready_by" => {
                "Spreads what's missing over the deposits before the target's day, and stops there."
            }
            "total" => {
                "Spreads the target over the deposits before its day. What you spend on the way counts as saved, so each deposit still adds the same."
            }
            _ => {
                "Adds the same each time, and more if spending or a missed deposit put it behind. It goes on past the target."
            }
        };
        Some(view! {
            {pick}
            {matches!(kind.as_str(), "fixed" | "catch_up")
                .then(|| text("Stop at a balance of ($)", stop, "No limit"))}
            {(kind == "total")
                .then(|| view! { <label>"Count spending from" <input type="date" required bind:value=from /></label> })}
            <small class="wide">
                {explain}
                {(kind == "fixed")
                    .then_some(move || match each_time.get() {
                        Some(cents) => format!(" That's {} each time.", money(cents)),
                        None => " It needs a target that comes again.".into(),
                    })}
            </small>
        })
    };
    // One that isn't in the list, such as every 5 months, stays possible.
    let own = repeat.get_untracked().filter(|r| !REPEATS.contains(r));
    let repeats: Vec<_> = REPEATS.into_iter().chain(own).collect();
    let again = StoredValue::new(repeats.clone());
    let archived = e.archived;
    let groups = everything.with_value(|(all, ..)| all.groups.clone());

    view! {
        <form
            class="edit"
            on:submit=move |ev| {
                ev.prevent_default();
                save.dispatch_local(archived);
            }
        >
            {had.is_none()
                .then(|| {
                    view! {
                        <p class="wide">
                            "Give it a balance, and Kyeeper funds it and counts its transactions from the next day on."
                        </p>
                    }
                })}
            <label>"Name" <input bind:value=name /></label>
            <label>"Group" <input list="groups" placeholder="No group" bind:value=group /></label>
            <datalist id="groups">
                {groups.into_iter().map(|g| view! { <option value=g.name></option> }).collect_view()}
            </datalist>
            {text("Balance ($)", balance, "Not set")}
            {text("Target ($)", target, "None")}
            <label>"Needed by" <input type="date" bind:value=due /></label>
            <label>
                "Then again"
                <select on:change=move |ev| {
                    let i = event_target_value(&ev).parse::<usize>().ok();
                    repeat.set(i.and_then(|i| again.with_value(|all| all.get(i).copied())));
                }>
                    <option value="">"Never"</option>
                    {repeats
                        .into_iter()
                        .enumerate()
                        .map(|(i, r)| {
                            let selected = Some(r) == repeat.get_untracked();
                            view! { <option value=i.to_string() selected=selected>{repeat_name(r)}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
            <div class="wide">
                <span>"Categories"</span>
                <Pick options=all_categories chosen=categories label="Add a category" />
            </div>
            <div class="wide">
                <span>"Merchants"</span>
                <Pick options=all_merchants chosen=merchants label="Add a merchant" />
                <small>"Transactions in these categories and from these merchants go here, from today on. A merchant wins over a category."</small>
            </div>
            <label>
                "Funding"
                <select disabled=no_schedule on:change=move |ev| kind.set(event_target_value(&ev))>
                    {[
                        ("", "None"),
                        ("ready_by", "Reach the target"),
                        ("total", "Total target"),
                        ("catch_up", "Flexible catch-up"),
                        ("fixed", "A fixed amount"),
                    ]
                        .into_iter()
                        .map(|(value, name)| view! { <option value=value selected=value == was>{name}</option> })
                        .collect_view()}
                </select>
            </label>
            {funding}
            {no_schedule.then(|| view! { <small class="wide">"To fund it, first add income at the top of " <a href="/budget">"Budget"</a> "."</small> })}
            <div class="bar wide">
                <button class="primary">"Save"</button>
                <button
                    type="button"
                    class="quiet"
                    on:click=move |_| {
                        save.dispatch_local(!archived);
                    }
                >
                    {if archived { "Bring back" } else { "Archive" }}
                </button>
                <button type="button" class="quiet" on:click=move |_| close()>
                    "Cancel"
                </button>
            </div>
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert" class="wide">{e}</p> })}
        </form>
        {had.is_some().then(|| view! { <MoveMoney from=id everything refresh /> <History id /> })}
    }
}

/// Several of a list: each chosen one is a chip, and the others are in a `<select>`.
#[component]
fn Pick(
    /// Id, name, and what else to say while it isn't chosen.
    options: Vec<(String, String, String)>,
    chosen: RwSignal<Vec<String>>,
    label: &'static str,
) -> impl IntoView {
    let options = StoredValue::new(options);
    let picked = move || {
        let (mine, others): (Vec<_>, Vec<_>) = options
            .get_value()
            .into_iter()
            .partition(|(id, ..)| chosen.with(|all| all.contains(id)));
        let others = others
            .into_iter()
            .map(|(id, name, from)| (id, name + &from));
        view! {
            {mine
                .into_iter()
                .map(|(id, name, _)| {
                    let label = format!("Remove {name}");
                    view! {
                        <button
                            type="button"
                            class="chip"
                            aria-label=label
                            on:click=move |_| chosen.update(|all| all.retain(|c| *c != id))
                        >
                            {name}
                            " ×"
                        </button>
                    }
                })
                .collect_view()}
            <select
                aria-label=label
                on:change=move |ev| {
                    chosen.update(|all| all.push(event_target_value(&ev)));
                    // The next one is added the same way.
                    event_target::<web_sys::HtmlSelectElement>(&ev).set_value("");
                }
            >
                <option value="">{label}</option>
                {others.map(|(id, name)| view! { <option value=id>{name}</option> }).collect_view()}
            </select>
        }
    };
    view! { <div class="bar">{picked}</div> }
}

#[component]
fn MoveMoney(
    from: StoredValue<String>,
    everything: Everything,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let others: Vec<_> = everything.with_value(|(all, ..)| {
        let others = all
            .envelopes
            .iter()
            .filter(|e| e.balance_cents.is_some() && !e.archived && e.id != from.get_value());
        let name = |e: &Envelope| match &e.group {
            Some(group) => format!("{group}: {}", e.name),
            None => e.name.clone(),
        };
        others.map(|e| (e.id.clone(), name(e))).collect()
    });
    let amount = RwSignal::new(String::new());
    let to = RwSignal::new(String::new());
    let go = Action::new_local(move |_: &()| async move {
        let to = to.get_untracked();
        if to.is_empty() {
            return Err("choose an envelope to move it to".to_string());
        }
        let money = Move {
            from: from.get_value(),
            to,
            cents: cents(&amount.get_untracked())?,
            day: when::today(),
        };
        api::post::<_, ()>("/api/envelopes/move", &money).await?;
        refresh();
        Ok(())
    });
    (!others.is_empty()).then(|| {
        view! {
            <form
                class="bar move"
                on:submit=move |e| {
                    e.prevent_default();
                    go.dispatch_local(());
                }
            >
                <span>"Move $"</span>
                <input inputmode="decimal" aria-label="Amount to move" placeholder="0.00" bind:value=amount />
                <Choose
                    label="To an envelope"
                    none=None
                    current=String::new()
                    options=others
                    on_change=move |id| to.set(id)
                />
                <button>"Move"</button>
                {move || go.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            </form>
        }
    })
}

/// What went in and out besides transactions.
#[component]
fn History(id: StoredValue<String>) -> impl IntoView {
    let entries = LocalResource::new(move || {
        let url = format!("/api/envelopes/{}/entries", id.get_value());
        async move { api::get::<Vec<Entry>>(&url).await }
    });
    move || {
        let entries = entries.get().and_then(Result::ok).unwrap_or_default();
        (!entries.is_empty()).then(|| {
            view! {
                <ul class="history">
                    {entries
                        .into_iter()
                        .map(|e| {
                            let with = e.with.unwrap_or_default();
                            let what = match e.kind {
                                EntryKind::Start => "Starting balance".to_string(),
                                EntryKind::Funding => format!("Funded by {with}"),
                                EntryKind::Move if e.cents < 0 => format!("Moved to {with}"),
                                EntryKind::Move => format!("Moved from {with}"),
                                EntryKind::Correction => "Balance corrected".into(),
                            };
                            view! {
                                <li>
                                    <small>{when::short(&e.date)}</small>
                                    <span>{what}</span>
                                    <Amount cents=e.cents />
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            }
        })
    }
}

#[component]
fn Schedules(
    schedules: Vec<Schedule>,
    /// What the next funding of each adds, by their ids.
    adds: HashMap<String, i64>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    // The id of the one that is open; empty for a new one.
    let open = RwSignal::new(None::<String>);
    let none = schedules.is_empty();
    let row = move |s: Schedule| {
        let id = StoredValue::new(s.id.clone());
        let is_open = move || open.get() == Some(id.get_value());
        let takes = adds.get(&s.id).copied().unwrap_or_default();
        let day = s.next.as_deref().map(|next| {
            let late = next < when::today().as_str();
            let expected = if late { "Was expected" } else { "Next" };
            format!("{expected} around {}", when::short(next))
        });
        let day = day.unwrap_or_else(|| frequency_name(s.frequency).into());
        let next = s.next_deposit.as_ref().map(|d| d.cents);
        let paid = s.payer.is_some();
        let by = if paid {
            "Envelopes take"
        } else {
            "When you fund it"
        };
        let amount = |name: &'static str, cents: Option<i64>, class: &'static str| {
            view! {
                <div>
                    <dt>{name}</dt>
                    <dd class=class>{cents.map_or("Not known".into(), money)}</dd>
                </div>
            }
        };
        let left = next.map(|cents| cents - takes);
        let color = match left.unwrap_or_default() {
            1.. => "in",
            0 => "",
            _ => "out",
        };
        let form = s.clone();
        view! {
            <li>
                <div class="bar">
                    <div class="what">
                        <strong><a href=format!("/budget/income/{}", s.id)>{s.name}</a></strong>
                        <small>{day}</small>
                    </div>
                    <dl class="expects">
                        {paid.then(|| amount("Next deposit", next, ""))}
                        {amount(by, Some(takes), "")}
                        {paid.then(|| amount("Left over", left, color))}
                    </dl>
                    <button
                        class="quiet"
                        aria-expanded=move || is_open().to_string()
                        on:click=move |_| open.set((!is_open()).then(|| id.get_value()))
                    >
                        "Edit"
                    </button>
                </div>
                {move || {
                    is_open()
                        .then(|| {
                            view! { <ScheduleTools s=form.clone() refresh close=move || open.set(None) /> }
                        })
                }}
            </li>
        }
    };
    view! {
        <section class="incomes">
            <div class="head section">
                <h2>"Income"</h2>
                {(!none)
                    .then(|| {
                        view! {
                            <div class="bar actions">
                                <button
                                    class="icon"
                                    title="Add income"
                                    aria-label="Add income"
                                    on:click=move |_| open.set(Some(String::new()))
                                >
                                    <svg viewBox="0 0 20 20" aria-hidden="true">
                                        <path d="M10 4v12M4 10h12" />
                                    </svg>
                                </button>
                            </div>
                        }
                    })}
            </div>
            {(!none).then(|| view! { <ul>{schedules.into_iter().map(row).collect_view()}</ul> })}
            {move || {
                if open.get().is_some_and(|id| id.is_empty()) {
                    view! { <EditSchedule s=None refresh close=move || open.set(None) /> }.into_any()
                } else {
                    none.then(|| {
                        view! {
                            <button class="primary" on:click=move |_| open.set(Some(String::new()))>
                                "Add income"
                            </button>
                        }
                    })
                        .into_any()
                }
            }}
        </section>
    }
}

/// Everything one can do with an income: change it, fund without a deposit, and undo a funding.
#[component]
fn ScheduleTools(
    s: Schedule,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
    close: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let act = Action::new_local(move |(url, body): &(String, Option<FundNow>)| {
        let (url, body) = (url.clone(), body.clone());
        async move {
            api::post::<_, ()>(&url, &body).await?;
            refresh();
            Ok::<_, String>(())
        }
    });
    let fund = format!("/api/funding/{}/fund", s.id);
    let fundings = s.fundings.clone();
    view! {
        <EditSchedule s=Some(s) refresh close />
        <div class="bar move">
            <button on:click=move |_| {
                let now = FundNow { day: when::today() };
                act.dispatch_local((fund.clone(), Some(now)));
            }>"Fund now"</button>
            <small>"Without waiting for a deposit. If one comes within a few days, it won't fund again."</small>
        </div>
        <ul class="history">
            {fundings
                .into_iter()
                .map(|f| {
                    view! {
                        <li>
                            <small>{when::short(&f.date)}</small>
                            <span>
                                {if f.by_deposit { "Funded by a deposit" } else { "Funded by you" }}
                                <button
                                    class="quiet"
                                    on:click=move |_| {
                                        act.dispatch_local((format!("/api/fundings/{}/undo", f.id), None));
                                    }
                                >
                                    "Undo"
                                </button>
                            </span>
                            <span class="amount">{money(f.cents)}</span>
                        </li>
                    }
                })
                .collect_view()}
        </ul>
        {move || act.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
    }
}

fn why_nothing(nothing: Nothing, rule: Option<&Rule>) -> &'static str {
    match nothing {
        Nothing::Archived => "Archived",
        Nothing::NoBalance => "It has no balance yet",
        // The balance beside it is lower, as some was spent.
        Nothing::Reached if matches!(rule, Some(Rule::Total { .. })) => "Its whole target is saved",
        Nothing::Reached => "It has reached its target",
        Nothing::Over => "Its target's day is over",
        Nothing::Stopped => "It's at the balance where its funding stops",
        Nothing::TooSoon => "It's too close to the last funding",
    }
}

/// `/budget/income/{id}`: an income, and what its next deposit does to each envelope it funds.
#[component]
pub fn IncomePage() -> impl IntoView {
    let params = use_params_map();
    let id = Memo::new(move |_| params.read().get("id").unwrap_or_default());
    let query = use_query_map();
    // The day the user chose for the deposit. It's in the address, so that a reload keeps it.
    let on = Memo::new(move |_| query.read().get("on").unwrap_or_default());
    let list = LocalResource::new(move || {
        let on = on.get();
        async move {
            let on = Some(on).filter(|on| !on.is_empty());
            let on = on.map(|on| format!("&on={on}")).unwrap_or_default();
            let today = when::today();
            let url = format!("/api/envelopes?day={today}{on}");
            let safe = format!("/api/safe-to-spend?day={today}");
            let (all, safe) =
                try_join(api::get::<Envelopes>(&url), api::get::<SafeToSpend>(&safe)).await?;
            Ok::<_, String>((all, safe.cents, when::now()))
        }
    });
    let refresh = move || list.refetch();
    let editing = RwSignal::new(false);
    let navigate = use_navigate();
    let choose = Callback::new(move |day: String| {
        let query = if day.is_empty() {
            String::new()
        } else {
            format!("?on={day}")
        };
        let options = NavigateOptions {
            replace: true,
            scroll: false,
            ..Default::default()
        };
        let id = id.get_untracked();
        navigate(&format!("/budget/income/{id}{query}"), options);
    });
    view! {
        <Nav />
        <main class="page">
            {move || match list.get() {
                None => view! { <section class="one-envelope"><p class="safe unsure">"…"</p></section> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok((all, safe, now))) => {
                    let id = id.read();
                    let its = |e: &Envelope| e.funding.as_ref().is_some_and(|f| f.schedule_id == *id);
                    let envelopes = all.envelopes.into_iter().filter(its).collect();
                    match all.schedules.into_iter().find(|s| s.id == *id) {
                        Some(s) => {
                            let chosen = !on.read().is_empty();
                            view! { <Income s envelopes safe now chosen choose editing refresh /> }.into_any()
                        }
                        None => {
                            view! {
                                <p class="empty">"This income isn't there any more. " <a href="/budget">"Budget"</a></p>
                            }
                                .into_any()
                        }
                    }
                }
            }}
        </main>
    }
}

#[component]
fn Income(
    s: Schedule,
    /// Those it funds.
    envelopes: Vec<Envelope>,
    /// What's safe to spend now, if it's known.
    safe: Option<i64>,
    /// When all this was loaded, in UTC.
    now: String,
    /// The user chose the day of the deposit.
    chosen: bool,
    /// Called with another day, or with an empty one for the expected.
    choose: Callback<String>,
    editing: RwSignal<bool>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let total: i64 = envelopes.iter().map(|e| e.next_cents).sum();
    let all = envelopes.len();
    // Less than the total, if some of that goes to what an overspent envelope lacks: safe to spend
    // counts one as zero already.
    let kept: i64 = envelopes
        .iter()
        .filter_map(|e| Some((e.balance_cents?, e.next_cents)))
        .map(|(had, adds)| (had + adds).max(0) - had.max(0))
        .sum();
    let after = s.last_deposit.clone().zip(s.next_deposit.clone()).map(|(last, d)| {
        let left = d.cents - total;
        let safe_after = safe.map(|now| now + d.cents - kept);
        let mut like = match d.count {
            1 => "If it's as large as the last".to_string(),
            n => format!("The average of the last {n}"),
        };
        if !d.left_out.is_empty() {
            let unusual = d.left_out.iter();
            let unusual = unusual.map(|d| format!("{} on {}", money(d.cents), when::short(&d.date)));
            like += &format!(", without the unusual {}", unusual.collect::<Vec<_>>().join(" and "));
        }
        let row = |name: &'static str, more: Option<String>, cents: Option<i64>| {
            view! {
                <div>
                    <dt>{name} {more.map(|more| view! { <small>{more}</small> })}</dt>
                    <dd class:out=cents.is_some_and(|c| c < 0)>{cents.map_or("Not known yet".into(), money)}</dd>
                </div>
            }
        };
        let over = (left < 0).then(|| "The envelopes take more than it brings".to_string());
        let now = safe.map(|now| {
            // Without this, the sum looks wrong next to the one above it.
            let lacked = (kept < total).then(|| {
                let lacked = money(total - kept);
                format!(". {lacked} of the funding covers overspending, which is off it already")
            });
            let lacked = lacked.unwrap_or_default();
            format!("{} now{lacked}", money(now))
        });
        view! {
            <dl class="parts">
                {row("Last deposit", Some(when::short(&last.date)), Some(last.cents))}
                {row("Next deposit", Some(like), Some(d.cents))}
                {row("Left of it after funding", over, Some(left))}
                {row("Safe to spend afterwards", now, safe_after)}
            </dl>
        }
    });
    let (funded, rest): (Vec<_>, Vec<_>) = envelopes.into_iter().partition(|e| e.next_cents > 0);
    let how_many = match (funded.len(), all) {
        (_, 0) => "No envelope is funded by this income yet".to_string(),
        (n, 1) => format!("into {n} of 1 envelope"),
        (n, all) => format!("into {n} of {all} envelopes"),
    };
    let total_name = match s.payer {
        Some(_) => "Total taken from the next deposit",
        None => "Total added when you fund it",
    };
    let min = (s.min_cents > 0).then(|| format!(", {} or more", money(s.min_cents)));
    let from = s
        .payer
        .as_ref()
        .map_or("Nobody: only you fund it".into(), |p| {
            format!("{}{}", p.name, min.unwrap_or_default())
        });
    let last = s.fundings.first().map(|f| {
        let how = if f.by_deposit { "" } else { ", by you" };
        format!(
            "{}, {} into envelopes{how}",
            when::short(&f.date),
            money(f.cents)
        )
    });
    let next = s
        .next
        .as_deref()
        .map(|next| format!(", next around {}", when::short(next)));
    let row = |e: Envelope| {
        let after = e.balance_cents.map(|b| (b, b + e.next_cents));
        let why = e
            .nothing
            .map(|why| why_nothing(why, e.funding.as_ref().map(|f| &f.rule)));
        let target = target_view(&Envelope {
            balance_cents: after.map(|(_, after)| after),
            saved_cents: e.saved_cents.map(|saved| saved + e.next_cents),
            next_due: e.saves_for.clone(),
            ..e.clone()
        });
        view! {
            <tr>
                <td class="name">
                    <a href=format!("/?envelope={}", e.id)>{e.name}</a>
                    {e.group.map(|group| view! { <small>{group}</small> })}
                </td>
                <td class="how">
                    {why.map(|why| view! { <b>{why}</b> })}
                    {e.funding.map(|f| view! { <small>{rule_name(&f.rule)}</small> })}
                </td>
                <td class="number adds">
                    {if e.next_cents > 0 {
                        view! { <Amount cents=e.next_cents /> }.into_any()
                    } else {
                        view! { <small>{money(0)}</small> }.into_any()
                    }}
                </td>
                <td class="number after">
                    {after
                        .map(|(before, after)| {
                            let before = (before != after).then(|| view! { <small>{money(before)} " → "</small> });
                            view! { <span>{before} <span class="amount" class:out=after < 0>{money(after)}</span></span> }
                        })}
                    {target}
                </td>
            </tr>
        }
    };
    let section = move |title: &'static str, rows: Vec<Envelope>| {
        (!rows.is_empty()).then(|| {
            view! {
                <tbody>
                    <tr class="heading">
                        <th colspan="4" scope="rowgroup"><span>{title}</span></th>
                    </tr>
                    {rows.into_iter().map(row).collect_view()}
                </tbody>
            }
        })
    };
    let form = s.clone();
    view! {
        <section class="one-envelope">
            <p class="where"><a href="/budget">"Budget"</a> " · Income"</p>
            <h1 class="what">{s.name.clone()}</h1>
            <button
                class="icon"
                title="Edit"
                aria-label=format!("Edit {}", s.name)
                aria-expanded=move || editing.get().to_string()
                on:click=move |_| editing.update(|e| *e = !*e)
            >
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d="M4 16l.7-3.3L13.4 4a1.4 1.4 0 0 1 2 0l.6.6a1.4 1.4 0 0 1 0 2L7.3 15.3z" />
                </svg>
            </button>
            <p class="total">{total_name}</p>
            <p class="safe">{money(total)}</p>
            <small>{how_many}</small>
            {after}
            <dl>
                <div><dt>"From"</dt><dd>{from}</dd></div>
                <div><dt>"Expected"</dt><dd>{frequency_name(s.frequency)} {next}</dd></div>
                <div><dt>"Funded"</dt><dd>{last.unwrap_or("Hasn't funded anything yet".into())}</dd></div>
            </dl>
            {move || {
                editing
                    .get()
                    .then(|| {
                        view! {
                            <div class="form">
                                <ScheduleTools s=form.clone() refresh close=move || editing.set(false) />
                            </div>
                        }
                    })
            }}
        </section>
        <div class="bar arrives">
            <label>
                "If it arrives on"
                <input
                    type="date"
                    min=when::today()
                    prop:value=s.on.clone()
                    on:change=move |e| choose.run(event_target_value(&e))
                />
            </label>
            {chosen
                .then(|| {
                    view! { <button class="quiet" on:click=move |_| choose.run(String::new())>"Use the expected day"</button> }
                })}
        </div>
        <p class="as-of">
            {format!("As of {}. ", when::lately(&now))}
            "This can change until the deposit arrives, because spending changes what an envelope needs. The day it arrives matters too."
        </p>
        {(all > 0)
            .then(|| {
                view! {
                    <table class="labels envelopes income">
                        <thead>
                            <tr>
                                <th>"Name"</th>
                                <th>"Funding"</th>
                                <th class="number">"Gets"</th>
                                <th class="number">"Balance"</th>
                            </tr>
                        </thead>
                        {section("Gets money", funded)}
                        {section("Gets nothing", rest)}
                    </table>
                }
            })}
    }
}

/// Which of a payer's deposits, the latest first, would have funded the envelopes, and why others
/// wouldn't. The server decides the same way when one comes (`fund` in `store/envelopes.rs`).
fn judge(
    deposits: &[Deposit],
    frequency: Frequency,
    min_cents: i64,
) -> Vec<Result<(), &'static str>> {
    let mut last = None;
    let mut all: Vec<_> = deposits
        .iter()
        .rev()
        .map(|d| {
            if d.cents < min_cents {
                return Err("too small");
            }
            let near = last.and_then(|last| when::days_between(last, &d.date));
            if near.is_some_and(|days| days < frequency.min_days_apart()) {
                return Err("too soon after the last");
            }
            last = Some(&d.date);
            Ok(())
        })
        .collect();
    all.reverse();
    all
}

/// Half of the middle one of the payer's deposits, in whole dollars.
fn suggested_min(deposits: &[Deposit]) -> i64 {
    let mut cents: Vec<_> = deposits.iter().map(|d| d.cents).collect();
    cents.sort_unstable();
    cents.get(cents.len() / 2).map_or(0, |c| c / 200 * 100)
}

#[component]
fn EditSchedule(
    /// `None` for a new one.
    s: Option<Schedule>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
    close: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let payers = LocalResource::new(|| api::get::<Vec<Payer>>("/api/funding/payers"));
    let id = StoredValue::new(s.as_ref().map(|s| s.id.clone()));
    let name = RwSignal::new(s.as_ref().map(|s| s.name.clone()).unwrap_or_default());
    let frequency = RwSignal::new(s.as_ref().map_or(Frequency::TwiceAMonth, |s| s.frequency));
    let payer = RwSignal::new(
        s.as_ref()
            .and_then(|s| s.payer.clone())
            .map(|p| p.id)
            .unwrap_or_default(),
    );
    let min = RwSignal::new(s.as_ref().map(|s| typed(s.min_cents)).unwrap_or_default());
    let was = StoredValue::new(id.get_value().map(|_| {
        (
            frequency.get_untracked(),
            payer.get_untracked(),
            min.get_untracked(),
        )
    }));

    let save = Action::new_local(move |_: &()| async move {
        let settings = ScheduleSettings {
            name: name.get_untracked(),
            frequency: frequency.get_untracked(),
            payer_id: Some(payer.get_untracked()).filter(|p| !p.is_empty()),
            min_cents: match min.get_untracked().trim() {
                "" => 0,
                text => cents(text)?,
            },
            day: when::today(),
        };
        match id.get_value() {
            Some(id) => api::put::<_, ()>(&format!("/api/funding/{id}"), &settings).await?,
            None => api::post::<_, ()>("/api/funding", &settings).await?,
        }
        close();
        refresh();
        Ok::<_, String>(())
    });
    let delete = Action::new_local(move |_: &()| async move {
        let id = id.get_value().unwrap_or_default();
        api::delete::<()>(&format!("/api/funding/{id}")).await?;
        close();
        refresh();
        Ok::<_, String>(())
    });
    let failed = move || {
        let failed = save.value().get().and_then(Result::err);
        failed.or_else(|| delete.value().get().and_then(Result::err))
    };
    let payer_name = move |id: &str| {
        let payers = payers.get_untracked().and_then(Result::ok);
        let its = payers.into_iter().flatten().find(|p| p.merchant.id == id);
        its.map(|p| p.merchant.name).unwrap_or_default()
    };
    let deposits = move || {
        let payers = payers.get().and_then(Result::ok).unwrap_or_default();
        let its = payers.into_iter().find(|p| p.merchant.id == payer.get());
        its.map(|p| p.deposits).unwrap_or_default()
    };

    view! {
        <form
            class="edit"
            on:submit=move |e| {
                e.prevent_default();
                save.dispatch_local(());
            }
        >
            {id
                .get_value()
                .is_none()
                .then(|| {
                    view! {
                        <p class="wide">
                            "Income fills your envelopes when it arrives, whether it's early or late. Say who pays you and how often, and then how much each envelope gets."
                        </p>
                    }
                })}
            <label>
                "Paid by"
                {move || {
                    let options = payers.get().and_then(Result::ok).unwrap_or_default();
                    view! {
                        <Choose
                            label="Nobody: only I fund it"
                            none=None
                            current=payer.get_untracked()
                            options=options.into_iter().map(|p| (p.merchant.id, p.merchant.name)).collect()
                            on_change=move |id| {
                                // Until the user names it, it's called after who pays.
                                let now = name.get_untracked();
                                if now.trim().is_empty() || now == payer_name(&payer.get_untracked()) {
                                    name.set(payer_name(&id));
                                }
                                payer.set(id);
                                min.set(typed(suggested_min(&untrack(deposits))));
                            }
                        />
                    }
                }}
            </label>
            <label>"Name" <input bind:value=name /></label>
            <label>
                "How often to expect it"
                <select on:change=move |e| {
                    let name = event_target_value(&e);
                    if let Some(f) = Frequency::ALL.into_iter().find(|f| frequency_name(*f) == name) {
                        frequency.set(f);
                    }
                }>
                    {Frequency::ALL
                        .into_iter()
                        .map(|f| {
                            let selected = f == frequency.get_untracked();
                            view! { <option selected=selected>{frequency_name(f)}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
            <label>"Only deposits of at least ($)" <input inputmode="decimal" placeholder="Any" bind:value=min /></label>
            {move || {
                let now = (frequency.get(), payer.get(), min.get());
                // Once saved, what it did fund says more than what it would have.
                let deposits = if was.with_value(|was| *was == Some(now)) { vec![] } else { deposits() };
                let judged = judge(&deposits, frequency.get(), cents(&min.get()).unwrap_or(0));
                (!deposits.is_empty())
                    .then(|| {
                        view! {
                            <div class="wide">
                                <span>"The latest deposits, and which would have filled the envelopes"</span>
                                <ul class="history">
                                    {deposits
                                        .into_iter()
                                        .zip(judged)
                                        .map(|(d, judged)| {
                                            let text = match judged {
                                                Ok(()) => "Fills them".to_string(),
                                                Err(why) => format!("Doesn't: {why}"),
                                            };
                                            view! {
                                                <li class:off=judged.is_err()>
                                                    <small>{when::short(&d.date)}</small>
                                                    <span>{text}</span>
                                                    <span class="amount">{money(d.cents)}</span>
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                            </div>
                        }
                    })
            }}
            <div class="bar wide">
                <button class="primary">"Save"</button>
                {id
                    .get_value()
                    .map(|_| {
                        view! {
                            <button
                                type="button"
                                class="quiet"
                                on:click=move |_| {
                                    let sure = "Delete this income? Its envelopes keep their money, but nothing funds them any more.";
                                    if window().confirm_with_message(sure).unwrap_or(false) {
                                        delete.dispatch_local(());
                                    }
                                }
                            >
                                "Delete"
                            </button>
                        }
                    })}
                <button type="button" class="quiet" on:click=move |_| close()>
                    "Cancel"
                </button>
            </div>
            {move || failed().map(|e| view! { <p role="alert" class="wide">{e}</p> })}
        </form>
    }
}
