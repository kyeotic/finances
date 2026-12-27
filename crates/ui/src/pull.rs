//! Pulling a page down to load its data again. An app on an iPhone's home screen has no other way to.

use crate::update::editing;
use leptos::ev;
use leptos::prelude::*;

/// How far a finger moves before it's clear where to. A tap moves a little too.
const SLOP: f64 = 10.0;
/// How far to pull from there before letting go loads anything.
const DISTANCE: f64 = 80.0;

/// Only watches the finger, and leaves scrolling, taps and the page's bounce to the browser.
#[component]
pub fn Pull<F>(
    /// Loads the data and shows it. If it fails, the page stays as it was.
    refresh: impl Fn() -> F + Send + Sync + 'static,
) -> impl IntoView
where
    F: Future<Output = Result<(), String>> + 'static,
{
    let refresh = Action::new_local(move |_: &()| refresh());
    let busy = refresh.pending();
    // Where the finger went down, if it may be pulling.
    let start = StoredValue::new(None::<(f64, f64)>);
    // From 0 to 1, where letting go loads.
    let pulled = RwSignal::new(0.0);

    let stop = move || {
        start.set_value(None);
        pulled.set(0.0);
    };
    let scrolled = || window().scroll_y().unwrap_or_default() > 0.0;
    let listeners = [
        window_event_listener(ev::touchstart, move |e| {
            stop();
            let touches = e.touches();
            // Loading makes the list anew, and would lose what is being edited there.
            if touches.length() == 1 && !scrolled() && !busy.get_untracked() && !editing() {
                start.set_value(
                    touches
                        .get(0)
                        .map(|t| (t.client_x().into(), t.client_y().into())),
                );
            }
        }),
        window_event_listener(ev::touchmove, move |e| {
            let (Some((x, y)), Some(now)) = (start.get_value(), e.touches().get(0)) else {
                return;
            };
            let across = (f64::from(now.client_x()) - x).abs();
            let down = f64::from(now.client_y()) - y;
            if pulled.get_untracked() == 0.0 && across > SLOP && across > down.abs() {
                return stop();
            }
            let far = ((down - SLOP) / DISTANCE).clamp(0.0, 1.0);
            pulled.set(if scrolled() { 0.0 } else { far });
        }),
        window_event_listener(ev::touchend, move |_| {
            if pulled.get_untracked() == 1.0 {
                refresh.dispatch_local(());
            }
            stop();
        }),
        window_event_listener(ev::touchcancel, move |_| stop()),
    ];
    on_cleanup(move || listeners.into_iter().for_each(|l| l.remove()));

    let failed = move || {
        refresh
            .value()
            .get()
            .and_then(Result::err)
            .filter(|_| !busy.get())
    };
    view! {
        <div
            class="pull"
            class:pulling=move || { pulled.get() > 0.0 }
            class:ready=move || pulled.get() == 1.0
            class:busy=busy
            style:--pulled=move || if busy.get() { 1.0 } else { pulled.get() }.to_string()
            role="status"
            aria-label=move || busy.get().then_some("Refreshing")
        >
            <svg viewBox="0 0 20 20" aria-hidden="true">
                <path d="M15.5 10a5.5 5.5 0 1 1-1.6-3.9L15.5 7.7M15.5 3.7v4h-4" />
            </svg>
        </div>
        {move || {
            failed()
                .map(|e| {
                    view! {
                        <p role="alert">
                            "Couldn't refresh, so this may be out of date. Pull down to try again. " <small>{e}</small>
                        </p>
                    }
                })
        }}
    }
}
