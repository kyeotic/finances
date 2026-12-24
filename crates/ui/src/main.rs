mod accounts;
mod api;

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
                <p><a href="/accounts">"Accounts"</a></p>
            </div>
        </main>
    }
}
