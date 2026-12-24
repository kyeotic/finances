//! Recognizing a transaction that another source already reported (docs/transactions.md).

use std::collections::{HashMap, HashSet};

/// How far apart two sources' dates for one transaction may be.
pub const WINDOW_DAYS: i64 = 5;

/// What there is to compare, within one account.
pub struct Entry {
    pub day: i64,
    pub amount_cents: i64,
    /// The bank's text, [`normalized`]. More than one when several sources reported it.
    pub texts: Vec<String>,
}

pub fn normalized(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// For each of `new`, which of `old` is the same transaction. Each `old` is used once, so two equal
/// purchases stay two.
///
/// Amounts must be equal and dates close. The bank's text decides, nearest date first. When the text
/// differs, the two must be each other's only candidate; otherwise it's left for the user.
pub fn pair(new: &[Entry], old: &[Entry]) -> Vec<Option<usize>> {
    let mut by_amount: HashMap<i64, Vec<usize>> = HashMap::new();
    for (o, e) in old.iter().enumerate() {
        by_amount.entry(e.amount_cents).or_default().push(o);
    }
    // (days apart, new, old, whether the text is the same)
    let mut near = vec![];
    for (n, e) in new.iter().enumerate() {
        for &o in by_amount.get(&e.amount_cents).into_iter().flatten() {
            let apart = (old[o].day - e.day).abs();
            if apart <= WINDOW_DAYS {
                let same_text = e.texts.iter().any(|t| old[o].texts.contains(t));
                near.push((apart, n, o, same_text));
            }
        }
    }
    near.sort_unstable();

    let mut found = vec![None; new.len()];
    let mut used = HashSet::new();
    for &(_, n, o, same_text) in &near {
        if same_text && found[n].is_none() && !used.contains(&o) {
            found[n] = Some(o);
            used.insert(o);
        }
    }
    near.retain(|(_, n, o, _)| found[*n].is_none() && !used.contains(o));
    let (mut of_new, mut of_old) = (HashMap::new(), HashMap::new());
    for (_, n, o, _) in &near {
        *of_new.entry(*n).or_insert(0) += 1;
        *of_old.entry(*o).or_insert(0) += 1;
    }
    for (_, n, o, _) in near {
        if of_new[&n] == 1 && of_old[&o] == 1 {
            found[n] = Some(o);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(day: i64, amount_cents: i64, text: &str) -> Entry {
        Entry {
            day,
            amount_cents,
            texts: vec![normalized(text)],
        }
    }

    #[test]
    fn the_same_text_wins_over_a_nearer_date() {
        let old = [e(10, -500, "CAFE  ONE"), e(12, -500, "Cafe Two")];
        let new = [e(12, -500, "cafe one"), e(13, -500, "CAFE TWO")];
        assert_eq!(pair(&new, &old), [Some(0), Some(1)]);
    }

    #[test]
    fn equal_purchases_pair_one_to_one() {
        let old = [e(10, -250, "BUS"), e(10, -250, "BUS")];
        let new = [e(10, -250, "BUS"), e(10, -250, "BUS"), e(10, -250, "BUS")];
        assert_eq!(pair(&new, &old), [Some(0), Some(1), None]);
    }

    #[test]
    fn other_text_pairs_only_without_a_rival() {
        let old = [e(10, -999, "STREAMCO 123")];
        assert_eq!(pair(&[e(11, -999, "StreamCo")], &old), [Some(0)]);
        let rivals = [e(11, -999, "StreamCo"), e(9, -999, "Bookshop")];
        assert_eq!(pair(&rivals, &old), [None, None]);
        let old = [e(10, -999, "STREAMCO 123"), e(12, -999, "BOOKS 9")];
        assert_eq!(pair(&[e(11, -999, "StreamCo")], &old), [None]);
    }

    #[test]
    fn amount_sign_and_window_must_fit() {
        let old = [e(10, -999, "SHOP")];
        assert_eq!(pair(&[e(10, 999, "SHOP")], &old), [None], "a refund");
        assert_eq!(pair(&[e(15, -999, "SHOP")], &old), [Some(0)]);
        assert_eq!(pair(&[e(16, -999, "SHOP")], &old), [None]);
    }
}
