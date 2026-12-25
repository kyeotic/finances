//! Reads Amazon's order emails (docs/transactions.md, "Notes from Amazon").

use crate::store::Purchase;
use crate::webhooks::Email;

/// What an email says was bought: one purchase for each order in it. Empty for an email that isn't
/// about a new order or shipment. `day` is the email's.
pub fn purchases(email: &Email, day: &str) -> Result<Vec<Purchase>, &'static str> {
    let from_amazon = email.from.iter().any(|p| {
        let address = p.address.as_deref().unwrap_or_default();
        address.to_lowercase().ends_with("@amazon.com")
    });
    let subject = email.subject.as_deref().unwrap_or_default().trim();
    let (shipped, items) = if let Some(items) = subject.strip_prefix("Ordered") {
        (false, items)
    } else if let Some(items) = subject.strip_prefix("Shipped") {
        (true, items)
    } else {
        return Ok(vec![]);
    };
    if !from_amazon {
        return Ok(vec![]);
    }
    // "Ordered 1 item: Office" or "Ordered 3 items: Office, Pantry, and more". Amazon changes this now
    // and then, and what follows the first word has said what was bought every time.
    let items = items.trim_start_matches([':', ' ']);
    let description = items.strip_prefix("1 item: ").unwrap_or(items);
    if description.is_empty() {
        return Err("no items in the subject");
    }

    let text = email.text.as_deref().unwrap_or_default();
    let mut orders: Vec<(usize, &str)> = vec![];
    for (at, number) in order_numbers(text) {
        if orders.iter().all(|(_, known)| *known != number) {
            orders.push((at, number));
        }
    }
    if orders.is_empty() {
        return Err("no order number");
    }
    let ends = orders.iter().skip(1).map(|(at, _)| *at);
    let found: Vec<_> = orders
        .iter()
        .zip(ends.chain([text.len()]))
        .filter_map(|(&(at, number), end)| {
            Some(Purchase {
                store: "amazon",
                order_number: number.into(),
                amount_cents: -total(&text[at..end])?,
                description: description.into(),
                day: day.into(),
                shipped,
            })
        })
        .collect();
    if found.is_empty() {
        return Err("no total");
    }
    Ok(found)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webhooks::Person;

    fn read(from: &str, subject: &str, text: &str) -> Result<Vec<Purchase>, &'static str> {
        let email = Email {
            message_id: None,
            received_at: None,
            date: None,
            subject: Some(subject.into()),
            from: vec![Person {
                address: Some(from.into()),
            }],
            text: Some(text.into()),
        };
        purchases(&email, "2026-03-02")
    }

    #[test]
    fn an_order_is_its_number_total_and_what_the_subject_says() {
        let ordered = "Sam, thanks for your order!\nOrdered\nShipped\n\nSam - TOWN, OR\n\
            Order #\n111-0000001-0000002\nView or edit order\n\
            https://www.amazon.com/your-orders/order-details?orderID=111-0000001-0000002&ref=x\n\
            Grand Total:\n1,012.5 USD\n";
        let found = read(
            "auto-confirm@amazon.com",
            "Ordered 1 item: Office & School",
            ordered,
        );
        let order = Purchase {
            store: "amazon",
            order_number: "111-0000001-0000002".into(),
            amount_cents: -101_250,
            description: "Office & School".into(),
            day: "2026-03-02".into(),
            shipped: false,
        };
        assert_eq!(found, Ok(vec![order]));

        let shipped = "Order # 111-0000001-0000002 Track package Total 12.339999999999998 USD View";
        let subject = "Shipped 3 items: Office, Pantry, and more";
        let found = read("Shipment-Tracking@amazon.com", subject, shipped).unwrap();
        assert_eq!((found[0].amount_cents, found[0].shipped), (-1_234, true));
        assert_eq!(found[0].description, "3 items: Office, Pantry, and more");

        for (subject, note) in [
            (
                "Ordered: 2 Office and Pantry items",
                "2 Office and Pantry items",
            ),
            ("Ordered: \"Blue pens...\"", "\"Blue pens...\""),
        ] {
            let found = read("auto-confirm@amazon.com", subject, ordered).unwrap();
            assert_eq!(found[0].description, note);
        }
    }

    #[test]
    fn two_orders_in_one_email_keep_their_own_totals() {
        let text = "Order # 111-0000001-0000001 Total Before Tax: $4.00 Grand Total: $5.00 \
            Order # 111-0000002-0000002 Grand Total: $7.10";
        let found = read("auto-confirm@amazon.com", "Ordered 2 items: Office", text).unwrap();
        let found: Vec<_> = found
            .iter()
            .map(|p| (p.order_number.as_str(), p.amount_cents))
            .collect();
        assert_eq!(
            found,
            [("111-0000001-0000001", -500), ("111-0000002-0000002", -710)]
        );
    }

    #[test]
    fn other_emails_are_nothing_and_an_unreadable_one_is_an_error() {
        let text = "Order # 111-0000001-0000001 Total 5.00 USD";
        let amazon = "order-update@amazon.com";
        assert_eq!(read(amazon, "Delivered 1 item: Office", text), Ok(vec![]));
        let other = "auto-confirm@amazon.com.shop.example";
        assert_eq!(read(other, "Ordered 1 item: Office", text), Ok(vec![]));
        for text in ["Order # 111-0000001-0000001", "Total 5.00 USD", ""] {
            assert!(read(amazon, "Ordered 1 item: Office", text).is_err());
        }
    }
}
