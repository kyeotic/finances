//! `/envelopes`: what's in each envelope, how it's filled, and the income that does it.

use crate::buckets::BeaconBuckets;
use crate::ledger::{Choose, category_name};
use crate::{Amount, Nav, api, money, when};
use finances_api::envelopes::{
    Deposit, Entry, EntryKind, Envelope, EnvelopeFunding, EnvelopeNames, EnvelopeSettings,
    Envelopes, Frequency, FundNow, GroupName, Move, NewEnvelope, Payer, Repeat, Rule, Schedule,
    ScheduleSettings, Target,
};
use finances_api::ledger::{Label, LabelRef};
use leptos::ev::MouseEvent;
use leptos::prelude::*;
use std::collections::HashMap;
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

/// What an envelope's rule does, in a few words.
pub fn rule_name(rule: &Rule) -> String {
    let (what, stop) = match rule {
        Rule::Fixed { cents, stop_cents } => (format!("{} each time", money(*cents)), stop_cents),
        Rule::ReadyBy => ("Reaches the target".into(), &None),
        Rule::CatchUp { stop_cents } => ("Flexible catch-up".into(), stop_cents),
    };
    let stop = stop.map(|s| format!(", up to {}", money(s)));
    what + &stop.unwrap_or_default()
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
pub fn EnvelopesPage() -> impl IntoView {
    let list = LocalResource::new(|| async {
        api::get::<Envelopes>(&format!("/api/envelopes?day={}", when::today())).await
    });
    let categories = LocalResource::new(|| api::get::<Vec<Label>>("/api/labels/categories"));
    let merchants = LocalResource::new(|| api::get::<Vec<Label>>("/api/labels/merchants"));
    let refresh = move || list.refetch();
    let open = RwSignal::new(None::<String>);
    let folded = folded_groups();
    let adding = RwSignal::new(false);
    // The new envelope, until it's in the list.
    let made = StoredValue::new(None::<String>);
    let add = move |id: String, group: Option<String>| {
        // Its form opens there.
        let same = |other: &Option<String>| match (other, &group) {
            (Some(other), Some(group)) => other.eq_ignore_ascii_case(group),
            (other, group) => other == group,
        };
        folded.update(|all| all.retain(|(archived, other)| *archived || !same(other)));
        made.set_value(Some(id.clone()));
        open.set(Some(id));
        refresh();
    };
    Effect::new(move || {
        let Some(Ok(all)) = list.get() else { return };
        let there = |id: &String| all.envelopes.iter().any(|e| e.id == *id);
        if !made.with_value(|id| id.as_ref().is_some_and(there)) {
            return;
        }
        made.set_value(None);
        // The group may be far down, and the form is what comes next.
        request_animation_frame(|| {
            if let Ok(Some(form)) = document().query_selector(".envelopes .editing") {
                form.scroll_into_view();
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
        <main class="page">
            {move || match list.get() {
                None => view! { <h1>"Envelopes"</h1> <p class="empty">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <h1>"Envelopes"</h1> <p role="alert">{e}</p> }.into_any(),
                Some(Ok(all)) => {
                    let held: i64 = all.envelopes.iter().filter(|e| !e.archived).filter_map(|e| e.balance_cents).sum();
                    let categories = categories.get().and_then(Result::ok).unwrap_or_default();
                    let merchants = merchants.get().and_then(Result::ok).unwrap_or_default();
                    let everything = StoredValue::new((all.clone(), categories, merchants));
                    let any = !all.envelopes.is_empty();
                    let (archived, rest): (Vec<_>, Vec<_>) = all.envelopes.into_iter().partition(|e| e.archived);
                    let none = rest.is_empty();
                    let table = move |rows: Vec<Envelope>| {
                        (!rows.is_empty()).then(|| view! { <Table rows everything open folded names renaming refresh /> })
                    };
                    view! {
                        <div class="head">
                            <div>
                                <h1>"Envelopes"</h1>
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
                                <button aria-label="Add an envelope" on:click=move |_| adding.set(true)>
                                    "Add"
                                </button>
                            </div>
                        </div>
                        {none.then(|| view! { <p class="empty">"None yet."</p> })}
                        {table(rest)}
                        {(!archived.is_empty())
                            .then(|| {
                                view! {
                                    <details class="archived">
                                        <summary>"Archived"</summary>
                                        {table(archived)}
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
                        let all = all.map(|all| all.envelopes).unwrap_or_default();
                        view! { <AddEnvelope groups=group_names(&all) added=add close=move || adding.set(false) /> }
                    })
            }}
            <BeaconBuckets list refresh />
            {move || {
                let all = list.get()?.ok()?;
                // What each schedule's next funding adds.
                let mut adds = HashMap::<String, i64>::new();
                for e in &all.envelopes {
                    if let Some(f) = &e.funding {
                        *adds.entry(f.schedule_id.clone()).or_default() += e.next_cents;
                    }
                }
                Some(view! { <Schedules schedules=all.schedules adds refresh /> })
            }}
        </main>
    }
}

/// The groups there are, in alphabetical order.
fn group_names(envelopes: &[Envelope]) -> Vec<String> {
    let mut groups: Vec<_> = envelopes.iter().filter_map(|e| e.group.clone()).collect();
    groups.dedup();
    groups
}

/// A dialog that makes an envelope, in a group there is or in a new one.
#[component]
fn AddEnvelope(
    groups: Vec<String>,
    /// Called with its id and its group.
    added: impl Fn(String, Option<String>) + Copy + 'static,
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
    let name = RwSignal::new(String::new());
    let group = RwSignal::new(String::new());
    let new_group = RwSignal::new(false);
    let field = NodeRef::<leptos::html::Input>::new();
    Effect::new(move || {
        if let Some(field) = field.get() {
            let _ = field.focus();
        }
    });
    let create = Action::new_local(move |_: &()| async move {
        let group = Some(group.get_untracked().trim().to_string()).filter(|g| !g.is_empty());
        let new = NewEnvelope {
            name: name.get_untracked(),
            group: group.clone(),
            day: when::today(),
        };
        let made = api::post::<_, LabelRef>("/api/envelopes", &new).await?;
        shut();
        added(made.id, group);
        Ok::<_, String>(())
    });
    let options = groups.iter().enumerate();
    let options = options.map(|(i, g)| view! { <option value=i.to_string()>{g.clone()}</option> });
    let options = options.collect_view();
    view! {
        <dialog
            node_ref=dialog
            class="sheet add-envelope"
            aria-label="New envelope"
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
                <strong>"New envelope"</strong>
                <label>"Name" <input required bind:value=name /></label>
                <label>
                    "Group"
                    <select on:change=move |e| {
                        let value = event_target_value(&e);
                        let chosen = value.parse::<usize>().ok().and_then(|i| groups.get(i).cloned());
                        group.set(chosen.unwrap_or_default());
                        new_group.set(value == "new");
                    }>
                        <option value="">"No group"</option>
                        {options}
                        <option value="new">"A new group…"</option>
                    </select>
                </label>
                {move || {
                    new_group
                        .get()
                        .then(|| {
                            view! { <label>"New group's name" <input node_ref=field required bind:value=group /></label> }
                        })
                }}
                <div class="bar">
                    <button class="primary" disabled=move || create.pending().get()>
                        "Add"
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

#[component]
fn Table(
    rows: Vec<Envelope>,
    everything: Everything,
    open: RwSignal<Option<String>>,
    folded: RwSignal<Folded>,
    names: NewNames,
    renaming: Memo<bool>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let row = move |e: Envelope| {
        let id = StoredValue::new(e.id.clone());
        let is_open = move || open.get() == Some(id.get_value());
        let labels = e.merchants.iter().chain(&e.categories);
        let labels: Vec<_> = labels.map(|l| l.name.clone()).collect();
        let balance = e.balance_cents;
        let target = e.target.as_ref().map(|t| {
            let due = e.next_due.as_deref();
            let due = due.map(|due| format!(" by {}", when::short(due)));
            let part = balance.unwrap_or(0).clamp(0, t.cents) * 100 / t.cents.max(1);
            view! {
                <small>{format!("of {}{}", money(t.cents), due.unwrap_or_default())}</small>
                <span class="fill" style=format!("--part: {part}%")></span>
            }
        });
        let form = e.clone();
        view! {
            <tr>
                <td class="name">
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
                    {(e.next_cents > 0).then(|| view! { <small>{format!("+{} next", money(e.next_cents))}</small> })}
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
    // Each group under a heading, like the days of the transactions. The server sorts by group.
    let grouped = rows.iter().any(|e| e.group.is_some());
    let groups = rows
        .chunk_by(|a, b| a.group == b.group)
        .map(|group| {
            let its = group[0].group.clone();
            let color = group[0]
                .group_color
                .clone()
                .map(|c| format!("--group: {c}"));
            let key = StoredValue::new((group[0].archived, group[0].group.clone()));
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
                <tbody class:folded=move || grouped && is_folded()>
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
                                                            <button aria-label=label aria-expanded=expanded on:click=fold></button>
                                                        </div>
                                                    }
                                                        .into_any()
                                                }
                                                None => {
                                                    let name = its.clone().unwrap_or("No group".into());
                                                    view! {
                                                        <button aria-expanded=expanded on:click=fold>
                                                            {name}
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
                    {group.iter().cloned().map(row).collect_view()}
                </tbody>
            }
        })
        .collect_view();
    view! {
        <table class="labels envelopes">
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
        </table>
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
    let (was, amount, stop) = match e.funding.map(|f| f.rule) {
        None => ("", None, None),
        Some(Rule::Fixed { cents, stop_cents }) => ("fixed", Some(cents), stop_cents),
        Some(Rule::ReadyBy) => ("ready_by", None, None),
        Some(Rule::CatchUp { stop_cents }) => ("catch_up", None, stop_cents),
    };
    let kind = RwSignal::new(was.to_string());
    let amount = RwSignal::new(amount.map(typed).unwrap_or_default());
    let stop = RwSignal::new(stop.map(typed).unwrap_or_default());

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
                    cents: cents(&amount.get_untracked())?,
                    stop_cents: maybe(stop)?,
                }),
                "ready_by" => Some(Rule::ReadyBy),
                "catch_up" => Some(Rule::CatchUp {
                    stop_cents: maybe(stop)?,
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
            "fixed" => "Adds the same each time, whatever is in it.",
            "ready_by" => {
                "Spreads what's missing over the deposits before the target's day, and stops there."
            }
            _ => {
                "Adds the same each time, and more if spending or a missed deposit put it behind. It goes on past the target."
            }
        };
        Some(view! {
            {pick}
            {(kind == "fixed").then(|| text("Add each time ($)", amount, "0.00"))}
            {(kind != "ready_by").then(|| text("Stop at a balance of ($)", stop, "No limit"))}
            <small class="wide">{explain}</small>
        })
    };
    // One that isn't in the list, such as every 5 months, stays possible.
    let own = repeat.get_untracked().filter(|r| !REPEATS.contains(r));
    let repeats: Vec<_> = REPEATS.into_iter().chain(own).collect();
    let again = StoredValue::new(repeats.clone());
    let archived = e.archived;
    let groups = everything.with_value(|(all, ..)| group_names(&all.envelopes));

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
                            "Give it a balance, and KyFy funds it and counts its transactions from the next day on."
                        </p>
                    }
                })}
            <label>"Name" <input bind:value=name /></label>
            <label>"Group" <input list="groups" placeholder="No group" bind:value=group /></label>
            <datalist id="groups">
                {groups.into_iter().map(|g| view! { <option value=g></option> }).collect_view()}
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
                        ("catch_up", "Flexible catch-up"),
                        ("fixed", "A fixed amount"),
                    ]
                        .into_iter()
                        .map(|(value, name)| view! { <option value=value selected=value == was>{name}</option> })
                        .collect_view()}
                </select>
            </label>
            {funding}
            {no_schedule.then(|| view! { <small class="wide">"To fund it, add income at the bottom of the page first."</small> })}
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
    /// What the next funding of each adds, by its id.
    adds: HashMap<String, i64>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    // The id of the one that is open; empty for a new one.
    let open = RwSignal::new(None::<String>);
    let act = Action::new_local(move |(url, body): &(String, Option<FundNow>)| {
        let (url, body) = (url.clone(), body.clone());
        async move {
            api::post::<_, ()>(&url, &body).await?;
            refresh();
            Ok::<_, String>(())
        }
    });
    let none = schedules.is_empty();
    let row = move |s: Schedule| {
        let id = StoredValue::new(s.id.clone());
        let is_open = move || open.get() == Some(id.get_value());
        let from = s.payer.as_ref().filter(|p| p.name != s.name);
        let from = from.map(|p| format!(" from {}", p.name));
        let adds = adds
            .get(&s.id)
            .filter(|cents| **cents > 0)
            .map(|cents| money(*cents));
        let last = s.fundings.first().cloned();
        let form = s.clone();
        view! {
            <li>
                <div class="bar">
                    <div class="what">
                        <strong>{s.name}</strong>
                        <small>{frequency_name(s.frequency)} {from}</small>
                    </div>
                    <div class="when">
                        {match (last, s.next) {
                            (Some(last), Some(next)) => {
                                let how = if last.by_deposit { "Paid" } else { "Funded by you" };
                                view! {
                                    <span>{format!("{how} {}, {} into envelopes", when::short(&last.date), money(last.cents))}</span>
                                    <small>
                                        {format!("Next expected around {}", when::short(&next))}
                                        {adds.map(|adds| format!(", adds {adds}"))}
                                    </small>
                                }
                                    .into_any()
                            }
                            _ => {
                                view! {
                                    <small>
                                        "Waiting for the first deposit" {adds.map(|adds| format!(", which adds {adds}"))}
                                    </small>
                                }
                                    .into_any()
                            }
                        }}
                    </div>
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
                            let s = form.clone();
                            let fundings = s.fundings.clone();
                            view! {
                                <EditSchedule s=Some(s) refresh close=move || open.set(None) />
                                <div class="bar move">
                                    <button on:click=move |_| {
                                        let now = FundNow { day: when::today() };
                                        act.dispatch_local((format!("/api/funding/{}/fund", id.get_value()), Some(now)));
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
                            }
                        })
                }}
            </li>
        }
    };
    view! {
        <section class="incomes">
            <h2>"Income"</h2>
            {(!none).then(|| view! { <ul>{schedules.into_iter().map(row).collect_view()}</ul> })}
            {move || act.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {move || {
                if open.get().is_some_and(|id| id.is_empty()) {
                    view! { <EditSchedule s=None refresh close=move || open.set(None) /> }.into_any()
                } else {
                    view! {
                        <button class:primary=none class:quiet=!none on:click=move |_| open.set(Some(String::new()))>
                            "Add income"
                        </button>
                    }
                        .into_any()
                }
            }}
        </section>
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
