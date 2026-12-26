//! Reads Amazon's order emails (docs/transactions.md, "Notes from Amazon").

use crate::store::Purchase;
use crate::webhooks::Email;

/// How to recognize the emails that count. Deliveries, refunds and the rest are none of these.
struct Kind {
    /// The subject starts with it.
    subject: &'static str,
    /// If the subject has changed: who sends it, and what the text or the HTML then says.
    from: &'static str,
    says: &'static str,
    shipped: bool,
}

const KINDS: [Kind; 2] = [
    Kind {
        subject: "Ordered",
        from: "auto-confirm@amazon.com",
        says: "thanks for your order",
        shipped: false,
    },
    Kind {
        subject: "Shipped",
        from: "shipment-tracking@amazon.com",
        says: "your package was shipped",
        shipped: true,
    },
];

/// What an email says was bought: one purchase for each order in it. Empty for an email that isn't about
/// a new order or a shipment. `day` is the email's. Each fact is looked for in more than one part of the email,
/// because Amazon changes them now and then. The error is for the user.
pub fn purchases(email: &Email, day: &str) -> Result<Vec<Purchase>, &'static str> {
    let from: Vec<_> = email
        .from
        .iter()
        .filter_map(|p| Some(p.address.as_deref()?.to_lowercase()))
        .filter(|address| address.ends_with("@amazon.com"))
        .collect();
    if from.is_empty() {
        return Ok(vec![]);
    }
    let subject = email.subject.as_deref().unwrap_or_default().trim();
    let text = email.text.as_deref().unwrap_or_default();
    let html = html_text(email.html.as_deref().unwrap_or_default());
    let by_subject = KINDS.iter().find(|k| subject.starts_with(k.subject));
    let by_body = || {
        KINDS.iter().find(|k| {
            let says = |body: &str| body.to_lowercase().contains(k.says);
            from.iter().any(|address| address == k.from) && (says(text) || says(&html))
        })
    };
    let Some(kind) = by_subject.or_else(by_body) else {
        return Ok(vec![]);
    };

    let after_kind = subject.strip_prefix(kind.subject);
    let items = [
        after_kind.and_then(in_subject),
        in_body(text),
        in_body(&html),
    ];
    let orders = [orders(text), orders(&html)];
    // Which parts still say it, so that one that has stopped is noticed while the others do.
    tracing::info!(
        shipped = kind.shipped,
        items_in_subject = items[0].is_some(),
        items_in_text = items[1].is_some(),
        items_in_html = items[2].is_some(),
        total_in_text = !orders[0].is_empty(),
        total_in_html = !orders[1].is_empty(),
        "order or shipment from Amazon"
    );
    let Some(description) = items.into_iter().flatten().next() else {
        return Err("It doesn't say what was bought, in the subject, the text or the HTML.");
    };
    let Some(orders) = orders.into_iter().find(|o| !o.is_empty()) else {
        return Err("It has no order number with a total, in the text or the HTML.");
    };
    Ok(orders
        .into_iter()
        .map(|(number, cents)| Purchase {
            store: "amazon",
            order_number: number,
            amount_cents: -cents,
            description: description.clone(),
            day: day.into(),
            shipped: kind.shipped,
        })
        .collect())
}

/// From "Ordered 1 item: Office" or "Ordered 3 items: Office, Pantry, and more", after the first word.
fn in_subject(rest: &str) -> Option<String> {
    let items = rest.trim_start_matches([':', ' ']);
    let items = items.strip_prefix("1 item: ").unwrap_or(items);
    let says_what = items.split([' ', ':']).any(|word| {
        let count = word.chars().all(|c| c.is_ascii_digit());
        !count && !matches!(word, "item" | "items")
    });
    says_what.then(|| items.into())
}

/// From lines such as "1 item: Office" and "2 Pantry items". Amazon writes both.
fn in_body(body: &str) -> Option<String> {
    let mut found: Vec<&str> = vec![];
    for line in body.lines().map(str::trim) {
        let Some((count, rest)) = line.split_once(' ') else {
            continue;
        };
        let items = rest
            .strip_suffix(" item")
            .or_else(|| rest.strip_suffix(" items"))
            .or_else(|| rest.strip_prefix("item: "))
            .or_else(|| rest.strip_prefix("items: "));
        if let (Ok(count), Some(what)) = (count.parse::<u32>(), items) {
            let item = if count == 1 { what.trim() } else { line };
            if !found.contains(&item) {
                found.push(item);
            }
        }
    }
    (!found.is_empty()).then(|| found.join(", "))
}

/// The number and the total in cents of each order that has both.
fn orders(body: &str) -> Vec<(String, i64)> {
    let mut starts: Vec<(usize, &str)> = vec![];
    for (at, number) in order_numbers(body) {
        if starts.iter().all(|(_, known)| *known != number) {
            starts.push((at, number));
        }
    }
    let ends = starts.iter().skip(1).map(|(at, _)| *at);
    starts
        .iter()
        .zip(ends.chain([body.len()]))
        .filter_map(|(&(at, number), end)| Some((number.into(), total(&body[at..end])?)))
        .collect()
}

/// Each `123-1234567-1234567` and where it is.
fn order_numbers(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter(|word| {
            let parts: Vec<_> = word.split('-').map(str::len).collect();
            parts == [3, 7, 7]
        })
        .map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

/// The cents of the first "Total 12.34 USD" or "Grand Total: $12.34". Amazon doesn't round: it also
/// writes "12.3" and "12.339999999999998".
fn total(text: &str) -> Option<i64> {
    text.split("Total").skip(1).find_map(|after| {
        let after = after.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '$');
        let number: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
            .filter(|c| *c != ',')
            .collect();
        let dollars: f64 = number.parse().ok()?;
        Some((dollars * 100.0).round() as i64)
    })
}

/// Elements that don't end a line.
const INLINE: [&str; 13] = [
    "a", "b", "big", "em", "font", "i", "img", "small", "span", "strong", "sub", "sup", "u",
];

/// The words of an email's HTML, with a line for each block. It may end anywhere.
fn html_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase(); // as long as `html`, so the places are the same
    let mut text = String::new();
    let mut at = 0;
    while let Some(found) = html[at..].find('<') {
        push_words(&mut text, &html[at..at + found]);
        at += found;
        let tag = &lower[at..];
        let name = tag[1..].trim_start_matches('/');
        let name = &name[..name
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(name.len())];
        let end = if tag.starts_with("<!--") {
            tag.find("-->").map(|i| i + 3)
        } else if !name.starts_with(|c: char| c.is_ascii_alphabetic()) && !tag.starts_with("<!") {
            text.push('<');
            Some(1)
        } else if matches!(name, "style" | "script" | "title") && !tag.starts_with("</") {
            tag.find(&format!("</{name}"))
        } else {
            if !INLINE.contains(&name) {
                text.push('\n');
            }
            tag_end(tag)
        };
        let Some(end) = end else { return text };
        at += end;
    }
    push_words(&mut text, &html[at..]);
    text
}

/// Where a tag ends. A quoted attribute may hold a `>`.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in tag.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(i + 1),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            _ => {}
        }
    }
    None
}

/// Add what's between two tags, where a line break is only a space, and so is any run of them.
fn push_words(text: &mut String, html: &str) {
    for c in html_escape::decode_html_entities(html).chars() {
        if !c.is_whitespace() {
            text.push(c);
        } else if !text.ends_with(char::is_whitespace) {
            text.push(' ');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webhooks::Person;

    const ORDERS_FROM: &str = "auto-confirm@amazon.com";
    const TEXT: &str = "Sam, thanks for your order!\nOrdered\nShipped\n\nSam - TOWN, OR\n\
        Order #\n111-0000001-0000002\nView or edit order\n\
        https://www.amazon.com/your-orders/order-details?orderID=111-0000001-0000002&ref=x\n\
        Grand Total:\n1,012.5 USD\n";
    const HTML: &str = "<html><head><title>9 Old items</title><style>p > a {}</style></head><body>\
        <!-- 8 Hidden items --><h1>Sam,&nbsp;thanks for\r\n your order!</h1>\
        <table><tr><td alt=\"a > b\">1 <b>Office &amp; School</b> item</td></tr>\
        <tr><td>2 Pantry items<br>Order # <a href='x'>111-0000001-0000002</a></td></tr></table>\
        <p>Grand Total:</p><p>$1,012.50</p></body></html>";

    fn email(from: &str, subject: &str, text: &str, html: &str) -> Email {
        Email {
            message_id: None,
            received_at: None,
            date: None,
            subject: Some(subject.into()),
            from: vec![Person {
                address: Some(from.into()),
            }],
            text: Some(text.into()),
            html: Some(html.into()),
        }
    }

    /// The items, and each order with its cents.
    type Read = (String, Vec<(String, i64)>);

    fn read(email: &Email) -> Result<Read, &'static str> {
        let found = purchases(email, "2026-03-02")?;
        let items = found.first().map(|p| p.description.clone());
        let orders = found.into_iter().map(|p| (p.order_number, p.amount_cents));
        Ok((items.unwrap_or_default(), orders.collect()))
    }

    #[test]
    fn an_order_is_read_from_whichever_part_still_says_it() {
        let order = |items: &str| {
            let number = "111-0000001-0000002".to_string();
            Ok((items.to_string(), vec![(number, -101_250)]))
        };
        let changed = "Hello from Amazon";
        for (subject, text, html, items) in [
            ("Ordered 1 item: Office", TEXT, "", "Office"),
            ("Ordered 1 item: Office", changed, HTML, "Office"),
            (
                "Ordered 3 items: Office, Pantry, and more",
                TEXT,
                HTML,
                "3 items: Office, Pantry, and more",
            ),
            (
                "Ordered: 2 Office and Pantry items",
                TEXT,
                "",
                "2 Office and Pantry items",
            ),
            ("Ordered: \"Blue pens...\"", TEXT, "", "\"Blue pens...\""),
            (
                "Ordered 3 items",
                TEXT,
                HTML,
                "Office & School, 2 Pantry items",
            ),
            (changed, TEXT, HTML, "Office & School, 2 Pantry items"),
            (changed, "", HTML, "Office & School, 2 Pantry items"),
        ] {
            let found = read(&email(ORDERS_FROM, subject, text, html));
            assert_eq!(
                found,
                order(items),
                "{subject}, {} + {}",
                text.len(),
                html.len()
            );
        }
        let rounded = TEXT.replace("1,012.5 USD", "12.339999999999998 USD");
        let found = read(&email(ORDERS_FROM, "Ordered 1 item: Office", &rounded, ""));
        assert_eq!(found.unwrap().1[0].1, -1_234);
    }

    #[test]
    fn the_body_words_its_items_in_two_ways() {
        for (line, items) in [
            ("1 item: Office Chairs", "Office Chairs"),
            ("1 Office Chairs item", "Office Chairs"),
            (
                "3 items: Office, Pantry, and more",
                "3 items: Office, Pantry, and more",
            ),
            ("2 Pantry items", "2 Pantry items"),
        ] {
            let html = format!("<div>{line}</div><div>Sam - TOWN, OR</div>");
            let found = read(&email(ORDERS_FROM, "Changed", TEXT, &html));
            assert_eq!(found.unwrap().0, items);
        }
    }

    #[test]
    fn a_shipment_is_read_the_same_way_from_its_own_sender() {
        let text = "Your package was shipped!\nOrder #\n111-0000001-0000002\nTrack package\n\
            Total\n12.5 USD\n";
        let html = "<p>Your package was shipped!</p><p>1 Office item</p>";
        for subject in ["Shipped 1 item: Office", "On its way"] {
            let sent = email("shipment-tracking@amazon.com", subject, text, html);
            let found = purchases(&sent, "2026-03-02").unwrap();
            assert_eq!(found.len(), 1, "{subject}");
            let p = &found[0];
            assert_eq!(
                (p.description.as_str(), p.amount_cents, p.shipped),
                ("Office", -1_250, true)
            );
        }
        let order = email(ORDERS_FROM, "Ordered 1 item: Office", TEXT, "");
        assert!(!purchases(&order, "2026-03-02").unwrap()[0].shipped);
    }

    #[test]
    fn two_orders_in_one_email_keep_their_own_totals() {
        let text = "Order # 111-0000001-0000001 Total Before Tax: $4.00 Grand Total: $5.00 \
            Order # 111-0000002-0000002 Grand Total: $7.10";
        let found = read(&email(ORDERS_FROM, "Ordered 2 items: Office", text, ""));
        let orders = [("111-0000001-0000001", -500), ("111-0000002-0000002", -710)];
        assert_eq!(found.unwrap().1, orders.map(|(n, c)| (n.to_string(), c)));
    }

    #[test]
    fn everything_but_an_order_or_a_shipment_is_skipped() {
        let nothing = Ok((String::new(), vec![]));
        for (from, subject) in [
            ("shipment-tracking@amazon.com", "Out for delivery: Office"),
            ("order-update@amazon.com", "Delivered 1 item: Office"),
            ("return@amazon.com", "Your refund for Office"),
            (
                "auto-confirm@amazon.com.shop.example",
                "Ordered 1 item: Office",
            ),
        ] {
            let found = read(&email(from, subject, TEXT, HTML));
            assert_eq!(found, nothing, "{from}");
        }
        let body = "Order # 111-0000001-0000001 Total 5.00 USD";
        let cancelled = email(ORDERS_FROM, "Your order was cancelled", body, "");
        assert_eq!(read(&cancelled), nothing);
    }

    #[test]
    fn an_order_that_no_part_explains_is_an_error() {
        for (subject, text, html) in [
            ("Ordered 1 item: Office", "Order # 111-0000001-0000001", ""),
            (
                "Ordered 1 item: Office",
                "Total 5.00 USD",
                "<p>Total 5.00 USD",
            ),
            ("Ordered 1 item: Office", "", ""),
            ("Ordered 2 items", TEXT, ""),
            ("Thank you", TEXT, ""),
        ] {
            let found = read(&email(ORDERS_FROM, subject, text, html));
            assert!(found.is_err(), "{subject}, {text}");
        }
    }

    #[test]
    fn html_cut_off_anywhere_gives_the_text_before_it() {
        for (at, _) in HTML.char_indices() {
            let read = html_text(&HTML[..at]).contains("$1,012.50");
            assert_eq!(read, at >= HTML.find("</p></body>").unwrap(), "{at}");
        }
        assert_eq!(html_text("a <b>b</b><i"), "a b");
        assert_eq!(html_text("1 < 2 &lt;b&gt;<br>3"), "1 < 2 <b>\n3");
    }
}
