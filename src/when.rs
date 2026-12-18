//! Local dates and times: reading the clock, the text forms used in the data files and on
//! screen, and the calendar steps the history needs. Nothing here can panic on bad input.

pub use time::{Date, PrimitiveDateTime, Time};

use time::{Duration as Span, Month};

use crate::win;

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
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// Local wall-clock time, to the second.
pub fn now() -> PrimitiveDateTime {
    let c = win::local_time();
    let date = date(i32::from(c[0]), small(c[1]), small(c[2])).unwrap_or(Date::MIN);
    let time = Time::from_hms(small(c[3]), small(c[4]), small(c[5])).unwrap_or(Time::MIDNIGHT);
    PrimitiveDateTime::new(date, time)
}

pub fn today() -> Date {
    now().date()
}

fn small(v: u16) -> u8 {
    u8::try_from(v).unwrap_or(u8::MAX)
}

/// `None` when there is no such day.
pub fn date(year: i32, month: u8, day: u8) -> Option<Date> {
    Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()
}

/// Splits on `sep` into exactly three unsigned numbers with the given digit counts.
fn three(s: &str, sep: char, widths: [usize; 3]) -> Option<[u16; 3]> {
    let mut parts = s.split(sep);
    let mut out = [0; 3];
    for (slot, width) in out.iter_mut().zip(widths) {
        let p = parts.next()?;
        if p.len() != width || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = p.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// `YYYY-MM-DD`
pub fn parse_date(s: &str) -> Option<Date> {
    let [y, m, d] = three(s, '-', [4, 2, 2])?;
    date(i32::from(y), small(m), small(d))
}

/// `HH:MM:SS`
pub fn parse_time(s: &str) -> Option<Time> {
    let [h, m, s] = three(s, ':', [2, 2, 2])?;
    Time::from_hms(small(h), small(m), small(s)).ok()
}

/// `YYYY-MM-DDTHH:MM:SS`, with or without a fraction (older versions wrote one).
pub fn parse_iso(s: &str) -> Option<PrimitiveDateTime> {
    let (d, t) = s.split_once('T')?;
    let t = t.split_once('.').map_or(t, |(whole, _)| whole);
    Some(PrimitiveDateTime::new(parse_date(d)?, parse_time(t)?))
}

/// `2026-12-18`
pub fn ymd(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

/// `09:05:00`
pub fn hms(t: Time) -> String {
    format!("{:02}:{:02}:{:02}", t.hour(), t.minute(), t.second())
}

/// `09:05`
pub fn clock(t: Time) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// `2026-12-18T09:05:00`
pub fn iso(t: PrimitiveDateTime) -> String {
    format!("{}T{}", ymd(t.date()), hms(t.time()))
}

/// `December`
pub fn month_name(month: u8) -> &'static str {
    MONTHS
        .get(usize::from(month).wrapping_sub(1))
        .copied()
        .unwrap_or("")
}

/// `Dec`
pub fn month_abbr(month: u8) -> &'static str {
    month_name(month).get(..3).unwrap_or("")
}

fn weekday(d: Date) -> &'static str {
    DAYS[usize::from(d.weekday().number_days_from_monday())]
}

/// `18 Dec 2026`
pub fn day_month_year(d: Date) -> String {
    format!("{:02} {} {}", d.day(), abbr(d), d.year())
}

/// `Fri 18 Dec`
pub fn short_day(d: Date) -> String {
    format!("{} {:02} {}", &weekday(d)[..3], d.day(), abbr(d))
}

/// `Friday 18 December`
pub fn long_day(d: Date) -> String {
    let month = month_name(u8::from(d.month()));
    format!("{} {:02} {month}", weekday(d), d.day())
}

fn abbr(d: Date) -> &'static str {
    month_abbr(u8::from(d.month()))
}

/// `d` moved by `days`, stopping at the ends of the calendar.
pub fn add_days(d: Date, days: i64) -> Date {
    d.saturating_add(Span::days(days))
}

/// The Monday of `d`'s week.
pub fn monday(d: Date) -> Date {
    add_days(d, -i64::from(d.weekday().number_days_from_monday()))
}

/// Whole days from `from` to `to`.
pub fn days_between(from: Date, to: Date) -> i64 {
    (to - from).whole_days()
}

/// `d` moved back by `months`; the 31st becomes the last day of a shorter month.
pub fn months_back(d: Date, months: i32) -> Date {
    let index = d.year() * 12 + i32::from(u8::from(d.month())) - 1 - months;
    let (year, month) = (index.div_euclid(12), small_month(index));
    (28..=d.day())
        .rev()
        .chain([d.day().min(28)])
        .find_map(|day| date(year, month, day))
        .unwrap_or(d)
}

fn small_month(index: i32) -> u8 {
    u8::try_from(index.rem_euclid(12) + 1).unwrap_or(1)
}

/// Every (year, month) from `start` to `end`, newest first.
pub fn months_between(start: Date, end: Date) -> Vec<(i32, u8)> {
    let index = |d: Date| d.year() * 12 + i32::from(u8::from(d.month())) - 1;
    (index(start)..=index(end))
        .rev()
        .map(|i| (i.div_euclid(12), small_month(i)))
        .collect()
}

/// Stores a [`Date`] as `"YYYY-MM-DD"` in the settings file.
pub mod as_text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use super::Date;

    pub fn serialize<S: Serializer>(d: &Date, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::ymd(*d))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Date, D::Error> {
        let text = String::deserialize(d)?;
        super::parse_date(&text).ok_or_else(|| D::Error::custom("expected YYYY-MM-DD"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Date {
        parse_date(s).unwrap_or_else(|| panic!("bad test date {s}"))
    }

    #[test]
    fn text_forms_round_trip() {
        let t = parse_iso("2026-12-18T09:05:07.123456").expect("with fraction");
        assert_eq!(iso(t), "2026-12-18T09:05:07");
        assert_eq!(parse_iso(&iso(t)), Some(t));
        assert_eq!(clock(t.time()), "09:05");
        assert_eq!(short_day(t.date()), "Fri 18 Dec");
        assert_eq!(long_day(t.date()), "Friday 18 December");
        assert_eq!(day_month_year(d("2026-06-03")), "03 Jun 2026");
    }

    #[test]
    fn nonsense_is_refused() {
        for s in [
            "",
            "2026-13-01",
            "2026-02-30",
            "-262143-01-01",
            "26-1-1",
            "2026-12-18-1",
            "２０２６-12-18",
        ] {
            assert_eq!(parse_date(s), None, "{s:?}");
        }
        for s in ["24:00:00", "9:00:00", "09:00", "09:00:60", "🙂"] {
            assert_eq!(parse_time(s), None, "{s:?}");
        }
        assert_eq!(parse_iso("2026-12-18"), None);
    }

    #[test]
    fn month_steps_handle_short_months_and_new_year() {
        assert_eq!(months_back(d("2026-03-31"), 1), d("2026-02-28"));
        assert_eq!(months_back(d("2024-03-31"), 1), d("2024-02-29"));
        assert_eq!(months_back(d("2026-01-15"), 1), d("2025-12-15"));
        assert_eq!(months_back(d("2026-12-18"), 12), d("2025-12-18"));
        assert_eq!(
            months_between(d("2025-11-30"), d("2026-01-01")),
            [(2026, 1), (2025, 12), (2025, 11)]
        );
        assert!(months_between(d("2026-01-01"), d("2025-01-01")).is_empty());
    }

    #[test]
    fn calendar_edges_do_not_panic() {
        assert_eq!(add_days(Date::MAX, 10), Date::MAX);
        assert_eq!(add_days(Date::MIN, -10), Date::MIN);
        let _ = (monday(Date::MIN), months_back(Date::MIN, 12));
    }

    #[test]
    fn clock_reads_a_real_date() {
        assert!(today().year() >= 2026);
    }
}
