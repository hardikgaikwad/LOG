//! On-disk data: the task list and settings, the session log, and the crash-recovery file.
//!
//! Everything lives in `%USERPROFILE%\.focus_timer\`, with the same file names and
//! shapes as the Python prototype, so an existing log carries over.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::place::Anchor;
use crate::when::{self, Date, PrimitiveDateTime};

/// Column order of `log.csv`, identical to the prototype.
const LOG_FIELDS: [&str; 10] = [
    "date",
    "task",
    "start",
    "end",
    "active_min",
    "break_min",
    "mode",
    "target_min",
    "status",
    "pauses",
];

/// Longest countdown a task can have, in minutes (one day).
pub const MAX_TASK_MINUTES: u32 = 24 * 60;
/// Longest session believed when reading a file, in minutes (31 days). Anything above it
/// is a damaged or tampered value.
const MAX_SESSION_MINUTES: f64 = 31.0 * 24.0 * 60.0;
/// Rows dated before this year are treated as damaged.
const FIRST_YEAR: i32 = 2000;

/// Where every data file lives.
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    pub config: PathBuf,
    pub log: PathBuf,
    pub state: PathBuf,
    /// Finished sessions waiting to be added while `log.csv` is locked by another program.
    pub pending: PathBuf,
}

impl Paths {
    /// `~/.focus_timer`, created if missing.
    pub fn from_home() -> io::Result<Self> {
        #[cfg(debug_assertions)]
        if let Some(dir) = std::env::var_os("TIMELOG_DATA_DIR") {
            return Self::in_dir(PathBuf::from(dir));
        }
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder"))?;
        Self::in_dir(home.join(".focus_timer"))
    }

    pub fn in_dir(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        Ok(Self {
            config: dir.join("tasks.json"),
            log: dir.join("log.csv"),
            state: dir.join("current.json"),
            pending: dir.join("pending.csv"),
            dir,
        })
    }
}

/// A task in the daily list. `minutes == 0` means open-ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub name: String,
    #[serde(default)]
    pub minutes: u32,
}

/// A custom task that only exists for one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodayTask {
    pub name: String,
    #[serde(with = "when::as_text")]
    pub date: Date,
}

/// Contents of `tasks.json`. Unknown keys from other versions are ignored; missing ones
/// take their defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_tasks")]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub today_tasks: Vec<TodayTask>,
    /// The pill's corner in physical screen pixels, on the side named by `anchor`; `None` =
    /// the bottom right of the main display. (The prototype's `pos` key meant something else
    /// and is ignored.)
    #[serde(default)]
    pub corner: Option<[f32; 2]>,
    #[serde(default)]
    pub anchor: Anchor,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Pill size multiplier, 0.8 to 1.6.
    #[serde(default = "default_scale")]
    pub pill_scale: f32,
    #[serde(default)]
    pub autostart: bool,
}

fn default_tasks() -> Vec<Task> {
    vec![
        Task {
            name: "DSA".into(),
            minutes: 60,
        },
        Task {
            name: "CPTS".into(),
            minutes: 0,
        },
    ]
}

fn default_opacity() -> f32 {
    1.0
}

fn default_scale() -> f32 {
    1.0
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tasks: default_tasks(),
            today_tasks: Vec::new(),
            corner: None,
            anchor: Anchor::default(),
            opacity: default_opacity(),
            pill_scale: default_scale(),
            autostart: false,
        }
    }
}

impl Config {
    /// Reads `tasks.json`, creating it with the defaults when it's missing. One that can't be
    /// understood is copied to `tasks.json.bad` before the defaults replace it.
    ///
    /// # Errors
    ///
    /// Fails when the file exists but can't be read or backed up. The caller must not carry
    /// on with other settings then: saving those would overwrite the user's tasks.
    pub fn load(path: &Path) -> io::Result<Self> {
        let bytes = match read_patiently(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let cfg = Self::default();
                let _ = cfg.save(path);
                return Ok(cfg);
            }
            Err(e) => return Err(e),
        };
        let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        if let Ok(mut cfg) = serde_json::from_slice::<Self>(json) {
            cfg.pill_scale = cfg.pill_scale.clamp(0.8, 1.6);
            cfg.opacity = cfg.opacity.clamp(0.35, 1.0);
            for t in &mut cfg.tasks {
                t.minutes = t.minutes.min(MAX_TASK_MINUTES);
            }
            return Ok(cfg);
        }
        back_up(path, &bytes)?;
        let cfg = Self::default();
        let _ = cfg.save(path);
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        write_atomic(path, text.as_bytes())
    }

    /// Drops today-only tasks from earlier days. Returns true when anything changed.
    pub fn prune_today_tasks(&mut self, today: Date) -> bool {
        let before = self.today_tasks.len();
        self.today_tasks.retain(|t| t.date == today);
        before != self.today_tasks.len()
    }
}

/// Reads a file, waiting up to a second for a backup or antivirus tool to let go of it.
fn read_patiently(path: &Path) -> io::Result<Vec<u8>> {
    for _ in 0..5 {
        match fs::read(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            done => return done,
        }
    }
    fs::read(path)
}

/// Keeps a copy of an unreadable settings file, without overwriting an earlier copy.
fn back_up(path: &Path, bytes: &[u8]) -> io::Result<()> {
    for n in 0..100 {
        let name = if n == 0 {
            "json.bad".to_string()
        } else {
            format!("json.bad{n}")
        };
        let mut opts = fs::OpenOptions::new();
        match opts
            .write(true)
            .create_new(true)
            .open(path.with_extension(name))
        {
            Ok(mut f) => return f.write_all(bytes).and_then(|()| f.sync_all()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many settings backups"))
}

/// Writes through a temp file and a rename, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Countdown or open-ended, as written in the log's `mode` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Countdown,
    Open,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Countdown => "countdown",
            Self::Open => "open",
        }
    }
}

/// How a session ended, as written in the log's `status` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Completed,
    Stopped,
    Recovered,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Recovered => "recovered",
        }
    }
}

/// One finished session, ready to append to the log.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    pub task: String,
    pub target_secs: u64,
    pub started_at: PrimitiveDateTime,
    pub ended_at: PrimitiveDateTime,
    pub active_secs: f64,
    pub break_secs: f64,
    pub status: Status,
    pub pauses: u32,
}

impl LogEntry {
    fn record(&self) -> [String; 10] {
        let mode = if self.target_secs > 0 {
            Mode::Countdown
        } else {
            Mode::Open
        };
        [
            when::ymd(self.started_at.date()),
            guard_formula(&self.task),
            when::hms(self.started_at.time()),
            when::hms(self.ended_at.time()),
            format!("{:.1}", self.active_secs / 60.0),
            format!("{:.1}", self.break_secs / 60.0),
            mode.as_str().to_string(),
            if self.target_secs > 0 {
                (self.target_secs / 60).to_string()
            } else {
                String::new()
            },
            self.status.as_str().to_string(),
            self.pauses.to_string(),
        ]
    }
}

/// A row read back from `log.csv`; only the columns the summaries need.
#[derive(Debug, Clone, PartialEq)]
pub struct LogRow {
    /// Position of this record in the file (0 = first row after the header); used to
    /// edit or delete exactly this row.
    pub index: usize,
    pub date: Date,
    pub task: String,
    pub start: String,
    pub end: String,
    pub active_min: f64,
    pub break_min: f64,
    pub status: String,
}

/// Spreadsheet programs run cells that start with these characters as formulas.
fn starts_like_formula(s: &str) -> bool {
    s.starts_with(['=', '+', '-', '@', '\t', '\r'])
}

/// Puts `'` before a task name a spreadsheet would treat as a formula.
fn guard_formula(task: &str) -> String {
    if starts_like_formula(task.trim_start_matches('\'')) {
        format!("'{task}")
    } else {
        task.to_string()
    }
}

/// Undoes [`guard_formula`].
fn unguard_formula(cell: &str) -> &str {
    match cell.strip_prefix('\'') {
        Some(rest) if starts_like_formula(rest.trim_start_matches('\'')) => rest,
        _ => cell,
    }
}

/// Where a finished session ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    /// In `log.csv`.
    Logged,
    /// In `pending.csv`, because the log is locked; [`flush_pending`] moves it over.
    Waiting,
}

/// Saves a finished session, in the log if possible and in `pending.csv` otherwise.
///
/// # Errors
///
/// Fails only when neither file can be written; the caller must then keep the session.
pub fn save_entry(paths: &Paths, entry: &LogEntry) -> io::Result<Saved> {
    let mut row = csv::Writer::from_writer(Vec::new());
    row.write_record(entry.record())?;
    let row = row
        .into_inner()
        .map_err(|e| io::Error::other(e.to_string()))?;
    // Older waiting sessions go first, so the log stays in order.
    if flush_pending(paths).is_ok() && append_rows(&paths.log, &row).is_ok() {
        return Ok(Saved::Logged);
    }
    append_bytes(&paths.pending, &row)?;
    Ok(Saved::Waiting)
}

/// Moves waiting sessions into the log. Returns true when there were any.
///
/// # Errors
///
/// Fails, changing nothing, while the log is still locked.
pub fn flush_pending(paths: &Paths) -> io::Result<bool> {
    // Opened for writing up front: if it can't be emptied afterwards, nothing may be copied,
    // or the same sessions would be added again on the next try.
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&paths.pending)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut rows = Vec::new();
    file.read_to_end(&mut rows)?;
    if !rows.is_empty() {
        append_rows(&paths.log, &rows)?;
        file.set_len(0)?;
    }
    drop(file);
    let _ = fs::remove_file(&paths.pending); // an empty leftover is harmless
    Ok(!rows.is_empty())
}

/// Appends ready-made CSV rows to the log, adding the header first when the log is empty.
fn append_rows(path: &Path, rows: &[u8]) -> io::Result<()> {
    let empty = fs::metadata(path).map_or(true, |m| m.len() == 0);
    let mut out = Vec::new();
    if empty {
        out.extend_from_slice(LOG_FIELDS.join(",").as_bytes());
        out.push(b'\n');
    }
    out.extend_from_slice(rows);
    append_bytes(path, &out)
}

/// Appends on a new line, even when an editor dropped the file's last line break. A failed
/// write is undone, so no half row is left behind.
fn append_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let len = f.seek(SeekFrom::End(0))?;
    let mut out = Vec::with_capacity(bytes.len() + 1);
    if len > 0 {
        let mut last = [0];
        f.seek(SeekFrom::Start(len - 1))?;
        f.read_exact(&mut last)?;
        if last != *b"\n" {
            out.push(b'\n');
        }
    }
    out.extend_from_slice(bytes);
    let written = f.write_all(&out).and_then(|()| f.sync_all());
    if written.is_err() {
        // Append-only handles can't shrink a file, so reopen it for writing.
        if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
            let _ = f.set_len(len);
        }
    }
    written
}

/// A minutes value from a file: numbers out of any sensible range count as zero.
fn minutes(text: &str) -> f64 {
    text.trim()
        .parse()
        .ok()
        .filter(|m| (0.0..=MAX_SESSION_MINUTES).contains(m))
        .unwrap_or(0.0)
}

/// Reads every parseable row; bad rows are skipped rather than failing the whole log.
pub fn read_log(path: &Path) -> Vec<LogRow> {
    let Ok(mut rdr) = csv::ReaderBuilder::new().flexible(true).from_path(path) else {
        return Vec::new();
    };
    let Ok(headers) = rdr.headers().cloned() else {
        return Vec::new();
    };
    // Excel and PowerShell may add a byte-order mark to the first header.
    let col = |name: &str| {
        headers
            .iter()
            .position(|h| h.trim_start_matches('\u{feff}') == name)
    };
    let (Some(c_date), Some(c_task)) = (col("date"), col("task")) else {
        return Vec::new();
    };
    let (c_start, c_end, c_active, c_break, c_status) = (
        col("start"),
        col("end"),
        col("active_min"),
        col("break_min"),
        col("status"),
    );
    let field = |rec: &csv::StringRecord, c: Option<usize>| -> String {
        c.and_then(|i| rec.get(i)).unwrap_or("").to_string()
    };
    rdr.records()
        .enumerate()
        .filter_map(|(index, rec)| {
            let rec = rec.ok()?;
            let date = when::parse_date(rec.get(c_date)?).filter(|d| d.year() >= FIRST_YEAR)?;
            Some(LogRow {
                index,
                date,
                task: unguard_formula(rec.get(c_task)?).to_string(),
                start: field(&rec, c_start),
                end: field(&rec, c_end),
                active_min: minutes(&field(&rec, c_active)),
                break_min: minutes(&field(&rec, c_break)),
                status: field(&rec, c_status),
            })
        })
        .collect()
}

/// A change to one logged session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RowEdit {
    /// Remove the session from the log.
    Delete,
    /// Set its active time to this many minutes; the end time moves to match and the
    /// status becomes "edited".
    SetMinutes(f64),
}

/// Applies `edit` to the row at `row.index`, after checking that the file still holds that
/// exact row (same date, task and start). Every other row and column is kept byte for byte.
///
/// # Errors
///
/// Fails when the log can't be read or written, or when the row no longer matches.
pub fn edit_log(path: &Path, row: &LogRow, edit: RowEdit) -> io::Result<()> {
    let mismatch = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "that session changed in the log",
        )
    };
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(false)
        .from_path(path)?;
    let mut records: Vec<csv::ByteRecord> = rdr
        .byte_records()
        .collect::<Result<_, _>>()
        .map_err(io::Error::other)?;
    if records.is_empty() {
        return Err(mismatch());
    }
    let header = records[0].clone();
    let col = |name: &str| {
        header
            .iter()
            .position(|h| String::from_utf8_lossy(h).trim_start_matches('\u{feff}') == name)
    };
    let (Some(c_date), Some(c_task), Some(c_start)) = (col("date"), col("task"), col("start"))
    else {
        return Err(mismatch());
    };
    let at = row.index + 1; // + header
    let target = records.get(at).ok_or_else(mismatch)?;
    let text = |c: usize| String::from_utf8_lossy(target.get(c).unwrap_or_default()).into_owned();
    if text(c_date) != when::ymd(row.date)
        || unguard_formula(&text(c_task)) != row.task
        || text(c_start) != row.start
    {
        return Err(mismatch());
    }

    match edit {
        RowEdit::Delete => {
            records.remove(at);
        }
        RowEdit::SetMinutes(active) => {
            let active = active.clamp(0.0, MAX_SESSION_MINUTES);
            let mut fields: Vec<Vec<u8>> = target.iter().map(<[u8]>::to_vec).collect();
            let mut set = |name: &str, value: String| {
                if let Some(c) = col(name)
                    && let Some(f) = fields.get_mut(c)
                {
                    *f = value.into_bytes();
                }
            };
            set("active_min", format!("{active:.1}"));
            if let Some(start) = when::parse_time(&row.start) {
                // Both parts are limited on reading, so this fits; the clock wraps at midnight.
                let total = ((active + row.break_min) * 60.0).round() as u64;
                let end = start + std::time::Duration::from_secs(total);
                set("end", when::hms(end));
            }
            set("status", "edited".to_string());
            records[at] = csv::ByteRecord::from(fields);
        }
    }

    let mut out = Vec::new();
    {
        let mut w = csv::WriterBuilder::new()
            .flexible(true)
            .from_writer(&mut out);
        for r in &records {
            w.write_byte_record(r)?;
        }
        w.flush()?;
    }
    write_atomic(path, &out)
}

/// The running session as saved to `current.json` (same keys as the prototype).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub task: String,
    /// Countdown length in seconds; 0 = open-ended.
    pub target: u64,
    pub active: f64,
    pub breaks: f64,
    pub pauses: u32,
    pub paused: bool,
    pub started_at: String,
    pub saved_at: String,
}

impl SavedSession {
    pub fn started(&self) -> Option<PrimitiveDateTime> {
        when::parse_iso(&self.started_at)
    }

    pub fn saved(&self) -> Option<PrimitiveDateTime> {
        when::parse_iso(&self.saved_at)
    }
}

pub fn save_state(path: &Path, s: &SavedSession) -> io::Result<()> {
    let text = serde_json::to_string_pretty(s).map_err(io::Error::other)?;
    write_atomic(path, text.as_bytes())
}

pub fn load_state(path: &Path) -> Option<SavedSession> {
    let text = fs::read_to_string(path).ok()?;
    let mut s: SavedSession = serde_json::from_str(&text).ok()?;
    let limit = MAX_SESSION_MINUTES * 60.0;
    s.active = s.active.clamp(0.0, limit);
    s.breaks = s.breaks.clamp(0.0, limit);
    s.target = s.target.min(u64::from(MAX_TASK_MINUTES) * 60);
    Some(s)
}

pub fn remove_state(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Data files in a temp folder that is removed when the test ends.
    struct Temp(Paths);

    impl std::ops::Deref for Temp {
        type Target = Paths;
        fn deref(&self) -> &Paths {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.dir);
        }
    }

    fn temp(name: &str) -> Temp {
        let d = std::env::temp_dir().join(format!("timelog-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Temp(Paths::in_dir(d).expect("temp dir"))
    }

    fn at(s: &str) -> PrimitiveDateTime {
        when::parse_iso(&s.replace(' ', "T")).expect("valid test time")
    }

    fn append_log(path: &Path, entry: &LogEntry) -> io::Result<()> {
        let paths = Paths::in_dir(path.parent().expect("folder").to_path_buf())?;
        assert_eq!(save_entry(&paths, entry)?, Saved::Logged);
        Ok(())
    }

    fn entry(task: &str) -> LogEntry {
        LogEntry {
            task: task.into(),
            target_secs: 0,
            started_at: at("2026-12-18 09:00:00"),
            ended_at: at("2026-12-18 10:00:00"),
            active_secs: 3600.0,
            break_secs: 0.0,
            status: Status::Stopped,
            pauses: 0,
        }
    }

    /// Opens a file the way Excel does: others may read it, nobody else may write.
    fn excel(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(1)
            .open(path)
            .expect("lock file")
    }

    fn tasks(path: &Path) -> Vec<String> {
        read_log(path).into_iter().map(|r| r.task).collect()
    }

    const HEAD: &str = "date,task,start,end,active_min,break_min,mode,target_min,status,pauses\n";

    #[test]
    fn locked_log_queues_sessions_and_adds_them_once() {
        let paths = temp("lock");
        append_log(&paths.log, &entry("one")).expect("append");
        let lock = excel(&paths.log);
        assert_eq!(
            save_entry(&paths, &entry("two")).expect("queue"),
            Saved::Waiting
        );
        assert_eq!(
            save_entry(&paths, &entry("three")).expect("queue"),
            Saved::Waiting
        );
        assert!(flush_pending(&paths).is_err());
        assert_eq!(tasks(&paths.log), ["one"]);
        drop(lock);
        assert!(flush_pending(&paths).expect("flush"));
        assert!(!flush_pending(&paths).expect("nothing left"));
        assert_eq!(tasks(&paths.log), ["one", "two", "three"]);
        assert!(!paths.pending.exists());
    }

    #[test]
    fn sessions_are_not_added_twice_when_the_waiting_file_is_stuck() {
        let paths = temp("stuck");
        fs::write(&paths.log, "").expect("write");
        let lock = excel(&paths.log);
        save_entry(&paths, &entry("one")).expect("queue");
        drop(lock);
        let stuck = excel(&paths.pending);
        for _ in 0..3 {
            assert!(flush_pending(&paths).is_err());
        }
        assert!(tasks(&paths.log).is_empty());
        drop(stuck);
        assert!(flush_pending(&paths).expect("flush"));
        assert_eq!(tasks(&paths.log), ["one"]);
    }

    #[test]
    fn waiting_sessions_go_in_before_the_next_one() {
        let paths = temp("order");
        append_log(&paths.log, &entry("one")).expect("append");
        let lock = excel(&paths.log);
        save_entry(&paths, &entry("two")).expect("queue");
        drop(lock);
        append_log(&paths.log, &entry("three")).expect("append");
        assert_eq!(tasks(&paths.log), ["one", "two", "three"]);
    }

    #[test]
    fn appending_after_a_missing_line_break_keeps_both_rows() {
        let paths = temp("newline");
        let row = "2026-12-18,DSA,09:00:00,10:00:00,60.0,0.0,open,,stopped,0";
        fs::write(&paths.log, format!("{HEAD}{row}")).expect("write");
        append_log(&paths.log, &entry("CPTS")).expect("append");
        assert_eq!(tasks(&paths.log), ["DSA", "CPTS"]);
    }

    #[test]
    fn empty_log_still_gets_its_header() {
        let paths = temp("empty");
        fs::write(&paths.log, "").expect("write");
        append_log(&paths.log, &entry("CPTS")).expect("append");
        assert_eq!(tasks(&paths.log), ["CPTS"]);
    }

    #[test]
    fn formula_like_names_are_escaped_in_the_file_only() {
        let paths = temp("formula");
        let names = ["=1+1", "+x", "-x", "@x", "'=x", "'quoted", "plain"];
        for n in names {
            append_log(&paths.log, &entry(n)).expect("append");
        }
        assert_eq!(tasks(&paths.log), names);
        let text = fs::read_to_string(&paths.log).expect("read");
        assert!(
            text.contains(",'=1+1,") && text.contains(",plain,"),
            "{text}"
        );
        assert!(!text.contains(",=") && !text.contains(",+") && !text.contains(",@"));
        // Such a row can still be edited.
        let rows = read_log(&paths.log);
        edit_log(&paths.log, &rows[0], RowEdit::Delete).expect("delete");
        assert_eq!(tasks(&paths.log), names[1..]);
    }

    #[test]
    fn unreadable_settings_are_backed_up_never_lost() {
        let paths = temp("bad");
        let bad = b"{\"tasks\":[{\"name\":\"Caf\xe9\",\"minutes\":45}]}";
        for (i, name) in ["json.bad", "json.bad1"].into_iter().enumerate() {
            fs::write(&paths.config, bad).expect("write");
            assert_eq!(
                Config::load(&paths.config).expect("load").tasks.len(),
                2,
                "defaults, run {i}"
            );
            let copy = fs::read(paths.config.with_extension(name)).expect("backup");
            assert_eq!(copy, bad);
        }
    }

    #[test]
    fn settings_locked_by_another_program_are_left_alone() {
        use std::os::windows::fs::OpenOptionsExt;
        let paths = temp("cfglock");
        let text = r#"{"tasks":[{"name":"Gym","minutes":45}]}"#;
        fs::write(&paths.config, text).expect("write");
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(4) // others may replace it, so only our own care protects the file
            .open(&paths.config)
            .expect("lock");
        assert!(Config::load(&paths.config).is_err());
        drop(lock);
        assert_eq!(fs::read_to_string(&paths.config).expect("read"), text);
    }

    #[test]
    fn impossible_values_are_limited() {
        let paths = temp("limits");
        let mut text = HEAD.to_string();
        for v in ["1e300", "inf", "NaN", "-5", "1e15", "x"] {
            text += &format!("2026-12-18,DSA,09:00:00,10:00:00,{v},{v},open,,stopped,0\n");
        }
        text += "-262143-01-01,old,09:00:00,10:00:00,60,0,open,,stopped,0\n";
        text += "0001-01-01,old,09:00:00,10:00:00,60,0,open,,stopped,0\n";
        fs::write(&paths.log, text).expect("write");
        let rows = read_log(&paths.log);
        assert_eq!(rows.len(), 6);
        for r in &rows {
            assert_eq!((r.active_min, r.break_min), (0.0, 0.0));
            edit_log(&paths.log, r, RowEdit::SetMinutes(60.0)).expect("edit");
        }
        fs::write(
            &paths.config,
            r#"{"tasks":[{"name":"DSA","minutes":4294967295}]}"#,
        )
        .expect("write");
        assert_eq!(
            Config::load(&paths.config).expect("load").tasks[0].minutes,
            MAX_TASK_MINUTES
        );
        fs::write(
            &paths.state,
            r#"{"task":"x","target":18446744073709551615,"active":1e300,"breaks":1e300,"pauses":0,"paused":true,"started_at":"2026-12-18T09:00:00","saved_at":"2026-12-18T09:00:00"}"#,
        )
        .expect("write");
        let s = load_state(&paths.state).expect("state");
        assert!(s.active <= 31.0 * 86_400.0 && s.breaks <= 31.0 * 86_400.0 && s.target <= 86_400);
    }

    #[test]
    fn log_round_trips_with_prototype_columns() {
        let paths = temp("log");
        let entry = LogEntry {
            task: "DSA, arrays".into(),
            target_secs: 3600,
            started_at: at("2026-12-18 09:00:00"),
            ended_at: at("2026-12-18 10:05:00"),
            active_secs: 3600.0,
            break_secs: 300.0,
            status: Status::Completed,
            pauses: 1,
        };
        append_log(&paths.log, &entry).expect("append");
        append_log(
            &paths.log,
            &LogEntry {
                task: "CPTS".into(),
                target_secs: 0,
                ..entry.clone()
            },
        )
        .expect("append");

        let text = fs::read_to_string(&paths.log).expect("read");
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some(LOG_FIELDS.join(",").as_str()));
        assert_eq!(
            lines.next(),
            Some("2026-12-18,\"DSA, arrays\",09:00:00,10:05:00,60.0,5.0,countdown,60,completed,1")
        );
        assert_eq!(
            lines.next(),
            Some("2026-12-18,CPTS,09:00:00,10:05:00,60.0,5.0,open,,completed,1")
        );

        let rows = read_log(&paths.log);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].task, "DSA, arrays");
        assert!((rows[0].active_min - 60.0).abs() < 1e-9);
    }

    #[test]
    fn config_reads_prototype_file_and_fills_new_keys() {
        let paths = temp("cfg");
        fs::write(
            &paths.config,
            r#"{"tasks":[{"name":"DSA","minutes":60},{"name":"MISC","minutes":0}],"pos":[1700,950],"opacity":0.92}"#,
        )
        .expect("write");
        let cfg = Config::load(&paths.config).expect("load");
        assert_eq!(cfg.tasks.len(), 2);
        assert_eq!(cfg.corner, None, "the prototype's pos is not reused");
        assert_eq!(cfg.anchor, Anchor::default());
        assert!((cfg.pill_scale - 1.0).abs() < f32::EPSILON);
        assert!(cfg.today_tasks.is_empty());
    }

    #[test]
    fn editing_a_session_changes_only_that_row() {
        let paths = temp("edit");
        let base = LogEntry {
            task: "CPTS".into(),
            target_secs: 0,
            started_at: at("2026-12-18 09:00:00"),
            ended_at: at("2026-12-18 13:10:00"),
            active_secs: 4.0 * 3600.0,
            break_secs: 600.0,
            status: Status::Stopped,
            pauses: 1,
        };
        append_log(
            &paths.log,
            &LogEntry {
                task: "DSA".into(),
                ..base.clone()
            },
        )
        .expect("append");
        append_log(&paths.log, &base).expect("append");
        append_log(
            &paths.log,
            &LogEntry {
                task: "Test".into(),
                ..base.clone()
            },
        )
        .expect("append");

        let rows = read_log(&paths.log);
        assert_eq!(
            rows.iter().map(|r| r.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );

        // Forgot to stop: 4h becomes 1h, end time follows (1h + 10 min break).
        edit_log(&paths.log, &rows[1], RowEdit::SetMinutes(60.0)).expect("edit");
        let text = fs::read_to_string(&paths.log).expect("read");
        assert!(
            text.contains("2026-12-18,CPTS,09:00:00,10:10:00,60.0,10.0,open,,edited,1"),
            "{text}"
        );
        assert!(text.contains("2026-12-18,DSA,09:00:00,13:10:00,240.0,10.0,open,,stopped,1"));

        // A test session that never happened is removed.
        let rows = read_log(&paths.log);
        edit_log(&paths.log, &rows[2], RowEdit::Delete).expect("delete");
        let rows = read_log(&paths.log);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.task != "Test"));

        // A stale row (wrong task at that position) is refused, never applied elsewhere.
        let mut stale = rows[0].clone();
        stale.task = "Gym".into();
        assert!(edit_log(&paths.log, &stale, RowEdit::Delete).is_err());
        assert_eq!(read_log(&paths.log).len(), 2);
    }

    #[test]
    fn files_with_a_byte_order_mark_still_load() {
        let paths = temp("bom");
        fs::write(
            &paths.config,
            "\u{feff}{\"tasks\":[{\"name\":\"Gym\",\"minutes\":45}]}",
        )
        .expect("write");
        assert_eq!(
            Config::load(&paths.config).expect("load").tasks[0].name,
            "Gym"
        );
        fs::write(&paths.log, "\u{feff}date,task,start,end,active_min,break_min,mode,target_min,status,pauses\n2026-12-18,DSA,09:00:00,10:00:00,60.0,0.0,countdown,60,completed,0\n")
            .expect("write");
        assert_eq!(read_log(&paths.log).len(), 1);
    }

    #[test]
    fn today_tasks_drop_off_on_a_new_day() {
        let day = when::date(2026, 12, 18).expect("date");
        let mut cfg = Config::default();
        cfg.today_tasks.push(TodayTask {
            name: "Resume".into(),
            date: day,
        });
        assert!(!cfg.prune_today_tasks(day));
        assert!(cfg.prune_today_tasks(when::add_days(day, 1)));
        assert!(cfg.today_tasks.is_empty());
    }

    #[test]
    fn saved_session_reads_python_timestamps() {
        let s = SavedSession {
            task: "CPTS".into(),
            target: 0,
            active: 125.5,
            breaks: 0.0,
            pauses: 0,
            paused: false,
            started_at: "2026-12-18T09:00:00.123456".into(),
            saved_at: "2026-12-18T09:02:05".into(),
        };
        assert_eq!(
            s.started().map(|t| when::hms(t.time())),
            Some("09:00:00".into())
        );
        assert!(s.saved().is_some());
    }
}
