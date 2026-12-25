//! `/merchants`, `/categories` and `/envelopes`: each with its transactions' total, and renaming.

use crate::logo::MerchantLogo;
use crate::{Amount, Nav, api, count};
use finances_api::ledger::{Label, LabelKind, LabelName, LabelRef};
use leptos::prelude::*;

/// The page's title, the path of its API, and the filter of `/transactions`.
fn names(kind: LabelKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        LabelKind::Merchants => ("Merchants", "/api/labels/merchants", "merchant"),
        LabelKind::Categories => ("Categories", "/api/labels/categories", "category"),
        LabelKind::Envelopes => ("Envelopes", "/api/labels/envelopes", "envelope"),
    }
}

#[component]
pub fn Labels(kind: LabelKind) -> impl IntoView {
    let (title, url, filter) = names(kind);
    let list = LocalResource::new(move || api::get::<Vec<Label>>(url));
    let search = RwSignal::new(String::new());
    let editing = RwSignal::new(None::<String>);
    let has_folder = kind == LabelKind::Categories;

    let new = (RwSignal::new(String::new()), RwSignal::new(String::new()));
    let create = Action::new_local(move |label: &LabelName| {
        let label = label.clone();
        async move {
            api::post::<_, LabelRef>(url, &label).await?;
            new.0.set(String::new());
            list.refetch();
            Ok::<_, String>(())
        }
    });
    let row = move |l: Label| {
        let logo = (kind == LabelKind::Merchants).then(|| {
            let merchant = LabelRef {
                id: l.id.clone(),
                name: l.name.clone(),
            };
            view! { <MerchantLogo name=l.name.clone() merchant logo=l.logo /> }
        });
        let href = format!("/transactions?{filter}={}", l.id);
        let (id, open_id) = (l.id.clone(), l.id.clone());
        let current = (l.name.clone(), l.folder.clone().unwrap_or_default());
        view! {
            <tr>
                <td class="name">
                    {logo}
                    {move || {
                        if editing.get().as_ref() == Some(&id) {
                            let (name, folder) = (RwSignal::new(current.0.clone()), RwSignal::new(current.1.clone()));
                            view! { <Rename url id=id.clone() name folder has_folder editing done=move || list.refetch() /> }
                                .into_any()
                        } else {
                            view! { <a href=href.clone()>{current.0.clone()}</a> }.into_any()
                        }
                    }}
                </td>
                {has_folder.then(|| view! { <td class="folder">{l.folder.clone()}</td> })}
                <td class="number uses">{count(l.transactions)}</td>
                <td class="number"><Amount cents=l.total_cents /></td>
                <td class="tools">
                    <button class="quiet" on:click=move |_| editing.set(Some(open_id.clone()))>
                        "Rename"
                    </button>
                </td>
            </tr>
        }
    };

    view! {
        <Nav />
        <main class="page">
            <div class="head">
                <h1>{title}</h1>
            </div>
            <div class="bar filters">
                <div class="search">
                    <input type="search" placeholder="Search" aria-label="Search" bind:value=search />
                </div>
                {(kind != LabelKind::Merchants)
                    .then(|| {
                        view! {
                            <form
                                class="bar"
                                on:submit=move |e| {
                                    e.prevent_default();
                                    create
                                        .dispatch_local(LabelName {
                                            name: new.0.get_untracked(),
                                            folder: has_folder.then(|| new.1.get_untracked()),
                                        });
                                }
                            >
                                {has_folder
                                    .then(|| {
                                        view! { <input placeholder="Folder" aria-label="Folder" bind:value=new.1 /> }
                                    })}
                                <input placeholder="New name" aria-label="New name" bind:value=new.0 />
                                <button>"Add"</button>
                            </form>
                        }
                    })}
            </div>
            {move || create.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
            {move || match list.get() {
                None => view! { <p class="empty">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(all)) => {
                    let q = search.get().to_lowercase();
                    let shown: Vec<_> = all
                        .into_iter()
                        // One that no transaction has any more is only clutter among the merchants.
                        .filter(|l| kind != LabelKind::Merchants || l.transactions > 0)
                        .filter(|l| {
                            l.name.to_lowercase().contains(&q)
                                || l.folder.as_ref().is_some_and(|f| f.to_lowercase().contains(&q))
                        })
                        .collect();
                    if shown.is_empty() {
                        return view! { <p class="empty">"None yet."</p> }.into_any();
                    }
                    view! {
                        <table class="labels">
                            <thead>
                                <tr>
                                    <th>"Name"</th>
                                    {has_folder.then(|| view! { <th>"Folder"</th> })}
                                    <th class="number uses">"Transactions"</th>
                                    <th class="number">"Total"</th>
                                    <th class="tools"></th>
                                </tr>
                            </thead>
                            <tbody>{shown.into_iter().map(row).collect_view()}</tbody>
                        </table>
                    }
                        .into_any()
                }
            }}
        </main>
    }
}

#[component]
fn Rename(
    url: &'static str,
    id: String,
    name: RwSignal<String>,
    folder: RwSignal<String>,
    has_folder: bool,
    editing: RwSignal<Option<String>>,
    done: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let save = Action::new_local(move |_: &()| {
        let url = format!("{url}/{id}");
        async move {
            let label = LabelName {
                name: name.get_untracked(),
                folder: has_folder.then(|| folder.get_untracked()),
            };
            api::put::<_, ()>(&url, &label).await?;
            editing.set(None);
            done();
            Ok::<_, String>(())
        }
    });
    view! {
        <form
            class="bar"
            on:submit=move |e| {
                e.prevent_default();
                save.dispatch_local(());
            }
        >
            {has_folder.then(|| view! { <input aria-label="Folder" bind:value=folder /> })}
            <input aria-label="Name" bind:value=name />
            <button class="primary">"Save"</button>
            <button type="button" class="quiet" on:click=move |_| editing.set(None)>
                "Cancel"
            </button>
            {move || save.value().get().and_then(Result::err).map(|e| view! { <p role="alert">{e}</p> })}
        </form>
    }
}
