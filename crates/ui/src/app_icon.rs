//! One app icon per color scheme, chosen on Accounts and kept in this browser.

use leptos::prelude::*;
use leptos::wasm_bindgen::{JsCast, closure::Closure};

const MODES: [(&str, &str, &str); 2] = [
    ("Light", "finances-icon-light", "stack-lagoon"),
    ("Dark", "finances-icon-dark", "star-midnight"),
];
const POSES: [(&str, &str); 3] = [
    ("stack", "Coin Stack"),
    ("star", "Star Coin"),
    ("dozer", "Dozer"),
];
const COLORS: [&str; 6] = ["Marigold", "Lilac", "Midnight", "Lagoon", "Peach", "Jade"];

#[derive(Clone, Copy)]
struct Icons {
    choices: [RwSignal<String>; 2],
    active: Memo<String>,
}

fn options() -> impl Iterator<Item = (String, String)> {
    POSES.into_iter().flat_map(|(pose, name)| {
        COLORS.into_iter().map(move |color| {
            (
                format!("{pose}-{}", color.to_lowercase()),
                format!("{color} {name}"),
            )
        })
    })
}

// The picker previews the mode being edited, even when the device is in the other mode.
fn artwork(id: &str, mode: usize) -> String {
    match (mode, id) {
        (1, "star-marigold" | "star-lilac" | "star-peach" | "star-jade") => format!("{id}-dark"),
        _ => id.to_owned(),
    }
}

pub fn install() {
    let storage = window().local_storage().ok().flatten();
    let choices = MODES.map(|(_, key, default)| {
        let saved = storage.as_ref().and_then(|s| s.get_item(key).ok()?);
        let valid = saved.filter(|id| options().any(|(file, _)| &file == id));
        RwSignal::new(valid.unwrap_or_else(|| default.into()))
    });
    let dark = RwSignal::new(false);
    if let Ok(Some(query)) = window().match_media("(prefers-color-scheme: dark)") {
        dark.set(query.matches());
        // The listener lives for the whole app, across page changes.
        let media = query.clone();
        let change = Closure::<dyn Fn()>::new(move || dark.set(media.matches()));
        query.set_onchange(Some(change.into_js_value().unchecked_ref()));
    }
    let active = Memo::new(move |_| {
        let mode = usize::from(dark.get());
        choices[mode].with(|id| artwork(id, mode))
    });
    provide_context(Icons { choices, active });
    Effect::new(move || {
        let icon = active.get();
        for (id, file) in [
            ("tab-png", format!("{icon}-tab.png")),
            ("tab-svg", format!("{icon}-tab.svg")),
            (
                "touch-icon",
                format!("{}.png", icon.trim_end_matches("-dark")),
            ),
        ] {
            if let Some(link) = document().get_element_by_id(id) {
                let _ = link.set_attribute("href", &format!("/icons/{file}"));
            }
        }
    });
}

#[component]
pub fn Mark() -> impl IntoView {
    let icon = expect_context::<Icons>().active;
    view! { <img src=move || format!("/icons/{}.svg", icon.get()) alt="" /> }
}

#[component]
pub fn Picker() -> impl IntoView {
    let choices = expect_context::<Icons>().choices;
    let open = RwSignal::new(None);
    let unsaved = RwSignal::new(false);
    view! {
        <section class="app-icons">
            <h2>"App icon"</h2>
            <div class="icon-modes">
                {MODES.into_iter().enumerate().map(|(i, (mode, _, _))| {
                    let choice = choices[i];
                    let name = move || {
                        let id = choice.get();
                        options().find(|(file, _)| *file == id).map(|(_, label)| label)
                    };
                    view! {
                        <button
                            aria-expanded=move || (open.get() == Some(i)).to_string()
                            on:click=move |_| open.update(|v| *v = (*v != Some(i)).then_some(i))
                        >
                            <img src=move || format!("/icons/{}.svg", choice.with(|id| artwork(id, i))) alt="" />
                            <span>{mode}<small>{name}</small></span>
                        </button>
                    }
                }).collect_view()}
            </div>
            {move || open.get().map(|i| {
                let (mode, key, default) = MODES[i];
                let choice = choices[i];
                let choose = move |id: &str| {
                    choice.set(id.to_owned());
                    let saved = window().local_storage().ok().flatten().is_some_and(|s| s.set_item(key, id).is_ok());
                    unsaved.set(!saved);
                };
                view! {
                    <div class="icon-choices" role="group" aria-label=format!("{mode} mode icon")>
                        {options().map(|(id, label)| {
                            let selected = id.clone();
                            view! {
                                <button
                                    title=label
                                    aria-pressed=move || choice.with(|v| *v == selected).to_string()
                                    on:click=move |_| choose(&id)
                                >
                                    <img src=format!("/icons/{}.svg", artwork(&selected, i)) alt=label.clone() />
                                </button>
                            }
                        }).collect_view()}
                    </div>
                    <div class="icon-actions">
                        <button class="quiet" disabled=move || choice.with(|v| v == default) on:click=move |_| choose(default)>
                            "Use default"
                        </button>
                        <button on:click=move |_| open.set(None)>"Done"</button>
                    </div>
                }
            })}
            <p role="alert" hidden=move || !unsaved.get()>"This browser couldn't save your choice. It lasts until you reload."</p>
            <p><small>"Kye the dragon follows your device’s light and dark modes. On iPhone, add Kyeeper to the Home Screen from Safari in the mode you want. The installed icon won’t switch."</small></p>
        </section>
    }
}
