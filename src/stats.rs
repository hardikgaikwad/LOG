//! Totals for today, this week and the last days, read from the log.

use std::collections::HashMap;

use crate::store::LogRow;
use crate::when::{self, Date};

/// One logged session, as shown in today's list.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionLine {
    pub start: String,
    pub end: String,
    pub task: String,
    pub minutes: f64,
    pub status: String,
}

/// Everything the views read, rebuilt whenever the log changes or the day rolls over.
#[derive(Debug, Clone)]
pub struct Stats {
    pub today: Date,
    /// Seconds per task today.
    pub today_by_task: HashMap<String, f64>,
    pub today_total: f64,
    /// Countdown tasks finished today (status "completed").
    pub completed_today: Vec<String>,
    pub sessions_today: Vec<SessionLine>,
    /// Seconds per task since Monday.
    pub week_by_task: Vec<(String, f64)>,
    pub week_total: f64,
    /// The last 12 weeks, oldest first, Monday-based, seconds per day (84 cells).
    pub heat: Vec<(Date, f64)>,
}

impl Stats {
    pub fn build(rows: &[LogRow], today: Date) -> Self {
        let secs = |r: &LogRow| r.active_min * 60.0;
        let mut by_day: HashMap<Date, f64> = HashMap::new();
        for r in rows {
            *by_day.entry(r.date).or_default() += secs(r);
        }

        let mut today_by_task: HashMap<String, f64> = HashMap::new();
        let mut completed_today = Vec::new();
        let mut sessions_today = Vec::new();
        for r in rows.iter().filter(|r| r.date == today) {
            *today_by_task.entry(r.task.clone()).or_default() += secs(r);
            if r.status == "completed" {
                completed_today.push(r.task.clone());
            }
            sessions_today.push(SessionLine {
                start: r.start.chars().take(5).collect(),
                end: r.end.chars().take(5).collect(),
                task: r.task.clone(),
                minutes: r.active_min,
                status: r.status.clone(),
            });
        }
        let today_total = today_by_task.values().sum();

        let monday = when::monday(today);
        let mut week: HashMap<String, f64> = HashMap::new();
        for r in rows.iter().filter(|r| r.date >= monday && r.date <= today) {
            *week.entry(r.task.clone()).or_default() += secs(r);
        }
        let mut week_by_task: Vec<(String, f64)> = week.into_iter().collect();
        week_by_task.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let week_total = week_by_task.iter().map(|(_, s)| s).sum();

        let day_total = |d: Date| by_day.get(&d).copied().unwrap_or(0.0);
        let heat_start = when::add_days(monday, -77);
        let heat = (0..84)
            .map(|i| when::add_days(heat_start, i))
            .map(|d| (d, day_total(d)))
            .collect();

        Self {
            today,
            today_by_task,
            today_total,
            completed_today,
            sessions_today,
            week_by_task,
            week_total,
            heat,
        }
    }

    pub fn task_today(&self, name: &str) -> f64 {
        self.today_by_task.get(name).copied().unwrap_or(0.0)
    }
}

/// How far back the History tab looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    Weeks4,
    Months4,
    Months6,
    Year,
    All,
}

impl Range {
    pub const ALL: [Self; 5] = [
        Self::Weeks4,
        Self::Months4,
        Self::Months6,
        Self::Year,
        Self::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Weeks4 => "4 weeks",
            Self::Months4 => "4 months",
            Self::Months6 => "6 months",
            Self::Year => "1 year",
            Self::All => "All time",
        }
    }

    /// First day included; `first_logged` is the oldest date in the log.
    pub fn start(self, today: Date, first_logged: Option<Date>) -> Date {
        let back = |months| when::add_days(when::months_back(today, months), 1);
        match self {
            Self::Weeks4 => when::add_days(today, -27),
            Self::Months4 => back(4),
            Self::Months6 => back(6),
            Self::Year => back(12),
            Self::All => first_logged.unwrap_or(today).min(today),
        }
    }
}

/// Totals over a date range, for the History tab.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    pub start: Date,
    pub end: Date,
    pub total: f64,
    pub days_in_range: u32,
    pub days_tracked: u32,
    pub best_day: Option<(Date, f64)>,
    /// (task, seconds, sessions), most time first.
    pub by_task: Vec<(String, f64, u32)>,
    /// ((year, month), seconds), newest first; every month in range, even empty ones.
    pub by_month: Vec<((i32, u8), f64)>,
    pub by_day: HashMap<Date, f64>,
}

impl History {
    /// `live` adds the running session (task, seconds) to `end`.
    pub fn build(rows: &[LogRow], start: Date, end: Date, live: Option<(&str, f64)>) -> Self {
        let mut by_day: HashMap<Date, f64> = HashMap::new();
        let mut tasks: HashMap<String, (f64, u32)> = HashMap::new();
        for r in rows.iter().filter(|r| r.date >= start && r.date <= end) {
            let s = r.active_min * 60.0;
            *by_day.entry(r.date).or_default() += s;
            let t = tasks.entry(r.task.clone()).or_default();
            t.0 += s;
            t.1 += 1;
        }
        if let Some((task, s)) = live.filter(|(_, s)| *s > 0.0) {
            *by_day.entry(end).or_default() += s;
            let t = tasks.entry(task.to_string()).or_default();
            t.0 += s;
            t.1 += 1;
        }
        let mut by_task: Vec<(String, f64, u32)> =
            tasks.into_iter().map(|(k, (s, n))| (k, s, n)).collect();
        by_task.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut month_secs: HashMap<(i32, u8), f64> = HashMap::new();
        for (day, s) in &by_day {
            let key = (day.year(), u8::from(day.month()));
            *month_secs.entry(key).or_default() += s;
        }
        let by_month = when::months_between(start, end)
            .into_iter()
            .map(|m| (m, month_secs.get(&m).copied().unwrap_or(0.0)))
            .collect();

        let best_day = by_day
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(d, s)| (*d, *s));
        let days_in_range = u32::try_from(when::days_between(start, end) + 1).unwrap_or(0);
        Self {
            start,
            end,
            total: by_day.values().sum(),
            days_in_range,
            days_tracked: u32::try_from(by_day.values().filter(|s| **s >= 60.0).count())
                .unwrap_or(0),
            best_day,
            by_task,
            by_month,
            by_day,
        }
    }
}

/// Fixed four-step shade for a day's total (none, under 2h, under 4h, 4h+); the steps
/// never rescale, so a 3-hour day always looks the same.
pub fn day_step(secs: f64) -> usize {
    match secs / 3600.0 {
        h if h <= 0.0 => 0,
        h if h < 2.0 => 1,
        h if h < 4.0 => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(date: &str, task: &str, min: f64, status: &str) -> LogRow {
        LogRow {
            index: 0,
            date: when::parse_date(date).expect("date"),
            task: task.into(),
            start: "09:00:00".into(),
            end: "10:00:00".into(),
            active_min: min,
            break_min: 0.0,
            status: status.into(),
        }
    }

    #[test]
    fn totals_split_by_day_task_and_week() {
        // 2026-12-18 is a Friday; the week starts Monday 2026-12-14.
        let today = when::date(2026, 12, 18).expect("date");
        let rows = [
            row("2026-12-18", "DSA", 60.0, "completed"),
            row("2026-12-18", "CPTS", 30.0, "stopped"),
            row("2026-12-15", "CPTS", 90.0, "stopped"),
            row("2026-12-12", "CPTS", 600.0, "stopped"),
        ];
        let s = Stats::build(&rows, today);
        assert!((s.today_total - 5400.0).abs() < 1e-6);
        assert_eq!(s.completed_today, vec!["DSA".to_string()]);
        assert_eq!(s.week_by_task[0].0, "CPTS");
        assert!((s.week_total - 10800.0).abs() < 1e-6);
        assert_eq!(s.heat.len(), 84);
        assert!(
            s.heat
                .iter()
                .any(|(d, secs)| *d == today && (*secs - 5400.0).abs() < 1e-6)
        );
    }

    #[test]
    fn history_covers_months_tasks_and_the_live_session() {
        let today = when::date(2026, 12, 18).expect("date");
        let rows = [
            row("2026-12-18", "DSA", 60.0, "completed"),
            row("2026-10-02", "CPTS", 120.0, "stopped"),
            row("2026-07-01", "CPTS", 999.0, "stopped"),
        ];
        let start = Range::Months4.start(today, None);
        assert_eq!(start, when::date(2026, 8, 19).expect("date"));
        let h = History::build(&rows, start, today, Some(("CPTS", 1800.0)));
        assert!(
            (h.total - (3600.0 + 7200.0 + 1800.0)).abs() < 1e-6,
            "July is out of range"
        );
        assert_eq!(h.by_task[0], ("CPTS".to_string(), 9000.0, 2));
        assert_eq!(h.by_month.first().map(|m| m.0), Some((2026, 12)));
        assert_eq!(h.by_month.last().map(|m| m.0), Some((2026, 8)));
        assert_eq!(h.by_month.len(), 5);
        assert_eq!(h.days_tracked, 2);
        assert_eq!(
            h.best_day.map(|b| b.0),
            Some(when::date(2026, 10, 2).expect("date"))
        );
        let first = when::date(2026, 7, 1).expect("date");
        assert_eq!(Range::All.start(today, Some(first)), first);
    }

    #[test]
    fn day_steps_are_fixed() {
        assert_eq!(day_step(0.0), 0);
        assert_eq!(day_step(1800.0), 1);
        assert_eq!(day_step(3.0 * 3600.0), 2);
        assert_eq!(day_step(9.0 * 3600.0), 3);
    }
}
