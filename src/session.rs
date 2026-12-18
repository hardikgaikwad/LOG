//! The running timer: active time, breaks, pauses and the countdown target.
//!
//! Pure logic. Every method takes the current monotonic `Instant` (and wall-clock time
//! where the log needs it), so it is testable without waiting.

use std::time::{Duration, Instant};

use crate::store::{LogEntry, SavedSession, Status};
use crate::when::{PrimitiveDateTime, iso};

/// Sessions shorter than this are treated as accidental clicks and not logged.
pub const MIN_LOG: Duration = Duration::from_secs(10);

/// Whether the clock is counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    /// Counting since this instant.
    Running(Instant),
    /// On a break since this instant.
    Paused(Instant),
}

/// One timed session of one task.
#[derive(Debug, Clone)]
pub struct Session {
    pub task: String,
    /// `None` = open-ended (counts up).
    pub target: Option<Duration>,
    pub started_at: PrimitiveDateTime,
    banked: Duration,
    breaks: Duration,
    pub pauses: u32,
    run: Run,
}

/// What `Session::finish` decided.
#[derive(Debug, Clone, PartialEq)]
pub enum Finish {
    /// Long enough: append this to the log.
    Log(LogEntry),
    /// Under [`MIN_LOG`]; dropped.
    TooShort,
}

impl Session {
    pub fn start(task: &str, minutes: u32, now: Instant, wall: PrimitiveDateTime) -> Self {
        Self {
            task: task.to_string(),
            target: (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60)),
            started_at: wall,
            banked: Duration::ZERO,
            breaks: Duration::ZERO,
            pauses: 0,
            run: Run::Running(now),
        }
    }

    /// Rebuilds a session from `current.json`, paused, as the prototype did on resume.
    pub fn resume_saved(s: &SavedSession, now: Instant) -> Option<Self> {
        Some(Self {
            task: s.task.clone(),
            target: (s.target > 0).then(|| Duration::from_secs(s.target)),
            started_at: s.started()?,
            banked: secs(s.active),
            breaks: secs(s.breaks),
            pauses: s.pauses,
            run: Run::Paused(now),
        })
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.run, Run::Paused(_))
    }

    /// Active (non-break) time so far.
    pub fn active(&self, now: Instant) -> Duration {
        match self.run {
            Run::Running(since) => self
                .banked
                .saturating_add(now.saturating_duration_since(since)),
            Run::Paused(_) => self.banked,
        }
    }

    /// Break time so far, including the break in progress.
    pub fn breaks(&self, now: Instant) -> Duration {
        match self.run {
            Run::Paused(since) => self
                .breaks
                .saturating_add(now.saturating_duration_since(since)),
            Run::Running(_) => self.breaks,
        }
    }

    /// Time left on a countdown; `None` for open-ended tasks.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.target.map(|t| t.saturating_sub(self.active(now)))
    }

    /// Countdown progress from 0 to 1; `None` for open-ended tasks.
    pub fn progress(&self, now: Instant) -> Option<f32> {
        self.target
            .map(|t| (self.active(now).as_secs_f32() / t.as_secs_f32().max(1.0)).min(1.0))
    }

    /// True once a countdown has reached zero.
    pub fn is_due(&self, now: Instant) -> bool {
        self.target.is_some_and(|t| self.active(now) >= t)
    }

    /// Pause (start a break) or resume.
    pub fn toggle_pause(&mut self, now: Instant) {
        self.run = match self.run {
            Run::Running(since) => {
                self.banked = self
                    .banked
                    .saturating_add(now.saturating_duration_since(since));
                self.pauses += 1;
                Run::Paused(now)
            }
            Run::Paused(since) => {
                self.breaks = self
                    .breaks
                    .saturating_add(now.saturating_duration_since(since));
                Run::Running(now)
            }
        };
    }

    /// Leaves time the PC spent asleep out of a running session. A break keeps counting.
    pub fn skip_sleep(&mut self, asleep: Duration, now: Instant) {
        if let Run::Running(since) = self.run {
            self.run = Run::Running(since.checked_add(asleep).map_or(now, |t| t.min(now)));
        }
    }

    /// Ends the session. A completed countdown logs exactly its target length.
    pub fn finish(&self, status: Status, now: Instant, wall: PrimitiveDateTime) -> Finish {
        let active = match (status, self.target) {
            (Status::Completed, Some(t)) => t,
            _ => self.active(now),
        };
        if active < MIN_LOG {
            return Finish::TooShort;
        }
        Finish::Log(LogEntry {
            task: self.task.clone(),
            target_secs: self.target.map_or(0, |t| t.as_secs()),
            started_at: self.started_at,
            ended_at: wall,
            active_secs: active.as_secs_f64(),
            break_secs: self.breaks(now).as_secs_f64(),
            status,
            pauses: self.pauses,
        })
    }

    /// Snapshot for `current.json`.
    pub fn snapshot(&self, now: Instant, wall: PrimitiveDateTime) -> SavedSession {
        SavedSession {
            task: self.task.clone(),
            target: self.target.map_or(0, |t| t.as_secs()),
            active: self.active(now).as_secs_f64(),
            breaks: self.breaks(now).as_secs_f64(),
            pauses: self.pauses,
            paused: self.is_paused(),
            started_at: iso(self.started_at),
            saved_at: iso(wall),
        }
    }
}

/// Turns a saved session into the "recovered" log entry the prototype wrote when the user
/// chose not to resume. `None` when it is too short or unreadable.
pub fn recovered_entry(s: &SavedSession) -> Option<LogEntry> {
    if secs(s.active) < MIN_LOG {
        return None;
    }
    Some(LogEntry {
        task: s.task.clone(),
        target_secs: s.target,
        started_at: s.started()?,
        ended_at: s.saved()?,
        active_secs: s.active,
        break_secs: s.breaks,
        status: Status::Recovered,
        pauses: s.pauses,
    })
}

fn secs(v: f64) -> Duration {
    Duration::try_from_secs_f64(v.max(0.0)).unwrap_or(Duration::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall() -> PrimitiveDateTime {
        crate::when::parse_iso("2026-12-18T09:00:00").expect("time")
    }

    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn pause_moves_time_from_active_to_breaks() {
        let t0 = Instant::now();
        let mut s = Session::start("CPTS", 0, t0, wall());
        s.toggle_pause(t0 + S(100));
        assert_eq!(s.active(t0 + S(400)), S(100));
        assert_eq!(s.breaks(t0 + S(400)), S(300));
        s.toggle_pause(t0 + S(400));
        assert_eq!(s.active(t0 + S(450)), S(150));
        assert_eq!(s.breaks(t0 + S(450)), S(300));
        assert_eq!(s.pauses, 1);
        assert!(s.remaining(t0).is_none());
    }

    #[test]
    fn countdown_completes_at_exact_target() {
        let t0 = Instant::now();
        let s = Session::start("DSA", 60, t0, wall());
        assert_eq!(s.remaining(t0 + S(600)), Some(S(3000)));
        assert!(!s.is_due(t0 + S(3599)));
        assert!(s.is_due(t0 + S(3601)));
        let Finish::Log(e) = s.finish(Status::Completed, t0 + S(3601), wall()) else {
            panic!("a full countdown must log");
        };
        assert!((e.active_secs - 3600.0).abs() < 1e-9);
        assert_eq!(e.target_secs, 3600);
    }

    #[test]
    fn sleep_does_not_count_as_work() {
        let t0 = Instant::now();
        let mut s = Session::start("CPTS", 0, t0, wall());
        s.skip_sleep(S(3000), t0 + S(3600));
        assert_eq!(s.active(t0 + S(3600)), S(600));
        // More sleep than session can't go negative.
        s.skip_sleep(S(99_999), t0 + S(3600));
        assert_eq!(s.active(t0 + S(3700)), S(100));
        // A break that lasts through sleep is still a break.
        s.toggle_pause(t0 + S(3700));
        s.skip_sleep(S(500), t0 + S(4700));
        assert_eq!(s.breaks(t0 + S(4700)), S(1000));
    }

    #[test]
    fn short_sessions_are_not_logged() {
        let t0 = Instant::now();
        let s = Session::start("MISC", 0, t0, wall());
        assert_eq!(
            s.finish(Status::Stopped, t0 + S(9), wall()),
            Finish::TooShort
        );
    }

    #[test]
    fn snapshot_round_trips_through_resume_as_paused() {
        let t0 = Instant::now();
        let mut s = Session::start("DSA", 60, t0, wall());
        s.toggle_pause(t0 + S(120));
        let snap = s.snapshot(t0 + S(180), wall());
        assert!((snap.active - 120.0).abs() < 1e-9);
        assert!((snap.breaks - 60.0).abs() < 1e-9);
        let r = Session::resume_saved(&snap, t0 + S(1000)).expect("valid snapshot");
        assert!(r.is_paused());
        assert_eq!(r.active(t0 + S(2000)), S(120));
        assert_eq!(r.target, Some(S(3600)));
    }

    #[test]
    fn recovered_entry_skips_tiny_sessions() {
        let t0 = Instant::now();
        let s = Session::start("CPTS", 0, t0, wall());
        assert!(recovered_entry(&s.snapshot(t0 + S(5), wall())).is_none());
        let e = recovered_entry(&s.snapshot(t0 + S(500), wall())).expect("long enough");
        assert_eq!(e.status, Status::Recovered);
    }
}
