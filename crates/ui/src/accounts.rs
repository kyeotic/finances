//! `/accounts`: the linked bank logins, and linking another. Plaid's page returns here.

use crate::api;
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

#[component]
pub fn Accounts() -> impl IntoView {
    let accounts = LocalResource::new(load);
    let link = Action::new_local(|_: &()| async {
        let started: LinkStarted = api::post("/api/plaid/link", &()).await?;
        go(&started.url)
    });
    let link_failed = move || link.value().get().and_then(Result::err);

    view! {
        <main>
            <div>
                <h1>"Accounts"</h1>
                {move || match accounts.get() {
                    None => view! { <p>"Loading…"</p> }.into_any(),
                    Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                    Some(Ok((failed, items))) => {
                        view! {
                            {failed.map(|e| view! { <p role="alert">{e}</p> })}
                            {if items.is_empty() {
                                view! { <p>"No bank linked yet."</p> }.into_any()
                            } else {
                                view! { <ul class="accounts">{items.into_iter().map(row).collect_view()}</ul> }
                                    .into_any()
                            }}
                            <button
                                disabled=move || link.pending().get()
                                on:click=move |_| {
                                    link.dispatch(());
                                }
                            >
                                "Link a bank"
                            </button>
                        }
                            .into_any()
                    }
                }}
                {move || link_failed().map(|e| view! { <p role="alert">{e}</p> })}
            </div>
        </main>
    }
}

fn row(item: LinkedItem) -> impl IntoView {
    let since = item.linked_at.get(..10).unwrap_or_default().to_string();
    view! {
        <li>
            {item.institution.unwrap_or_else(|| "Unnamed bank".into())} " "
            <small>"linked " {since}</small>
        </li>
    }
}
