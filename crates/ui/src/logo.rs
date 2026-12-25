//! Merchants' logos, and the dialog that chooses one.

use crate::api;
use finances_api::Me;
use finances_api::ledger::{LabelRef, Logo, LookUpLogo, MAX_LOGO};
use leptos::html;
use leptos::portal::Portal;
use leptos::prelude::*;
use leptos::wasm_bindgen::JsCast;
use std::collections::HashMap;

/// The logos changed since the page loaded, by merchant, so that every row of the merchant shows the
/// new one without loading its list again.
#[derive(Clone, Copy, Default)]
pub struct Changed(RwSignal<HashMap<String, Option<Logo>>>);

/// The class of a logo. The same name always gets the same tint.
fn class(name: &str) -> String {
    let tint = name
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31) + b as u32)
        % 6;
    format!("logo tint{tint}")
}

/// The image at `url`, or the first letter of `name` when there is none or it doesn't load.
fn picture(name: &str, url: impl Fn() -> Option<String> + Send + 'static) -> AnyView {
    let letter = name.chars().find(|c| c.is_alphanumeric());
    let letter = letter.map_or("·".into(), |c| c.to_uppercase().to_string());
    let broken = RwSignal::new(None);
    let shown = move || match url().filter(|url| broken.get().as_ref() != Some(url)) {
        Some(url) => {
            let src = url.clone();
            view! { <img src=src alt="" loading="lazy" on:error=move |_| broken.set(Some(url.clone())) /> }
                .into_any()
        }
        None => letter.clone().into_any(),
    };
    shown.into_any()
}

/// A logo that can't be changed here.
#[component]
pub fn Logo(name: String, logo: Option<Logo>) -> impl IntoView {
    view! {
        <span class=class(&name) aria-hidden="true">
            {picture(&name, move || logo.as_ref().map(|l| l.url.clone()))}
        </span>
    }
}

/// A merchant's logo. A click on it opens the dialog to choose another.
#[component]
pub fn MerchantLogo(
    /// What the row calls the transaction or the merchant: its first letter stands in for a logo.
    name: String,
    merchant: LabelRef,
    logo: Option<Logo>,
) -> impl IntoView {
    let changed = expect_context::<Changed>().0;
    let id = merchant.id.clone();
    let logo = Memo::new(move |_| {
        changed
            .with(|c| c.get(&id).cloned())
            .unwrap_or(logo.clone())
    });
    let button = NodeRef::<html::Button>::new();
    // Where the dialog opens, while it's open.
    let choosing = RwSignal::new(None::<(i32, i32)>);
    view! {
        <button
            node_ref=button
            class=class(&name)
            title="Change the logo"
            aria-label=format!("Change the logo of {}", merchant.name)
            on:click=move |_| {
                if let Some(button) = button.get_untracked() {
                    let at = button.get_bounding_client_rect();
                    choosing.set(Some((at.left() as i32, at.bottom() as i32 + 6)));
                }
            }
        >
            {picture(&name, move || logo.get().map(|l| l.url))}
        </button>
        {move || {
            choosing
                .get()
                .map(|at| {
                    let merchant = merchant.clone();
                    // Outside the table, whose styles aren't for a dialog.
                    view! {
                        <Portal>
                            <Choose merchant=merchant.clone() logo at close=move || choosing.set(None) />
                        </Portal>
                    }
                })
        }}
    }
}

/// Put a dialog down and right of a point, or as far as it fits in the window.
pub fn place(dialog: &web_sys::HtmlDialogElement, at: (i32, i32)) {
    let Some(window) = document().document_element() else {
        return;
    };
    let fit = |at: i32, size: i32, window: i32| at.min(window - size - 8).max(8);
    let x = fit(at.0, dialog.offset_width(), window.client_width());
    let y = fit(at.1, dialog.offset_height(), window.client_height());
    let _ = dialog.set_attribute("style", &format!("--x: {x}px; --y: {y}px"));
}

/// Where to look for a logo.
#[derive(Clone)]
enum Look {
    At(String),
    AskClaude,
}

/// What to do with the merchant's logo.
#[derive(Clone)]
enum Change {
    File(web_sys::File),
    /// One that was found, as a `data:` URL.
    Found(String),
    Remove,
}

/// The bytes of a base64 `data:` URL.
fn bytes(url: &str) -> Option<js_sys::Uint8Array> {
    let (_, data) = url.split_once(',')?;
    // `atob` makes a character of each byte.
    let data = window().atob(data).ok()?;
    let data: Vec<u8> = data.chars().map(|c| c as u8).collect();
    Some(js_sys::Uint8Array::from(&data[..]))
}

/// The first `<svg>` in code copied from a page, as a `data:` URL. A page's code isn't yet an image file:
/// it can leave out the namespace, quotes and more, so the browser reads it and writes it out again. It
/// runs no script that it reads this way.
fn svg_code(code: &str) -> Result<String, String> {
    let none = "There is no complete <svg> in this code.";
    let page = web_sys::DomParser::new()
        .and_then(|p| p.parse_from_string(code, web_sys::SupportedType::TextHtml))
        .map_err(|_| none)?;
    let svg = page.query_selector("svg").ok().flatten().ok_or(none)?;
    // Some pages keep their pictures in one place, and an icon only names its own.
    let uses = svg.query_selector_all("use").map_err(|_| none)?;
    for i in 0..uses.length() {
        let part: web_sys::Element = uses.item(i).ok_or(none)?.unchecked_into();
        let href = part.get_attribute("href");
        let href = href.or_else(|| part.get_attribute("xlink:href"));
        let here = href.and_then(|h| {
            let id = h.strip_prefix('#')?;
            svg.query_selector(&format!("[id=\"{id}\"]")).ok()?
        });
        if here.is_none() {
            return Err(
                "This code only points to a picture somewhere else on the page, so it's empty by itself."
                    .into(),
            );
        }
    }
    let file = web_sys::XmlSerializer::new().and_then(|s| s.serialize_to_string(&svg));
    let file = String::from(js_sys::encode_uri_component(&file.map_err(|_| none)?));
    Ok(format!("data:image/svg+xml,{file}"))
}

/// Chooses a merchant's logo: a file, or an image from the web. An upload saves at once. Images from the
/// web are shown first, and a click on one saves it.
#[component]
fn Choose(
    merchant: LabelRef,
    logo: Memo<Option<Logo>>,
    at: (i32, i32),
    close: impl Fn() + Copy + Send + 'static,
) -> impl IntoView {
    let changed = expect_context::<Changed>().0;
    let dialog = NodeRef::<html::Dialog>::new();
    let shut = move || {
        if let Some(d) = dialog.get_untracked() {
            d.close();
        }
    };
    let claude = LocalResource::new(|| async {
        let me = api::get::<Me>("/api/me").await;
        me.is_ok_and(|me| me.claude)
    });

    let id = StoredValue::new(merchant.id.clone());
    let url = move || format!("/api/labels/merchants/{}/logo", id.get_value());
    let address = RwSignal::new(String::new());
    let look = Action::new_local(move |look: &Look| {
        let look = look.clone();
        async move {
            match look {
                Look::At(address) => {
                    let address = if address.trim_start().starts_with('<') {
                        svg_code(&address)?
                    } else {
                        address
                    };
                    let found: Vec<String> =
                        api::post("/api/logos/look-up", &LookUpLogo { address }).await?;
                    if found.is_empty() {
                        return Err("There is no logo at this address.".to_string());
                    }
                    Ok(found)
                }
                Look::AskClaude => {
                    let found: Vec<String> = api::post(&format!("{}/find", url()), &()).await?;
                    if found.is_empty() {
                        return Err("Claude found no logo.".to_string());
                    }
                    Ok(found)
                }
            }
        }
    });
    let save = Action::new_local(move |change: &Change| {
        let change = change.clone();
        async move {
            let now: Option<Logo> = match change {
                Change::File(file) => {
                    if file.size() > MAX_LOGO as f64 {
                        return Err("It's larger than 1 MB.".to_string());
                    }
                    api::put_file(&url(), file).await?
                }
                Change::Found(image) => {
                    api::put_file(&url(), bytes(&image).ok_or("It can't be read.")?).await?
                }
                Change::Remove => api::delete(&url()).await?,
            };
            changed.update(|c| {
                c.insert(id.get_value(), now);
            });
            shut();
            Ok(())
        }
    });
    let busy = move || look.pending().get() || save.pending().get();
    let failed = move || {
        let looked = look.value().get().and_then(Result::err);
        let saved = save.value().get().and_then(Result::err);
        saved.or(looked).filter(|_| !busy())
    };
    let found = move || {
        let found = look.value().get().and_then(Result::ok);
        found.filter(|_| !look.pending().get())
    };

    // Again whenever what it shows changes its size, once that's on the page.
    Effect::new(move || {
        let _ = (claude.get(), found(), failed(), look.pending().get());
        let Some(d) = dialog.get() else { return };
        if !d.open() {
            let _ = d.show_modal();
        }
        place(&d, at);
        request_animation_frame(move || place(&d, at));
    });

    view! {
        <dialog
            node_ref=dialog
            class="sheet choose-logo"
            aria-label=format!("Logo of {}", merchant.name)
            on:close=move |_| close()
            on:click=move |e| {
                // On the dialog itself, not in it: that's the backdrop, as it has no padding.
                if e.target() == e.current_target() {
                    shut();
                }
            }
        >
            <div>
                <header>
                    <strong>{format!("Logo of {}", merchant.name)}</strong>
                    {move || {
                        logo.get()
                            .is_some_and(|l| l.chosen)
                            .then(|| {
                                view! {
                                    <button
                                        class="quiet"
                                        disabled=busy
                                        on:click=move |_| {
                                            save.dispatch_local(Change::Remove);
                                        }
                                    >
                                        "Remove"
                                    </button>
                                }
                            })
                    }}
                </header>
                <label class="file">
                    "Upload an image"
                    <input
                        type="file"
                        accept="image/png,image/jpeg,image/gif,image/webp,image/svg+xml,.ico"
                        disabled=busy
                        on:change:target=move |e| {
                            if let Some(file) = e.target().files().and_then(|f| f.get(0)) {
                                save.dispatch_local(Change::File(file));
                            }
                            e.target().set_value("");
                        }
                    />
                </label>
                <form on:submit=move |e| {
                    e.prevent_default();
                    save.value().set(None);
                    look.dispatch_local(Look::At(address.get_untracked()));
                }>
                    <label for="logo-address">"Address of an image or a website, or SVG code"</label>
                    <div class="bar">
                        <input
                            id="logo-address"
                            inputmode="url"
                            autocapitalize="none"
                            placeholder="example.com"
                            required
                            bind:value=address
                            on:paste=move |e| {
                                // The field drops line breaks, which can be all that keeps two numbers in
                                // SVG code apart.
                                let text = e.clipboard_data().and_then(|d| d.get_data("text").ok());
                                if let Some(text) = text.filter(|t| t.trim_start().starts_with('<')) {
                                    e.prevent_default();
                                    address.set(text.replace(['\r', '\n'], " "));
                                }
                            }
                        />
                        <button disabled=busy>"Look up"</button>
                    </div>
                </form>
                {move || {
                    claude
                        .get()
                        .unwrap_or_default()
                        .then(|| {
                            view! {
                                <div>
                                    <button
                                        disabled=busy
                                        on:click=move |_| {
                                            save.value().set(None);
                                            look.dispatch_local(Look::AskClaude);
                                        }
                                    >
                                        "Ask Claude to find it"
                                    </button>
                                    <small>"Claude gets this merchant's name and searches the web for it."</small>
                                </div>
                            }
                        })
                }}
                <div class="found" aria-live="polite">
                    {move || {
                        look.input()
                            .get()
                            .map(|looking| match looking {
                                Look::At(_) => view! { <p>"Looking…"</p> },
                                Look::AskClaude => view! { <p>"Claude is searching. This can take a minute."</p> },
                            })
                    }}
                    {move || failed().map(|e| view! { <p role="alert">{e}</p> })}
                    {move || {
                        found()
                            .map(|found| {
                                let count = found.len();
                                view! {
                                    <p>"Choose one:"</p>
                                    <div class="bar">
                                        {found
                                            .into_iter()
                                            .enumerate()
                                            .map(|(i, image)| {
                                                let src = image.clone();
                                                view! {
                                                    <button
                                                        disabled=busy
                                                        aria-label=format!("Image {} of {count}", i + 1)
                                                        on:click=move |_| {
                                                            save.dispatch_local(Change::Found(image.clone()));
                                                        }
                                                    >
                                                        <img src=src alt="" />
                                                    </button>
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                }
                            })
                    }}
                </div>
            </div>
        </dialog>
    }
}
