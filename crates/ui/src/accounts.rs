//! `/accounts`: the linked bank logins, linking and removing one, importing transactions,
//! notifications, and webhooks. Plaid's page returns here.

use crate::buckets::ScriptSteps;
use crate::logo::Logo;
use crate::push::Notifications;
use crate::webhooks::Webhooks;
use crate::{Nav, api, count, source_name, when};
use finances_api::envelopes::{CardEnvelope, Envelope, Envelopes};
use finances_api::ledger::{
    Account, AccountKind, AccountSettings, AssignAccount, Imported, ImportedLogos,
    UnassignedAccount,
};
use finances_api::plaid::{LinkFinished, LinkStarted, LinkedItem};
use leptos::prelude::*;

fn go(url: &str) -> Result<(), String> {
    window()
        .location()
        .set_href(url)
        .map_err(|_| "can't open the page".to_string())
}

/// Collect what the user just linked on Plaid's page, if anything, then list everything. A failed
/// collection is shown next to the list.
async fn load() -> Result<(Option<String>, Vec<LinkedItem>), String> {
    let finished = api::post::<_, LinkFinished>("/api/plaid/link/finish", &()).await;
    let items = api::get("/api/plaid/items").await?;
    Ok((finished.err(), items))
}

/// Where transactions come from. Kept so that an import that had to ask about accounts can be
/// repeated once they're assigned.
#[derive(Clone)]
enum Import {
    Plaid,
    /// Has Plaid check the bank with this id first, which costs money.
    HardRefresh(String),
    Beacon(web_sys::File),
}

#[component]
pub fn Accounts() -> impl IntoView {
    let banks = LocalResource::new(load);
    let accounts = LocalResource::new(|| api::get::<Vec<Account>>("/api/accounts"));
    let unassigned =
        LocalResource::new(|| api::get::<Vec<UnassignedAccount>>("/api/accounts/unassigned"));
    // A new bank, or with an item's id a new login at that one.
    let link = Action::new_local(|item: &Option<String>| {
        let url = match item {
            Some(id) => format!("/api/plaid/items/{id}/link"),
            None => "/api/plaid/link".into(),
        };
        async move {
            let started: LinkStarted = api::post(&url, &()).await?;
            go(&started.url)
        }
    });
    let link_failed = move || link.value().get().and_then(Result::err);

    let set_account = Action::new_local(move |(id, settings): &(String, AccountSettings)| {
        let url = format!("/api/accounts/{id}");
        let settings = settings.clone();
        async move {
            let done = api::put::<_, ()>(&url, &settings).await;
            accounts.refetch();
            done
        }
    });

    let envelopes = LocalResource::new(|| async {
        let all: Envelopes = api::get(&format!("/api/envelopes?day={}", when::today())).await?;
        Ok::<_, String>(all.envelopes)
    });
    let set_envelope = Action::new_local(move |(id, envelope_id): &(String, Option<String>)| {
        let url = format!("/api/accounts/{id}/envelope");
        let to = CardEnvelope {
            envelope_id: envelope_id.clone(),
            day: when::today(),
        };
        async move {
            let done = api::put::<_, ()>(&url, &to).await;
            accounts.refetch();
            done
        }
    });

    let last = StoredValue::new_local(None::<Import>);
    let import = Action::new_local(move |from: &Import| {
        let from = from.clone();
        last.set_value(Some(match &from {
            // Repeating it would cost a second fee, and Plaid has checked the bank by then.
            Import::HardRefresh(_) => Import::Plaid,
            other => other.clone(),
        }));
        async move {
            let done = match from {
                Import::Plaid => api::post::<_, Imported>("/api/plaid/sync", &()).await,
                Import::HardRefresh(id) => {
                    api::post(&format!("/api/plaid/items/{id}/refresh"), &()).await
                }
                Import::Beacon(file) => api::post_file("/api/import/beacon", file).await,
            };
            accounts.refetch();
            unassigned.refetch();
            banks.refetch();
            done
        }
    });
    // Fetch from a bank that never worked or doesn't now: the user may have just linked it, or logged in
    // there again.
    let tried = StoredValue::new(false);
    Effect::new(move || {
        let Some(Ok((_, items))) = banks.get() else {
            return;
        };
        let broken = items
            .iter()
            .any(|i| i.fetched_at.is_none() || i.failed.is_some() || i.needs_login);
        if broken && !tried.get_value() {
            tried.set_value(true);
            import.dispatch_local(Import::Plaid);
        }
    });
    let remove = Action::new_local(move |id: &String| {
        let url = format!("/api/plaid/items/{id}");
        async move {
            let done = api::delete::<()>(&url).await;
            banks.refetch();
            unassigned.refetch();
            done
        }
    });
    let assigned = move || {
        unassigned.refetch();
        accounts.refetch();
        if let Some(again) = last.get_value() {
            import.dispatch_local(again);
        }
    };

    view! {
        <Nav />
        <main class="page narrow">
            <div class="head">
                <h1>"Accounts"</h1>
            </div>
            {move || {
                unassigned
                    .get()
                    .and_then(Result::ok)
                    .filter(|u| !u.is_empty())
                    .map(|waiting| view! { <Assign waiting done=assigned /> })
            }}
            {move || match accounts.get() {
                None => view! { <p>"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(all)) if all.is_empty() => view! { <p class="empty">"No accounts yet."</p> }.into_any(),
                Some(Ok(all)) => {
                    let cards = all.iter().any(|a| a.kind == AccountKind::Card);
                    view! {
                        <ul class="list accounts">
                            {all
                                .into_iter()
                                .map(|a| {
                                    view! {
                                        <li>
                                            <Logo name=a.institution.clone().unwrap_or_else(|| a.name.clone()) logo=None />
                                            <a href=format!("/?account={}", a.id)>
                                                {full_name(&a.name, &a.institution, &a.mask)}
                                            </a>
                                            <small>{count(a.transactions)} " transactions"</small>
                                            {if a.kind == AccountKind::Card {
                                                let envelopes = envelopes.get().and_then(Result::ok).unwrap_or_default();
                                                card_envelope(a, envelopes, set_envelope)
                                            } else {
                                                settings(a, set_account)
                                            }}
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                        <p>
                            <small>
                                "Only money in checking counts as safe to spend. If your bank leaves pending charges in \
                                the balance, clear that box, and Kyeeper takes them out."
                                {cards
                                    .then_some(
                                        " A card's envelope holds the money for its bill. When you choose one, \
                                        set its balance to what the card owes, with pending charges.",
                                    )}
                            </small>
                        </p>
                    }
                        .into_any()
                }
            }}
            {move || set_account.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {move || envelopes.get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {move || set_envelope.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {move || {
                import.pending().get().then(|| view! { <p>"Importing…"</p> }.into_any()).or_else(|| {
                    import
                        .value()
                        .get()
                        .map(|r| match r {
                            Ok(done) => view! { <Outcome done /> }.into_any(),
                            Err(e) => view! { <p role="alert">{e}</p> }.into_any(),
                        })
                })
            }}

            <h2>"Banks"</h2>
            {move || match banks.get() {
                None => view! { <p>"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok((failed, items))) => {
                    view! {
                        {failed.map(|e| view! { <p role="alert">{e}</p> })}
                        {if items.is_empty() {
                            view! { <p class="empty">"No bank linked yet."</p> }.into_any()
                        } else {
                            view! {
                                <ul class="list banks">{items.into_iter().map(|item| row(item, link, remove, import)).collect_view()}</ul>
                                <button
                                    class="primary"
                                    disabled=move || import.pending().get()
                                    on:click=move |_| {
                                        import.dispatch_local(Import::Plaid);
                                    }
                                >
                                    "Get new transactions"
                                </button>
                                " "
                            }
                                .into_any()
                        }}
                        <button
                            disabled=move || link.pending().get()
                            on:click=move |_| {
                                if window().confirm_with_message(LINK).unwrap_or_default() {
                                    link.dispatch_local(None);
                                }
                            }
                        >
                            "Link a bank"
                        </button>
                    }
                        .into_any()
                }
            }}
            {move || link_failed().map(|e| view! { <p role="alert">{e}</p> })}
            {move || remove.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}

            <Notifications />
            <crate::app_icon::Picker />

            <h2>"Beacon Budget"</h2>
            <p>
                "In Beacon, open Settings, then Export transactions, and choose All time and CSV. "
                "Importing a newer export adds what's new and keeps your edits here. "
                "It leaves out the accounts that Plaid covers by now."
            </p>
            <label class="file">
                "Import a CSV file "
                <input
                    type="file"
                    accept=".csv,text/csv"
                    disabled=move || import.pending().get()
                    on:change:target=move |e| {
                        if let Some(file) = e.target().files().and_then(|f| f.get(0)) {
                            import.dispatch_local(Import::Beacon(file));
                        }
                        // So the same file can be chosen again.
                        e.target().set_value("");
                    }
                />
            </label>
            <BeaconLogos />

            <Webhooks />
        </main>
    }
}

/// Runs in Beacon's web app, because its export has no logos.
const SAVE_LOGOS: &str = include_str!("beacon-logos.js");

/// Imports merchants' logos from Beacon.
#[component]
fn BeaconLogos() -> impl IntoView {
    let import = Action::new_local(|file: &web_sys::File| {
        let file = file.clone();
        async move { api::post_file::<ImportedLogos>("/api/import/beacon-logos", file).await }
    });
    view! {
        <h3>"Merchants' logos"</h3>
        <p>"Beacon's export has no logos, but a script can save them from its web app:"</p>
        <ScriptSteps script=SAVE_LOGOS wait_for="transactions" saves="beacon-logos.json" />
        <label class="file">
            "Import beacon-logos.json "
            <input
                type="file"
                accept=".json,application/json"
                disabled=move || import.pending().get()
                on:change:target=move |e| {
                    if let Some(file) = e.target().files().and_then(|f| f.get(0)) {
                        import.dispatch_local(file);
                    }
                    e.target().set_value("");
                }
            />
        </label>
        {move || {
            if import.pending().get() {
                return Some(view! { <p>"Importing…"</p> }.into_any());
            }
            import
                .value()
                .get()
                .map(|r| match r {
                    Ok(done) => {
                        view! { <p>{count(done.merchants as u64)} " merchants have a logo from Beacon."</p> }.into_any()
                    }
                    Err(e) => view! { <p role="alert">{e}</p> }.into_any(),
                })
        }}
    }
}

pub fn full_name(name: &str, institution: &Option<String>, mask: &Option<String>) -> String {
    let mut full = name.to_string();
    if let Some(mask) = mask {
        full.push_str(&format!(" {mask}"));
    }
    if let Some(institution) = institution {
        full.push_str(&format!(", {institution}"));
    }
    full
}

/// Which envelope holds the money for a card's bill.
fn card_envelope(
    card: Account,
    envelopes: Vec<Envelope>,
    set: Action<(String, Option<String>), Result<(), String>>,
) -> AnyView {
    let now = card.envelope.map(|e| e.id);
    let options = envelopes
        .into_iter()
        .filter(|e| !e.archived || now.as_ref() == Some(&e.id))
        .map(|e| {
            let selected = now.as_ref() == Some(&e.id);
            view! {
                <option value=e.id selected=selected>
                    {e.name}
                </option>
            }
        })
        .collect_view();
    view! {
        <select
            class="kind"
            aria-label="Envelope for this card's bill"
            on:change=move |e| {
                let to = Some(event_target_value(&e)).filter(|to| !to.is_empty());
                set.dispatch_local((card.id.clone(), to));
            }
        >
            <option value="">"No envelope"</option>
            {options}
        </select>
    }
    .into_any()
}

/// Whether an account's money is there to spend, and if so, whether its balance needs pending charges taken out.
fn settings(
    account: Account,
    set: Action<(String, AccountSettings), Result<(), String>>,
) -> AnyView {
    let Account {
        id,
        kind,
        pending_taken_out,
        ..
    } = account;
    let savings = kind == AccountKind::Savings;
    let save = move |kind, pending_taken_out| {
        let to = AccountSettings {
            kind,
            pending_taken_out,
        };
        set.dispatch_local((id.clone(), to));
    };
    let save_kind = save.clone();
    view! {
        <select
            class="kind"
            aria-label="Checking or savings"
            on:change=move |e| {
                let to = if event_target_value(&e) == "savings" { AccountKind::Savings } else { AccountKind::Checking };
                save_kind(to, pending_taken_out);
            }
        >
            <option value="checking" selected=!savings>
                "Checking"
            </option>
            <option value="savings" selected=savings>
                "Savings"
            </option>
        </select>
        {(!savings)
            .then(|| {
                view! {
                    <label class="check">
                        <input
                            type="checkbox"
                            prop:checked=pending_taken_out
                            on:change=move |e| save(kind, event_target_checked(&e))
                        />
                        "Bank takes pending charges out"
                    </label>
                }
            })}
    }
    .into_any()
}

const LINK: &str = "Link another bank?\n\nPlaid charges a monthly fee for each linked bank until you remove it. \
    If a bank that's already here stopped working, choose \"Log in again\" next to it instead: that adds no fee.";

fn row(
    item: LinkedItem,
    link: Action<Option<String>, Result<(), String>>,
    remove: Action<String, Result<(), String>>,
    import: Action<Import, Result<Imported, String>>,
) -> impl IntoView {
    let asking = RwSignal::new(false);
    let time = |at: Option<String>, what: &'static str| {
        at.map(|at| view! { <span>{when::lately(&at)}</span> <span>{what}</span> })
    };
    let fetched = match item.fetched_at {
        None => view! { <small>"Not fetched yet"</small> }.into_any(),
        at => view! {
            <small class="times">
                {time(at, "Last fetched")} {time(item.checked_at, "Checked by Plaid")}
            </small>
        }
        .into_any(),
    };
    let problem = match item.failed {
        Some(why) => Some(format!("Can't fetch now: {why}.")),
        None if item.needs_login => Some("The bank wants you to log in again.".into()),
        None => None,
    };
    let bank = item.institution.unwrap_or_else(|| "Unnamed bank".into());
    let question = format!(
        "Remove {bank}?\n\nKyeeper stops fetching from it, and Plaid stops charging for it after this month. Its transactions stay. \
         Linking it again later adds the fee again."
    );
    let id = item.id.clone();
    let refresh_id = item.id.clone();
    let pay = format!("Pay to refresh {bank}");
    view! {
        <li>
            <Logo name=bank.clone() logo=None />
            <div>
                {bank} {fetched}
                {problem.map(|p| view! { <small role="alert">{p}</small> })}
                <button disabled=move || import.pending().get() on:click=move |_| asking.update(|a| *a = !*a)>
                    <svg viewBox="0 0 20 20" aria-hidden="true">
                        <path d="M16 10a6 6 0 1 1-1.8-4.3L16 7.5M16 3.5v4h-4" />
                    </svg>
                    "Hard refresh"
                </button>
            </div>
            <button
                disabled=move || link.pending().get()
                on:click=move |_| {
                    link.dispatch_local(Some(item.id.clone()));
                }
            >
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d="M11 3.5h4A1.5 1.5 0 0 1 16.5 5v10a1.5 1.5 0 0 1-1.5 1.5h-4M3.5 10H12M8.5 6.5 12 10l-3.5 3.5" />
                </svg>
                "Log in again"
            </button>
            <button
                class="danger"
                disabled=move || remove.pending().get()
                on:click=move |_| {
                    if window().confirm_with_message(&question).unwrap_or_default() {
                        remove.dispatch_local(id.clone());
                    }
                }
            >
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d="M3.5 5.5h13M8 5.5V4a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1v1.5M5 5.5l.7 10A1.5 1.5 0 0 0 7.2 17h5.6a1.5 1.5 0 0 0 1.5-1.5l.7-10M8.3 9v4.5M11.7 9v4.5" />
                </svg>
                "Remove"
            </button>
            <section class="notice" hidden=move || !asking.get()>
                <strong>"This costs money every time"</strong>
                <p>
                    "Plaid charges a fee for each hard refresh, on top of the monthly one, even if there's nothing new. \
                    It makes Plaid check the bank now for transactions and balances. Kyeeper already gets what Plaid has \
                    by itself."
                </p>
                <div class="bar">
                    <button
                        class="primary"
                        disabled=move || import.pending().get()
                        on:click=move |_| {
                            asking.set(false);
                            import.dispatch_local(Import::HardRefresh(refresh_id.clone()));
                        }
                    >
                        {pay}
                    </button>
                    <button on:click=move |_| asking.set(false)>"Cancel"</button>
                </div>
            </section>
        </li>
    }
}

/// What an import did. A bank that couldn't be fetched says so in the list of banks.
#[component]
fn Outcome(done: Imported) -> impl IntoView {
    let counts = format!(
        "{} new transactions, {} already known from another source, {} updated.",
        done.added, done.matched, done.updated
    );
    let any = done.added + done.matched + done.updated > 0;
    let left_out = done.left_out.join(", ");
    view! {
        {(any || !done.needs_accounts && done.failed.is_empty()).then(|| view! { <p>{counts}</p> })}
        {(done.skipped_pending > 0 && !done.needs_accounts)
            .then(|| view! { <p>"Pending transactions left out: " {done.skipped_pending}</p> })}
        {(!left_out.is_empty())
            .then(|| view! { <p>"Left out, because Plaid covers them: " {left_out}</p> })}
        {done.needs_accounts.then(|| view! { <p>"Choose which accounts these are to finish the import."</p> })}
        {done.balances_failed.into_iter().map(|e| view! { <p role="alert">{e}</p> }).collect_view()}
        {done.preparing.then(|| view! { <p>"Plaid is still collecting history. Try again in a minute."</p> })}
    }
}

/// The choice in [`Assign`] of an account that isn't here yet.
const NEW: &str = "new";

/// Asks which account each new one from a source is. It never picks a new account by itself when there
/// are others: a wrong one would import everything twice.
#[component]
fn Assign(waiting: Vec<UnassignedAccount>, done: impl Fn() + Copy + 'static) -> impl IntoView {
    let chosen: Vec<_> = waiting
        .iter()
        .map(|u| {
            (
                u.id.clone(),
                RwSignal::new(match &u.suggested {
                    Some(account) => account.clone(),
                    None if u.choices.is_empty() => NEW.into(),
                    None => String::new(),
                }),
            )
        })
        .collect();
    let unanswered = {
        let chosen = chosen.clone();
        move || chosen.iter().any(|(_, a)| a.get().is_empty())
    };
    let answers = chosen.clone();
    let save = Action::new_local(move |_: &()| {
        let assign: Vec<_> = answers
            .iter()
            .map(|(id, account)| AssignAccount {
                id: id.clone(),
                account_id: Some(account.get_untracked()).filter(|a| a != NEW),
            })
            .collect();
        async move {
            api::post::<_, ()>("/api/accounts/assign", &assign).await?;
            done();
            Ok::<_, String>(())
        }
    });
    view! {
        <section class="assign">
            <h2>"Which accounts are these?"</h2>
            <p>
                "Choose the same account for one that's already here from another source, so its "
                "transactions aren't counted twice. This can't be changed later."
            </p>
            <ul class="list">
                {waiting
                    .into_iter()
                    .zip(chosen)
                    .map(|(u, (_, account))| {
                        let name = full_name(&u.name, &u.institution, &u.mask);
                        view! {
                            <li>
                                <label>
                                    {name} " " <small>"from " {source_name(&u.source).to_string()}</small> " "
                                    <select on:change=move |e| account.set(event_target_value(&e))>
                                        {account
                                            .get_untracked()
                                            .is_empty()
                                            .then(|| {
                                                view! {
                                                    <option value="" disabled selected>
                                                        "Choose…"
                                                    </option>
                                                }
                                            })}
                                        <option value=NEW>"A new account"</option>
                                        {u
                                            .choices
                                            .into_iter()
                                            .map(|a| {
                                                let selected = u.suggested.as_ref() == Some(&a.id);
                                                view! {
                                                    <option value=a.id.clone() selected=selected>
                                                        {full_name(&a.name, &a.institution, &a.mask)}
                                                    </option>
                                                }
                                            })
                                            .collect_view()}
                                    </select>
                                </label>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
            <button
                class="primary"
                disabled=move || save.pending().get() || unanswered()
                on:click=move |_| {
                    save.dispatch_local(());
                }
            >
                "Continue"
            </button>
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
        </section>
    }
}
