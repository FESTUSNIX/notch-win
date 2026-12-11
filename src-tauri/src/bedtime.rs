//! Bedtime: at his bedtime the screen he's on is covered, and the cover keeps coming back until the
//! PC is off.
//!
//! His goal for the year is to be in bed before 00:00. The phone is handled (AppBlocker); the PC
//! isn't ("whether it's YouTube, X, or just coding in Claude, I often stay up late"). Helm keeps
//! the time and tonight's late pass (`/api/notch`'s `bedtime`, read on the queue's beat in
//! helm.rs). From bedtime this covers the monitor he's working on (`bedtime.html`): "Pora spać."
//! over the screen dimmed, with Wyłącz komputer and Jeszcze 10 minut (Escape too). From `firm`
//! (15 minutes on) it's opaque, says "Idź spać." and comes back after 5 minutes instead of 10.
//!
//! ⚠️ **Soft, his call (11 Dec): "just notifying me, go to sleep, you idiot".** It never locks the
//! PC and never turns it off by itself, because something important might be open ("I wouldn't
//! want to lose it"). Wyłącz komputer only runs on his click, confirmed, and without `/f`, so a
//! program with unsaved work still asks. Under the cover the window in front keeps the keyboard
//! (Alt+Tab, Ctrl+S): saving what's open is what it asks for.
//!
//! A late night for a real reason is a **late pass**, asked of the Guardian before 22:00 (Helm's
//! `late_pass_ask` holds the rules). While it runs, nothing is covered; once it ends, the cover
//! comes at once, firm.
//!
//! The time is Helm's (this clock less `skew_ms`) and Warsaw's, worked out here, so moving the
//! PC's clock or its time zone doesn't move bedtime. Helm's last word is kept (`bedtime.json`), so
//! the cover comes offline too; a Helm without bedtime (`null`, or none at all) covers nothing.
//! The snoozes are kept there too, so closing codenotch (which Helm Guard starts again at once)
//! gains nothing.
//!
//! It gives way to a call, presenting, ambient mode and the keeper's firm cover; the curtain
//! gives way to it. A page that never says it drew is put away for a minute.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use windows::Win32::Foundation::{HWND, RECT};

pub const LABEL: &str = "bedtime";

/// Whether the cover is up. Read by `win::harden` and the curtain.
pub static OPEN: AtomicBool = AtomicBool::new(false);
static SERIAL: AtomicU64 = AtomicU64::new(0);
static COVER: AtomicIsize = AtomicIsize::new(0);

const TICK: Duration = Duration::from_secs(2);
const READY_WITHIN: Duration = Duration::from_secs(6);
/// After a page that never drew: this long before trying again.
const BACKOFF: Duration = Duration::from_secs(60);
/// How long Jeszcze … minut puts it away, before firm and after.
pub const SNOOZE_SOFT: u32 = 10;
pub const SNOOZE_FIRM: u32 = 5;
/// His goal for getting up, for the sleep left on the firm cover.
const WAKE: u32 = 8 * 60;
/// A skew past this is a broken reading, not a clock that's off.
const SKEW_LIMIT_MS: i64 = 12 * 3600 * 1000;
const STATE_FILE: &str = "bedtime.json";

/* ── What Helm says ────────────────────────────────────────────────────── */

/// `/api/notch`'s `bedtime`: Warsaw minutes after midnight, the pass as an instant.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub at: u32,
    pub firm: u32,
    /// The night is over here (minutes after midnight): nothing is covered after it.
    pub ends: u32,
    /// Tonight's late pass ends here (milliseconds since the epoch).
    pub pass_until: Option<i64>,
    /// Passes left this week.
    pub left: u32,
}

/// Helm's `bedtime`, or `None` when it's off, missing or not what's expected. ⚠️ A bedtime before
/// noon is refused rather than read as a cover all morning.
pub fn view_of(value: &serde_json::Value) -> Option<View> {
    let at = u32::try_from(value.get("at")?.as_u64()?).ok().filter(|at| (12 * 60..24 * 60).contains(at))?;
    let firm = value["firm"].as_u64().and_then(|f| u32::try_from(f).ok()).filter(|f| (at..24 * 60).contains(f)).unwrap_or(at);
    let ends = value["ends"].as_u64().and_then(|e| u32::try_from(e).ok()).filter(|e| *e <= 12 * 60).unwrap_or(5 * 60);
    let pass_until = value["pass"]["until"].as_str().and_then(|text| DateTime::parse_from_rfc3339(text).ok()).map(|until| until.timestamp_millis());
    let left = value["left"].as_u64().and_then(|l| u32::try_from(l).ok()).unwrap_or(0);
    Some(View { at, firm, ends, pass_until, left })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Day,
    /// From bedtime: dimmed, back after 10 minutes.
    Soft,
    /// From `firm` and after midnight: opaque, back after 5.
    Firm,
}

/// Where the night is at `minute` (Warsaw, after midnight), at `now_ms` (Helm's clock).
pub fn phase(view: &View, minute: u32, now_ms: i64) -> Phase {
    let evening = minute >= view.at;
    let small_hours = minute < view.ends;
    if !evening && !small_hours {
        return Phase::Day;
    }
    if view.pass_until.is_some_and(|until| now_ms < until) {
        return Phase::Day;
    }
    if small_hours || minute >= view.firm {
        Phase::Firm
    } else {
        Phase::Soft
    }
}

/* ── The clock ─────────────────────────────────────────────────────────── */

/// Warsaw's wall clock at an instant: CEST from the last Sunday of March to the last Sunday of
/// October (at 01:00 UTC both ways), else CET. Worked out here so the PC's time zone doesn't matter.
pub fn warsaw(utc: DateTime<Utc>) -> NaiveDateTime {
    let year = utc.year();
    let switch = |month: u32| -> Option<NaiveDateTime> {
        let last = NaiveDate::from_ymd_opt(year, month + 1, 1)?.pred_opt()?;
        let sunday = last - chrono::Days::new(u64::from(last.weekday().num_days_from_sunday()));
        sunday.and_hms_opt(1, 0, 0)
    };
    let naive = utc.naive_utc();
    let summer = match (switch(3), switch(10)) {
        (Some(from), Some(to)) => naive >= from && naive < to,
        _ => false,
    };
    naive + chrono::Duration::hours(if summer { 2 } else { 1 })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// Warsaw minutes after midnight.
    pub minute: u32,
    /// Helm's clock, milliseconds since the epoch.
    pub ms: i64,
    /// The evening this belongs to: before the night ends it's still yesterday's.
    pub night: NaiveDate,
}

pub fn clock_at(utc: DateTime<Utc>, ends: u32) -> Clock {
    let local = warsaw(utc);
    let minute = local.hour() * 60 + local.minute();
    let date = local.date();
    let night = if minute < ends { date.pred_opt().unwrap_or(date) } else { date };
    Clock { minute, ms: utc.timestamp_millis(), night }
}

/// Helm's time now: this clock less the skew Helm's last reading showed.
fn clock_now(skew_ms: i64, ends: u32) -> Clock {
    let skew = if skew_ms.abs() > SKEW_LIMIT_MS { 0 } else { skew_ms };
    clock_at(Utc::now() - chrono::Duration::milliseconds(skew), ends)
}

/* ── The decision ──────────────────────────────────────────────────────── */

/// What the page draws.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Showing {
    pub serial: u64,
    pub firm: bool,
    /// Bedtime, in minutes after midnight.
    pub at: u32,
    /// When he means to get up, for the sleep left.
    pub wake: u32,
    /// Times put off tonight.
    pub snoozes: u32,
    /// What Jeszcze … minut gives.
    pub snooze: u32,
    /// This clock minus Helm's, so the page's clock is Helm's.
    pub skew_ms: i64,
    /// Passes left this week.
    pub left: u32,
}

struct Up {
    since: Instant,
    ready: bool,
    monitor: Option<(i32, i32, i32, i32)>,
    showing: Showing,
}

#[derive(Default)]
struct Night {
    view: Option<View>,
    skew_ms: i64,
    /// Put away until then (Helm's clock).
    snoozed_until: Option<i64>,
    snoozes: u32,
    snooze_night: Option<NaiveDate>,
    up: Option<Up>,
    backoff_until: Option<Instant>,
}

impl Night {
    /// Tonight's snoozes: a count from another night is none.
    fn snoozes_on(&self, night: NaiveDate) -> u32 {
        if self.snooze_night == Some(night) {
            self.snoozes
        } else {
            0
        }
    }
}

static NIGHT: OnceLock<Mutex<Night>> = OnceLock::new();

/// ⚠️ Poisoning is ignored: a panic elsewhere must not leave a cover that can't come down.
fn night() -> MutexGuard<'static, Night> {
    NIGHT.get_or_init(|| Mutex::new(Night::default())).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Sense {
    /// A call, presenting, ambient mode or the keeper's cover.
    held: bool,
}

#[derive(Debug, PartialEq)]
enum Step {
    Stay,
    Show(Phase),
    /// Up, and the night turned firm.
    Turn,
    Lift(Lift),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lift {
    /// Morning, a pass, or bedtime switched off.
    Day,
    Held,
    /// The page never said it drew.
    Broken,
    /// Jeszcze … minut.
    Snoozed,
}

fn step(night: &Night, sense: &Sense, now: Instant, clock: Clock) -> Step {
    let phase = night.view.as_ref().map_or(Phase::Day, |view| phase(view, clock.minute, clock.ms));
    let snoozed = night.snoozed_until.is_some_and(|until| clock.ms < until);
    if let Some(up) = &night.up {
        if phase == Phase::Day {
            return Step::Lift(Lift::Day);
        }
        if sense.held {
            return Step::Lift(Lift::Held);
        }
        if !up.ready && now.duration_since(up.since) > READY_WITHIN {
            return Step::Lift(Lift::Broken);
        }
        if snoozed {
            return Step::Lift(Lift::Snoozed);
        }
        if (phase == Phase::Firm) != up.showing.firm {
            return Step::Turn;
        }
        return Step::Stay;
    }
    let resting = night.backoff_until.is_some_and(|until| now < until);
    if phase == Phase::Day || sense.held || resting || snoozed {
        Step::Stay
    } else {
        Step::Show(phase)
    }
}

fn showing_for(night: &Night, firm: bool, clock: Clock) -> Showing {
    Showing {
        serial: SERIAL.fetch_add(1, Ordering::SeqCst) + 1,
        firm,
        at: night.view.as_ref().map_or(0, |view| view.at),
        wake: WAKE,
        snoozes: night.snoozes_on(clock.night),
        snooze: if firm { SNOOZE_FIRM } else { SNOOZE_SOFT },
        skew_ms: night.skew_ms,
        left: night.view.as_ref().map_or(0, |view| view.left),
    }
}

/// Put away for its minutes: counted tonight, and back when they're over.
fn snooze(night: &mut Night, clock: Clock) -> u32 {
    let firm = night.view.as_ref().is_some_and(|view| phase(view, clock.minute, clock.ms) == Phase::Firm);
    let minutes = if firm { SNOOZE_FIRM } else { SNOOZE_SOFT };
    night.snoozes = night.snoozes_on(clock.night) + 1;
    night.snooze_night = Some(clock.night);
    night.snoozed_until = Some(clock.ms + i64::from(minutes) * 60_000);
    minutes
}

/* ── What survives a restart ───────────────────────────────────────────── */

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    view: Option<View>,
    skew_ms: i64,
    snoozed_until: Option<i64>,
    snoozes: u32,
    snooze_night: Option<NaiveDate>,
}

fn save(night: &Night) {
    crate::config::save_beside(
        STATE_FILE,
        &Saved {
            view: night.view.clone(),
            skew_ms: night.skew_ms,
            snoozed_until: night.snoozed_until,
            snoozes: night.snoozes,
            snooze_night: night.snooze_night,
        },
    );
}

fn restore(night: &mut Night) {
    let Some(saved) = crate::config::load_beside::<Saved>(STATE_FILE) else { return };
    night.view = saved.view;
    night.skew_ms = saved.skew_ms;
    night.snoozed_until = saved.snoozed_until;
    night.snoozes = saved.snoozes;
    night.snooze_night = saved.snooze_night;
}

/* ── From helm.rs ──────────────────────────────────────────────────────── */

/// `/api/notch` was read: `None` is a Helm with bedtime off, or without it at all.
pub fn receive(view: Option<View>, skew_ms: i64) {
    let mut night = night();
    if night.view != view {
        crate::log::note(&match &view {
            Some(view) => format!(
                "bedtime: at {:02}:{:02}{}",
                view.at / 60,
                view.at % 60,
                if view.pass_until.is_some_and(|until| until > Utc::now().timestamp_millis()) { ", a late pass tonight" } else { "" }
            ),
            None => "bedtime: off".into(),
        });
    }
    let changed = night.view != view || night.skew_ms != skew_ms;
    night.view = view;
    night.skew_ms = skew_ms;
    if changed {
        save(&night);
    }
}

/// Helm's clock as its last reading showed it (the today read, more often than `/api/notch`).
pub fn skew(skew_ms: i64) {
    night().skew_ms = skew_ms;
}

/* ── The machine ───────────────────────────────────────────────────────── */

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut std::ffi::c_void)
}

fn foreground() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let window = unsafe { GetForegroundWindow() };
    (!window.0.is_null()).then_some(window.0 as isize)
}

fn monitor_of(raw: isize) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let monitor = MonitorFromWindow(hwnd(raw), MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut info).as_bool().then(|| {
            let RECT { left, top, right, bottom } = info.rcMonitor;
            (left, top, right, bottom)
        })
    }
}

fn held(app: &AppHandle) -> bool {
    crate::helm::presenting()
        || crate::ambient::OPEN.load(Ordering::SeqCst)
        || crate::keeper::OPEN.load(Ordering::SeqCst)
        || app.try_state::<crate::call::CallState>().is_some_and(|state| state.snapshot().active)
}

pub fn spawn(app: AppHandle) {
    restore(&mut night());
    crate::guard::spawn("bedtime watch", move || loop {
        std::thread::sleep(TICK);
        tick(&app);
    });
}

fn tick(app: &AppHandle) {
    let now = Instant::now();
    let sense = Sense { held: held(app) };
    let decided = {
        let mut night = night();
        let ends = night.view.as_ref().map_or(5 * 60, |view| view.ends);
        let clock = clock_now(night.skew_ms, ends);
        match step(&night, &sense, now, clock) {
            Step::Show(phase) => {
                let showing = showing_for(&night, phase == Phase::Firm, clock);
                let monitor = foreground().and_then(monitor_of);
                night.up = Some(Up { since: now, ready: false, monitor, showing: showing.clone() });
                Some(Then::Show(showing, monitor))
            }
            Step::Turn => {
                let showing = showing_for(&night, true, clock);
                night.up.as_mut().map(|up| {
                    up.showing = showing.clone();
                    Then::Turn(showing)
                })
            }
            Step::Lift(why) => Some(Then::Lift(why)),
            Step::Stay => {
                // Up: over the monitor of the window in front, and above it.
                if let Some(up) = night.up.as_mut() {
                    let cover = COVER.load(Ordering::SeqCst);
                    if let Some(front) = foreground().filter(|front| *front != cover) {
                        let monitor = monitor_of(front);
                        if monitor.is_some() && monitor != up.monitor {
                            up.monitor = monitor;
                            place(app, monitor);
                        }
                        raise(app);
                    }
                }
                None
            }
        }
    };
    match decided {
        Some(Then::Show(showing, monitor)) => {
            crate::log::note(&format!("bedtime: covering ({}{})", if showing.firm { "firm" } else { "soft" }, if showing.snoozes > 0 { format!(", put off {} times tonight", showing.snoozes) } else { String::new() }));
            show(app, showing, monitor);
        }
        Some(Then::Turn(showing)) => {
            let _ = app.emit_to(LABEL, "bedtime:show", &showing);
        }
        Some(Then::Lift(why)) => lift(app, why),
        None => {}
    }
}

enum Then {
    Show(Showing, Option<(i32, i32, i32, i32)>),
    Turn(Showing),
    Lift(Lift),
}

/* ── The window ────────────────────────────────────────────────────────── */

fn ensure(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(found) = app.get_webview_window(LABEL) {
        return Ok(found);
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("bedtime.html".into()))
        .title("Codenotch — Pora spać")
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(true)
        .visible(false)
        .build()
        .map_err(|error| format!("Could not open the bedtime cover: {error}"))?;
    // Alt+F4 is put off like the button: only the watch puts it away.
    window.on_window_event(|event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
        }
    });
    Ok(window)
}

fn place(app: &AppHandle, monitor: Option<(i32, i32, i32, i32)>) {
    let Some((left, top, right, bottom)) = monitor else { return };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(window) = app.get_webview_window(LABEL) {
            let _ = window.set_position(PhysicalPosition::new(left, top));
            let _ = window.set_size(PhysicalSize::new((right - left).max(1) as u32, (bottom - top).max(1) as u32));
        }
    });
}

/// Back above the window in front, without taking the keyboard from it (he may be saving).
fn raise(app: &AppHandle) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(handle) = app.get_webview_window(LABEL).and_then(|window| crate::win::hwnd_of(&window)) {
            unsafe {
                let _ = SetWindowPos(handle, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    });
}

fn show(app: &AppHandle, showing: Showing, monitor: Option<(i32, i32, i32, i32)>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let cover = match ensure(&app) {
            Ok(cover) => cover,
            Err(message) => {
                crate::log::note(&format!("bedtime: {message}"));
                let _ = night().up.take();
                return;
            }
        };
        if let Some(handle) = crate::win::hwnd_of(&cover) {
            COVER.store(handle.0 as isize, Ordering::SeqCst);
        }
        if let Some((left, top, right, bottom)) = monitor {
            let _ = cover.set_position(PhysicalPosition::new(left, top));
            let _ = cover.set_size(PhysicalSize::new((right - left).max(1) as u32, (bottom - top).max(1) as u32));
        }
        OPEN.store(true, Ordering::SeqCst);
        // The curtain gives way: one cover at a time.
        crate::curtain::lift(&app, crate::curtain::Lift::Held);
        let _ = cover.show();
        let _ = cover.set_focus();
        crate::win::to_top(&cover);
        if let Some(handle) = crate::win::hwnd_of(&cover) {
            crate::win::force_foreground(handle);
        }
        let _ = app.emit_to(LABEL, "bedtime:show", &showing);
    });
}

pub fn lift(app: &AppHandle, why: Lift) {
    let taken = {
        let mut night = night();
        if why == Lift::Broken {
            night.backoff_until = Some(Instant::now() + BACKOFF);
        }
        night.up.take()
    };
    let Some(up) = taken else { return };
    crate::log::note(&format!("bedtime: lifted ({why:?})"));
    if !up.ready {
        hide(app);
        return;
    }
    let _ = app.emit_to(LABEL, "bedtime:lift", up.showing.serial);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        if night().up.is_none() {
            hide(&app);
        }
    });
}

fn hide(app: &AppHandle) {
    OPEN.store(false, Ordering::SeqCst);
    let hand = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = hand.get_webview_window(LABEL) {
            let _ = window.hide();
        }
    });
}

/* ── Commands ──────────────────────────────────────────────────────────── */

#[tauri::command]
pub fn bedtime_pending() -> Option<Showing> {
    night().up.as_ref().map(|up| up.showing.clone())
}

#[tauri::command]
pub fn bedtime_ready(serial: u64) {
    if let Some(up) = night().up.as_mut().filter(|up| up.showing.serial == serial) {
        up.ready = true;
    }
}

/// Jeszcze … minut (and Escape): away for its minutes, counted tonight. Answers the minutes.
#[tauri::command]
pub fn bedtime_snooze(window: WebviewWindow) -> Result<u32, String> {
    if window.label() != LABEL {
        return Err("Only the bedtime cover puts itself off.".into());
    }
    let minutes = {
        let mut night = night();
        if night.up.is_none() {
            return Ok(0);
        }
        let ends = night.view.as_ref().map_or(5 * 60, |view| view.ends);
        let clock = clock_now(night.skew_ms, ends);
        let minutes = snooze(&mut night, clock);
        save(&night);
        crate::log::note(&format!("bedtime: put off {minutes} min ({} tonight)", night.snoozes));
        minutes
    };
    lift(window.app_handle(), Lift::Snoozed);
    Ok(minutes)
}

/// Wyłącz komputer, confirmed on the page: Windows' own shutdown, ⚠️ without `/f`, so a program
/// with unsaved work still asks and he can cancel. Never run but from his click.
#[tauri::command]
pub fn bedtime_shut_down(window: WebviewWindow) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if window.label() != LABEL {
        return Err("Only the bedtime cover turns the PC off.".into());
    }
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    crate::log::note("bedtime: shutting down, at his click");
    std::process::Command::new(format!(r"{system}\System32\shutdown.exe"))
        .args(["/s", "/t", "0"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Windows didn't start shutting down ({error})."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(pass_until: Option<i64>) -> View {
        View { at: 23 * 60 + 30, firm: 23 * 60 + 45, ends: 5 * 60, pass_until, left: 2 }
    }

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn helm_says_when() {
        let read = view_of(&json!({"at": 1410, "firm": 1425, "ends": 300, "passBy": 1320, "pass": {"until": "2026-12-10T00:00:00+00:00", "kind": "deadline", "reason": "x"}, "left": 1})).unwrap();
        assert_eq!(read, View { at: 1410, firm: 1425, ends: 300, pass_until: Some(utc("2026-12-10T00:00:00Z").timestamp_millis()), left: 1 });
        assert_eq!(view_of(&json!({"at": 1410, "pass": null})).unwrap(), View { at: 1410, firm: 1410, ends: 300, pass_until: None, left: 0 }, "the rest has defaults");
        assert_eq!(view_of(&json!(null)), None, "bedtime off");
        assert_eq!(view_of(&json!({"at": 480})), None, "a bedtime in the morning is refused");
        assert_eq!(view_of(&json!({"at": 1410, "firm": 600})).unwrap().firm, 1410, "a firm time before bedtime is bedtime");
    }

    #[test]
    fn the_night_turns_firm_and_ends_in_the_morning() {
        let v = view(None);
        let at = |h: u32, m: u32| phase(&v, h * 60 + m, 0);
        assert_eq!(at(22, 0), Phase::Day);
        assert_eq!(at(23, 29), Phase::Day);
        assert_eq!(at(23, 30), Phase::Soft);
        assert_eq!(at(23, 44), Phase::Soft);
        assert_eq!(at(23, 45), Phase::Firm);
        assert_eq!(at(0, 30), Phase::Firm, "after midnight");
        assert_eq!(at(4, 59), Phase::Firm);
        assert_eq!(at(5, 0), Phase::Day, "the night is over");
        assert_eq!(at(14, 0), Phase::Day);
    }

    #[test]
    fn a_late_pass_holds_it_until_its_end() {
        let one = utc("2026-12-10T00:00:00Z").timestamp_millis(); // 01:00 Warsaw
        let v = view(Some(one));
        assert_eq!(phase(&v, 23 * 60 + 50, one - 70 * 60_000), Phase::Day, "23:50 with a pass");
        assert_eq!(phase(&v, 59, one - 60_000), Phase::Day, "00:59");
        assert_eq!(phase(&v, 60, one), Phase::Firm, "at its end, firm at once");
        let yesterday = view(Some(one - 24 * 3600 * 1000));
        assert_eq!(phase(&yesterday, 23 * 60 + 35, one - 85 * 60_000), Phase::Soft, "last night's pass counts for nothing");
    }

    #[test]
    fn warsaw_time_whatever_the_pcs_zone() {
        assert_eq!(warsaw(utc("2026-12-10T22:30:00Z")).to_string(), "2026-12-10 23:30:00", "winter, +1");
        assert_eq!(warsaw(utc("2027-07-07T21:30:00Z")).to_string(), "2027-07-07 23:30:00", "summer, +2");
        // The switches: 28 Mar 2027 and 31 Oct 2027, at 01:00 UTC.
        assert_eq!(warsaw(utc("2027-03-28T00:59:00Z")).hour(), 1);
        assert_eq!(warsaw(utc("2027-03-28T01:00:00Z")).hour(), 3);
        assert_eq!(warsaw(utc("2027-10-31T00:59:00Z")).hour(), 2);
        assert_eq!(warsaw(utc("2027-10-31T01:00:00Z")).hour(), 2, "02:00 again");
        let late = clock_at(utc("2026-12-10T23:15:00Z"), 300);
        assert_eq!((late.minute, late.night.to_string()), (15, "2026-12-10".into()), "00:15 is still the 10th's night");
        let morning = clock_at(utc("2026-12-11T06:00:00Z"), 300);
        assert_eq!(morning.night.to_string(), "2026-12-11");
    }

    fn night_with(v: View) -> Night {
        Night { view: Some(v), ..Night::default() }
    }

    fn at(text: &str) -> Clock {
        clock_at(utc(text), 300)
    }

    #[test]
    fn it_comes_at_bedtime_and_not_while_held_resting_or_put_off() {
        let now = Instant::now();
        let free = Sense { held: false };
        let n = night_with(view(None));
        assert_eq!(step(&n, &free, now, at("2026-12-10T22:00:00Z")), Step::Stay, "23:00");
        assert_eq!(step(&n, &free, now, at("2026-12-10T22:30:00Z")), Step::Show(Phase::Soft), "23:30");
        assert_eq!(step(&n, &free, now, at("2026-12-10T23:10:00Z")), Step::Show(Phase::Firm), "00:10");
        assert_eq!(step(&n, &Sense { held: true }, now, at("2026-12-10T22:30:00Z")), Step::Stay, "a call");
        assert_eq!(step(&Night::default(), &free, now, at("2026-12-10T22:30:00Z")), Step::Stay, "no bedtime from Helm");

        let mut resting = night_with(view(None));
        resting.backoff_until = Some(now + BACKOFF);
        assert_eq!(step(&resting, &free, now, at("2026-12-10T22:30:00Z")), Step::Stay, "after a page that didn't draw");

        let mut n = night_with(view(None));
        let first = at("2026-12-10T22:31:00Z");
        assert_eq!(snooze(&mut n, first), SNOOZE_SOFT);
        assert_eq!(step(&n, &free, now, at("2026-12-10T22:40:00Z")), Step::Stay, "put off");
        assert_eq!(step(&n, &free, now, at("2026-12-10T22:41:00Z")), Step::Show(Phase::Soft), "back after ten minutes");
        assert_eq!(snooze(&mut n, at("2026-12-10T22:50:00Z")), SNOOZE_FIRM, "23:50 is firm: five");
        assert_eq!(n.snoozes, 2);
        assert_eq!(n.snoozes_on(first.night), 2);
        snooze(&mut n, at("2026-12-11T22:31:00Z"));
        assert_eq!(n.snoozes, 1, "a new night counts from one");
    }

    #[test]
    fn up_it_turns_firm_and_goes_in_the_morning_or_with_a_pass() {
        let now = Instant::now();
        let free = Sense { held: false };
        let soft_at = at("2026-12-10T22:30:00Z");
        let up = |v: View, ready: bool| {
            let mut n = night_with(v);
            let showing = showing_for(&n, false, soft_at);
            n.up = Some(Up { since: now, ready, monitor: None, showing });
            n
        };
        assert_eq!(step(&up(view(None), true), &free, now, soft_at), Step::Stay);
        assert_eq!(step(&up(view(None), true), &free, now, at("2026-12-10T22:45:00Z")), Step::Turn, "23:45");
        assert_eq!(step(&up(view(None), true), &free, now, at("2026-12-11T04:00:00Z")), Step::Lift(Lift::Day), "05:00");
        let pass = view(Some(utc("2026-12-11T00:00:00Z").timestamp_millis()));
        assert_eq!(step(&up(pass, true), &free, now, soft_at), Step::Lift(Lift::Day), "a pass came in");
        assert_eq!(step(&up(view(None), true), &Sense { held: true }, now, soft_at), Step::Lift(Lift::Held));
        assert_eq!(step(&up(view(None), false), &free, now + READY_WITHIN + Duration::from_secs(1), soft_at), Step::Lift(Lift::Broken));
        let mut snoozed = up(view(None), true);
        snooze(&mut snoozed, soft_at);
        assert_eq!(step(&snoozed, &free, now, soft_at), Step::Lift(Lift::Snoozed));
    }

    #[test]
    fn the_page_is_told_enough() {
        let mut n = night_with(view(None));
        n.skew_ms = 1200;
        let clock = at("2026-12-10T22:50:00Z");
        snooze(&mut n, at("2026-12-10T22:31:00Z"));
        let showing = showing_for(&n, true, clock);
        assert_eq!((showing.firm, showing.at, showing.wake, showing.snoozes, showing.snooze, showing.skew_ms, showing.left), (true, 1410, 480, 1, SNOOZE_FIRM, 1200, 2));
        let text = serde_json::to_value(&showing).unwrap();
        assert!(text.get("skewMs").is_some() && text.get("snoozes").is_some(), "camelCase for the page");
    }
}
