//! How much a funding adds to an envelope (docs/envelopes.md).

use finances_api::envelopes::{Frequency, Rule};
use time::util::days_in_month;
use time::{Date, Duration};

/// A deposit may come this many days late. One expected closer to a bill's day isn't counted on.
const LATE_DAYS: i64 = 3;

/// A bill may be paid this many days before its day.
const EARLY_DAYS: i64 = 10;

/// What a funding on the day `on` adds to an envelope that holds `balance`. `spent` says what was
/// spent from it after one day and until another.
pub fn amount(
    rule: &Rule,
    frequency: Frequency,
    on: Date,
    balance: i64,
    spent: impl Fn(Date, Date) -> i64,
) -> i64 {
    match rule {
        Rule::Fixed { cents, stop_cents } => match stop_cents {
            Some(stop) => (*cents).min(stop - balance).max(0),
            None => *cents,
        },
        Rule::ReadyBy {
            cents,
            due,
            repeat_months,
        } => {
            let Some(mut next) = parse(due).and_then(|due| due_from(due, *repeat_months, on))
            else {
                return 0;
            };
            // Once the bill is paid, the envelope is low because it did its job: save for the next one.
            let window = next - Duration::days(EARLY_DAYS);
            if let Some(months) = repeat_months
                && window < on
                && spent(window, on) * 2 >= *cents
            {
                next = due_from(
                    parse(due).unwrap_or(next),
                    Some(*months),
                    next + Duration::DAY,
                )
                .unwrap_or(next);
            }
            let missing = (cents - balance).max(0);
            let deposits = deposits_until(next, on, frequency);
            missing.div_euclid(deposits) + i64::from(missing % deposits > 0)
        }
    }
}

/// The deposits to count on from `on`, which is one, until `due`.
fn deposits_until(due: Date, on: Date, frequency: Frequency) -> i64 {
    let days = ((due - on).whole_days() - LATE_DAYS).max(0);
    1 + (days as f64 / frequency.days()) as i64
}

/// The first of the days of `due` that isn't before `on`. `None` if it was once, and is over.
fn due_from(due: Date, repeat_months: Option<u32>, on: Date) -> Option<Date> {
    if due >= on {
        return Some(due);
    }
    let step = repeat_months.filter(|m| *m > 0)?;
    // Counted from the first one each time, so that the 31st comes back after a shorter month.
    (1..)
        .map(|n| add_months(due, n * step))
        .find(|d| d.is_none_or(|d| d >= on))?
}

fn add_months(date: Date, months: u32) -> Option<Date> {
    let month = i64::from(date.year()) * 12 + i64::from(u8::from(date.month())) - 1;
    let month = month + i64::from(months);
    let year = i32::try_from(month.div_euclid(12)).ok()?;
    let month = time::Month::try_from(month.rem_euclid(12) as u8 + 1).ok()?;
    let day = date.day().min(days_in_month(month, year));
    Date::from_calendar_date(year, month, day).ok()
}

/// When the deposit after the one on `last` is expected.
pub fn expected_after(last: Date, frequency: Frequency) -> Date {
    last + Duration::days(frequency.days().round() as i64)
}

/// `YYYY-MM-DD`.
pub fn parse(date: &str) -> Option<Date> {
    let format = time::macros::format_description!("[year]-[month]-[day]");
    Date::parse(date, format).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Frequency::{EveryTwoWeeks, Monthly, TwiceAMonth};

    fn date(d: &str) -> Date {
        parse(d).unwrap()
    }

    fn by(due: &str, repeat_months: Option<u32>) -> Rule {
        Rule::ReadyBy {
            cents: 60_000,
            due: due.into(),
            repeat_months,
        }
    }

    #[test]
    fn a_fixed_amount_stops_at_its_balance() {
        let add = |balance, stop_cents| {
            let rule = Rule::Fixed {
                cents: 5_000,
                stop_cents,
            };
            amount(&rule, Monthly, date("2027-01-04"), balance, |_, _| 0)
        };
        assert_eq!(add(99_000, None), 5_000);
        assert_eq!(add(98_000, Some(100_000)), 2_000);
        assert_eq!(add(100_000, Some(100_000)), 0);
        assert_eq!(add(120_000, Some(100_000)), 0, "nothing is taken out");
        assert_eq!(add(-2_000, Some(100_000)), 5_000);
    }

    #[test]
    fn a_bill_is_spread_over_the_deposits_before_it() {
        let add = |rule: &Rule, frequency, on, balance| {
            amount(rule, frequency, date(on), balance, |_, _| 0)
        };
        let june = by("2027-06-01", None);
        // Jan 1, 15, 29, Feb 12, 26, Mar 12, 26, Apr 9, 23, May 7 and 21: $450 over 11, rounded up.
        assert_eq!(add(&june, EveryTwoWeeks, "2027-01-01", 15_000), 4_091);
        // The one expected on May 31 may be late, so May 17 brings it all.
        assert_eq!(add(&june, EveryTwoWeeks, "2027-05-17", 15_000), 45_000);
        assert_eq!(add(&june, EveryTwoWeeks, "2027-05-14", 15_000), 22_500);
        assert_eq!(add(&june, TwiceAMonth, "2027-05-05", 0), 30_000);
        assert_eq!(add(&june, Monthly, "2027-06-01", 0), 60_000, "on its day");
        assert_eq!(add(&june, Monthly, "2027-06-02", 0), 0, "it's over");
        assert_eq!(add(&june, Monthly, "2027-01-01", 70_000), 0);
    }

    #[test]
    fn a_bill_repeats_on_its_day() {
        let next = |due, months, on| due_from(date(due), Some(months), date(on)).unwrap();
        assert_eq!(next("2027-01-31", 1, "2027-02-01"), date("2027-02-28"));
        assert_eq!(next("2027-01-31", 1, "2027-03-01"), date("2027-03-31"));
        assert_eq!(next("2027-11-15", 3, "2027-11-16"), date("2028-02-15"));
        assert_eq!(next("2027-03-01", 12, "2026-01-01"), date("2027-03-01"));
    }

    #[test]
    fn a_bill_paid_early_isnt_saved_for_again() {
        let rent = by("2027-01-01", Some(1));
        // Due February 1, paid January 28 or not yet.
        let add = |paid: i64| {
            let on = date("2027-01-29");
            amount(&rent, TwiceAMonth, on, 60_000 - paid, |from, to| {
                assert_eq!((from, to), (date("2027-01-22"), on));
                paid
            })
        };
        assert_eq!(add(0), 0);
        assert_eq!(add(60_000), 30_000, "half of March's");
        assert_eq!(add(10_000), 10_000, "something small, so it's topped up");
        // Paid late, it counts for the one that was due.
        let late = amount(&rent, Monthly, date("2027-02-04"), 0, |_, _| 60_000);
        assert_eq!(late, 60_000);
    }
}
