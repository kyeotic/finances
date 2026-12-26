//! `/reports`: where the money of a period came from and went, as a Sankey diagram, and the
//! transactions behind each part of it (docs/design/reports.md).

use crate::ledger::{Known, Ledger};
use crate::{Amount, Nav, api, count, money, when};
use finances_api::ledger::{Flow, MoneyFlow, Transactions};
use leptos::ev;
use leptos::prelude::*;
use leptos_router::NavigateOptions;
use leptos_router::hooks::{use_navigate, use_query_map};
use leptos_router::params::ParamsMap;
use std::collections::HashMap;

/// A part of the diagram that opens a list and can be hidden.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    /// A category's id.
    Category(String),
    /// What went out in a folder's categories.
    Folder(String),
    /// What came in, or went out, without a category.
    NoCategory { came_in: bool },
}

impl Part {
    fn of(flow: &Flow) -> Self {
        match &flow.category {
            Some(c) => Self::Category(c.id.clone()),
            None => Self::NoCategory {
                came_in: flow.cents > 0,
            },
        }
    }

    fn has(&self, flow: &Flow) -> bool {
        match self {
            Self::Folder(folder) => flow.cents < 0 && flow.folder.as_ref() == Some(folder),
            _ => *self == Self::of(flow),
        }
    }

    /// As the page's address has it.
    fn key(&self) -> String {
        match self {
            Self::Category(id) => id.clone(),
            Self::Folder(name) => format!("folder:{name}"),
            Self::NoCategory { came_in: true } => "in".into(),
            Self::NoCategory { came_in: false } => "out".into(),
        }
    }

    fn from_key(key: String) -> Self {
        match key.as_str() {
            "in" => Self::NoCategory { came_in: true },
            "out" => Self::NoCategory { came_in: false },
            _ => match key.strip_prefix("folder:") {
                Some(name) => Self::Folder(name.into()),
                None => Self::Category(key),
            },
        }
    }

    fn name(&self, known: Known) -> String {
        match self {
            Self::Category(id) => {
                let all = known.categories().into_iter();
                all.filter(|c| c.id == *id).map(|c| c.name).collect()
            }
            Self::Folder(name) => name.clone(),
            Self::NoCategory { .. } => "No category".into(),
        }
    }
}

/// Everything the page shows is in its address, so that Back and a reload keep it.
#[derive(Clone, Default, PartialEq)]
struct Address {
    /// `YYYY-MM`, `YYYY` or `all`. Empty is this month.
    period: String,
    hidden: Vec<Part>,
    /// Whose transactions are open.
    open: Option<Part>,
    /// They're sorted by amount instead of date.
    by_amount: bool,
    offset: u64,
}

impl Address {
    fn read(query: &ParamsMap) -> Self {
        let period = query.get("period").unwrap_or_default();
        Self {
            period: if period == when::this_month() {
                String::new()
            } else {
                period
            },
            hidden: query
                .get_all("hide")
                .unwrap_or_default()
                .into_iter()
                .map(Part::from_key)
                .collect(),
            open: query.get("open").map(Part::from_key),
            by_amount: query.get("sort").as_deref() == Some("amount"),
            offset: query
                .get("offset")
                .and_then(|o| o.parse().ok())
                .unwrap_or(0),
        }
    }

    fn href(&self) -> String {
        let mut query = ParamsMap::new();
        if !self.period.is_empty() {
            query.insert("period", self.period.clone());
        }
        for part in &self.hidden {
            query.insert("hide", part.key());
        }
        if self.by_amount {
            query.insert("sort", "amount".into());
        }
        if let Some(part) = &self.open {
            query.insert("open", part.key());
            if self.offset > 0 {
                query.insert("offset", self.offset.to_string());
            }
        }
        format!("/reports{}", query.to_query_string())
    }

    fn opening(self, part: Option<Part>) -> Self {
        Self {
            open: part,
            offset: 0,
            ..self
        }
    }

    /// `part` opened, or closed if it's the open one.
    fn toggling(self, part: &Part) -> Self {
        let open = (self.open.as_ref() != Some(part)).then(|| part.clone());
        self.opening(open)
    }

    /// `part` hidden, and closed if nothing else is in the open one. `shown` are the flows until now.
    fn hiding(mut self, part: Part, shown: &[Flow]) -> Self {
        let left = |open: &Part| shown.iter().any(|f| open.has(f) && !part.has(f));
        let open = self.open.take().filter(left);
        self.hidden.push(part);
        self.opening(open)
    }

    /// The `period` that the server takes.
    fn dates(&self) -> String {
        match self.period.as_str() {
            "" => when::this_month(),
            "all" => String::new(),
            period => period.into(),
        }
    }
}

fn period_name(period: &str) -> String {
    match period {
        "" => "This month".into(),
        "all" => "All time".into(),
        year if when::this_month().starts_with(year) => "This year".into(),
        month if month.contains('-') => when::month(month),
        year => year.into(),
    }
}

/// The month or year `by` after this one, if it's between the first transaction and today.
fn step(dates: &str, by: i32, since: &str) -> Option<String> {
    let next = match dates.split_once('-') {
        Some((year, month)) => {
            let months = year.parse::<i32>().ok()? * 12 + month.parse::<i32>().ok()? - 1 + by;
            format!("{}-{:02}", months.div_euclid(12), months.rem_euclid(12) + 1)
        }
        None => (dates.parse::<i32>().ok()? + by).to_string(),
    };
    let within = |date: &str| date.get(..next.len()).map(String::from);
    (within(since)? <= next && next <= within(&when::this_month())?).then_some(next)
}

/// Whole dollars, as cents would only crowd the diagram.
fn dollars(cents: i64) -> String {
    let sign = match cents {
        1.. => "+",
        0 => "",
        _ => "\u{2212}",
    };
    format!("{sign}{}", plain_dollars(cents))
}

fn plain_dollars(cents: i64) -> String {
    match cents.unsigned_abs() {
        small @ 0..100 => money(small as i64),
        cents => format!("${}", count((cents + 50) / 100)),
    }
}

#[component]
pub fn ReportsPage() -> impl IntoView {
    let query = use_query_map();
    let address = Memo::new(move |_| Address::read(&query.read()));
    let navigate = use_navigate();
    let go = Callback::new(move |(address, replace): (Address, bool)| {
        let options = NavigateOptions {
            scroll: false,
            replace,
            ..Default::default()
        };
        navigate(&address.href(), options);
    });
    let known = Known::load();
    let dates = Memo::new(move |_| address.read().dates());
    let report = LocalResource::new(move || {
        let url = format!("/api/reports/flow?period={}", dates.get());
        async move { api::get::<MoneyFlow>(&url).await }
    });
    let found = move || report.get().and_then(Result::ok);
    let flows = Memo::new(move |_| found().map(|r| r.flows).unwrap_or_default());
    let shown = Memo::new(move |_| {
        let hidden = address.read().hidden.clone();
        let mut flows = flows.get();
        flows.retain(|f| !hidden.iter().any(|part| part.has(f)));
        flows
    });
    let since = Memo::new(move |_| found().and_then(|r| r.since));
    let ready = Memo::new(move |_| found().is_some());
    let listing = Memo::new(move |_| ready.get() && address.read().open.is_some());

    let summary = move || {
        let sum = |came_in: bool| -> i64 {
            let flows = shown.get().into_iter();
            flows.map(|f| f.cents).filter(|c| (*c > 0) == came_in).sum()
        };
        let (money_in, money_out) = (sum(true), sum(false));
        let left = money_in + money_out;
        let (name, class) = match left {
            1.. => (SURPLUS, "amount in"),
            0 => (SURPLUS, "amount"),
            _ => (SHORTFALL, "amount out"),
        };
        view! {
            <dl class="summary">
                <div>
                    <dt>"Money in"</dt>
                    <dd><Amount cents=money_in /></dd>
                </div>
                <div>
                    <dt>"Money out"</dt>
                    <dd><Amount cents=money_out /></dd>
                </div>
                <div>
                    <dt>{name}</dt>
                    <dd class=class>{money(left.abs())}</dd>
                </div>
            </dl>
        }
    };
    let chips = move || {
        let now = address.get();
        let several = now.hidden.len() > 1;
        // A category that was hidden before its folder isn't in the folder's amount again.
        let mut left = flows.get();
        let chips = now.hidden.clone().into_iter().map(|part| {
            let name = part.name(known);
            let its = left.extract_if(.., |f| part.has(f));
            let cents: i64 = its.map(|f| f.cents).sum();
            let mut without = now.clone();
            without.hidden.retain(|p| *p != part);
            view! {
                <button class="chip" title=format!("Show {name} again") on:click=move |_| go.run((without.clone(), false))>
                    {name.clone()}
                    {(cents != 0).then(|| view! { <small>{dollars(cents)}</small> })}
                    <span aria-hidden="true">"×"</span>
                </button>
            }
        });
        let chips = chips.collect_view();
        (!now.hidden.is_empty()).then(|| {
            view! {
                <span class="hidden">"Hidden"</span>
                {chips}
                {several
                    .then(|| {
                        let all = Address { hidden: vec![], ..now.clone() };
                        view! {
                            <button class="quiet" on:click=move |_| go.run((all.clone(), false))>
                                "Show all"
                            </button>
                        }
                    })}
            }
        })
    };

    view! {
        <Nav />
        <main class="page">
            <div class="head">
                <h1>"Money flow"</h1>
                {move || ready.get().then(summary)}
            </div>
            <div class="bar filters">
                <Period address since go /> {chips}
            </div>
            {move || match report.get() {
                None => view! { <p class="empty">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p role="alert">{e}</p> }.into_any(),
                Some(Ok(_)) if shown.read().is_empty() => {
                    view! { <p class="empty">"No money came in or went out."</p> }.into_any()
                }
                Some(Ok(_)) => {
                    view! {
                        <Diagram flows=shown address known go />
                        <p>
                            <small>
                                "A refund counts against its category. Internal transfers and what's exempt from analysis are left out."
                            </small>
                        </p>
                    }
                        .into_any()
                }
            }}
            {move || {
                listing
                    .get()
                    .then(|| view! { <Behind address shown known go changed=move || report.refetch() /> })
            }}
        </main>
    }
}

/// Which month or year the page shows.
#[component]
fn Period(
    address: Memo<Address>,
    since: Memo<Option<String>>,
    go: Callback<(Address, bool)>,
) -> impl IntoView {
    let period = Memo::new(move |_| address.read().period.clone());
    let show = move |period: String| {
        let now = address.get_untracked();
        let address = Address {
            period,
            offset: 0,
            ..now
        };
        go.run((address, false));
    };
    let arrow = move |by: i32, name: &'static str, path: &'static str| {
        let to = Memo::new(move |_| {
            period.track();
            step(&address.read().dates(), by, &since.get()?)
        });
        view! {
            <button
                class="icon"
                title=name
                aria-label=name
                disabled=move || to.read().is_none()
                on:click=move |_| {
                    if let Some(period) = to.get_untracked() {
                        show(period);
                    }
                }
            >
                <svg viewBox="0 0 20 20" aria-hidden="true">
                    <path d=path />
                </svg>
            </button>
        }
    };
    let options = move || {
        let current = period.get();
        let option = |period: String| {
            // The property, as the attribute does nothing to an option that was chosen before.
            view! {
                <option value=period.clone() prop:selected=period == current>
                    {period_name(&period)}
                </option>
            }
        };
        let this_month = when::this_month();
        let this_year = this_month[..4].to_string();
        // Until the first date is here, as far back as what the page shows.
        let since = since.get().unwrap_or_else(|| address.read().dates());
        let back = |from: &str| {
            std::iter::successors(step(from, -1, &since), |p| step(p, -1, &since))
                .collect::<Vec<_>>()
        };
        let years = back(&this_year);
        let months = back(&this_month);
        view! {
            {[String::new(), this_year, "all".into()].map(option).collect_view()}
            {(!years.is_empty())
                .then(|| view! { <optgroup label="Years">{years.into_iter().map(option).collect_view()}</optgroup> })}
            {months
                .chunk_by(|a, b| a[..4] == b[..4])
                .map(|months| {
                    view! {
                        <optgroup label=months[0][..4].to_string()>
                            {months.iter().cloned().map(option).collect_view()}
                        </optgroup>
                    }
                })
                .collect_view()}
        }
    };
    view! {
        <div class="period">
            {arrow(-1, "Earlier", "M12 5l-5 5 5 5")}
            <select aria-label="Period" on:change=move |e| show(event_target_value(&e))>
                {options}
            </select>
            {arrow(1, "Later", "M8 5l5 5-5 5")}
        </div>
    }
}

const SURPLUS: &str = "Surplus";
const SHORTFALL: &str = "Shortfall";

/// Where things are. Across is in percent of the width, down is in pixels.
struct Sizes {
    /// The left edges of the four columns: money in, the total, folders, categories.
    columns: [f64; 4],
    bar: f64,
    /// Where a folder's text and a category's start.
    text: [f64; 2],
    /// How tall the total is. Everything else is to its scale.
    total: f64,
    /// The least room for what came in, and for a category.
    rows: [f64; 2],
    /// A line of its own for a folder's name, above its categories. With one, the folder is a card.
    heading: f64,
}

const WIDE: Sizes = Sizes {
    columns: [0.0, 29.0, 50.0, 76.0],
    bar: 0.8,
    text: [51.4, 77.4],
    total: 420.0,
    rows: [24.0, 21.0],
    heading: 0.0,
};
/// On a phone, a folder is a card with its name above its categories, as there's no room between the columns.
const NARROW: Sizes = Sizes {
    columns: [0.0, 30.0, 41.0, 49.0],
    bar: 2.2,
    text: [45.0, 54.0],
    total: 300.0,
    rows: [40.0, 30.0],
    heading: 28.0,
};
/// Above the diagram, for the total.
const TOP: f64 = 28.0;
const GAP: f64 = 10.0;
/// Below the last category in a card.
const CARD_END: f64 = 5.0;
/// About as tall as a line of capitals.
const THIN: f64 = 14.0;

#[derive(Clone, Copy)]
enum Color {
    Gray,
    /// A category folder's, by its hue.
    Folder(u32),
    /// The green and red of money.
    In,
    Out,
}

impl Color {
    fn class(self) -> &'static str {
        match self {
            Self::Gray => "",
            Self::Folder(_) => "tinted",
            Self::In => "in",
            Self::Out => "out",
        }
    }

    fn style(self) -> Option<String> {
        match self {
            Self::Folder(hue) => Some(format!("--hue: {hue}")),
            _ => None,
        }
    }
}

/// One end of the diagram, or a folder in the middle of it.
#[derive(Clone)]
struct Item {
    /// `None` for what is left over or missing.
    part: Option<Part>,
    name: String,
    /// Negative is money out.
    cents: i64,
    color: Color,
}

/// An [`Item`]'s text. `y` is its middle.
struct Tag {
    item: Item,
    class: &'static str,
    x: f64,
    y: f64,
    width: f64,
    /// Its stream runs behind it and is thinner than the text, which would look struck through.
    thin: bool,
}

struct Bar {
    x: f64,
    y: f64,
    height: f64,
    color: Color,
}

/// What a folder and its categories are on, on a phone.
struct Card {
    y: f64,
    height: f64,
    color: Color,
}

/// A stream from one bar to another.
struct Stream {
    item: Item,
    x: [f64; 2],
    y: [f64; 2],
    height: f64,
}

struct Drawing {
    cards: Vec<Card>,
    streams: Vec<Stream>,
    bars: Vec<Bar>,
    tags: Vec<Tag>,
    total: i64,
    height: f64,
}

/// `flows` are sorted, largest first, and at least one.
fn draw(flows: &[Flow], hues: &HashMap<String, u32>, s: &Sizes) -> Drawing {
    let item = |f: &Flow| Item {
        part: Some(Part::of(f)),
        name: f
            .category
            .as_ref()
            .map_or_else(|| "No category".into(), |c| c.name.clone()),
        cents: f.cents,
        color: f
            .category
            .as_ref()
            .and_then(|c| hues.get(&c.id))
            .map_or(Color::Gray, |hue| Color::Folder(*hue)),
    };
    let mut sources: Vec<Item> = flows.iter().filter(|f| f.cents > 0).map(item).collect();
    // What went out: each folder with its categories, or what has none alone.
    let mut uses: Vec<(Item, Vec<Item>)> = vec![];
    for f in flows.iter().filter(|f| f.cents < 0) {
        let Some(folder) = &f.folder else {
            uses.push((item(f), vec![]));
            continue;
        };
        let part = Some(Part::Folder(folder.clone()));
        match uses.iter_mut().find(|(group, _)| group.part == part) {
            Some((group, categories)) => {
                group.cents += f.cents;
                categories.push(item(f));
            }
            None => {
                let group = Item {
                    part,
                    name: folder.clone(),
                    ..item(f)
                };
                uses.push((group, vec![item(f)]));
            }
        }
    }
    uses.sort_by_key(|(group, _)| group.cents);
    let money_in: i64 = sources.iter().map(|i| i.cents).sum();
    let money_out: i64 = uses.iter().map(|(group, _)| -group.cents).sum();
    let rest = |name: &str, cents, color| Item {
        part: None,
        name: name.into(),
        cents,
        color,
    };
    if money_in > money_out {
        uses.insert(0, (rest(SURPLUS, money_in - money_out, Color::In), vec![]));
    } else if money_in < money_out {
        sources.push(rest(SHORTFALL, money_out - money_in, Color::Out));
    }
    let total = money_in.max(money_out);
    let tall = |i: &Item| i.cents.unsigned_abs() as f64 * s.total / total as f64;

    let [left, middle, folders, categories] = s.columns;
    let mut d = Drawing {
        cards: vec![],
        streams: vec![],
        bars: vec![Bar {
            x: middle,
            y: TOP,
            height: s.total,
            color: Color::Gray,
        }],
        tags: vec![],
        total,
        height: 0.0,
    };
    let (mut y, mut at_total) = (TOP, TOP);
    for item in sources {
        let height = tall(&item);
        let room = height.max(s.rows[0]);
        let top = y + (room - height) / 2.0;
        d.bars.push(Bar {
            x: left,
            y: top,
            height,
            color: item.color,
        });
        d.streams.push(Stream {
            item: item.clone(),
            x: [left + s.bar, middle],
            y: [top, at_total],
            height,
        });
        d.tags.push(Tag {
            item,
            class: "source",
            x: left + s.bar + 0.8,
            y: y + room / 2.0,
            width: middle - left - s.bar - 1.6,
            thin: height < THIN,
        });
        at_total += height;
        y += room + GAP;
    }
    d.height = y.max(TOP + s.total);

    (y, at_total) = (TOP, TOP);
    for (group, parts) in uses {
        let height = tall(&group);
        let rooms: Vec<_> = parts.iter().map(|c| tall(c).max(s.rows[1])).collect();
        let card = s.heading > 0.0 && !parts.is_empty();
        let (heading, end) = if card {
            (s.heading, CARD_END)
        } else {
            (0.0, 0.0)
        };
        let room = rooms.iter().sum::<f64>().max(height).max(s.rows[1]);
        let top = y + heading + (room - height) / 2.0;
        if card {
            d.cards.push(Card {
                y,
                height: heading + room + end,
                color: group.color,
            });
        }
        d.bars.push(Bar {
            x: folders,
            y: top,
            height,
            color: group.color,
        });
        d.streams.push(Stream {
            item: group.clone(),
            x: [middle + s.bar, folders],
            y: [at_total, top],
            height,
        });
        at_total += height;
        let narrow = s.heading > 0.0;
        d.tags.push(Tag {
            y: if card {
                y + heading / 2.0
            } else {
                y + room / 2.0
            },
            item: group,
            class: "group",
            x: s.text[0],
            width: if narrow {
                100.0 - s.text[0]
            } else {
                categories - s.text[0] - 0.6
            },
            thin: !narrow && height < THIN,
        });
        let (mut at_folder, mut row) = (top, y + heading);
        for (item, room) in parts.into_iter().zip(rooms) {
            let height = tall(&item);
            let top = row + (room - height) / 2.0;
            d.bars.push(Bar {
                x: categories,
                y: top,
                height,
                color: item.color,
            });
            d.streams.push(Stream {
                item: item.clone(),
                x: [folders + s.bar, categories],
                y: [at_folder, top],
                height,
            });
            d.tags.push(Tag {
                item,
                class: "leaf",
                x: s.text[1],
                y: row + room / 2.0,
                width: 100.0 - s.text[1],
                thin: false,
            });
            at_folder += height;
            row += room;
        }
        y += heading + room + end + GAP;
    }
    d.height = d.height.max(y - GAP);
    d
}

#[component]
fn Diagram(
    #[prop(into)] flows: Signal<Vec<Flow>>,
    address: Memo<Address>,
    known: Known,
    go: Callback<(Address, bool)>,
) -> impl IntoView {
    let is_narrow = || {
        let query = window().match_media("(max-width: 760px)");
        query.ok().flatten().is_some_and(|q| q.matches())
    };
    let narrow = RwSignal::new(is_narrow());
    let resized = window_event_listener(ev::resize, move |_| {
        if narrow.get_untracked() != is_narrow() {
            narrow.set(is_narrow());
        }
    });
    on_cleanup(move || resized.remove());
    let is_open = move |part: &Part| address.read().open.as_ref() == Some(part);

    let stream = move |s: Stream| {
        let ([x0, x1], [y0, y1]) = (s.x, s.y);
        let (bend, height) = ((x0 + x1) / 2.0, s.height.max(1.0));
        let (z0, z1) = (y0 + height, y1 + height);
        let path = format!(
            "M{x0} {y0}C{bend} {y0} {bend} {y1} {x1} {y1}V{z1}C{bend} {z1} {bend} {z0} {x0} {z0}Z"
        );
        let part = s.item.part;
        let toggled = part.clone();
        view! {
            <path
                d=path
                class=s.item.color.class()
                class:opens=part.is_some()
                class:open=move || part.as_ref().is_some_and(is_open)
                style=s.item.color.style()
                on:click=move |_| {
                    if let Some(part) = &toggled {
                        go.run((address.get_untracked().toggling(part), false));
                    }
                }
            >
                <title>{format!("{} {}", s.item.name, money(s.item.cents))}</title>
            </path>
        }
    };
    let tag = move |t: Tag| {
        let Item {
            part,
            name,
            cents,
            color,
        } = t.item;
        let style = format!("left: {}%; top: {}px; width: {}%", t.x, t.y, t.width);
        let place = format!("tag {}", t.class);
        let Some(part) = part else {
            return view! {
                <div class=place class:thin=t.thin style=style>
                    <span class="text">
                        <span>{name}</span>
                        <span class=format!("amount {}", color.class())>{plain_dollars(cents)}</span>
                    </span>
                </div>
            }
            .into_any();
        };
        let class = if cents > 0 { "amount in" } else { "amount out" };
        let hide = format!("Hide {name}");
        let (toggled, hidden) = (part.clone(), part.clone());
        view! {
            <div class=place class:thin=t.thin style=style>
                <a
                    class="text"
                    data-noscroll=""
                    title=format!("{name} {}", money(cents))
                    aria-current=move || is_open(&part).then_some("true")
                    href=move || address.get().toggling(&toggled).href()
                >
                    <span>{name.clone()}</span>
                    <span class=class>{dollars(cents)}</span>
                </a>
                <button
                    class="icon"
                    title=hide.clone()
                    aria-label=hide
                    on:click=move |_| {
                        let hiding = address.get_untracked().hiding(hidden.clone(), &flows.read_untracked());
                        go.run((hiding, false));
                    }
                >
                    <svg viewBox="0 0 20 20" aria-hidden="true">
                        <path d="M2.5 10S5.3 5 10 5s7.5 5 7.5 5-2.8 5-7.5 5-7.5-5-7.5-5zM4 16.5l12-13" />
                    </svg>
                </button>
            </div>
        }
        .into_any()
    };
    move || {
        let sizes = if narrow.get() { &NARROW } else { &WIDE };
        let d = known.hues().with(|hues| draw(&flows.read(), hues, sizes));
        view! {
            <div class="flow" style=format!("height: {}px", d.height)>
                {d
                    .cards
                    .into_iter()
                    .map(|c| {
                        let place = format!(
                            "left: {}%; top: {}px; height: {}px; --heading: {}px; {}",
                            sizes.columns[2],
                            c.y,
                            c.height,
                            sizes.heading,
                            c.color.style().unwrap_or_default(),
                        );
                        view! { <div class=format!("card {}", c.color.class()) style=place></div> }
                    })
                    .collect_view()}
                <svg viewBox=format!("0 0 100 {}", d.height) preserveAspectRatio="none" aria-hidden="true">
                    {d.streams.into_iter().map(stream).collect_view()}
                    {d
                        .bars
                        .into_iter()
                        .map(|b| {
                            view! {
                                <rect
                                    x=b.x
                                    y=b.y
                                    width=sizes.bar
                                    height=b.height.max(1.0)
                                    class=b.color.class()
                                    style=b.color.style()
                                />
                            }
                        })
                        .collect_view()}
                </svg>
                <div class="tag total" style=format!("left: {}%; top: {}px", sizes.columns[1], TOP / 2.0)>
                    "Total "
                    <span class="amount">{plain_dollars(d.total)}</span>
                </div>
                {d.tags.into_iter().map(tag).collect_view()}
            </div>
        }
    }
}

/// The transactions behind the open part of the diagram, below it.
#[component]
fn Behind(
    address: Memo<Address>,
    /// The flows that aren't hidden.
    shown: Memo<Vec<Flow>>,
    known: Known,
    go: Callback<(Address, bool)>,
    /// A transaction changed, so the report may have too.
    changed: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    // Opening another part keeps this component, so the old list stays until the new one is here, and the
    // page doesn't jump.
    let part = Memo::new(move |_| address.read().open.clone());
    // `None` when a folder has nothing left in it.
    let url = Memo::new(move |_| {
        let part = part.get()?;
        let (category, flow) = match &part {
            Part::Category(id) => (id.clone(), ""),
            Part::NoCategory { came_in: true } => ("none".into(), "in"),
            Part::NoCategory { came_in: false } => ("none".into(), "out"),
            Part::Folder(_) => {
                let shown = shown.read();
                let ids = shown.iter().filter(|f| part.has(f));
                let ids = ids.filter_map(|f| f.category.as_ref().map(|c| c.id.as_str()));
                (ids.collect::<Vec<_>>().join(","), "")
            }
        };
        let address = address.read();
        let sort = if address.by_amount { "amount" } else { "" };
        (!category.is_empty()).then(|| {
            format!(
                "/api/transactions?counted=true&category={category}&flow={flow}&period={}&sort={sort}&offset={}",
                address.dates(),
                address.offset
            )
        })
    });
    let list = LocalResource::new(move || {
        let url = url.get();
        async move {
            match url {
                Some(url) => api::get::<Transactions>(&url).await,
                None => Ok(Transactions {
                    transactions: vec![],
                    count: 0,
                    in_cents: 0,
                    out_cents: 0,
                }),
            }
        }
    });
    // Another page of the same list starts at its top, as on `/`. Nothing else scrolls.
    let header = NodeRef::<leptos::html::Header>::new();
    Effect::new(move |last: Option<Option<Address>>| {
        let last = last.flatten();
        if list.get().is_none() {
            return last;
        }
        let now = address.get_untracked();
        let turned = last.is_some_and(|last| {
            let offset = last.offset;
            offset != now.offset
                && last
                    == Address {
                        offset,
                        ..now.clone()
                    }
        });
        if turned && let Some(header) = header.get_untracked() {
            header.scroll_into_view();
        }
        Some(now)
    });
    let offset = Memo::new(move |_| address.read().offset);
    let by_amount = Memo::new(move |_| address.read().by_amount);
    let sort = move |by_amount_now: bool, name: &'static str| {
        let to = move || {
            let now = address.get();
            Address {
                by_amount: by_amount_now,
                offset: 0,
                ..now
            }
        };
        view! {
            <button
                aria-pressed=move || (by_amount.get() == by_amount_now).to_string()
                on:click=move |_| go.run((untrack(to), true))
            >
                {name}
            </button>
        }
    };
    let name = move || part.get().map(|p| p.name(known));
    view! {
        <section class="behind" aria-label=name>
            <header node_ref=header>
                <div>
                    <h2>{name}</h2>
                    <small>
                        {move || period_name(&address.read().period)}
                        {move || {
                            list.get()
                                .and_then(Result::ok)
                                .map(|found| {
                                    let s = if found.count == 1 { "" } else { "s" };
                                    view! {
                                        {format!(" · {} transaction{s} · ", count(found.count))}
                                        <Amount cents=found.in_cents + found.out_cents />
                                    }
                                })
                        }}
                    </small>
                </div>
                <div class="either" role="group" aria-label="Sort">
                    {sort(false, "Newest")} {sort(true, "Largest")}
                </div>
                <button on:click=move |_| {
                    if let Some(part) = part.get_untracked() {
                        go.run((address.get_untracked().hiding(part, &shown.read_untracked()), false));
                    }
                }>"Hide from report"</button>
                <button class="icon" title="Close" aria-label="Close" on:click=move |_| {
                    go.run((address.get_untracked().opening(None), false))
                }>
                    <svg viewBox="0 0 20 20" aria-hidden="true">
                        <path d="M5 5l10 10M15 5L5 15" />
                    </svg>
                </button>
            </header>
            <Ledger
                list
                known
                offset=offset.into()
                page=move |offset| Address { offset, ..address.get() }.href()
                refresh=move || {
                    changed();
                    list.refetch();
                    known.refetch();
                }
                picked=move |was, now, others| {
                    if others || was.edits != now.edits {
                        changed();
                        list.refetch();
                    }
                }
                by_amount
                keep_scroll=true
                empty=|| "No transactions."
            />
        </section>
    }
}
