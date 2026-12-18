//! The app: one always-on-top window that is a pill, grows into a panel, and opens into
//! a full view.
//!
//! The compact window is a fixed transparent canvas; only the visible shape is part of
//! the window (`SetWindowRgn`), so clicks around the pill reach the desktop. The pill and
//! panel morph inside that canvas, which keeps the animation smooth without resizing
//! the OS window every frame.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::{
    Align2, Color32, CornerRadius, FontId, Key, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2, ViewportCommand, pos2, vec2,
};

use crate::drag;
use crate::pixel;
use crate::place::{self, Anchor, Area};
use crate::session::{Finish, Session, recovered_entry};
use crate::stats::{History, Range, Stats, day_step};
use crate::store::{
    Config, LogEntry, LogRow, MAX_TASK_MINUTES, Paths, RowEdit, Saved, SavedSession, Status, Task,
    TodayTask, edit_log, flush_pending, load_state, read_log, remove_state, save_entry, save_state,
};
use crate::theme::{self, G0, G1, G2, G3, G4, GHOST, LED, T2, ease};
use crate::when;
use crate::win::{self, Hwnd, Role};

/// Size of the compact canvas in points: room for the tallest panel.
pub const CANVAS: Vec2 = vec2(340.0, 460.0);
/// Size of the full view in points.
pub const FULL: Vec2 = vec2(1000.0, 680.0);
const PANEL_W: f32 = 320.0;
/// Strip kept free along the canvas's top edge, where Windows paints a light line.
const TOP_INSET: f32 = 2.0;
/// Gap between the pill and the display's edges until it's first moved.
const MARGIN: f32 = 12.0;
const PAD: f32 = 20.0;
const ROW_H: f32 = 36.0;
/// Save the running session at most this often.
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// How often to retry adding waiting sessions to a locked log.
const RETRY_EVERY: Duration = Duration::from_secs(5);
/// Clock differences below this are normal jitter, not sleep.
const MIN_SLEEP: Duration = Duration::from_secs(2);
/// Longest wait for Windows to resize the window before drawing at whatever size it has.
const MAX_RESIZE: Duration = Duration::from_millis(400);
/// Time Windows needs after the window first appears before drawings in it last.
const WINDOW_READY: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Pill,
    Panel,
    Full,
}

impl View {
    fn role(self) -> Role {
        match self {
            Self::Pill => Role::Pill,
            Self::Panel => Role::Panel,
            Self::Full => Role::App,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FullTab {
    Log,
    History,
    Settings,
}

#[derive(Debug, Clone)]
enum Prompt {
    /// A session was running when the app last closed.
    Recover(SavedSession),
    /// Quitting with a session running.
    Quit,
}

/// The visible shape moving from one rect to another.
#[derive(Debug, Clone, Copy)]
struct Morph {
    from: Rect,
    to: Rect,
    start: Instant,
}

/// A window that is new or has a new size is white wherever it hasn't been drawn yet, and
/// its shape would let that show. So it's hidden, drawn once all over, shaped, then shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstDraw {
    /// Hidden; this frame covers the whole window.
    Whole,
    /// Hidden; this frame has the final shape.
    Shaped,
    /// That frame is on screen now: show the window.
    Show,
    Done,
}

/// A task as listed in the panel: daily or today-only.
#[derive(Debug, Clone)]
struct ListItem {
    name: String,
    minutes: u32,
    today_only: bool,
}

pub struct App {
    paths: Paths,
    cfg: Config,
    rows: Vec<LogRow>,
    stats: Stats,
    session: Option<Session>,
    view: View,
    /// True while the panel shows the task list instead of the running timer.
    picking: bool,
    full_tab: FullTab,
    history_range: Range,
    prompt: Option<Prompt>,
    morph: Option<Morph>,
    shown: Rect,
    panel_h: f32,
    note: Option<(String, Instant)>,
    flash_until: Option<Instant>,
    hwnd: Option<Hwnd>,
    last_save: Instant,
    custom_open: bool,
    custom_name: String,
    discard_armed: Option<Instant>,
    selected: usize,
    had_focus: bool,
    last_shape: Option<[i32; 4]>,
    resize_pending: bool,
    resize_since: Instant,
    first_draw: FirstDraw,
    /// When the window first appeared on screen.
    visible_since: Option<Instant>,
    /// Window size in pixels that has been drawn all over at least once.
    drawn_size: Option<[i32; 2]>,
    /// Last move asked for and where the window was then, so a move Windows refuses isn't
    /// repeated every frame.
    asked: Option<((i32, i32), Area)>,
    new_task_name: String,
    new_task_minutes: u32,
    quitting: bool,
    /// Today's session being edited: (log row index, minutes in the field).
    editing: Option<(usize, u32)>,
    /// Delete was clicked once on the session being edited.
    delete_armed: bool,
    /// When to next try moving waiting sessions into the log; `None` = none waiting.
    retry_at: Option<Instant>,
    /// The last attempt to write the crash-recovery file failed, and the user was told.
    save_failed: bool,
    /// Both clocks at the last frame, to notice time spent asleep.
    last_tick: (Instant, Option<Duration>),
    /// Where the pill's corner was let go, and when, while it glides into place.
    glide: Option<([f32; 2], Instant)>,
    #[cfg_attr(
        not(debug_assertions),
        expect(dead_code, reason = "read only by the debug preview hook")
    )]
    preview_done: bool,
}

impl App {
    pub fn new(paths: Paths, mut cfg: Config, hwnd: Option<Hwnd>) -> Self {
        let today = when::today();
        if cfg.prune_today_tasks(today) {
            let _ = cfg.save(&paths.config);
        }
        let waiting = flush_pending(&paths).is_err();
        let rows = read_log(&paths.log);
        let stats = Stats::build(&rows, today);
        let mut app = Self {
            paths,
            cfg,
            rows,
            stats,
            session: None,
            view: View::Pill,
            picking: false,
            full_tab: FullTab::Log,
            history_range: Range::Months4,
            prompt: None,
            morph: None,
            shown: Rect::NOTHING,
            panel_h: 300.0,
            note: None,
            flash_until: None,
            hwnd,
            last_save: Instant::now(),
            custom_open: false,
            custom_name: String::new(),
            discard_armed: None,
            selected: 0,
            had_focus: false,
            last_shape: None,
            asked: None,
            resize_pending: false,
            resize_since: Instant::now(),
            first_draw: FirstDraw::Done,
            visible_since: None,
            drawn_size: None,
            new_task_name: String::new(),
            new_task_minutes: 0,
            quitting: false,
            retry_at: waiting.then(|| Instant::now() + RETRY_EVERY),
            save_failed: false,
            last_tick: (Instant::now(), win::awake_time()),
            glide: None,
            editing: None,
            delete_armed: false,
            preview_done: false,
        };
        if let Some(saved) = load_state(&app.paths.state) {
            if recovered_entry(&saved).is_some() {
                app.prompt = Some(Prompt::Recover(saved));
                app.view = View::Panel;
            } else {
                remove_state(&app.paths.state);
            }
        }
        if let Some(h) = hwnd {
            h.set_role(app.view.role());
        }
        app
    }

    // ------------------------------------------------------------------ actions

    fn note(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now() + Duration::from_secs(5)));
    }

    fn reload_stats(&mut self) {
        self.stats = Stats::build(&self.rows, when::today());
    }

    /// Saves a finished session. Returns false when it couldn't be stored anywhere, in which
    /// case the caller must keep its own copy.
    fn log_entry(&mut self, entry: &LogEntry) -> bool {
        let what = format!("{} · {}", entry.task, short(entry.active_secs));
        match save_entry(&self.paths, entry) {
            Ok(Saved::Logged) => {
                let done = entry.status == Status::Completed;
                self.retry_at = None;
                self.reload_log();
                self.note(format!("{what} logged{}", if done { ", done" } else { "" }));
                true
            }
            Ok(Saved::Waiting) => {
                self.retry_at = Some(Instant::now() + RETRY_EVERY);
                self.note(format!("{what} saved; log file is open elsewhere"));
                true
            }
            Err(_) => false,
        }
    }

    fn reload_log(&mut self) {
        self.rows = read_log(&self.paths.log);
        self.reload_stats();
    }

    fn start(&mut self, name: &str, minutes: u32) {
        if !self.stop(Status::Stopped) {
            return;
        }
        let now = Instant::now();
        self.session = Some(Session::start(name, minutes, now, when::now()));
        self.picking = false;
        self.custom_open = false;
        self.save_session(now, true);
    }

    /// Ends the running session, if any. Returns false when it couldn't be saved; it then
    /// stays open, paused, so no time is lost.
    fn stop(&mut self, status: Status) -> bool {
        self.discard_armed = None;
        let Some(s) = &self.session else { return true };
        let now = Instant::now();
        match s.finish(status, now, when::now()) {
            Finish::Log(entry) => {
                if !self.log_entry(&entry) {
                    if let Some(s) = self.session.as_mut().filter(|s| !s.is_paused()) {
                        s.toggle_pause(now);
                    }
                    self.picking = false;
                    self.save_session(now, true);
                    self.note("couldn't save it; session kept, paused");
                    return false;
                }
            }
            Finish::TooShort => self.note("under 10s, not logged"),
        }
        self.session = None;
        remove_state(&self.paths.state);
        true
    }

    fn discard(&mut self) {
        if let Some(s) = self.session.take() {
            remove_state(&self.paths.state);
            self.note(format!("{} session discarded", s.task));
        }
        self.discard_armed = None;
        self.picking = true;
    }

    fn toggle_pause(&mut self) {
        let now = Instant::now();
        if let Some(s) = self.session.as_mut() {
            s.toggle_pause(now);
        }
        self.save_session(now, true);
    }

    fn save_session(&mut self, now: Instant, force: bool) {
        let Some(s) = &self.session else { return };
        if !force && now.duration_since(self.last_save) < SAVE_EVERY {
            return;
        }
        self.last_save = now;
        let failed = save_state(&self.paths.state, &s.snapshot(now, when::now())).is_err();
        if failed && !self.save_failed {
            self.note("can't write the crash-recovery file");
        }
        self.save_failed = failed;
    }

    fn open(&mut self, path: &Path) {
        if win::open_in_explorer(path).is_err() {
            self.note("couldn't open Windows Explorer");
        }
    }

    fn save_cfg(&mut self) {
        if self.cfg.save(&self.paths.config).is_err() {
            self.note("couldn't save settings");
        }
    }

    fn add_today_task(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let today = when::today();
        let exists = self
            .cfg
            .tasks
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(name))
            || self
                .cfg
                .today_tasks
                .iter()
                .any(|t| t.name.eq_ignore_ascii_case(name));
        if !exists {
            self.cfg.today_tasks.push(TodayTask {
                name: name.to_string(),
                date: today,
            });
            self.save_cfg();
        }
        self.start(name, 0);
    }

    fn list(&self) -> Vec<ListItem> {
        let daily = self.cfg.tasks.iter().map(|t| ListItem {
            name: t.name.clone(),
            minutes: t.minutes,
            today_only: false,
        });
        let today = self.cfg.today_tasks.iter().map(|t| ListItem {
            name: t.name.clone(),
            minutes: 0,
            today_only: true,
        });
        daily.chain(today).collect()
    }

    /// Daily tasks with no time logged today, in list order.
    fn still_to_do(&self) -> Vec<String> {
        self.cfg
            .tasks
            .iter()
            .filter(|t| self.stats.task_today(&t.name) < 1.0)
            .filter(|t| self.session.as_ref().is_none_or(|s| s.task != t.name))
            .map(|t| t.name.clone())
            .collect()
    }

    fn set_view(&mut self, ctx: &egui::Context, view: View) {
        if view == self.view {
            return;
        }
        let from = self.view;
        self.view = view;
        self.custom_open = false;
        if view == View::Panel {
            self.picking = self.session.is_none();
            self.selected = 0;
            self.had_focus = false;
        }
        match (from, view) {
            (_, View::Full) => {
                if let Some(h) = self.hwnd {
                    let size = px(FULL, ctx.pixels_per_point());
                    let (corner, _) = self.home(ctx.pixels_per_point());
                    let area = area_at(self.cfg.anchor.inside(corner));
                    let (x, y) = place::centered((size[0] as i32, size[1] as i32), area);
                    h.move_to(x, y);
                }
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(FULL));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                self.morph = None;
                self.await_resize();
                // Other windows may cover it, so it needs a taskbar button to find it again.
                if let Some(h) = self.hwnd {
                    h.set_role(view.role());
                    h.set_on_top(false);
                }
            }
            (View::Full, _) => {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(CANVAS));
                self.morph = None;
                self.await_resize(); // then `settle` puts it back beside the pill's corner
                if let Some(h) = self.hwnd {
                    h.set_role(view.role());
                    h.set_on_top(true);
                }
                self.asked = None;
            }
            _ => {
                if let Some(h) = self.hwnd {
                    h.set_role(view.role());
                }
                if view == View::Panel {
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                self.morph = Some(Morph {
                    from: self.shown,
                    to: self.shown,
                    start: Instant::now(),
                });
            }
        }
    }

    /// Hides the window until it has its new size and has been drawn; see [`FirstDraw`].
    fn await_resize(&mut self) {
        self.resize_pending = true;
        self.resize_since = Instant::now();
        if let Some(h) = self.hwnd {
            h.set_hidden(true);
        }
    }

    /// Moves [`FirstDraw`] on by one frame. `size` is the window's size in pixels.
    fn advance_first_draw(&mut self, size: [i32; 2]) {
        let Some(h) = self.hwnd else { return };
        if h.is_visible() {
            self.visible_since.get_or_insert_with(Instant::now);
        }
        if self
            .visible_since
            .is_none_or(|t| t.elapsed() < WINDOW_READY)
        {
            // What's drawn now is thrown away once Windows has finished setting the window up.
            h.set_hidden(true);
            self.drawn_size = None;
            self.first_draw = FirstDraw::Whole;
            return;
        }
        if self.drawn_size != Some(size) {
            self.drawn_size = Some(size);
            self.first_draw = FirstDraw::Whole;
            self.last_shape = None;
            h.set_hidden(true);
            return;
        }
        self.first_draw = match self.first_draw {
            FirstDraw::Whole => FirstDraw::Shaped,
            FirstDraw::Shaped => FirstDraw::Show,
            FirstDraw::Show => {
                h.set_hidden(false);
                FirstDraw::Done
            }
            FirstDraw::Done => FirstDraw::Done,
        };
    }

    /// The pill's remembered corner, or the default one, with the display area it's on.
    fn home(&self, ppp: f32) -> ([f32; 2], Area) {
        match self.cfg.corner {
            Some(corner) => (corner, area_at(self.cfg.anchor.inside(corner))),
            None => {
                let area = main_area();
                let margin = MARGIN * ppp;
                ([area.2 as f32 - margin, area.3 as f32 - margin], area)
            }
        }
    }

    /// Puts the canvas where the pill, or the panel of `size` points, is fully on its
    /// display. Also brings it back after a display is unplugged or rescaled.
    fn settle(&mut self, ppp: f32, size: Vec2, now: Instant) {
        let (corner, area) = self.home(ppp);
        let anchor = self.cfg.anchor;
        let mut corner = anchor.fit(corner, px(size, ppp), area);
        if let Some((from, start)) = self.glide {
            let t = now.saturating_duration_since(start).as_secs_f32() / theme::GLIDE_SECS;
            if t < 1.0 {
                let p = ease(t);
                corner = [0, 1].map(|i| from[i] + (corner[i] - from[i]) * p);
            } else {
                self.glide = None;
            }
        }
        self.move_window(|canvas| anchor.canvas_origin(corner, canvas, TOP_INSET * ppp));
    }

    /// Keeps the full view inside the display it's mostly on.
    fn settle_full(&mut self) {
        let Some((l, t, r, b)) = self.hwnd.and_then(Hwnd::rect) else {
            return;
        };
        let area = area_at(((l + r) / 2, (t + b) / 2));
        self.move_window(|size| place::keep_window((l, t), size, area));
    }

    /// Moves the window to the top left given by `to` for its current size, unless it's
    /// being dragged, is already there, or Windows has refused that same move.
    fn move_window(&mut self, to: impl FnOnce((i32, i32)) -> (i32, i32)) {
        let Some(h) = self.hwnd.filter(|_| !drag::active()) else {
            return;
        };
        let Some(window) = h.rect() else { return };
        let (x, y) = to((window.2 - window.0, window.3 - window.1));
        if (x, y) != (window.0, window.1) && self.asked != Some(((x, y), window)) {
            self.asked = Some(((x, y), window));
            h.move_to(x, y);
        }
    }

    /// Lets the window be dragged by `resp`, to anywhere on any display; see [`drag`]. `pill`
    /// is the pill's size in points, or `None` for the full view. Returns true while a drag
    /// is in progress.
    fn drag_window(
        &mut self,
        ctx: &egui::Context,
        resp: &egui::Response,
        pill: Option<Vec2>,
    ) -> bool {
        let Some(h) = self.hwnd else { return false };
        if resp.drag_started() {
            self.glide = None;
            drag::start(h);
        }
        if !drag::active() {
            return false;
        }
        if !resp.dragged() || resp.drag_stopped() || drag::let_go() {
            if let (Some(pill), Some(window)) = (pill, h.rect()) {
                let ppp = ctx.pixels_per_point();
                let corner = self.cfg.anchor.corner_of(window, TOP_INSET * ppp);
                let center = self.cfg.anchor.center(corner, px(pill, ppp));
                let cursor = win::cursor_pos().unwrap_or((center[0] as i32, center[1] as i32));
                self.drop_pill(corner, px(pill, ppp), area_at(cursor));
            }
            drag::finish(h, self.cfg.anchor);
            ctx.request_repaint();
        }
        true
    }

    /// Remembers a dropped pill on the display `area`. It hangs from the side with less
    /// room, so the panel opens into the other, and glides in if it was left over an edge.
    fn drop_pill(&mut self, corner: [f32; 2], pill: [f32; 2], area: Area) {
        let from = self.cfg.anchor;
        let to = Anchor::nearest(from.center(corner, pill), area);
        let left_at = from.convert(corner, pill, to);
        let home = to.fit(left_at, pill, area);
        self.cfg.corner = Some(home);
        self.cfg.anchor = to;
        self.glide = (home != left_at).then(|| (left_at, Instant::now()));
        self.shown = Rect::NOTHING;
        self.save_cfg();
    }

    fn request_quit(&mut self, ctx: &egui::Context) {
        if self.session.is_some() {
            self.prompt = Some(Prompt::Quit);
            // Only the panel can show the question.
            self.set_view(ctx, View::Panel);
        } else {
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    // ------------------------------------------------------------------ frame

    fn tick(&mut self, ctx: &egui::Context, now: Instant) {
        // Time asleep isn't work: `Instant` may run on through it, the awake clock doesn't.
        let awake = win::awake_time();
        if let (Some(was), Some(is)) = (self.last_tick.1, awake) {
            let passed = now.saturating_duration_since(self.last_tick.0);
            let asleep = passed.saturating_sub(is.saturating_sub(was));
            if asleep >= MIN_SLEEP
                && let Some(s) = self.session.as_mut()
            {
                s.skip_sleep(asleep, now);
            }
        }
        self.last_tick = (now, awake);

        if self.retry_at.is_some_and(|t| now >= t) {
            match flush_pending(&self.paths) {
                Ok(moved) => {
                    self.retry_at = None;
                    if moved {
                        self.reload_log();
                        self.note("waiting sessions added to the log");
                    }
                }
                Err(_) => self.retry_at = Some(now + RETRY_EVERY),
            }
        }

        let today = when::today();
        if today != self.stats.today {
            if self.cfg.prune_today_tasks(today) {
                self.save_cfg();
            }
            self.reload_stats();
        }
        let due = |s: &Session| s.is_due(now) && !s.is_paused();
        if self.session.as_ref().is_some_and(due) {
            self.stop(Status::Completed);
            win::beep();
            self.flash_until = Some(now + Duration::from_secs(3));
        }
        self.save_session(now, false);
        if self.note.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.note = None;
        }
        if self.flash_until.is_some_and(|t| now >= t) {
            self.flash_until = None;
        }
        if self
            .discard_armed
            .is_some_and(|t| now.duration_since(t) > Duration::from_secs(4))
        {
            self.discard_armed = None;
        }

        // Closing from outside (Alt+F4, end task prompt): log or ask first.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.request_quit(ctx);
        }

        // The panel tucks itself away when you click into another window.
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        if self.view == View::Panel {
            if focused {
                self.had_focus = true;
            } else if self.had_focus && self.prompt.is_none() {
                self.set_view(ctx, View::Pill);
            }
        }
    }

    /// When the next frame is needed, if nothing else happens first.
    fn next_wake(&self, now: Instant) -> Option<Duration> {
        if self.morph.is_some()
            || self.resize_pending
            || self.glide.is_some()
            || self.first_draw != FirstDraw::Done
        {
            return Some(Duration::ZERO);
        }
        let mut wake: Vec<Duration> = Vec::new();
        if let Some(s) = &self.session {
            let shows_seconds = !s.is_paused() || self.view != View::Pill;
            if shows_seconds {
                let ms = if s.is_paused() {
                    s.breaks(now)
                } else {
                    s.active(now)
                }
                .subsec_millis();
                wake.push(Duration::from_millis(u64::from(1000 - ms) + 5));
            }
        }
        if let Some((_, until)) = &self.note {
            wake.push(until.saturating_duration_since(now));
        }
        if let Some(t) = self.flash_until {
            wake.push(t.saturating_duration_since(now));
        }
        if let Some(t) = self.discard_armed {
            wake.push((t + Duration::from_secs(4)).saturating_duration_since(now));
        }
        if let Some(t) = self.retry_at {
            wake.push(t.saturating_duration_since(now));
        }
        let to_midnight = {
            let (h, m, s) = when::now().time().as_hms();
            let passed = u64::from(h) * 3600 + u64::from(m) * 60 + u64::from(s);
            Duration::from_secs(86_401 - passed)
        };
        wake.push(to_midnight);
        wake.into_iter().min()
    }

    /// The pill's or panel's place inside the canvas: the corner it hangs from.
    fn hang(&self, canvas: Rect, size: Vec2) -> Rect {
        let Anchor { left, top } = self.cfg.anchor;
        let x = if left {
            canvas.min.x
        } else {
            canvas.max.x - size.x
        };
        let y = if top {
            canvas.min.y + TOP_INSET
        } else {
            canvas.max.y - size.y
        };
        Rect::from_min_size(pos2(x, y), size)
    }

    fn compact_target(&self, ui: &Ui) -> Rect {
        let canvas = ui.max_rect();
        match self.view {
            View::Pill => self.hang(canvas, self.pill_size(ui)),
            View::Panel => self.hang(canvas, vec2(PANEL_W, self.panel_h)),
            View::Full => canvas,
        }
    }

    fn apply_shape(&mut self, ctx: &egui::Context, rect: Rect, radius: f32) {
        let Some(h) = self.hwnd else { return };
        let ppp = ctx.pixels_per_point();
        if self.first_draw == FirstDraw::Whole
            && let Some([w, height]) = self.drawn_size
        {
            h.set_shape(0, 0, w, height, 0);
            return;
        }
        let r = rect.expand(1.0);
        // Windows paints a 1px light line over the top row of a frameless window; keep that
        // row outside the shape.
        let px = [
            (r.min.x * ppp).floor() as i32,
            ((r.min.y * ppp).floor() as i32).max(1),
            (r.max.x * ppp).ceil() as i32,
            (r.max.y * ppp).ceil() as i32,
        ];
        if self.last_shape != Some(px) {
            self.last_shape = Some(px);
            h.set_shape(
                px[0],
                px[1],
                px[2],
                px[3],
                (radius * ppp).round() as i32 + 1,
            );
        }
    }

    fn pill_size(&self, ui: &Ui) -> Vec2 {
        let s = self.cfg.pill_scale;
        let h = 36.0 * s;
        let (digits, label) = self.pill_content(Instant::now());
        let label_w = if label.is_empty() {
            0.0
        } else {
            let g = ui
                .painter()
                .layout_no_wrap(label, FontId::proportional(13.0 * s), T2);
            g.size().x + 10.0 * s
        };
        let led = if self.session.is_some() {
            16.0 * s
        } else {
            0.0
        };
        vec2(
            14.0 * s + led + pixel::width(&digits, 3.0 * s) + label_w + 16.0 * s,
            h,
        )
    }

    /// The pill's figure and its label.
    fn pill_content(&self, now: Instant) -> (String, String) {
        if let Some((note, _)) = &self.note {
            let figure = match &self.session {
                Some(s) => clock(s.remaining(now).unwrap_or_else(|| s.active(now))),
                None => hm(self.stats.today_total),
            };
            return (figure, note.clone());
        }
        match &self.session {
            Some(s) => {
                let figure = clock(s.remaining(now).unwrap_or_else(|| s.active(now)));
                let label = if s.is_paused() {
                    "paused".to_string()
                } else {
                    s.task.clone()
                };
                (figure, label)
            }
            None => {
                let todo = self.still_to_do();
                let label = match todo.as_slice() {
                    [] if self.cfg.tasks.is_empty() => "today".to_string(),
                    [] => "today · all done".to_string(),
                    [a] => format!("today · {a}"),
                    [a, b, ..] => format!("today · {a}, {b}"),
                };
                (hm(self.stats.today_total), label)
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        // Preview hook for screenshots, debug builds only: TIMELOG_PREVIEW=panel|full|running|pick.
        #[cfg(debug_assertions)]
        if let Some(preview) =
            std::env::var_os("TIMELOG_PREVIEW").and_then(|v| v.into_string().ok())
            && !self.preview_done
        {
            self.preview_done = true;
            if preview.contains("running") {
                let now = Instant::now();
                let mut s = Session::start(
                    "DSA",
                    60,
                    now - Duration::from_secs(41 * 60 + 7),
                    when::now(),
                );
                s.toggle_pause(now - Duration::from_secs(600));
                s.toggle_pause(now - Duration::from_secs(420));
                self.session = Some(s);
            }
            if preview.contains("paused")
                && let Some(s) = self.session.as_mut()
            {
                s.toggle_pause(Instant::now() - Duration::from_secs(192));
            }
            if preview.contains("panel")
                || preview.contains("pick")
                || preview.contains("custom")
                || preview.contains("quit")
            {
                self.set_view(&ctx, View::Panel);
                self.picking = preview.contains("pick") || preview.contains("custom");
                self.custom_open = preview.contains("custom");
            }
            if preview.contains("quit") {
                self.prompt = Some(Prompt::Quit);
            }
            if preview.contains("edit")
                && let Some(r) = self.rows.iter().rev().find(|r| r.date == self.stats.today)
            {
                self.editing = Some((r.index, (r.active_min.round() as u32).max(1)));
            }
            if preview.contains("full")
                || preview.contains("settings")
                || preview.contains("history")
            {
                self.set_view(&ctx, View::Full);
                if preview.contains("settings") {
                    self.full_tab = FullTab::Settings;
                }
                if preview.contains("history") {
                    self.full_tab = FullTab::History;
                    if preview.contains("all") {
                        self.history_range = Range::All;
                    }
                }
            }
        }
        self.tick(&ctx, now);

        // Minimised from the taskbar: it has no size or place to draw in.
        if self.hwnd.is_some_and(Hwnd::is_minimized) {
            if let Some(wait) = self.next_wake(now) {
                ctx.request_repaint_after(wait.max(Duration::from_millis(200)));
            }
            return;
        }

        // Wait for the OS window to reach its new size before drawing into it.
        if self.resize_pending {
            let want = if self.view == View::Full {
                FULL
            } else {
                CANVAS
            };
            let have = ui.max_rect().size();
            if (have - want).length() < 2.0 || now - self.resize_since > MAX_RESIZE {
                self.resize_pending = false;
                self.last_shape = None;
                if self.view != View::Full {
                    self.shown = self.compact_target(ui);
                }
            }
        }

        if !self.resize_pending {
            let size = px(ui.max_rect().size(), ctx.pixels_per_point());
            self.advance_first_draw(size.map(|v| v.round() as i32));
        }

        if self.view == View::Full {
            // Until the OS window has grown, the canvas is still pill-sized: draw nothing.
            if !self.resize_pending {
                self.settle_full();
                let rect = ui.max_rect();
                self.apply_shape(&ctx, rect, 16.0);
                self.full_view(ui, rect, now);
            }
        } else {
            self.compact(ui, &ctx, now);
        }

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            match self.view {
                View::Full => self.set_view(&ctx, View::Panel),
                View::Panel if self.prompt.is_none() => self.set_view(&ctx, View::Pill),
                _ => {}
            }
        }

        if let Some(wait) = self.next_wake(now) {
            if wait.is_zero() {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(wait);
            }
        }
    }
}

// ---------------------------------------------------------------------- compact views

impl App {
    fn compact(&mut self, ui: &mut Ui, ctx: &egui::Context, now: Instant) {
        if self.resize_pending {
            return;
        }
        let target = self.compact_target(ui);
        self.settle(ctx.pixels_per_point(), target.size(), now);
        if self.shown == Rect::NOTHING {
            self.shown = target;
        }
        // Start or retarget the morph when the destination changes.
        match &mut self.morph {
            Some(m) if m.to != target => {
                m.from = self.shown;
                m.to = target;
                m.start = now;
            }
            None if self.shown != target => {
                self.morph = Some(Morph {
                    from: self.shown,
                    to: target,
                    start: now,
                });
            }
            _ => {}
        }
        let mut p = 1.0;
        if let Some(m) = self.morph {
            let t = now.duration_since(m.start).as_secs_f32() / theme::GROW_SECS;
            p = ease(t);
            self.shown = lerp_rect(m.from, m.to, p);
            if t >= 1.0 {
                self.shown = m.to;
                self.morph = None;
            }
        }
        let rect = self.shown;
        let pill_like = rect.height() < 60.0;
        let radius = if pill_like { rect.height() / 2.0 } else { 16.0 };
        self.apply_shape(ctx, rect, radius);

        let painter = ui.painter().with_clip_rect(rect);
        let flashing = self.flash_until.is_some();
        let bg = if flashing && self.view == View::Pill {
            G4
        } else {
            G0
        };
        // Only the pill may be see-through; the panel is the same solid ground as the full view.
        let fill = if self.view == View::Pill && self.morph.is_none() {
            bg.gamma_multiply(self.cfg.opacity)
        } else {
            bg
        };
        painter.rect_filled(rect, CornerRadius::same(radius as u8), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(radius as u8),
            Stroke::new(1.0, theme::hairline()),
            StrokeKind::Inside,
        );

        let interactive = self.morph.is_none();
        match self.view {
            View::Pill => {
                // Crossfade: the pill's content returns once the shape has nearly closed.
                let alpha = if self.morph.is_some() {
                    ((p - 0.5) * 2.0).max(0.0)
                } else {
                    1.0
                };
                self.pill(ui, ctx, rect, alpha, flashing, now);
            }
            View::Panel => {
                let alpha = if self.morph.is_some() {
                    ((p - 0.35) / 0.65).max(0.0)
                } else {
                    1.0
                };
                let panel = self.hang(ui.max_rect(), vec2(PANEL_W, self.panel_h));
                let used = self.panel(ui, &painter, panel, alpha, interactive, now);
                if (used - self.panel_h).abs() > 0.5 {
                    self.panel_h = used.min(CANVAS.y - TOP_INSET);
                    ctx.request_repaint();
                }
            }
            View::Full => {}
        }
    }

    fn pill(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        rect: Rect,
        alpha: f32,
        flashing: bool,
        now: Instant,
    ) {
        let s = self.cfg.pill_scale;
        let painter = ui.painter().with_clip_rect(rect);
        let (digits, label) = self.pill_content(now);
        let ink = if flashing { G0 } else { G4 };
        let quiet = if flashing { G2 } else { T2 };
        let mut x = rect.min.x + 14.0 * s;
        let cy = rect.center().y;
        if let Some(sess) = &self.session {
            let led = Rect::from_center_size(pos2(x + 3.0 * s, cy), Vec2::splat(6.0 * s));
            if sess.is_paused() {
                painter.rect_stroke(
                    led,
                    1.0,
                    Stroke::new(1.0, G3.gamma_multiply(alpha)),
                    StrokeKind::Inside,
                );
            } else {
                painter.rect_filled(led, 1.0, LED.gamma_multiply(alpha));
            }
            x += 16.0 * s;
        }
        let paused = self.session.as_ref().is_some_and(Session::is_paused);
        let lit = if paused { G3 } else { ink };
        let cell = 3.0 * s;
        pixel::draw(
            &painter,
            pos2(x, cy - pixel::height(cell) / 2.0),
            &digits,
            cell,
            lit.gamma_multiply(alpha),
            if flashing {
                Color32::TRANSPARENT
            } else {
                GHOST.gamma_multiply(alpha)
            },
        );
        x += pixel::width(&digits, cell) + 10.0 * s;
        if !label.is_empty() {
            painter.text(
                pos2(x, cy),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(13.0 * s),
                quiet.gamma_multiply(alpha),
            );
        }

        if self.morph.is_some() {
            return;
        }
        let resp = ui.interact(rect, ui.scope_id().with("pill"), Sense::click_and_drag());
        if self.drag_window(ctx, &resp, Some(rect.size())) {
            // Being moved; a drag is never also a click.
        } else if resp.clicked() || resp.secondary_clicked() {
            self.set_view(ctx, View::Panel);
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    /// Draws the panel; returns the height its content needs.
    fn panel(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        rect: Rect,
        alpha: f32,
        live: bool,
        now: Instant,
    ) -> f32 {
        let a = |c: Color32| c.gamma_multiply(alpha);
        let left = rect.min.x + PAD;
        let right = rect.max.x - PAD;
        // Lay out from the top of the final panel; the clip reveals it as the shape grows.
        let mut y = rect.min.y + 16.0;

        if let Some(prompt) = self.prompt.clone() {
            return self.prompt_view(ui, painter, rect, prompt, alpha, live) - rect.min.y;
        }

        let timer = self.session.is_some() && !self.picking;
        if timer {
            let Some(s) = self.session.clone() else {
                return 0.0;
            };
            // Header: LED, task, kind.
            let led = Rect::from_min_size(pos2(left, y + 7.0), Vec2::splat(6.0));
            if s.is_paused() {
                painter.rect_stroke(led, 1.0, Stroke::new(1.0, a(G3)), StrokeKind::Inside);
            } else {
                painter.rect_filled(led, 1.0, a(LED));
            }
            painter.text(
                pos2(left + 16.0, y + 10.0),
                Align2::LEFT_CENTER,
                &s.task,
                FontId::proportional(14.0),
                a(G4),
            );
            let kind = s
                .target
                .map_or("open".to_string(), |t| format!("{} min", t.as_secs() / 60));
            painter.text(
                pos2(right, y + 10.0),
                Align2::RIGHT_CENTER,
                kind,
                FontId::proportional(13.0),
                a(T2),
            );
            y += 20.0 + 18.0;

            // The big figure.
            let figure = clock(s.remaining(now).unwrap_or_else(|| s.active(now)));
            let cell = 8.0;
            let lit = if s.is_paused() { G3 } else { G4 };
            pixel::draw(painter, pos2(left, y), &figure, cell, a(lit), a(GHOST));
            y += pixel::height(cell) + 14.0;

            // Meta line.
            let started = when::clock(s.started_at.time());
            let meta = if s.is_paused() {
                format!("on a break · {}", clock(s.breaks(now)))
            } else {
                let breaks = match s.pauses {
                    0 => String::new(),
                    1 => " · 1 break".to_string(),
                    n => format!(" · {n} breaks"),
                };
                format!("started {started}{breaks}")
            };
            painter.text(
                pos2(left, y + 8.0),
                Align2::LEFT_CENTER,
                meta,
                FontId::proportional(13.0),
                a(T2),
            );
            y += 16.0 + 12.0;

            // Segment bar: countdown progress, or a fixed 4-hour scale for open tasks.
            let (lit_frac, cells) = match s.progress(now) {
                Some(p) => (p, 20),
                None => ((s.active(now).as_secs_f32() / (4.0 * 3600.0)).min(1.0), 24),
            };
            segments(
                painter,
                Rect::from_min_size(pos2(left, y), vec2(right - left, 8.0)),
                cells,
                lit_frac,
                alpha,
            );
            y += 8.0 + 20.0;

            // Controls.
            let bw = (right - left - 16.0) / 3.0;
            let pause_label = if s.is_paused() { "Resume" } else { "Pause" };
            if button(
                ui,
                painter,
                Rect::from_min_size(pos2(left, y), vec2(bw, 32.0)),
                "pause",
                pause_label,
                Kind::Primary,
                alpha,
                live,
            ) {
                self.toggle_pause();
            }
            if button(
                ui,
                painter,
                Rect::from_min_size(pos2(left + bw + 8.0, y), vec2(bw, 32.0)),
                "stop",
                "Stop",
                Kind::Quiet,
                alpha,
                live,
            ) && self.stop(Status::Stopped)
            {
                self.picking = true;
            }
            if button(
                ui,
                painter,
                Rect::from_min_size(pos2(left + 2.0 * (bw + 8.0), y), vec2(bw, 32.0)),
                "switch",
                "Switch",
                Kind::Quiet,
                alpha,
                live,
            ) {
                self.picking = true;
                self.selected = 0;
            }
            y += 32.0;
            if live && ui.input(|i| i.key_pressed(Key::Space)) {
                self.toggle_pause();
            }
        } else {
            // Header: today's total in pixels.
            let total = self.stats.today_total
                + self
                    .session
                    .as_ref()
                    .map_or(0.0, |s| s.active(now).as_secs_f64());
            let figure = hm(total);
            pixel::draw(painter, pos2(left, y), &figure, 4.0, a(G4), a(GHOST));
            painter.text(
                pos2(
                    left + pixel::width(&figure, 4.0) + 10.0,
                    y + pixel::height(4.0) - 6.0,
                ),
                Align2::LEFT_CENTER,
                "today",
                FontId::proportional(13.0),
                a(T2),
            );
            let date = when::short_day(when::today());
            painter.text(
                pos2(right, y + pixel::height(4.0) - 6.0),
                Align2::RIGHT_CENTER,
                date,
                FontId::proportional(13.0),
                a(T2),
            );
            y += pixel::height(4.0) + 16.0;
            painter.hline(left..=right, y, Stroke::new(1.0, a(theme::hairline())));
            y += 6.0;

            let items = self.list();
            let total_rows = items.len() + 1;
            if live {
                ui.input(|i| {
                    if i.key_pressed(Key::ArrowDown) {
                        self.selected = (self.selected + 1) % total_rows;
                    }
                    if i.key_pressed(Key::ArrowUp) {
                        self.selected = (self.selected + total_rows - 1) % total_rows;
                    }
                });
            }
            let enter = live && !self.custom_open && ui.input(|i| i.key_pressed(Key::Enter));
            let mut start: Option<(String, u32)> = None;
            for (idx, item) in items.iter().enumerate() {
                let row = Rect::from_min_size(
                    pos2(rect.min.x + 8.0, y),
                    vec2(rect.width() - 16.0, ROW_H),
                );
                let resp = ui.interact(row, ui.scope_id().with(("row", idx)), Sense::click());
                let hot = live && (resp.hovered() || self.selected == idx);
                if hot {
                    painter.rect_filled(row, 8.0, a(G1));
                }
                let running = self.session.as_ref().is_some_and(|s| s.task == item.name);
                let counting = running && self.session.as_ref().is_some_and(|s| !s.is_paused());
                let done =
                    item.minutes > 0 && self.stats.completed_today.iter().any(|t| t == &item.name);
                let dot =
                    Rect::from_center_size(pos2(left + 3.0, row.center().y), Vec2::splat(6.0));
                if counting {
                    painter.rect_filled(dot, 1.0, a(LED));
                } else if running {
                    painter.rect_stroke(dot, 1.0, Stroke::new(1.0, a(G4)), StrokeKind::Inside);
                } else if done {
                    painter.rect_filled(dot, 1.0, a(G4));
                } else {
                    painter.rect_stroke(dot, 1.0, Stroke::new(1.0, a(G3)), StrokeKind::Inside);
                }
                let name_color = if done && !running { T2 } else { G4 };
                let galley = painter.layout_no_wrap(
                    item.name.clone(),
                    FontId::proportional(14.0),
                    a(name_color),
                );
                let name_w = galley.size().x;
                painter.galley(
                    pos2(left + 16.0, row.center().y - galley.size().y / 2.0),
                    galley,
                    a(name_color),
                );
                if item.today_only {
                    painter.text(
                        pos2(left + 24.0 + name_w, row.center().y),
                        Align2::LEFT_CENTER,
                        "today",
                        FontId::proportional(12.0),
                        a(T2),
                    );
                }
                let logged = self.stats.task_today(&item.name)
                    + if running {
                        self.session
                            .as_ref()
                            .map_or(0.0, |s| s.active(now).as_secs_f64())
                    } else {
                        0.0
                    };
                // Logged/target for countdowns, logged for open tasks; "-" until started.
                let spent = if logged >= 60.0 {
                    hm(logged)
                } else {
                    "-".into()
                };
                let figure = if item.minutes > 0 {
                    format!("{spent}/{}", hm(f64::from(item.minutes * 60)))
                } else {
                    spent
                };
                pixel::draw_at(
                    painter,
                    pos2(right, row.center().y),
                    Align2::RIGHT_CENTER,
                    &figure,
                    2.0,
                    a(T2),
                );
                if item.minutes == 0 {
                    let fw = pixel::width(&figure, 2.0);
                    painter.text(
                        pos2(right - fw - 10.0, row.center().y),
                        Align2::RIGHT_CENTER,
                        "open",
                        FontId::proportional(12.0),
                        a(T2),
                    );
                }
                if live && (resp.clicked() || (enter && self.selected == idx)) {
                    start = Some((item.name.clone(), item.minutes));
                }
                y += ROW_H;
            }

            // Custom / misc task for today.
            let row =
                Rect::from_min_size(pos2(rect.min.x + 8.0, y), vec2(rect.width() - 16.0, ROW_H));
            let custom_idx = items.len();
            if self.custom_open {
                painter.rect_filled(row, 8.0, a(G1));
                let edit_rect = Rect::from_min_max(
                    pos2(left + 16.0, row.min.y + 6.0),
                    pos2(right, row.max.y - 6.0),
                );
                let resp = ui.put(
                    edit_rect,
                    egui::TextEdit::singleline(&mut self.custom_name)
                        .hint_text("What are you working on")
                        .frame(egui::Frame::NONE)
                        .font(FontId::proportional(14.0))
                        .text_color(G4),
                );
                if !resp.has_focus() && !resp.lost_focus() {
                    resp.request_focus();
                }
                if resp.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        let name = std::mem::take(&mut self.custom_name);
                        self.add_today_task(&name);
                    } else {
                        self.custom_open = false;
                    }
                }
            } else {
                let resp = ui.interact(row, ui.scope_id().with("custom"), Sense::click());
                let hot = live && (resp.hovered() || self.selected == custom_idx);
                if hot {
                    painter.rect_filled(row, 8.0, a(G1));
                }
                // A pixel cross in the same column and size as the row dots.
                let c = pos2(left + 3.0, row.center().y);
                painter.rect_filled(Rect::from_center_size(c, vec2(6.0, 2.0)), 0.0, a(T2));
                painter.rect_filled(Rect::from_center_size(c, vec2(2.0, 6.0)), 0.0, a(T2));
                painter.text(
                    pos2(left + 16.0, row.center().y),
                    Align2::LEFT_CENTER,
                    "Custom task for today",
                    FontId::proportional(14.0),
                    a(T2),
                );
                if live && (resp.clicked() || (enter && self.selected == custom_idx)) {
                    self.custom_open = true;
                    self.custom_name.clear();
                }
            }
            y += ROW_H;
            if let Some((name, minutes)) = start {
                self.start(&name, minutes);
            }
        }

        // Footer.
        y += 14.0;
        painter.hline(left..=right, y, Stroke::new(1.0, a(theme::hairline())));
        y += 4.0;
        let fy = y + 14.0;
        if let Some((note, _)) = &self.note {
            painter.text(
                pos2(left, fy),
                Align2::LEFT_CENTER,
                note,
                FontId::proportional(12.0),
                a(T2),
            );
        } else if timer {
            let total = self.stats.today_total
                + self
                    .session
                    .as_ref()
                    .map_or(0.0, |s| s.active(now).as_secs_f64());
            let r = painter.text(
                pos2(left, fy),
                Align2::LEFT_CENTER,
                "today",
                FontId::proportional(12.0),
                a(T2),
            );
            pixel::draw_at(
                painter,
                pos2(r.max.x + 8.0, fy),
                Align2::LEFT_CENTER,
                &hm(total),
                2.0,
                a(T2),
            );
        }
        let mut fx = right;
        if link(ui, painter, &mut fx, fy, "quit", "Quit", alpha, live) {
            self.request_quit(ui.ctx());
        }
        if link(ui, painter, &mut fx, fy, "full", "Full view", alpha, live) {
            self.set_view(ui.ctx(), View::Full);
        }
        if self.picking && self.session.is_some() {
            if link(ui, painter, &mut fx, fy, "back", "Back", alpha, live) {
                self.picking = false;
            }
            let label = if self.discard_armed.is_some() {
                "Sure? Discard"
            } else {
                "Discard"
            };
            let mut lx = left + 0.0;
            if link_left(ui, painter, &mut lx, fy, "discard", label, alpha, live) {
                if self.discard_armed.is_some() {
                    self.discard();
                } else {
                    self.discard_armed = Some(Instant::now());
                }
            }
        }
        y += 28.0;
        y - rect.min.y + 4.0
    }

    fn prompt_view(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        rect: Rect,
        prompt: Prompt,
        alpha: f32,
        live: bool,
    ) -> f32 {
        let a = |c: Color32| c.gamma_multiply(alpha);
        let left = rect.min.x + PAD;
        let right = rect.max.x - PAD;
        let mut y = rect.min.y + 20.0;
        let (title, body, buttons): (&str, String, Vec<(&str, &str, Kind)>) = match &prompt {
            Prompt::Recover(s) => (
                "Unfinished session",
                format!(
                    "{} was running ({}) when LOG closed.",
                    s.task,
                    short(s.active)
                ),
                vec![
                    ("resume", "Resume", Kind::Primary),
                    ("log", "Log it", Kind::Quiet),
                ],
            ),
            Prompt::Quit => (
                "Quit LOG",
                format!(
                    "{} is still running. Log it before quitting?",
                    self.session
                        .as_ref()
                        .map_or("A session".to_string(), |s| s.task.clone())
                ),
                vec![
                    ("logquit", "Log & quit", Kind::Primary),
                    ("dropquit", "Don't log", Kind::Quiet),
                    ("cancel", "Cancel", Kind::Quiet),
                ],
            ),
        };
        painter.text(
            pos2(left, y + 8.0),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(14.0),
            a(G4),
        );
        y += 28.0;
        let galley = painter.layout(body, FontId::proportional(13.0), a(T2), right - left);
        let h = galley.size().y;
        painter.galley(pos2(left, y), galley, a(T2));
        y += h + 20.0;
        let n = buttons.len() as f32;
        let bw = (right - left - 8.0 * (n - 1.0)) / n;
        let mut chosen = None;
        for (i, (id, label, kind)) in buttons.iter().enumerate() {
            let r = Rect::from_min_size(pos2(left + i as f32 * (bw + 8.0), y), vec2(bw, 32.0));
            if button(ui, painter, r, id, label, *kind, alpha, live) {
                chosen = Some(*id);
            }
        }
        y += 32.0 + 20.0;
        match (chosen, prompt) {
            (Some("resume"), Prompt::Recover(s)) => {
                self.session = Session::resume_saved(&s, Instant::now());
                self.prompt = None;
                self.picking = false;
            }
            (Some("log"), Prompt::Recover(s)) => {
                if recovered_entry(&s).is_none_or(|entry| self.log_entry(&entry)) {
                    remove_state(&self.paths.state);
                    self.prompt = None;
                    self.picking = true;
                } else {
                    self.note("couldn't save it; try again");
                }
            }
            (Some("logquit"), Prompt::Quit) => {
                self.prompt = None;
                if self.stop(Status::Stopped) {
                    self.quitting = true;
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            }
            (Some("dropquit"), Prompt::Quit) => {
                self.session = None;
                remove_state(&self.paths.state);
                self.quitting = true;
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            (Some("cancel"), _) => self.prompt = None,
            _ => {}
        }
        y
    }
}

// ---------------------------------------------------------------------- full view

impl App {
    fn full_view(&mut self, ui: &mut Ui, rect: Rect, now: Instant) {
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 16.0, G0);
        painter.rect_stroke(
            rect,
            16.0,
            Stroke::new(1.0, theme::hairline()),
            StrokeKind::Inside,
        );
        let left = rect.min.x + 32.0;
        let right = rect.max.x - 32.0;
        let mut y = rect.min.y + 24.0;

        // Header doubles as the window's drag handle.
        let header = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + 64.0));
        let drag = ui.interact(header, ui.scope_id().with("full-drag"), Sense::drag());
        self.drag_window(&ui.ctx().clone(), &drag, None);
        let running = self.session.as_ref().is_some_and(|s| !s.is_paused());
        // The logo; its colon is the power light, lit only while a session counts.
        let (cell, top) = (2.0, pos2(left, y + 1.0));
        pixel::draw(&painter, top, "L:OG", cell, G4, Color32::TRANSPARENT);
        let colon = top + vec2(pixel::width("L", cell) + cell, 0.0);
        let light = if running { LED } else { G3 };
        pixel::draw(&painter, colon, ":", cell, light, Color32::TRANSPARENT);
        let mut tx = left + 70.0;
        for (tab, label) in [
            (FullTab::Log, "Today"),
            (FullTab::History, "History"),
            (FullTab::Settings, "Tasks & settings"),
        ] {
            let g = painter.layout_no_wrap(label.to_string(), FontId::proportional(13.0), T2);
            let r = Rect::from_min_size(pos2(tx, y - 4.0), vec2(g.size().x + 20.0, 24.0));
            let resp = ui.interact(r, ui.scope_id().with(("tab", label)), Sense::click());
            let on = self.full_tab == tab;
            if on {
                painter.rect_filled(r, 6.0, G2);
            } else if resp.hovered() {
                painter.rect_filled(r, 6.0, G1);
            }
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(13.0),
                if on { G4 } else { T2 },
            );
            if resp.clicked() {
                self.full_tab = tab;
            }
            tx = r.max.x + 4.0;
        }
        let mut fx = right;
        if link(
            ui,
            &painter,
            &mut fx,
            y + 8.0,
            "close-full",
            "Back to pill",
            1.0,
            true,
        ) {
            self.set_view(ui.ctx(), View::Pill);
            return;
        }
        if link(
            ui,
            &painter,
            &mut fx,
            y + 8.0,
            "quit-full",
            "Quit",
            1.0,
            true,
        ) {
            self.request_quit(ui.ctx());
            return;
        }
        // Confirmations ("CPTS session deleted") take the date's place for a few seconds.
        let (header_text, header_color) = match &self.note {
            Some((note, _)) => (note.clone(), G4),
            None => (when::long_day(when::today()), T2),
        };
        painter.text(
            pos2(fx - 16.0, y + 8.0),
            Align2::RIGHT_CENTER,
            header_text,
            FontId::proportional(13.0),
            header_color,
        );
        y += 40.0;
        painter.hline(left..=right, y, Stroke::new(1.0, theme::hairline()));
        y += 28.0;

        match self.full_tab {
            FullTab::Log => self.full_log(ui, &painter, left, right, y, rect.max.y - 28.0, now),
            FullTab::History => {
                self.full_history(ui, &painter, left, right, y, rect.max.y - 28.0, now);
            }
            FullTab::Settings => self.full_settings(ui, &painter, left, right, y),
        }
    }

    #[expect(clippy::too_many_arguments, reason = "layout edges passed explicitly")]
    fn full_log(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        left: f32,
        right: f32,
        top: f32,
        bottom: f32,
        now: Instant,
    ) {
        let live = self
            .session
            .as_ref()
            .map_or(0.0, |s| s.active(now).as_secs_f64());
        let today_total = self.stats.today_total + live;

        // Figures: today large, the rest smaller; hierarchy by scale alone.
        let mut y = top;
        painter.text(
            pos2(left, y),
            Align2::LEFT_TOP,
            "Today",
            FontId::proportional(13.0),
            T2,
        );
        pixel::draw(
            painter,
            pos2(left, y + 24.0),
            &hm(today_total),
            10.0,
            G4,
            GHOST,
        );
        let week_total = self.stats.week_total + live;
        let mut fx = left + 330.0;
        for (label, value) in [
            ("This week", hm(week_total)),
            (
                "Sessions today",
                self.stats.sessions_today.len().to_string(),
            ),
            ("Daily tasks left", self.still_to_do().len().to_string()),
        ] {
            painter.text(
                pos2(fx, y),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(13.0),
                T2,
            );
            pixel::draw(painter, pos2(fx, y + 24.0), &value, 5.0, G4, GHOST);
            fx += 170.0;
        }
        y += 24.0 + pixel::height(10.0) + 32.0;

        let split = left + 560.0;
        // Left column: tasks today on one fixed scale.
        let mut ly = y;
        painter.text(
            pos2(left, ly),
            Align2::LEFT_TOP,
            "Tasks today",
            FontId::proportional(13.0),
            T2,
        );
        ly += 28.0;
        for item in self.list() {
            let running = self.session.as_ref().is_some_and(|s| s.task == item.name);
            let secs = self.stats.task_today(&item.name) + if running { live } else { 0.0 };
            let row_c = ly + 16.0;
            painter.text(
                pos2(left, row_c),
                Align2::LEFT_CENTER,
                &item.name,
                FontId::proportional(14.0),
                if secs > 0.0 { G4 } else { T2 },
            );
            let bar = Rect::from_min_size(pos2(left + 140.0, row_c - 5.0), vec2(240.0, 10.0));
            let frac = if item.minutes > 0 {
                (secs / f64::from(item.minutes * 60)).min(1.0) as f32
            } else {
                (secs / (4.0 * 3600.0)).min(1.0) as f32
            };
            segments(painter, bar, 24, frac, 1.0);
            let spent = if secs < 60.0 {
                "-".to_string()
            } else {
                hm(secs)
            };
            let figure = if item.minutes > 0 {
                format!("{spent}/{}", hm(f64::from(item.minutes * 60)))
            } else {
                spent
            };
            pixel::draw_at(
                painter,
                pos2(split - 32.0, row_c),
                Align2::RIGHT_CENTER,
                &figure,
                2.0,
                T2,
            );
            ly += 32.0;
        }

        ly += 20.0;
        painter.text(
            pos2(left, ly),
            Align2::LEFT_TOP,
            "Sessions",
            FontId::proportional(13.0),
            T2,
        );
        ly += 26.0;
        if self.stats.sessions_today.is_empty() && self.session.is_none() {
            painter.text(
                pos2(left, ly + 10.0),
                Align2::LEFT_CENTER,
                "Nothing logged yet today. Pick a task from the pill to start.",
                FontId::proportional(13.0),
                T2,
            );
        }
        // Today's logged sessions, newest first; each keeps its log row so it can be edited.
        let today = self.stats.today;
        type Line = (String, String, String, String, Option<LogRow>);
        let mut lines: Vec<Line> = self
            .rows
            .iter()
            .filter(|r| r.date == today)
            .rev()
            .map(|r| {
                let five = |s: &str| s.chars().take(5).collect::<String>();
                (
                    format!("{}-{}", five(&r.start), five(&r.end)),
                    r.task.clone(),
                    hm(r.active_min * 60.0),
                    r.status.clone(),
                    Some(r.clone()),
                )
            })
            .collect();
        if let Some(s) = &self.session {
            lines.insert(
                0,
                (
                    format!("{}-", when::clock(s.started_at.time())),
                    s.task.clone(),
                    hm(live),
                    if s.is_paused() { "paused" } else { "running" }.into(),
                    None,
                ),
            );
        }
        let mut action: Option<(LogRow, RowEdit)> = None;
        for (range, task, mins, status, row) in lines {
            if ly + 26.0 > bottom {
                break;
            }
            pixel::draw_at(
                painter,
                pos2(left, ly + 10.0),
                Align2::LEFT_CENTER,
                &range,
                2.0,
                T2,
            );
            if range.ends_with('-') {
                painter.text(
                    pos2(left + pixel::width(&range, 2.0) + 6.0, ly + 10.0),
                    Align2::LEFT_CENTER,
                    "now",
                    FontId::proportional(12.0),
                    T2,
                );
            }
            painter.text(
                pos2(left + 130.0, ly + 10.0),
                Align2::LEFT_CENTER,
                task,
                FontId::proportional(13.0),
                G4,
            );
            let cy = ly + 10.0;
            let editing = row.as_ref().and_then(|r| {
                self.editing
                    .filter(|(i, _)| *i == r.index)
                    .map(|(_, m)| (r, m))
            });
            if let Some((r, mut minutes)) = editing {
                // Inline editor: minutes, then Save / Delete / Cancel as quiet links.
                let field = Rect::from_min_size(pos2(left + 260.0, cy - 12.0), vec2(90.0, 24.0));
                ui.put(
                    field,
                    egui::DragValue::new(&mut minutes)
                        .range(1..=1440)
                        .speed(1.0)
                        .suffix(" min"),
                );
                self.editing = Some((r.index, minutes));
                let mut x = field.max.x + 14.0;
                if link_left(ui, painter, &mut x, cy, "edit-save", "Save", 1.0, true) {
                    action = Some((r.clone(), RowEdit::SetMinutes(f64::from(minutes))));
                }
                let del = if self.delete_armed {
                    "Sure? Delete"
                } else {
                    "Delete"
                };
                if link_left(ui, painter, &mut x, cy, "edit-delete", del, 1.0, true) {
                    if self.delete_armed {
                        action = Some((r.clone(), RowEdit::Delete));
                    } else {
                        self.delete_armed = true;
                    }
                }
                if link_left(ui, painter, &mut x, cy, "edit-cancel", "Cancel", 1.0, true) {
                    self.editing = None;
                    self.delete_armed = false;
                }
            } else {
                pixel::draw_at(
                    painter,
                    pos2(left + 340.0, cy),
                    Align2::RIGHT_CENTER,
                    &mins,
                    2.0,
                    T2,
                );
                let st_color = if status == "running" { LED } else { T2 };
                painter.text(
                    pos2(left + 360.0, cy),
                    Align2::LEFT_CENTER,
                    status,
                    FontId::proportional(12.0),
                    st_color,
                );
                // Only today's finished sessions can be changed; older days stay as logged.
                if let Some(r) = &row {
                    let mut x = split - 32.0;
                    let id = format!("edit-{}", r.index);
                    if link(ui, painter, &mut x, cy, &id, "Edit", 1.0, true) {
                        self.editing = Some((r.index, (r.active_min.round() as u32).max(1)));
                        self.delete_armed = false;
                    }
                }
            }
            ly += 26.0;
        }
        if let Some((row, edit)) = action {
            self.editing = None;
            self.delete_armed = false;
            match edit_log(&self.paths.log, &row, edit) {
                Ok(()) => {
                    self.reload_log();
                    self.note(match edit {
                        RowEdit::Delete => format!("{} session deleted", row.task),
                        RowEdit::SetMinutes(m) => {
                            format!("{} set to {}", row.task, short(m * 60.0))
                        }
                    });
                }
                Err(_) => {
                    self.reload_log();
                    self.note("couldn't change it; is the log file open elsewhere?");
                }
            }
        }

        // Right column: 12 weeks of days in fixed shades, every day the same size.
        let rx = split + 8.0;
        let mut ry = y;
        painter.text(
            pos2(rx, ry),
            Align2::LEFT_TOP,
            "Last 12 weeks",
            FontId::proportional(13.0),
            T2,
        );
        ry += 28.0;
        let cell = 20.0;
        let gap = 5.0;
        for (i, (day, secs)) in self.stats.heat.iter().enumerate() {
            let col = (i / 7) as f32;
            let row = (i % 7) as f32;
            let r = Rect::from_min_size(
                pos2(rx + 28.0 + col * (cell + gap), ry + row * (cell + gap)),
                Vec2::splat(cell),
            );
            let total = if *day == self.stats.today {
                secs + live
            } else {
                *secs
            };
            if *day > self.stats.today {
                continue;
            }
            painter.rect_filled(r, 0.0, theme::STEPS[day_step(total)]);
            if *day == self.stats.today {
                // The LED colour means "live": only while a session is counting.
                let live_now = self.session.as_ref().is_some_and(|s| !s.is_paused());
                let ring = if live_now { LED } else { G4 };
                painter.rect_stroke(
                    r.expand(2.0),
                    0.0,
                    Stroke::new(1.0, ring),
                    StrokeKind::Inside,
                );
            }
            let resp = ui.interact(r, ui.scope_id().with(("heat", i)), Sense::hover());
            resp.on_hover_text(format!("{} · {}", when::short_day(*day), short(total)));
        }
        for (row, label) in [(0.0, "Mon"), (2.0, "Wed"), (4.0, "Fri"), (6.0, "Sun")] {
            painter.text(
                pos2(rx, ry + row * (cell + gap) + cell / 2.0),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.0),
                T2,
            );
        }
        ry += 7.0 * (cell + gap) + 10.0;
        let mut kx = rx + 28.0;
        painter.text(
            pos2(kx, ry + 6.0),
            Align2::LEFT_CENTER,
            "none",
            FontId::proportional(11.0),
            T2,
        );
        kx += 34.0;
        for c in theme::STEPS {
            painter.rect_filled(Rect::from_min_size(pos2(kx, ry), Vec2::splat(12.0)), 0.0, c);
            kx += 16.0;
        }
        painter.text(
            pos2(kx + 4.0, ry + 6.0),
            Align2::LEFT_CENTER,
            "4h+",
            FontId::proportional(11.0),
            T2,
        );
        ry += 36.0;

        painter.text(
            pos2(rx, ry),
            Align2::LEFT_TOP,
            "This week by task",
            FontId::proportional(13.0),
            T2,
        );
        ry += 26.0;
        let mut week = self.stats.week_by_task.clone();
        if let Some(s) = &self.session {
            match week.iter_mut().find(|(t, _)| t == &s.task) {
                Some(entry) => entry.1 += live,
                None => week.push((s.task.clone(), live)),
            }
        }
        if week.is_empty() {
            painter.text(
                pos2(rx, ry + 10.0),
                Align2::LEFT_CENTER,
                "No sessions this week yet",
                FontId::proportional(13.0),
                T2,
            );
        }
        for (task, secs) in week.iter().take(6) {
            painter.text(
                pos2(rx, ry + 10.0),
                Align2::LEFT_CENTER,
                task,
                FontId::proportional(13.0),
                G4,
            );
            pixel::draw_at(
                painter,
                pos2(right, ry + 10.0),
                Align2::RIGHT_CENTER,
                &hm(*secs),
                2.0,
                T2,
            );
            ry += 26.0;
        }
    }

    #[expect(clippy::too_many_arguments, reason = "layout edges passed explicitly")]
    fn full_history(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        left: f32,
        right: f32,
        top: f32,
        bottom: f32,
        now: Instant,
    ) {
        let mut y = top - 8.0;

        // Range chips.
        let mut cx = left;
        for range in Range::ALL {
            let label = range.label();
            let g = painter.layout_no_wrap(label.to_string(), FontId::proportional(13.0), T2);
            let r = Rect::from_min_size(pos2(cx, y), vec2(g.size().x + 20.0, 26.0));
            let resp = ui.interact(r, ui.scope_id().with(("range", label)), Sense::click());
            let on = self.history_range == range;
            if on {
                painter.rect_filled(r, 6.0, G2);
            } else if resp.hovered() {
                painter.rect_filled(r, 6.0, G1);
            }
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(13.0),
                if on { G4 } else { T2 },
            );
            if resp.clicked() {
                self.history_range = range;
            }
            cx = r.max.x + 4.0;
        }

        let today = self.stats.today;
        let first = self.rows.iter().map(|r| r.date).min();
        let start = self.history_range.start(today, first);
        let live = self
            .session
            .as_ref()
            .map(|s| (s.task.as_str(), s.active(now).as_secs_f64()));
        let h = History::build(&self.rows, start, today, live);
        painter.text(
            pos2(right, y + 13.0),
            Align2::RIGHT_CENTER,
            format!(
                "{} to {}",
                when::day_month_year(start),
                when::day_month_year(today)
            ),
            FontId::proportional(13.0),
            T2,
        );
        y += 26.0 + 28.0;

        // Figures, hierarchy by scale: the total leads.
        let avg = h.total / f64::from(h.days_in_range.max(1));
        let figures = [
            ("Total", hm(h.total)),
            ("Daily average", hm(avg)),
            (
                "Days tracked",
                format!("{}/{}", h.days_tracked, h.days_in_range),
            ),
            (
                "Best day",
                h.best_day.map_or("-".to_string(), |(_, s)| hm(s)),
            ),
        ];
        let mut fx = left;
        for (i, (label, value)) in figures.iter().enumerate() {
            painter.text(
                pos2(fx, y),
                Align2::LEFT_TOP,
                *label,
                FontId::proportional(13.0),
                T2,
            );
            let cell = if i == 0 { 7.0 } else { 4.0 };
            pixel::draw(painter, pos2(fx, y + 22.0), value, cell, G4, GHOST);
            if i == 3
                && let Some((d, _)) = h.best_day
            {
                painter.text(
                    pos2(fx, y + 22.0 + pixel::height(4.0) + 8.0),
                    Align2::LEFT_TOP,
                    format!("{} {}", when::short_day(d), d.year()),
                    FontId::proportional(12.0),
                    T2,
                );
            }
            fx += if i == 0 { 300.0 } else { 200.0 };
        }
        y += 22.0 + pixel::height(7.0) + 28.0;

        // Every day in the range as a square, week columns, newest on the right.
        let monday0 = when::monday(start);
        let weeks = usize::try_from(when::days_between(monday0, today) / 7 + 1).unwrap_or(1);
        let shown_weeks = weeks.min(53);
        let first_monday = when::add_days(monday0, (weeks - shown_weeks) as i64 * 7);
        let grid_w = right - left - 36.0;
        let pitch = (grid_w / shown_weeks as f32).clamp(8.0, 26.0);
        let cell = (pitch * 0.8).floor().max(6.0);
        let gx = left + 36.0;
        let gy = y + 18.0;
        let mut last_month = 0;
        for w in 0..shown_weeks {
            let monday = when::add_days(first_monday, w as i64 * 7);
            let month = u8::from(monday.month());
            let x = gx + w as f32 * pitch;
            if month != last_month {
                last_month = month;
                painter.text(
                    pos2(x, y),
                    Align2::LEFT_TOP,
                    when::month_abbr(month),
                    FontId::proportional(11.0),
                    T2,
                );
            }
            for d in 0..7 {
                let day = when::add_days(monday, d);
                if day > today || day < start {
                    continue;
                }
                let secs = h.by_day.get(&day).copied().unwrap_or(0.0);
                let r = Rect::from_min_size(pos2(x, gy + d as f32 * pitch), Vec2::splat(cell));
                painter.rect_filled(r, 0.0, theme::STEPS[day_step(secs)]);
                if day == today {
                    let live_now = self.session.as_ref().is_some_and(|s| !s.is_paused());
                    painter.rect_stroke(
                        r.expand(2.0),
                        0.0,
                        Stroke::new(1.0, if live_now { LED } else { G4 }),
                        StrokeKind::Inside,
                    );
                }
                ui.interact(r, ui.scope_id().with(("hday", day)), Sense::hover())
                    .on_hover_text(format!(
                        "{} {} · {}",
                        when::short_day(day),
                        day.year(),
                        short(secs)
                    ));
            }
        }
        for (row, label) in [(0.0, "Mon"), (2.0, "Wed"), (4.0, "Fri"), (6.0, "Sun")] {
            painter.text(
                pos2(left, gy + row * pitch + cell / 2.0),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(11.0),
                T2,
            );
        }
        if weeks > shown_weeks {
            painter.text(
                pos2(right, gy + 7.0 * pitch + 2.0),
                Align2::RIGHT_TOP,
                "Grid shows the last 53 weeks; totals cover the whole range",
                FontId::proportional(11.0),
                T2,
            );
        }
        y = gy + 7.0 * pitch + 24.0;

        if h.total <= 0.0 {
            painter.text(
                pos2(left, y + 10.0),
                Align2::LEFT_CENTER,
                "No sessions in this range yet.",
                FontId::proportional(13.0),
                T2,
            );
            return;
        }

        // Two lists that scroll when the range is long.
        let split = left + 500.0;
        painter.text(
            pos2(left, y),
            Align2::LEFT_TOP,
            "By task",
            FontId::proportional(13.0),
            T2,
        );
        painter.text(
            pos2(split + 40.0, y),
            Align2::LEFT_TOP,
            "By month",
            FontId::proportional(13.0),
            T2,
        );
        y += 26.0;
        let total = h.total;

        let bottom = bottom.max(y + 30.0);
        let task_rect = Rect::from_min_max(pos2(left, y), pos2(split, bottom));
        let list_layout = egui::Layout::top_down(egui::Align::Min);
        let mut task_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(task_rect)
                .layout(list_layout),
        );
        egui::ScrollArea::vertical()
            .id_salt("hist-tasks")
            .auto_shrink([false, false])
            .show(&mut task_ui, |ui| {
                for (task, secs, n) in &h.by_task {
                    let (r, _) = ui.allocate_exact_size(
                        vec2((task_rect.width() - 12.0).max(0.0), 30.0),
                        Sense::hover(),
                    );
                    let p = ui.painter();
                    p.text(
                        pos2(r.min.x, r.center().y),
                        Align2::LEFT_CENTER,
                        task,
                        FontId::proportional(13.0),
                        G4,
                    );
                    let bar = Rect::from_min_size(
                        pos2(r.min.x + 140.0, r.center().y - 4.0),
                        vec2(160.0, 8.0),
                    );
                    segments(p, bar, 16, (*secs / total) as f32, 1.0);
                    pixel::draw_at(
                        p,
                        pos2(r.min.x + 390.0, r.center().y),
                        Align2::RIGHT_CENTER,
                        &hm(*secs),
                        2.0,
                        T2,
                    );
                    p.text(
                        pos2(r.max.x, r.center().y),
                        Align2::RIGHT_CENTER,
                        if *n == 1 {
                            "1 session".to_string()
                        } else {
                            format!("{n} sessions")
                        },
                        FontId::proportional(12.0),
                        T2,
                    );
                }
            });

        let month_rect = Rect::from_min_max(pos2(split + 40.0, y), pos2(right, bottom));
        let mut month_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(month_rect)
                .layout(list_layout),
        );
        egui::ScrollArea::vertical()
            .id_salt("hist-months")
            .auto_shrink([false, false])
            .show(&mut month_ui, |ui| {
                for ((yr, mo), secs) in &h.by_month {
                    let (r, _) = ui.allocate_exact_size(
                        vec2((month_rect.width() - 12.0).max(0.0), 30.0),
                        Sense::hover(),
                    );
                    let p = ui.painter();
                    let name = format!("{} {yr}", when::month_name(*mo));
                    p.text(
                        pos2(r.min.x, r.center().y),
                        Align2::LEFT_CENTER,
                        name,
                        FontId::proportional(13.0),
                        if *secs > 0.0 { G4 } else { T2 },
                    );
                    // Fixed scale: one segment is 5 hours, the bar fills at 120 hours.
                    let bar = Rect::from_min_size(
                        pos2(r.min.x + 120.0, r.center().y - 4.0),
                        vec2(120.0, 8.0),
                    );
                    segments(p, bar, 24, (*secs / (120.0 * 3600.0)).min(1.0) as f32, 1.0);
                    pixel::draw_at(
                        p,
                        pos2(r.max.x, r.center().y),
                        Align2::RIGHT_CENTER,
                        &hm(*secs),
                        2.0,
                        T2,
                    );
                }
            });
    }

    fn full_settings(&mut self, ui: &mut Ui, painter: &Painter, left: f32, right: f32, top: f32) {
        let mut y = top;
        painter.text(
            pos2(left, y),
            Align2::LEFT_TOP,
            "Daily tasks",
            FontId::proportional(13.0),
            T2,
        );
        painter.text(
            pos2(left + 300.0, y),
            Align2::LEFT_TOP,
            "Minutes (0 = open-ended)",
            FontId::proportional(12.0),
            T2,
        );
        y += 28.0;
        let mut changed = false;
        let mut remove: Option<usize> = None;
        for (i, task) in self.cfg.tasks.iter_mut().enumerate() {
            let name_r = Rect::from_min_size(pos2(left, y), vec2(280.0, 30.0));
            painter.rect_filled(name_r, 8.0, G1);
            let resp = ui.put(
                name_r.shrink2(vec2(10.0, 6.0)),
                egui::TextEdit::singleline(&mut task.name)
                    .frame(egui::Frame::NONE)
                    .font(FontId::proportional(14.0))
                    .text_color(G4),
            );
            changed |= resp.lost_focus();
            let min_r = Rect::from_min_size(pos2(left + 300.0, y), vec2(90.0, 30.0));
            let dv = ui.put(
                min_r,
                egui::DragValue::new(&mut task.minutes)
                    .range(0..=MAX_TASK_MINUTES)
                    .speed(1.0)
                    .suffix(" min"),
            );
            changed |= dv.changed();
            let mut x = left + 404.0;
            if link_left(
                ui,
                painter,
                &mut x,
                y + 15.0,
                &format!("rm{i}"),
                "Remove",
                1.0,
                true,
            ) {
                remove = Some(i);
            }
            y += 38.0;
        }
        if let Some(i) = remove {
            self.cfg.tasks.remove(i);
            changed = true;
        }
        // Add a task.
        let name_r = Rect::from_min_size(pos2(left, y), vec2(280.0, 30.0));
        painter.rect_stroke(
            name_r,
            8.0,
            Stroke::new(1.0, theme::hairline()),
            StrokeKind::Inside,
        );
        ui.put(
            name_r.shrink2(vec2(10.0, 6.0)),
            egui::TextEdit::singleline(&mut self.new_task_name)
                .hint_text("New daily task")
                .frame(egui::Frame::NONE)
                .font(FontId::proportional(14.0))
                .text_color(G4),
        );
        ui.put(
            Rect::from_min_size(pos2(left + 300.0, y), vec2(90.0, 30.0)),
            egui::DragValue::new(&mut self.new_task_minutes)
                .range(0..=MAX_TASK_MINUTES)
                .speed(1.0)
                .suffix(" min"),
        );
        if button(
            ui,
            painter,
            Rect::from_min_size(pos2(left + 404.0, y), vec2(80.0, 30.0)),
            "add-task",
            "Add",
            Kind::Primary,
            1.0,
            true,
        ) {
            let name = self.new_task_name.trim().to_string();
            if !name.is_empty()
                && !self
                    .cfg
                    .tasks
                    .iter()
                    .any(|t| t.name.eq_ignore_ascii_case(&name))
            {
                self.cfg.tasks.push(Task {
                    name,
                    minutes: self.new_task_minutes,
                });
                self.new_task_name.clear();
                self.new_task_minutes = 0;
                changed = true;
            }
        }
        y += 56.0;

        // Pill and app settings, right column.
        let rx = left + 560.0;
        let mut ry = top;
        painter.text(
            pos2(rx, ry),
            Align2::LEFT_TOP,
            "Pill",
            FontId::proportional(13.0),
            T2,
        );
        ry += 30.0;
        painter.text(
            pos2(rx, ry + 12.0),
            Align2::LEFT_CENTER,
            "Size",
            FontId::proportional(14.0),
            G4,
        );
        let r = ui.put(
            Rect::from_min_size(pos2(rx + 90.0, ry), vec2(right - rx - 90.0, 24.0)),
            egui::Slider::new(&mut self.cfg.pill_scale, 0.8..=1.6).show_value(false),
        );
        changed |= r.drag_stopped() || (r.changed() && !r.dragged());
        ry += 36.0;
        painter.text(
            pos2(rx, ry + 12.0),
            Align2::LEFT_CENTER,
            "Pill opacity",
            FontId::proportional(14.0),
            G4,
        );
        let r = ui.put(
            Rect::from_min_size(pos2(rx + 90.0, ry), vec2(right - rx - 90.0, 24.0)),
            egui::Slider::new(&mut self.cfg.opacity, 0.35..=1.0).show_value(false),
        );
        changed |= r.drag_stopped() || (r.changed() && !r.dragged());
        ry += 36.0;

        // Live preview: the pill at its chosen size and opacity over a striped backdrop,
        // so the change is visible without leaving this screen.
        let s = self.cfg.pill_scale;
        let backdrop = Rect::from_min_size(pos2(rx, ry), vec2(right - rx, 36.0 * 1.6 + 16.0));
        let stripes = painter.with_clip_rect(backdrop);
        let mut sx = backdrop.min.x - backdrop.height();
        while sx < backdrop.max.x {
            stripes.line_segment(
                [
                    pos2(sx, backdrop.max.y),
                    pos2(sx + backdrop.height(), backdrop.min.y),
                ],
                Stroke::new(6.0, G2),
            );
            sx += 14.0;
        }
        let pill = Rect::from_center_size(backdrop.center(), vec2(150.0 * s, 36.0 * s));
        painter.rect_filled(
            pill,
            pill.height() / 2.0,
            G0.gamma_multiply(self.cfg.opacity),
        );
        pixel::draw_at(
            painter,
            pos2(pill.min.x + 16.0 * s, pill.center().y),
            Align2::LEFT_CENTER,
            "41:07",
            3.0 * s,
            G4,
        );
        painter.text(
            pos2(pill.max.x - 14.0 * s, pill.center().y),
            Align2::RIGHT_CENTER,
            "DSA",
            FontId::proportional(13.0 * s),
            T2,
        );
        let pct = Rect::from_min_size(
            pos2(backdrop.max.x - 52.0, backdrop.min.y + 6.0),
            vec2(46.0, 20.0),
        );
        painter.rect_filled(pct, 4.0, G0);
        painter.text(
            pct.center(),
            Align2::CENTER_CENTER,
            format!("{:.0}%", self.cfg.opacity * 100.0),
            FontId::proportional(12.0),
            T2,
        );
        ry += backdrop.height() + 16.0;
        let mut xx = rx;
        if link_left(
            ui,
            painter,
            &mut xx,
            ry + 12.0,
            "reset-pos",
            "Move pill back to the corner",
            1.0,
            true,
        ) {
            self.cfg.corner = None;
            self.cfg.anchor = Anchor::default();
            changed = true;
        }
        ry += 48.0;

        painter.text(
            pos2(rx, ry),
            Align2::LEFT_TOP,
            "App",
            FontId::proportional(13.0),
            T2,
        );
        ry += 30.0;
        let mut auto = self.cfg.autostart;
        let cb = ui.put(
            Rect::from_min_size(pos2(rx, ry), vec2(150.0, 24.0)),
            egui::Checkbox::new(&mut auto, "Start with Windows"),
        );
        if cb.changed() {
            match win::set_autostart(auto) {
                Ok(()) => {
                    self.cfg.autostart = auto;
                    changed = true;
                    let exposed = std::env::current_exe()
                        .ok()
                        .and_then(|exe| win::drive_has_permissions(&exe))
                        == Some(false);
                    if auto && exposed {
                        self.note("on; this drive lets any account replace LOG");
                    }
                }
                Err(_) => self.note("couldn't change the start-up setting"),
            }
        }
        ry += 36.0;
        let mut xx = rx;
        if link_left(
            ui,
            painter,
            &mut xx,
            ry + 12.0,
            "open-log",
            "Open log file",
            1.0,
            true,
        ) {
            self.open(&self.paths.log.clone());
        }
        xx += 16.0;
        if link_left(
            ui,
            painter,
            &mut xx,
            ry + 12.0,
            "open-dir",
            "Open data folder",
            1.0,
            true,
        ) {
            self.open(&self.paths.dir.clone());
        }
        let _ = y;
        if changed {
            self.cfg.tasks.retain(|t| !t.name.trim().is_empty());
            self.save_cfg();
        }
    }
}

// ---------------------------------------------------------------------- drawing helpers

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Quiet,
}

/// A button drawn in the theme. Returns true when clicked.
#[expect(
    clippy::too_many_arguments,
    reason = "drawing helper with explicit style inputs"
)]
fn button(
    ui: &mut Ui,
    painter: &Painter,
    rect: Rect,
    id: &str,
    label: &str,
    kind: Kind,
    alpha: f32,
    live: bool,
) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(("btn", id)), Sense::click());
    let hovered = live && resp.hovered();
    let pressed = live && resp.is_pointer_button_down_on();
    let (bg, fg) = match kind {
        Kind::Primary => (if hovered { theme::G4_HOVER } else { G4 }, G0),
        Kind::Quiet => (if hovered { theme::G2_HOVER } else { G2 }, G4),
    };
    let r = if pressed { rect.shrink(0.5) } else { rect };
    painter.rect_filled(r, 8.0, bg.gamma_multiply(alpha));
    if resp.has_focus() {
        painter.rect_stroke(
            r.expand(2.0),
            10.0,
            Stroke::new(1.0, T2.gamma_multiply(alpha)),
            StrokeKind::Outside,
        );
    }
    painter.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.0),
        fg.gamma_multiply(alpha),
    );
    live && resp.clicked()
}

/// A quiet text link laid out right-to-left from `x`. Returns true when clicked.
#[expect(
    clippy::too_many_arguments,
    reason = "drawing helper with explicit style inputs"
)]
fn link(
    ui: &mut Ui,
    painter: &Painter,
    x: &mut f32,
    cy: f32,
    id: &str,
    label: &str,
    alpha: f32,
    live: bool,
) -> bool {
    let g = painter.layout_no_wrap(label.to_string(), FontId::proportional(12.0), T2);
    let r = Rect::from_min_max(pos2(*x - g.size().x, cy - 10.0), pos2(*x, cy + 10.0));
    *x = r.min.x - 16.0;
    link_at(ui, painter, r, id, label, alpha, live)
}

/// A quiet text link laid out left-to-right from `x`.
#[expect(
    clippy::too_many_arguments,
    reason = "drawing helper with explicit style inputs"
)]
fn link_left(
    ui: &mut Ui,
    painter: &Painter,
    x: &mut f32,
    cy: f32,
    id: &str,
    label: &str,
    alpha: f32,
    live: bool,
) -> bool {
    let g = painter.layout_no_wrap(label.to_string(), FontId::proportional(12.0), T2);
    let r = Rect::from_min_max(pos2(*x, cy - 10.0), pos2(*x + g.size().x, cy + 10.0));
    *x = r.max.x + 16.0;
    link_at(ui, painter, r, id, label, alpha, live)
}

fn link_at(
    ui: &mut Ui,
    painter: &Painter,
    r: Rect,
    id: &str,
    label: &str,
    alpha: f32,
    live: bool,
) -> bool {
    let resp = ui.interact(
        r.expand2(vec2(4.0, 2.0)),
        ui.scope_id().with(("link", id)),
        Sense::click(),
    );
    let color = if live && resp.hovered() { G4 } else { T2 };
    painter.text(
        r.left_center(),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.0),
        color.gamma_multiply(alpha),
    );
    live && resp.clicked()
}

/// A row of LCD segments, lit from the left.
fn segments(painter: &Painter, rect: Rect, cells: usize, frac: f32, alpha: f32) {
    let gap = 2.0;
    let w = (rect.width() - gap * (cells as f32 - 1.0)) / cells as f32;
    let exact = frac * cells as f32;
    let full = exact.floor() as usize;
    for i in 0..cells {
        let r = Rect::from_min_size(
            pos2(rect.min.x + i as f32 * (w + gap), rect.min.y),
            vec2(w, rect.height()),
        );
        let color = if i < full {
            G4
        } else if i == full && exact - full as f32 > 0.05 {
            G3
        } else {
            G2
        };
        painter.rect_filled(r, 1.0, color.gamma_multiply(alpha));
    }
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(a.min + (b.min - a.min) * t, a.max + (b.max - a.max) * t)
}

/// `MM:SS`, or `H:MM:SS` from an hour.
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// `H:MM` for day totals.
fn hm(secs: f64) -> String {
    let m = (secs / 60.0).floor() as u64;
    format!("{}:{:02}", m / 60, m % 60)
}

/// `2h 05m` / `41m` for labels.
fn short(secs: f64) -> String {
    let m = (secs / 60.0).floor() as u64;
    if m >= 60 {
        format!("{}h {:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}

/// A size in points as physical pixels.
fn px(size: Vec2, ppp: f32) -> [f32; 2] {
    (size * ppp).into()
}

/// The main display's work area, with a common size as a fallback.
fn main_area() -> Area {
    win::work_area().unwrap_or((0, 0, 1920, 1040))
}

/// The work area of the display at or nearest to a screen pixel.
fn area_at(point: (i32, i32)) -> Area {
    win::work_area_at(point).unwrap_or_else(main_area)
}

/// Where to create the window, in points. Only a first guess: `App::settle` corrects it
/// before the window is seen, once the pill's size and the display's scale are known.
pub fn first_position(cfg: &Config, scale: f32) -> Pos2 {
    let area = main_area();
    let margin = MARGIN * scale;
    let default = [area.2 as f32 - margin, area.3 as f32 - margin];
    let canvas = px(CANVAS, scale);
    let (x, y) = cfg.anchor.canvas_origin(
        cfg.corner.unwrap_or(default),
        (canvas[0] as i32, canvas[1] as i32),
        TOP_INSET * scale,
    );
    pos2(x as f32 / scale, y as f32 / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app with its own data folder, removed when the test ends.
    struct Temp(App);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.paths.dir);
        }
    }

    fn app(name: &str) -> Temp {
        let d = std::env::temp_dir().join(format!("timelog-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let paths = Paths::in_dir(d).expect("temp dir");
        Temp(App::new(paths, Config::default(), None))
    }

    /// Starts a session that has been running for an hour.
    fn run_an_hour(app: &mut App, minutes: u32) {
        let now = Instant::now();
        let hour = Duration::from_secs(3600);
        app.session = Some(Session::start("CPTS", minutes, now - hour, when::now()));
        app.save_session(now, true);
    }

    /// Opens a file the way Excel does: others may read it, nobody else may write.
    fn lock(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(1)
            .open(path)
            .expect("lock")
    }

    #[test]
    fn stopping_with_the_log_open_elsewhere_loses_nothing() {
        let mut t = app("locked");
        let app = &mut t.0;
        run_an_hour(app, 0);
        let excel = lock(&app.paths.log);
        assert!(app.stop(Status::Stopped));
        assert!(app.session.is_none() && app.paths.pending.exists());
        drop(excel);
        app.retry_at = Some(Instant::now());
        app.tick(&egui::Context::default(), Instant::now());
        assert!(app.retry_at.is_none() && !app.paths.pending.exists());
        assert_eq!(app.rows.len(), 1);
        assert!((app.rows[0].active_min - 60.0).abs() < 0.2);
    }

    #[test]
    fn a_session_that_cannot_be_saved_anywhere_stays_open() {
        let mut t = app("nowhere");
        let app = &mut t.0;
        for target in [0, 60] {
            run_an_hour(app, target);
            let locks = (lock(&app.paths.log), lock(&app.paths.pending));
            assert!(!app.stop(Status::Stopped));
            // Starting another task must not replace it either.
            app.start("DSA", 60);
            let s = app.session.as_ref().expect("kept");
            assert!(s.is_paused() && s.task == "CPTS");
            assert!(app.paths.state.exists());
            drop(locks);
            assert!(app.stop(Status::Stopped));
            assert!(app.session.is_none() && !app.paths.state.exists());
        }
        assert_eq!(app.rows.len(), 2);
    }

    #[test]
    fn waiting_sessions_are_picked_up_at_the_next_start() {
        let mut t = app("restart");
        run_an_hour(&mut t.0, 0);
        let excel = lock(&t.0.paths.log);
        t.0.stop(Status::Stopped);
        drop(excel);
        let again = App::new(t.0.paths.clone(), Config::default(), None);
        assert_eq!(again.rows.len(), 1);
    }

    #[test]
    fn quitting_mid_session_asks_from_every_view() {
        for view in [View::Pill, View::Panel, View::Full] {
            let mut t = app("quit");
            run_an_hour(&mut t.0, 0);
            t.0.view = view;
            t.0.request_quit(&egui::Context::default());
            assert!(matches!(t.0.prompt, Some(Prompt::Quit)) && !t.0.quitting);
            assert_eq!(t.0.view, View::Panel, "from {view:?}");
        }
    }

    #[test]
    fn a_pill_dropped_across_an_edge_glides_onto_that_display() {
        let mut t = app("drop");
        let app = &mut t.0;
        let pill = [200.0, 36.0];
        let left = (-1920, 0, 0, 1080);
        // Let go with most of it on the left display, the rest hanging over the edge.
        app.drop_pill([60.0, 40.0], pill, left);
        assert_eq!(
            app.cfg.anchor,
            Anchor {
                left: false,
                top: true
            }
        );
        assert_eq!(app.cfg.corner, Some([0.0, 4.0]));
        let (from, _) = app.glide.expect("glides");
        assert_eq!(from, [60.0, 4.0], "starts exactly where it was let go");
        // Fully on the display: it simply stays.
        app.drop_pill([-900.0, 40.0], pill, left);
        assert!(app.glide.is_none());
        let saved = Config::load(&app.paths.config).expect("load");
        assert_eq!(
            (saved.corner, saved.anchor),
            (app.cfg.corner, app.cfg.anchor)
        );
    }

    #[test]
    fn pill_and_panel_hang_from_the_anchored_corner() {
        let mut t = app("hang");
        let canvas = Rect::from_min_size(Pos2::ZERO, CANVAS);
        for (left, top) in [(false, false), (true, false), (false, true), (true, true)] {
            t.0.cfg.anchor = Anchor { left, top };
            let pill = t.0.hang(canvas, vec2(150.0, 36.0));
            let panel = t.0.hang(canvas, vec2(PANEL_W, CANVAS.y - TOP_INSET));
            assert!(canvas.contains_rect(pill) && canvas.contains_rect(panel));
            let corner = |r: Rect| {
                pos2(
                    if left { r.min.x } else { r.max.x },
                    if top { r.min.y } else { r.max.y },
                )
            };
            assert_eq!(
                corner(pill),
                corner(panel),
                "the panel grows out of the pill"
            );
        }
    }

    #[test]
    fn clock_formats_like_a_stopwatch() {
        assert_eq!(clock(Duration::from_secs(65)), "01:05");
        assert_eq!(clock(Duration::from_secs(3600 + 125)), "1:02:05");
        assert_eq!(hm(3.0 * 3600.0 + 42.0 * 60.0 + 59.0), "3:42");
        assert_eq!(short(59.0 * 60.0), "59m");
        assert_eq!(short(125.0 * 60.0), "2h 05m");
    }
}
