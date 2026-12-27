//! Days and times for people. A day is the date the bank gave, and is never converted between time
//! zones; only a time is, to the browser's.

use js_sys::Date;

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// `YYYY-MM-DD` as a local day.
fn local(date: &str) -> Option<Date> {
    let mut parts = date.splitn(3, '-').map(|p| p.parse::<i32>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    Some(Date::new_with_year_month_day(year as u32, month - 1, day))
}

/// The day of `d` where the browser is.
fn ymd(d: &Date) -> (u32, u32, u32) {
    (d.get_full_year(), d.get_month(), d.get_date())
}

/// `2026-03-02` as `Monday, March 2`, with the year unless it's this one.
pub fn day(date: &str) -> String {
    let Some(d) = local(date) else {
        return date.into();
    };
    let (year, month, day) = ymd(&d);
    let weekday = DAYS[d.get_day() as usize];
    let month = MONTHS[month as usize];
    if year == Date::new_0().get_full_year() {
        format!("{weekday}, {month} {day}")
    } else {
        format!("{weekday}, {month} {day}, {year}")
    }
}

/// Where the browser is, as `YYYY-MM-DD`.
pub fn today() -> String {
    let (year, month, day) = ymd(&Date::new_0());
    format!("{year}-{:02}-{day:02}", month + 1)
}

/// This moment, in UTC.
pub fn now() -> String {
    Date::new_0().to_iso_string().into()
}

pub fn days_between(from: &str, to: &str) -> Option<i64> {
    let ms = local(to)?.get_time() - local(from)?.get_time();
    // A day is an hour longer or shorter when the clocks change.
    Some((ms / 86_400_000.0).round() as i64)
}

/// Where the browser is, as `YYYY-MM`.
pub fn this_month() -> String {
    let (year, month, _) = ymd(&Date::new_0());
    format!("{year}-{:02}", month + 1)
}

/// `2026-03` as `March 2026`.
pub fn month(month: &str) -> String {
    let Some(d) = local(&format!("{month}-01")) else {
        return month.into();
    };
    let (year, month, _) = ymd(&d);
    format!("{} {year}", MONTHS[month as usize])
}

/// `Today` or `Yesterday`, if it's one of them.
pub fn relative(date: &str) -> Option<&'static str> {
    let d = ymd(&local(date)?);
    let now = Date::new_0();
    if d == ymd(&now) {
        return Some("Today");
    }
    now.set_date(now.get_date() - 1);
    (d == ymd(&now)).then_some("Yesterday")
}

/// `2026-03-02` as `Mar 2, 2026`.
pub fn short(date: &str) -> String {
    let Some(d) = local(date) else {
        return date.into();
    };
    let (year, month, day) = ymd(&d);
    format!("{} {day}, {year}", &MONTHS[month as usize][..3])
}

/// A UTC time as `7:41 PM` where the browser is. `None` if it isn't on `date` there, which would put
/// it under the wrong day, or is midnight sharp, which is how some banks say they don't know.
pub fn clock(time: &str, date: &str) -> Option<String> {
    let at = Date::new(&time.into());
    if ymd(&at) != ymd(&local(date)?) {
        return None;
    }
    let (h, m) = (at.get_hours(), at.get_minutes());
    if (h, m, at.get_seconds()) == (0, 0, 0) {
        return None;
    }
    Some(hour_and_minute(&at))
}

fn hour_and_minute(at: &Date) -> String {
    let (h, m) = (at.get_hours(), at.get_minutes());
    let hour = if h % 12 == 0 { 12 } else { h % 12 };
    format!("{hour}:{m:02} {}", if h < 12 { "AM" } else { "PM" })
}

/// A UTC time as `today, 7:41 PM` where the browser is, and without the time if it's longer ago than
/// yesterday.
pub fn lately(time: &str) -> String {
    let at = Date::new(&time.into());
    let (year, month, day) = ymd(&at);
    let date = format!("{year}-{:02}-{day:02}", month + 1);
    match relative(&date) {
        Some(day) => format!("{}, {}", day.to_lowercase(), hour_and_minute(&at)),
        None => short(&date),
    }
}

/// How long ago a UTC time was.
pub fn hours_since(time: &str) -> f64 {
    (Date::now() - Date::new(&time.into()).get_time()) / 3_600_000.0
}

/// A UTC time as `Mar 2, 2026, 7:41 PM` where the browser is.
pub fn moment(time: &str) -> String {
    let at = Date::new(&time.into());
    let (year, month, day) = ymd(&at);
    let day = short(&format!("{year}-{:02}-{day:02}", month + 1));
    format!("{day}, {}", hour_and_minute(&at))
}

/// The day of a file's time where the browser is, and how many minutes its clock was behind UTC.
pub fn saved(ms: f64) -> (String, i64) {
    let at = Date::new(&ms.into());
    let (year, month, day) = ymd(&at);
    let day = format!("{year}-{:02}-{day:02}", month + 1);
    (day, at.get_timezone_offset() as i64)
}
