mod accounts;
mod api;
mod labels;
mod transactions;

use finances_api::ledger::LabelKind;
use leptos::prelude::*;
use leptos_router::components::{Route, Router, Routes};
use leptos_router::path;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| view! { <main>"Not found"</main> }>
                <Route path=path!("/") view=Home />
                <Route path=path!("/accounts") view=accounts::Accounts />
                <Route path=path!("/transactions") view=transactions::TransactionsPage />
                <Route path=path!("/merchants") view=|| view! { <labels::Labels kind=LabelKind::Merchants /> } />
                <Route path=path!("/categories") view=|| view! { <labels::Labels kind=LabelKind::Categories /> } />
                <Route path=path!("/buckets") view=|| view! { <labels::Labels kind=LabelKind::Buckets /> } />
            </Routes>
        </Router>
    }
}

#[component]
fn Home() -> impl IntoView {
    view! {
        <main>
            <div>
                <h1>"KyFy"</h1>
                <Nav />
            </div>
        </main>
    }
}

#[component]
pub fn Nav() -> impl IntoView {
    view! {
        <nav>
            <a href="/transactions">"Transactions"</a>
            <a href="/buckets">"Buckets"</a>
            <a href="/categories">"Categories"</a>
            <a href="/merchants">"Merchants"</a>
            <a href="/accounts">"Accounts"</a>
        </nav>
    }
}

/// A source's name for people.
pub fn source_name(source: &str) -> &str {
    match source {
        "plaid" => "Plaid",
        "beacon" => "Beacon",
        other => other,
    }
}

/// `-123456` as `-$1,234.56`.
pub fn money(cents: i64) -> String {
    let digits = (cents.unsigned_abs() / 100).to_string();
    let mut whole = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            whole.push(',');
        }
        whole.push(d);
    }
    let sign = if cents < 0 { "-" } else { "" };
    format!("{sign}${whole}.{:02}", cents.unsigned_abs() % 100)
}
