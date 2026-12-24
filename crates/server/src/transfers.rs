//! Recognizing money that moves between the user's own accounts (docs/transactions.md).

use std::collections::{HashMap, HashSet};

/// How many days apart the two sides of a transfer may be.
const WINDOW_DAYS: i64 = 5;

/// What a transaction's own text and category say about it. The strongest of its reports counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Clue {
    Nothing,
    /// It may be a transfer, or a payment to someone else: it needs another side that may be too.
    Possible,
    /// It's a transfer, even if the other account isn't here.
    Sure,
    /// Money that changes form within one account, so there is no other side to look for.
    Within,
}

/// Cash that a brokerage account moves in and out of its money market fund.
const WITHIN: [&str; 2] = ["core account", "reinvestment"];
const SURE: [&str; 16] = [
    "credit card payment",
    "to checking",
    "to chk",
    "to savings",
    "to sav",
    "from checking",
    "from chk",
    "from savings",
    "from sav",
    "transferred to",
    "transferred from",
    // The user's own brokerage account.
    "fidelity investments",
    "fid bkg svc",
    "schwab brokerage",
    "td ameritrade",
    "vanguard buy",
];
const POSSIBLE: [&str; 11] = [
    "transfer",
    "xfer",
    "xfr",
    "payment",
    "pmt",
    "pymt",
    "autopay",
    "epay",
    "epayment",
    "deposit",
    "withdrawal",
];

pub fn clue(amount_cents: i64, raw_description: &str, plaid_category: Option<&str>) -> Clue {
    let words: Vec<_> = raw_description
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let text = format!(" {} ", words.join(" ").to_lowercase());
    let has = |phrase: &str| text.contains(&format!(" {phrase} "));
    let any = |phrases: &[&str]| phrases.iter().any(|p| has(p));

    let category = plaid_category.unwrap_or_default();
    let sure_category = category == "LOAN_PAYMENTS_CREDIT_CARD_PAYMENT"
        || category.starts_with("TRANSFER_")
            && (category.ends_with("_SAVINGS")
                || category.ends_with("_INVESTMENT_AND_RETIREMENT_FUNDS"));
    // A card's bill, as the bank that pays it and the card tell it. The other way round, the first is
    // cash back and the second a purchase.
    let bill = if amount_cents < 0 {
        has("credit crd")
    } else {
        has("payment") && has("thank")
    };
    if any(&WITHIN) {
        Clue::Within
    } else if bill || sure_category || any(&SURE) {
        Clue::Sure
    } else if category.starts_with("TRANSFER_") || any(&POSSIBLE) {
        Clue::Possible
    } else {
        Clue::Nothing
    }
}

pub struct Entry {
    /// Which account it's in.
    pub account: String,
    pub day: i64,
    pub amount_cents: i64,
    pub clue: Clue,
}

/// Which entries are transfers, and the other side of each if it's here.
///
/// The sides have opposite amounts, in two accounts, on days close together. When both have a clue,
/// as many as possible are paired, nearest first, so equal transfers in a row each get their own
/// other side. An entry without a clue is the other side of a sure one only if neither could belong
/// to another: a purchase and a refund often have opposite amounts too.
pub fn find(entries: &[Entry]) -> Vec<(bool, Option<usize>)> {
    let mut money_in: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if e.amount_cents > 0 && e.clue != Clue::Within {
            money_in.entry(e.amount_cents).or_default().push(i);
        }
    }
    // (days apart, out, in)
    let mut near = vec![];
    for (o, e) in entries.iter().enumerate() {
        if e.amount_cents >= 0 || e.clue == Clue::Within {
            continue;
        }
        for &i in money_in.get(&-e.amount_cents).into_iter().flatten() {
            let apart = (entries[i].day - e.day).abs();
            if apart <= WINDOW_DAYS && entries[i].account != e.account {
                near.push((apart, o, i));
            }
        }
    }
    near.sort_unstable();

    let mut other = vec![None; entries.len()];
    let mut choices: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(_, o, i) in &near {
        if entries[o].clue.min(entries[i].clue) == Clue::Nothing {
            continue;
        }
        choices.entry(o).or_default().push(i);
        if other[o].is_none() && other[i].is_none() {
            (other[o], other[i]) = (Some(i), Some(o));
        }
    }
    for &(_, o, _) in &near {
        if other[o].is_none() {
            make_room(o, &choices, &mut other, &mut HashSet::new());
        }
    }

    near.retain(|(_, o, i)| other[*o].is_none() && other[*i].is_none());
    let mut rivals: HashMap<usize, usize> = HashMap::new();
    for (_, o, i) in &near {
        *rivals.entry(*o).or_default() += 1;
        *rivals.entry(*i).or_default() += 1;
    }
    for (_, o, i) in near {
        let sure = entries[o].clue.max(entries[i].clue) == Clue::Sure;
        if sure && rivals[&o] == 1 && rivals[&i] == 1 {
            (other[o], other[i]) = (Some(i), Some(o));
        }
    }
    entries
        .iter()
        .zip(other)
        .map(|(e, other)| (other.is_some() || e.clue >= Clue::Sure, other))
        .collect()
}

/// Pair `out` by giving another entry that has its place a different one, if there is a way.
fn make_room(
    out: usize,
    choices: &HashMap<usize, Vec<usize>>,
    other: &mut [Option<usize>],
    tried: &mut HashSet<usize>,
) -> bool {
    for &i in choices.get(&out).into_iter().flatten() {
        if tried.insert(i) && other[i].is_none_or(|o| make_room(o, choices, other, tried)) {
            (other[out], other[i]) = (Some(i), Some(out));
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Account, day, amount, and the bank's text.
    fn paired(rows: &[(&str, i64, i64, &str)]) -> Vec<(bool, Option<usize>)> {
        let entries: Vec<_> = rows
            .iter()
            .map(|&(account, day, amount_cents, text)| Entry {
                account: account.into(),
                day,
                amount_cents,
                clue: clue(amount_cents, text, None),
            })
            .collect();
        find(&entries)
    }

    const NO: (bool, Option<usize>) = (false, None);
    const ALONE: (bool, Option<usize>) = (true, None);
    fn with(other: usize) -> (bool, Option<usize>) {
        (true, Some(other))
    }

    #[test]
    fn a_card_payment_is_a_transfer_with_or_without_the_other_account() {
        let bill = ("Checking", 12, -43_210, "TESTBANK CREDIT CRD AUTOPAY 123");
        let paid = ("Card", 10, 43_210, "AUTOMATIC PAYMENT - THANK");
        assert_eq!(paired(&[bill, paid]), [with(1), with(0)]);
        assert_eq!(paired(&[bill]), [ALONE]);
        assert_eq!(paired(&[paid]), [ALONE]);
        let cash_back = ("Checking", 10, 2_345, "TESTBANK CREDIT CRD RWRD");
        assert_eq!(paired(&[cash_back]), [NO]);
        let bought = ("Card", 10, -900, "THANK YOU PAYMENT KIOSK");
        assert_eq!(paired(&[bought]), [NO]);
    }

    #[test]
    fn words_that_may_mean_a_payment_to_someone_need_both_sides() {
        let sent = ("Checking", 10, -5_000, "Online Transfer 88");
        assert_eq!(paired(&[sent]), [NO]);
        let got = |day| ("Savings", day, 5_000, "DEPOSIT");
        assert_eq!(paired(&[sent, got(15)]), [with(1), with(0)]);
        assert_eq!(paired(&[sent, got(5)]), [with(1), with(0)]);
        assert_eq!(paired(&[sent, got(16)]), [NO, NO]);
        let same_account = ("Checking", 10, 5_000, "DEPOSIT");
        assert_eq!(paired(&[sent, same_account]), [NO, NO]);
        let shop = ("Card", 10, 5_000, "SHOP REFUND");
        assert_eq!(paired(&[sent, shop]), [NO, NO]);
    }

    #[test]
    fn a_purchase_and_a_refund_elsewhere_are_not_a_transfer() {
        let rows = [
            ("Checking", 10, -2_500, "BOOKSHOP"),
            ("Card", 10, 2_500, "SHOE STORE"),
        ];
        assert_eq!(paired(&rows), [NO, NO]);
    }

    #[test]
    fn equal_transfers_close_together_each_get_their_own_side() {
        // The nearest pair, days 14 and 14, would leave the first and the last without one.
        let rows = [
            ("Checking", 11, -100_000, "TRANSFER"),
            ("Checking", 14, -100_000, "TRANSFER"),
            ("Savings", 14, 100_000, "TRANSFER"),
            ("Savings", 18, 100_000, "TRANSFER"),
        ];
        assert_eq!(paired(&rows), [with(2), with(3), with(0), with(1)]);
        assert_eq!(paired(&rows[..3]), [NO, with(2), with(1)], "one is left");
    }

    #[test]
    fn a_side_without_a_clue_joins_a_sure_one_only_without_a_rival() {
        let saved = ("Checking", 10, -100_000, "TO SAVINGS - 0000");
        let got = ("Savings", 11, 100_000, "CREDIT 77");
        assert_eq!(paired(&[saved, got]), [with(1), with(0)]);
        let rival = ("Card", 9, 100_000, "TRAVEL CO");
        assert_eq!(paired(&[saved, got, rival]), [ALONE, NO, NO]);
    }

    #[test]
    fn a_brokerages_cash_sweep_has_no_other_side() {
        let rows = [
            (
                "Brokerage",
                10,
                3_000,
                "REDEMPTION FROM CORE ACCOUNT (CASH)",
            ),
            ("Card", 10, -3_000, "PHARMACY"),
        ];
        assert_eq!(paired(&rows), [ALONE, NO]);
    }

    #[test]
    fn plaids_category_counts_too() {
        let of = |category| clue(-5_000, "ACME 123", Some(category));
        assert_eq!(of("LOAN_PAYMENTS_CREDIT_CARD_PAYMENT"), Clue::Sure);
        assert_eq!(of("TRANSFER_OUT_SAVINGS"), Clue::Sure);
        assert_eq!(of("TRANSFER_OUT_ACCOUNT_TRANSFER"), Clue::Possible);
        assert_eq!(of("LOAN_PAYMENTS_MORTGAGE_PAYMENT"), Clue::Nothing);
    }
}
