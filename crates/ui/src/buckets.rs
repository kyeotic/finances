//! Fills in envelopes from Beacon's buckets, on `/envelopes`.

use crate::envelopes::rule_name;
use crate::{api, money, when};
use finances_api::envelopes::{BucketPlan, Envelopes, PlannedBucket};
use leptos::prelude::*;

/// Runs in Beacon's web app, because its export has no balances, targets or rules.
const SAVE_BUCKETS: &str = include_str!("beacon-buckets.js");

/// How to run a script in Beacon's web app that saves a file.
#[component]
pub fn ScriptSteps(
    script: &'static str,
    /// What has to be on Beacon's page before.
    wait_for: &'static str,
    saves: &'static str,
) -> impl IntoView {
    let copied = RwSignal::new(false);
    view! {
        <ol>
            <li>
                "Copy the script. "
                <button
                    type="button"
                    on:click=move |_| {
                        let _ = window().navigator().clipboard().write_text(script);
                        copied.set(true);
                    }
                >
                    {move || if copied.get() { "Copied" } else { "Copy script" }}
                </button>
            </li>
            <li>
                "Open " <a href="https://app.dasbudget.com" target="_blank" rel="noreferrer">
                    "Beacon's web app"
                </a> {format!(", log in and wait for your {wait_for}.")}
            </li>
            <li>{format!("Press F12, choose Console, paste the script and press Enter. It saves {saves}.")}</li>
        </ol>
    }
}

#[component]
pub fn BeaconBuckets(
    list: LocalResource<Result<Envelopes, String>>,
    refresh: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let all = move || list.get().and_then(Result::ok);
    // The income that funds them; empty for the first.
    let chosen = RwSignal::new(String::new());
    let schedules = Memo::new(move |_| {
        let all = all().map(|all| all.schedules).unwrap_or_default();
        all.into_iter().map(|s| (s.id, s.name)).collect::<Vec<_>>()
    });
    let schedule = move || {
        let first = schedules.with(|all| all.first().map(|(id, _)| id.clone()));
        Some(chosen.get()).filter(|id| !id.is_empty()).or(first)
    };
    let plan = RwSignal::new(None::<BucketPlan>);
    let read = Action::new_local(move |file: &web_sys::File| {
        let (file, schedule) = (file.clone(), untrack(schedule).unwrap_or_default());
        async move {
            let (day, behind) = when::saved(file.last_modified());
            let url = format!(
                "/api/import/beacon-buckets/plan?schedule={schedule}&day={day}&behind={behind}"
            );
            plan.set(None);
            plan.set(Some(api::post_file(&url, file).await?));
            Ok::<_, String>(())
        }
    });
    let import = Action::new_local(move |_: &()| async move {
        let Some(now) = plan.get_untracked() else {
            return Ok(0);
        };
        api::post::<_, ()>("/api/import/beacon-buckets", &now).await?;
        plan.set(None);
        refresh();
        Ok::<_, String>(now.buckets.len())
    });
    let result = move || match import.value().get()? {
        Err(e) => Some(view! { <p role="alert">{e}</p> }.into_any()),
        Ok(n) if plan.with(Option::is_none) => {
            Some(view! { <p>{format!("{n} buckets are in your envelopes.")}</p> }.into_any())
        }
        Ok(_) => None,
    };

    let row = move |(i, b): (usize, PlannedBucket)| {
        let envelopes = untrack(all).map(|all| all.envelopes).unwrap_or_default();
        let current = b.envelope_id.clone().unwrap_or_default();
        let labels = b.merchants.iter().chain(&b.categories);
        let labels: Vec<_> = labels.map(|l| l.name.clone()).collect();
        let target = b.target.as_ref().map(|t| {
            let due = t
                .due
                .as_deref()
                .map(|due| format!(" by {}", when::short(due)));
            format!("of {}{}", money(t.cents), due.unwrap_or_default())
        });
        view! {
            <tr>
                <td class="name">{b.name}</td>
                <td class="fills">
                    <select
                        aria-label="Envelope"
                        on:change=move |e| {
                            let id = Some(event_target_value(&e)).filter(|id| !id.is_empty());
                            plan.update_untracked(|plan| {
                                if let Some(plan) = plan {
                                    plan.buckets[i].envelope_id = id;
                                }
                            });
                        }
                    >
                        <option value="">"A new envelope"</option>
                        {envelopes
                            .into_iter()
                            .map(|e| {
                                let selected = e.id == current;
                                view! { <option value=e.id selected=selected>{e.name}</option> }
                            })
                            .collect_view()}
                    </select>
                </td>
                <td class="how">
                    {b.archived.then_some("A vault, so it's archived without a balance.")}
                    {b.funding.map(|f| rule_name(&f.rule))} <small>{labels.join(", ")}</small>
                    {b.problems.into_iter().map(|p| view! { <small class="problem">{p}</small> }).collect_view()}
                </td>
                <td class="number">{b.balance_cents.map(money)} <small>{target}</small></td>
            </tr>
        }
    };

    view! {
        <details class="archived beacon">
            <summary>"Bring buckets over from Beacon"</summary>
            {move || {
                if schedules.with(Vec::is_empty) {
                    return view! {
                        <p>"Add your income at the top of the page first. The import funds your envelopes from it."</p>
                    }
                        .into_any();
                }
                view! {
                    <p>
                        "This brings over balances, targets, funding, groups, and the categories and merchants that spend from each bucket. You see what goes where before anything changes."
                    </p>
                    <ScriptSteps script=SAVE_BUCKETS wait_for="buckets" saves="beacon-buckets.json" />
                    {schedules
                        .with(|all| all.len() > 1)
                        .then(|| {
                            view! {
                                <label class="file">
                                    "Funded by "
                                    <select on:change=move |e| {
                                        chosen.set(event_target_value(&e));
                                        plan.set(None);
                                    }>
                                        {schedules
                                            .get()
                                            .into_iter()
                                            .map(|(id, name)| view! { <option value=id>{name}</option> })
                                            .collect_view()}
                                    </select>
                                </label>
                            }
                        })}
                    <label class="file">
                        "Open beacon-buckets.json "
                        <input
                            type="file"
                            accept=".json,application/json"
                            on:change:target=move |e| {
                                if let Some(file) = e.target().files().and_then(|f| f.get(0)) {
                                    read.dispatch_local(file);
                                }
                                e.target().set_value("");
                            }
                        />
                    </label>
                }
                    .into_any()
            }}
            {move || read.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {move || {
                plan.get()
                    .map(|plan| {
                        let n = plan.buckets.len();
                        view! {
                            <p>
                                {format!(
                                    "Balances are from the end of {}. Transactions count from the next day on.",
                                    when::short(&plan.day),
                                )}
                            </p>
                            <table class="labels envelopes plan">
                                <thead>
                                    <tr>
                                        <th>"Bucket"</th>
                                        <th>"Fills"</th>
                                        <th>"Funding and spending"</th>
                                        <th class="number">"Balance"</th>
                                    </tr>
                                </thead>
                                <tbody>{plan.buckets.into_iter().enumerate().map(row).collect_view()}</tbody>
                            </table>
                            <div class="bar move">
                                <button
                                    class="primary"
                                    disabled=move || import.pending().get()
                                    on:click=move |_| {
                                        import.dispatch_local(());
                                    }
                                >
                                    {format!("Import {n} buckets")}
                                </button>
                            </div>
                        }
                    })
            }}
            {result}
        </details>
    }
}
