//! Recognizing a transaction that another source already reported (docs/transactions.md).

use std::collections::{HashMap, HashSet};

/// How far apart two sources' dates for one transaction may be.
pub const WINDOW_DAYS: i64 = 5;
/// How long a pending transaction may take to settle, such as over a long weekend.
pub const PENDING_DAYS: i64 = 8;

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
    assign(near, new.len())
}

/// For each of `new`, which of `withdrawn` it is: pending transactions that the same source took back at
/// the same time. For when the source doesn't say that one replaces the other.
///
/// The text must be the same and the dates close. The amount may have grown by up to half, as a tip does,
/// if the two are each other's only candidate. Equal amounts go first, nearest date first.
pub fn settled(new: &[Entry], withdrawn: &[Entry]) -> Vec<Option<usize>> {
    let mut near = vec![];
    for (n, e) in new.iter().enumerate() {
        for (o, w) in withdrawn.iter().enumerate() {
            let apart = (w.day - e.day).abs();
            let (now, was) = (e.amount_cents.abs(), w.amount_cents.abs());
            if apart <= PENDING_DAYS
                && e.amount_cents.signum() == w.amount_cents.signum()
                && (was..=was + was / 2).contains(&now)
                && e.texts.iter().any(|t| w.texts.contains(t))
            {
                near.push((apart, n, o, now == was));
            }
        }
    }
    assign(near, new.len())
}

/// Whether a new charge may be the same purchase as a `withdrawn` one, though the amount says otherwise: a gas
/// pump or a hotel first holds another amount than it charges.
pub fn same_purchase(new: &Entry, withdrawn: &Entry) -> bool {
    (withdrawn.day - new.day).abs() <= PENDING_DAYS
        && new.texts.iter().any(|t| withdrawn.texts.contains(t))
}

/// Pick from candidates: (days apart, new, old, whether it's a clear match). The clear ones go first,
/// nearest date first. The others only count without a rival.
fn assign(mut near: Vec<(i64, usize, usize, bool)>, new: usize) -> Vec<Option<usize>> {
    near.sort_unstable();
    let mut found = vec![None; new];
    let mut used = HashSet::new();
    for &(_, n, o, clear) in &near {
        if clear && found[n].is_none() && !used.contains(&o) {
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

    #[test]
    fn a_settled_charge_may_have_a_tip() {
        let was = [e(10, -2000, "DINER")];
        for (cents, found) in [
            (-1999, None),
            (-2000, Some(0)),
            (-3000, Some(0)),
            (-3001, None),
            (2400, None),
        ] {
            assert_eq!(settled(&[e(12, cents, "Diner")], &was), [found], "{cents}");
        }
        assert_eq!(settled(&[e(18, -2400, "DINER")], &was), [Some(0)]);
        assert_eq!(settled(&[e(19, -2400, "DINER")], &was), [None], "too late");
        assert_eq!(settled(&[e(10, -2000, "HOTEL")], &was), [None]);

        // The equal amount is clear, which leaves the tip a single candidate.
        let was = [e(10, -2000, "DINER"), e(11, -2100, "DINER")];
        let now = [e(12, -2400, "DINER"), e(12, -2100, "DINER")];
        assert_eq!(settled(&now, &was), [Some(0), Some(1)]);
        assert_eq!(settled(&now[..1], &was), [None], "it could be either");
    }
}
