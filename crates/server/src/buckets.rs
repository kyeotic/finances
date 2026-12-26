//! The buckets that `crates/ui/src/beacon-buckets.js` saves from Beacon Budget's web app
//! (docs/envelopes.md). An error never says what's in the file.

use crate::funding::steady;
use anyhow::{Context, Result, ensure};
use finances_api::envelopes::{Frequency, Repeat, Rule, Target};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

#[derive(Deserialize)]
struct File {
    buckets: Vec<Raw>,
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    id: String,
    name: Option<String>,
    emoji: Option<String>,
    color: Option<String>,
}

#[derive(Deserialize)]
struct Raw {
    name: String,
    kind: Option<String>,
    bucket_group_id: Option<String>,
    paused: Option<bool>,
    /// Beacon has amounts as numbers and as text.
    target_amount: Value,
    current_amount: Value,
    balance_cap: Value,
    /// An RRULE, or `FREQ=ONCE`.
    schedule: Option<String>,
    schedule_date: Option<String>,
    schedule_next_date: Option<String>,
    funding_schedule_id: Option<String>,
    contribution: Option<String>,
    merchants: Option<Vec<String>>,
    categories: Vec<String>,
}

/// A bucket in KyFy's terms. Merchants and categories are Beacon's names.
pub struct Bucket {
    pub name: String,
    pub group: Option<String>,
    pub color: Option<String>,
    pub vault: bool,
    pub balance_cents: i64,
    pub target: Option<Target>,
    pub rule: Option<Rule>,
    pub categories: Vec<String>,
    pub merchants: Vec<String>,
    pub problems: Vec<String>,
}

/// Read the file for a user whose income comes with this frequency, and whose clock is `behind`
/// minutes behind UTC.
pub fn read(file: &[u8], frequency: Frequency, behind: i64) -> Result<Vec<Bucket>> {
    let file: File =
        serde_json::from_slice(file).context("this isn't a file of buckets from Beacon")?;
    ensure!(!file.buckets.is_empty(), "this file has no buckets");
    let groups: HashMap<&str, &Group> = file.groups.iter().map(|g| (g.id.as_str(), g)).collect();
    Ok(file
        .buckets
        .iter()
        // The money that is in none.
        .filter(|b| b.kind.as_deref() != Some("fts"))
        .map(|b| {
            let group = b.bucket_group_id.as_deref().and_then(|id| groups.get(id));
            bucket(b, group.copied(), frequency, behind)
        })
        .collect())
}

fn bucket(b: &Raw, group: Option<&Group>, frequency: Frequency, behind: i64) -> Bucket {
    let mut problems = vec![];
    let vault = b.kind.as_deref() == Some("vault");
    let due = [&b.schedule_next_date, &b.schedule_date]
        .into_iter()
        .find_map(|at| day(at.as_deref()?, behind));
    let rule = b.schedule.as_deref().unwrap_or("");
    let repeat = repeat(rule);
    if due.is_some() && repeat.is_none() && !rule.contains("FREQ=ONCE") {
        problems.push(
            "KyFy can't repeat its day the way Beacon does. Set the one after this yourself."
                .into(),
        );
    }
    let target = cents(&b.target_amount)
        .filter(|cents| *cents > 0 && !vault)
        .map(|cents| Target {
            cents,
            repeat: repeat.filter(|_| due.is_some()),
            due,
        });
    let funded = b.funding_schedule_id.is_some() && !vault;
    let paused = b.paused == Some(true);
    let stop_cents = cents(&b.balance_cap).filter(|cents| *cents > 0);
    let rule = target.as_ref().filter(|_| funded && !paused).and_then(|t| {
        t.due.as_ref()?;
        let steady = steady(t, frequency);
        match (b.contribution.as_deref(), steady) {
            (Some("static"), Some(cents)) => Some(Rule::Fixed { cents, stop_cents }),
            (Some("static"), None) => None,
            // Without a next time, there is nothing to go on for once the target is reached.
            (Some("reach"), _) | (_, None) => Some(Rule::ReadyBy),
            _ => Some(Rule::CatchUp { stop_cents }),
        }
    });
    if funded && paused {
        problems.push("It's paused in Beacon, so nothing funds it.".into());
    } else if funded && rule.is_none() {
        problems.push("KyFy can't tell how much to add. Set its funding yourself.".into());
    }
    let named = group.and_then(|g| Some((g, g.name.as_deref()?.trim())));
    Bucket {
        name: b.name.trim().into(),
        group: named.map(|(g, name)| match g.emoji.as_deref().map(str::trim) {
            Some(emoji) if !emoji.is_empty() => format!("{emoji} {name}"),
            _ => name.into(),
        }),
        color: named.and_then(|(g, _)| color(g.color.as_deref()?)),
        vault,
        balance_cents: cents(&b.current_amount).unwrap_or(0),
        target,
        rule,
        categories: b.categories.clone(),
        merchants: b.merchants.clone().unwrap_or_default(),
        problems,
    }
}

/// Beacon's colors are `#aarrggbb`, with the opacity first.
fn color(text: &str) -> Option<String> {
    let hex = text.strip_prefix('#')?;
    let hex = if hex.len() == 8 { hex.get(2..)? } else { hex };
    Some(format!("#{hex}")).filter(|color| is_color(color))
}

/// `#rrggbb`.
pub fn is_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn cents(amount: &Value) -> Option<i64> {
    let dollars = match amount {
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        other => other.as_f64()?,
    };
    dollars
        .is_finite()
        .then(|| (dollars * 100.0).round() as i64)
}

/// The user's day at that time. Beacon stores a day as its evening in UTC, which is often the next.
fn day(at: &str, behind: i64) -> Option<String> {
    let at = OffsetDateTime::parse(at, &Rfc3339).ok()?;
    let there = at.checked_sub(Duration::minutes(behind))?;
    Some(there.date().to_string())
}

fn repeat(rule: &str) -> Option<Repeat> {
    let rule = rule.trim_start_matches("RRULE:");
    let parts: HashMap<&str, &str> = rule.split(';').filter_map(|p| p.split_once('=')).collect();
    let every = parts.get("INTERVAL").map_or(Some(1), |n| n.parse().ok())?;
    // On two days, it isn't simply every so often.
    let twice = |part| {
        parts
            .get(part)
            .is_some_and(|days: &&str| days.contains(','))
    };
    if every == 0 || twice("BYMONTHDAY") || twice("BYDAY") || twice("BYMONTH") {
        return None;
    }
    match (*parts.get("FREQ")?, parts.get("BYWEEKNO")) {
        ("MONTHLY", None) => Some(Repeat::Months(every)),
        ("YEARLY", None) => Some(Repeat::Months(every.checked_mul(12)?)),
        ("WEEKLY", None) => Some(Repeat::Weeks(every)),
        // "Every other Friday" is a list of half of the year's weeks.
        ("WEEKLY", Some(weeks)) => {
            let weeks: Vec<u32> = weeks
                .split(',')
                .map(|w| w.parse().ok())
                .collect::<Option<_>>()?;
            let step = weeks.get(1)?.checked_sub(weeks[0])?;
            let even = weeks
                .windows(2)
                .all(|w| w[1].checked_sub(w[0]) == Some(step));
            (even && step > 0 && weeks.len() as u32 >= 52 / step).then_some(Repeat::Weeks(step))
        }
        _ => None,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// A bucket as the script saves it, with these fields instead of the usual ones.
    pub fn saved(name: &str, fields: Value) -> Value {
        let mut bucket = json!({
            "id": name, "name": name, "kind": "expense", "bucket_group_id": null, "paused": false,
            "target_amount": "0", "current_amount": "0", "balance_cap": null,
            "schedule": "", "schedule_date": null, "schedule_next_date": null,
            "funding_schedule_id": null, "contribution": "overfund", "merchants": [], "categories": [],
        });
        let all = bucket.as_object_mut().unwrap();
        all.extend(fields.as_object().unwrap().clone());
        bucket
    }

    pub fn file(buckets: Vec<Value>) -> Vec<u8> {
        let groups = json!([{"id": "g", "name": "Home", "emoji": "🏡", "color": "#ffaabb01"}]);
        json!({"buckets": buckets, "groups": groups})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn a_bucket_becomes_a_target_and_a_rule() {
        let on = |contribution, schedule: &str, more: Value| {
            let mut fields = json!({
                "target_amount": 90, "funding_schedule_id": "s", "contribution": contribution,
                "schedule": schedule, "schedule_date": "2027-01-10T00:00:00+00:00",
                "schedule_next_date": "2027-03-16T00:00:00+00:00",
            });
            let more = more.as_object().unwrap().clone();
            fields.as_object_mut().unwrap().extend(more);
            let file = file(vec![saved("x", fields)]);
            read(&file, Frequency::TwiceAMonth, 480).unwrap().remove(0)
        };
        let monthly = "RRULE:FREQ=MONTHLY;INTERVAL=1;BYMONTHDAY=15";
        let b = on("reach", monthly, json!({}));
        assert_eq!(b.rule, Some(Rule::ReadyBy));
        let target = Target {
            cents: 9_000,
            due: Some("2027-03-15".into()),
            repeat: Some(Repeat::Months(1)),
        };
        assert_eq!(b.target, Some(target), "the evening before, for the user");

        let b = on("static", "FREQ=MONTHLY;INTERVAL=3;BYMONTHDAY=15", json!({}));
        let fixed = |cents, stop_cents| Some(Rule::Fixed { cents, stop_cents });
        assert_eq!(b.rule, fixed(1_500, None), "six deposits");
        let b = on("static", monthly, json!({"balance_cap": "200.5"}));
        assert_eq!(b.rule, fixed(4_500, Some(20_050)));
        let b = on("overfund", "FREQ=YEARLY;BYMONTH=3;BYMONTHDAY=15", json!({}));
        assert_eq!(b.rule, Some(Rule::CatchUp { stop_cents: None }));
        assert_eq!(b.target.unwrap().repeat, Some(Repeat::Months(12)));

        let once = json!({"schedule_next_date": null});
        let b = on("overfund", "FREQ=ONCE", once);
        assert_eq!(b.rule, Some(Rule::ReadyBy));
        assert_eq!(b.target.unwrap().due.as_deref(), Some("2027-01-09"));
        assert!(b.problems.is_empty());

        let b = on("reach", monthly, json!({"paused": true}));
        assert_eq!((b.rule, b.problems.len()), (None, 1));
        let b = on("reach", monthly, json!({"target_amount": "0"}));
        assert_eq!((b.rule, b.target, b.problems.len()), (None, None, 1));
        let b = on("reach", monthly, json!({"funding_schedule_id": null}));
        assert_eq!((b.rule, b.problems.len()), (None, 0));
        let b = on("reach", monthly, json!({"kind": "vault"}));
        assert_eq!((b.rule, b.target, b.problems.len()), (None, None, 0));
    }

    #[test]
    fn a_day_repeats_the_way_beacon_writes_it() {
        let weeks = |step: usize, until: usize| {
            let weeks: Vec<_> = (1..=until).step_by(step).map(|w| w.to_string()).collect();
            format!("FREQ=WEEKLY;BYDAY=FR;BYWEEKNO={}", weeks.join(","))
        };
        for (rule, expected) in [
            (
                "FREQ=MONTHLY;BYMONTHDAY=3".to_string(),
                Some(Repeat::Months(1)),
            ),
            (
                "FREQ=WEEKLY;INTERVAL=2;BYDAY=FR".into(),
                Some(Repeat::Weeks(2)),
            ),
            (weeks(2, 53), Some(Repeat::Weeks(2))),
            (weeks(2, 9), None),
            ("FREQ=WEEKLY;BYDAY=FR;BYWEEKNO=1,3,6".into(), None),
            ("FREQ=MONTHLY;BYMONTHDAY=1,15".into(), None),
            ("FREQ=ONCE".into(), None),
            ("FREQ=DAILY".into(), None),
            ("".into(), None),
        ] {
            assert_eq!(repeat(&rule), expected, "{rule}");
        }
    }

    #[test]
    fn a_group_has_its_emoji_and_free_to_spend_is_left_out() {
        let home = saved("Rent", json!({"bucket_group_id": "g"}));
        let none = saved(
            "Fun",
            json!({"bucket_group_id": "gone", "current_amount": -1.25}),
        );
        let free = saved("Free-to-Spend", json!({"kind": "fts"}));
        let all = read(&file(vec![home, none, free]), Frequency::Monthly, 0).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].group.as_deref(), Some("🏡 Home"));
        assert_eq!(all[0].color.as_deref(), Some("#aabb01"));
        assert_eq!(
            (all[1].group.as_deref(), all[1].balance_cents),
            (None, -125)
        );
        assert!(read(b"{}", Frequency::Monthly, 0).is_err());
    }
}
