//! How much a funding adds to an envelope (docs/envelopes.md).

use finances_api::envelopes::{Deposit, ExpectedDeposit, Frequency, Nothing, Repeat, Rule, Target};
use time::util::days_in_month;
use time::{Date, Duration};

/// A deposit may come this many days late. One expected closer to a bill's day isn't counted on.
const LATE_DAYS: i64 = 3;

/// So many of a payer's latest deposits say what's usual.
pub const USUAL_OF: usize = 10;

/// A deposit is unusual if it's further from the average than the standard deviation times this.
const UNUSUAL: f64 = 1.2;

/// So many of the usual deposits make up the average that the next one should be.
const AVERAGE_OF: usize = 3;

/// How large the deposit after these should be. They are a payer's last `USUAL_OF`, the latest first.
pub fn next_deposit(deposits: &[Deposit]) -> Option<ExpectedDeposit> {
    let count = deposits.len() as f64;
    let mean = deposits.iter().map(|d| d.cents).sum::<i64>() as f64 / count;
    let off = |d: &Deposit| (d.cents as f64 - mean).abs();
    let squares: f64 = deposits.iter().map(|d| off(d).powi(2)).sum();
    // Of a sample. One deposit has none, and is usual.
    let deviation = (squares / (count - 1.0).max(1.0)).sqrt();
    let (mut usual, mut left_out) = (vec![], vec![]);
    for d in deposits {
        if usual.len() == AVERAGE_OF {
            break;
        }
        if off(d) > deviation * UNUSUAL {
            left_out.push(d.clone());
        } else {
            usual.push(d.cents);
        }
    }
    let average = usual.iter().sum::<i64>() as f64 / usual.len() as f64;
    (!usual.is_empty()).then(|| ExpectedDeposit {
        cents: average.round() as i64,
        count: usual.len(),
        left_out,
    })
}

/// What a funding on the day `on` adds to an envelope that holds `balance`, or with `Rule::Total` to
/// one that got that much. An amount is more than zero.
pub fn amount(
    rule: &Rule,
    target: Option<&Target>,
    frequency: Frequency,
    on: Date,
    balance: i64,
) -> Result<i64, Nothing> {
    let ready_by = || target.map_or(Err(Nothing::Over), |t| share(t, frequency, on, balance));
    let each_time = || target.and_then(|t| t.each_time(frequency));
    let (add, stop) = match rule {
        Rule::Fixed { stop_cents } => (each_time().ok_or(Nothing::Over)?, *stop_cents),
        Rule::ReadyBy | Rule::Total { .. } => (ready_by()?, None),
        Rule::CatchUp { stop_cents } => (
            ready_by().unwrap_or(0).max(each_time().unwrap_or(0)),
            *stop_cents,
        ),
    };
    let add = stop.map_or(add, |stop| add.min(stop - balance));
    if add > 0 {
        Ok(add)
    } else {
        Err(Nothing::Stopped)
    }
}

/// The part of what's missing from the target that brings it there in time.
fn share(target: &Target, frequency: Frequency, on: Date, balance: i64) -> Result<i64, Nothing> {
    let due = saves_for(target, on).ok_or(Nothing::Over)?;
    let missing = target.cents - balance;
    if missing <= 0 {
        return Err(Nothing::Reached);
    }
    let deposits = deposits_until(due, on, frequency);
    Ok(missing / deposits + i64::from(missing % deposits > 0))
}

/// The target's day that a funding on `on` saves for. `None` if it was once, and is over.
pub fn saves_for(target: &Target, on: Date) -> Option<Date> {
    due_from(parse(target.due.as_deref()?)?, target.repeat, on)
}

/// The deposits to count on from `on`, which is one, until `due`.
fn deposits_until(due: Date, on: Date, frequency: Frequency) -> i64 {
    let days = ((due - on).whole_days() - LATE_DAYS).max(0);
    1 + (days as f64 / frequency.days()) as i64
}

/// The first of the days of `due` that isn't before `on`. `None` if it was once, and is over.
pub fn due_from(due: Date, repeat: Option<Repeat>, on: Date) -> Option<Date> {
    if due >= on {
        return Some(due);
    }
    match repeat? {
        Repeat::Weeks(n) => {
            let step = i64::from(n) * 7;
            let late = (on - due).whole_days();
            (step > 0).then(|| due + Duration::days((late + step - 1) / step * step))
        }
        // Counted from the first one each time, so that the 31st comes back after a shorter month.
        Repeat::Months(n) => (1..)
            .take_while(|_| n > 0)
            .map(|i| add_months(due, i * n))
            .find(|d| d.is_none_or(|d| d >= on))?,
    }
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
    use Repeat::{Months, Weeks};

    fn date(d: &str) -> Date {
        parse(d).unwrap()
    }

    /// $600 by `due`.
    fn by(due: &str, repeat: Option<Repeat>) -> Target {
        Target {
            cents: 60_000,
            due: Some(due.into()),
            repeat,
        }
    }

    #[test]
    fn a_fixed_amount_assumes_an_empty_envelope() {
        let mortgage = by("2027-02-01", Some(Months(1)));
        let add = |target: &Target, balance, stop_cents| {
            let rule = Rule::Fixed { stop_cents };
            let on = date("2027-01-29");
            amount(&rule, Some(target), TwiceAMonth, on, balance)
        };
        // Paid early, not paid yet, paid with too little in it, or with more than enough.
        for balance in [0, 60_000, -20_000, 90_000] {
            assert_eq!(add(&mortgage, balance, None), Ok(30_000), "{balance}");
        }
        let quarterly = by("2027-02-01", Some(Months(3)));
        assert_eq!(add(&quarterly, 0, None), Ok(10_000));
        assert_eq!(add(&mortgage, 98_000, Some(100_000)), Ok(2_000));
        assert_eq!(
            add(&mortgage, 120_000, Some(100_000)),
            Err(Nothing::Stopped),
            "nothing is taken out"
        );
    }

    #[test]
    fn a_bill_is_spread_over_the_deposits_before_it() {
        let june = by("2027-06-01", None);
        let add = |frequency, on, balance| {
            let target = Some(&june);
            amount(&Rule::ReadyBy, target, frequency, date(on), balance)
        };
        // Jan 1, 15, 29, Feb 12, 26, Mar 12, 26, Apr 9, 23, May 7 and 21: $450 over 11, rounded up.
        assert_eq!(add(EveryTwoWeeks, "2027-01-01", 15_000), Ok(4_091));
        // The one expected on May 31 may be late, so May 17 brings it all.
        assert_eq!(add(EveryTwoWeeks, "2027-05-17", 15_000), Ok(45_000));
        assert_eq!(add(EveryTwoWeeks, "2027-05-14", 15_000), Ok(22_500));
        assert_eq!(add(TwiceAMonth, "2027-05-05", 0), Ok(30_000));
        assert_eq!(add(Monthly, "2027-06-01", 0), Ok(60_000), "on its day");
        assert_eq!(add(Monthly, "2027-06-02", 0), Err(Nothing::Over));
        assert_eq!(add(Monthly, "2027-01-01", 70_000), Err(Nothing::Reached));
        // Last week's bill was paid on its day. That says nothing about this week's.
        let weekly = by("2027-01-08", Some(Weeks(1)));
        let on = date("2027-01-11");
        let next = amount(&Rule::ReadyBy, Some(&weekly), Frequency::Weekly, on, 0);
        assert_eq!(next, Ok(60_000));
    }

    #[test]
    fn catching_up_is_steady_until_the_envelope_is_behind() {
        let groceries = by("2027-02-01", Some(Months(1)));
        let add = |on, balance, stop_cents| {
            let rule = Rule::CatchUp { stop_cents };
            amount(&rule, Some(&groceries), TwiceAMonth, date(on), balance)
        };
        assert_eq!(add("2027-01-05", 0, None), Ok(30_000));
        assert_eq!(add("2027-01-05", 45_000, None), Ok(30_000), "ahead");
        assert_eq!(
            add("2027-01-05", 90_000, None),
            Ok(30_000),
            "past the target"
        );
        assert_eq!(add("2027-01-20", 30_000, None), Ok(30_000));
        assert_eq!(add("2027-01-20", 10_000, None), Ok(50_000), "spent early");
        assert_eq!(add("2027-01-29", 25_000, None), Ok(35_000), "just before");
        assert_eq!(add("2027-01-05", 45_000, Some(60_000)), Ok(15_000));
        // Every other Friday, a little less than twice a month.
        let club = by("2027-01-08", Some(Weeks(2)));
        assert_eq!(club.each_time(EveryTwoWeeks), Some(60_000));
        assert_eq!(club.each_time(TwiceAMonth), Some(65_224));
        assert_eq!(by("2027-01-08", None).each_time(Monthly), None);
    }

    #[test]
    fn the_next_deposit_is_the_average_without_unusual_ones() {
        let next = |cents: &[i64]| {
            let of = |cents: &i64| Deposit {
                date: "2027-01-01".into(),
                cents: *cents,
            };
            let next = next_deposit(&cents.iter().map(of).collect::<Vec<_>>())?;
            let left_out: Vec<_> = next.left_out.iter().map(|d| d.cents).collect();
            Some((next.cents, next.count, left_out))
        };
        let (a, b) = (200_000, 190_000);
        assert_eq!(next(&[]), None);
        assert_eq!(next(&[a]), Some((a, 1, vec![])));
        assert_eq!(next(&[a, b]), Some((195_000, 2, vec![])));
        assert_eq!(next(&[a, a, a, b]), Some((a, 3, vec![])));
        let usual = Some((196_667, 3, vec![]));
        assert_eq!(next(&[a, b, a, b, a, b, a, b, a, b]), usual);
        assert_eq!(next(&[a, b, a, 410_000, a, b, a, b, a, b]), usual);
        for unusual in [410_000, 20_000] {
            let all = [a, unusual, b, a, b, a, b, a, b, a];
            assert_eq!(next(&all), Some((196_667, 3, vec![unusual])));
        }
        // A raise counts from its fourth deposit.
        let raise = 220_000;
        let third = [raise, raise, raise, a, a, a, a, a, a, a];
        assert_eq!(next(&third), Some((a, 3, vec![raise; 3])));
        let fourth = [raise, raise, raise, raise, a, a, a, a, a, a];
        assert_eq!(next(&fourth), Some((raise, 3, vec![])));
    }

    #[test]
    fn a_bill_repeats_on_its_day() {
        let next = |due, repeat, on| due_from(date(due), Some(repeat), date(on)).unwrap();
        assert_eq!(
            next("2027-01-31", Months(1), "2027-02-01"),
            date("2027-02-28")
        );
        assert_eq!(
            next("2027-01-31", Months(1), "2027-03-01"),
            date("2027-03-31")
        );
        assert_eq!(
            next("2027-11-15", Months(3), "2027-11-16"),
            date("2028-02-15")
        );
        assert_eq!(
            next("2027-03-01", Months(12), "2026-01-01"),
            date("2027-03-01")
        );
        assert_eq!(
            next("2027-01-08", Weeks(2), "2027-01-22"),
            date("2027-01-22")
        );
        assert_eq!(
            next("2027-01-08", Weeks(2), "2027-01-23"),
            date("2027-02-05")
        );
    }
}
