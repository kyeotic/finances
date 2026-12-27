mod accounts;
mod api;
mod buckets;
mod envelopes;
mod history;
mod home;
mod labels;
mod ledger;
mod logo;
mod pull;
mod reports;
mod spending;
mod update;
mod webhooks;
mod when;

use finances_api::ledger::LabelKind;
use leptos::prelude::*;
use leptos_router::components::{A, Redirect, Route, Router, Routes};
use leptos_router::hooks::{use_location, use_query_map};
use leptos_router::{NavigateOptions, path};

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    provide_context(logo::Changed::default());
    view! {
        <Router>
            <update::Updates />
            <history::BackForward />
            <Routes fallback=|| view! { <Nav /> <main class="page"><h1>"Not found"</h1></main> }>
                <Route path=path!("/") view=home::Home />
                <Route path=path!("/accounts") view=accounts::Accounts />
                <Route path=path!("/transactions") view=|| view! { <Moved from="/transactions" to="/" /> } />
                <Route path=path!("/reports") view=reports::ReportsPage />
                <Route path=path!("/merchants") view=|| view! { <labels::Labels kind=LabelKind::Merchants /> } />
                <Route path=path!("/categories") view=|| view! { <labels::Labels kind=LabelKind::Categories /> } />
                <Route path=path!("/budget") view=envelopes::BudgetPage />
                <Route path=path!("/budget/income/:id") view=envelopes::IncomePage />
                <Route path=path!("/envelopes") view=|| view! { <Moved from="/envelopes" to="/budget" /> } />
                <Route path=path!("/envelopes/income/:id") view=|| view! { <Moved from="/envelopes" to="/budget" /> } />
            </Routes>
        </Router>
    }
}

/// A page that had another address. An old one keeps what comes after it, such as the list's filters.
#[component]
fn Moved(from: &'static str, to: &'static str) -> impl IntoView {
    let query = use_query_map().get_untracked().to_query_string();
    let path = use_location()
        .pathname
        .get_untracked()
        .replacen(from, to, 1);
    let options = NavigateOptions {
        replace: true,
        ..Default::default()
    };
    view! { <Redirect path=format!("{path}{query}") options /> }
}

/// The router marks the current page's link with `aria-current`.
#[component]
pub fn Nav() -> impl IntoView {
    // On a phone the links scroll sideways, and the current one may be out of sight.
    Effect::new(|| {
        if let Ok(Some(current)) = document().query_selector(".top nav [aria-current=page]") {
            current.scroll_into_view_with_bool(false);
        }
    });
    view! {
        <header class="top">
            <A href="/" exact=true attr:class="brand">
                "KyFy"
            </A>
            <nav>
                <A href="/budget">"Budget"</A>
                <A href="/reports">"Reports"</A>
                <A href="/categories">"Categories"</A>
                <A href="/merchants">"Merchants"</A>
                <A href="/accounts">"Accounts"</A>
            </nav>
        </header>
    }
}

/// An amount in the color of its direction. The sign says the same without the color.
#[component]
pub fn Amount(cents: i64) -> impl IntoView {
    let (class, plus) = match cents {
        1.. => ("amount in", "+"),
        0 => ("amount", ""),
        _ => ("amount out", ""),
    };
    view! { <span class=class>{plus} {money(cents)}</span> }
}

/// A source's name for people.
pub fn source_name(source: &str) -> &str {
    match source {
        "plaid" => "Plaid",
        "beacon" => "Beacon",
        other => other,
    }
}

/// `1234567` as `1,234,567`.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut whole = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            whole.push(',');
        }
        whole.push(d);
    }
    whole
}

/// `-123456` as `−$1,234.56`.
pub fn money(cents: i64) -> String {
    let sign = if cents < 0 { "\u{2212}" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}${}.{:02}", count(cents / 100), cents % 100)
}
