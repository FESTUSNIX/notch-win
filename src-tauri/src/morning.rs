//! The morning: the first time he sits at the PC on a working day, codenotch says good morning over
//! the monitor he's on and offers to start Claude Code on today's first request before breakfast.
//!
//! His words (11 Dec): getting up works now (Alarmy), starting work doesn't: "I just don't feel
//! like making the breakfast. Then I open the PC and I often again procrastinate", and "it would be
//! nice if I could just turn on the PC already, prep everything, maybe run some Claude agent on some
//! task" while breakfast takes its time. So the screen (`morning.html`) names the request Helm picks
//! (`/api/notch`'s `morning`: Today's first request in a repo Helm knows the path of, else the best
//! open one), Odpal agenta starts it the way the folders' Start does (`helm_start_claude`: the
//! prompt from Helm, the request marked doing, a terminal running Claude in its repo), and Idę zjeść
//! (or Escape) puts the screen away.
//!
//! ⚠️ **Soft, his call: "we can start off soft, that's for sure."** Once a day, never back after
//! it's put away, nothing locked and nothing charged. It waits for a call, presenting, ambient
//! mode and the other covers (the keeper's, bedtime's, the curtain), and only comes while he's at
//! the keyboard between 05:00 and 13:00, Helm's time in Warsaw. A Helm without `morning` (or a day
//! off, a day the Guardian doesn't run, a closed day) shows nothing. The day it was shown is kept
//! (`morning.json`), so closing codenotch doesn't bring it back.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub const LABEL: &str = "morning";

/// Whether the screen is up. Read by `win::harden`.
pub static OPEN: AtomicBool = AtomicBool::new(false);
static SERIAL: AtomicU64 = AtomicU64::new(0);
static SCREEN: AtomicIsize = AtomicIsize::new(0);

const TICK: Duration = Duration::from_secs(3);
const READY_WITHIN: Duration = Duration::from_secs(6);
/// After a page that never drew: this long before trying again.
const BACKOFF: Duration = Duration::from_secs(60);
/// The morning, in Warsaw minutes after midnight.
pub const FROM: u32 = 5 * 60;
pub const UNTIL: u32 = 13 * 60;
/// At the keyboard: a key or the mouse within this long.
const AT_THE_PC_SECS: u64 = 20;
/// A skew past this is a broken reading, not a clock that's off.
const SKEW_LIMIT_MS: i64 = 12 * 3600 * 1000;
const STATE_FILE: &str = "morning.json";

/* ── What Helm says ────────────────────────────────────────────────────── */

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: i64,
    pub title: String,
    pub project: String,
    pub estimate: Option<u32>,
    /// From Today; false when Helm picked the best open one.
    pub from_today: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub title: String,
    /// Milliseconds since the epoch.
    pub at: i64,
}

/// `/api/notch`'s `morning`, for the day it names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub day: NaiveDate,
    pub first: Option<String>,
    pub agent: Option<Agent>,
    pub meeting: Option<Meeting>,
    /// When work starts, Warsaw minutes.
    pub start: u32,
}

fn text(value: &serde_json::Value, cap: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(cap).collect())
}

/// The whole `/api/notch` reading's morning, or `None` when it's null, missing or not what's expected.
pub fn view_of(notch: &serde_json::Value) -> Option<View> {
    let day = NaiveDate::parse_from_str(notch.get("day")?.as_str()?, "%Y-%m-%d").ok()?;
    let morning = notch.get("morning").filter(|m| m.is_object())?;
    let agent = morning.get("agent").filter(|a| a.is_object()).and_then(|a| {
        Some(Agent {
            id: a.get("id")?.as_i64().filter(|id| *id > 0)?,
            title: text(a.get("title")?, 200)?,
            project: text(&a["project"], 80).unwrap_or_default(),
            estimate: a["estimate"].as_u64().and_then(|m| u32::try_from(m).ok()),
            from_today: a["fromToday"].as_bool().unwrap_or(false),
        })
    });
    let meeting = morning.get("meeting").filter(|m| m.is_object()).and_then(|m| {
        Some(Meeting {
            title: text(m.get("title")?, 120)?,
            at: DateTime::parse_from_rfc3339(m.get("at")?.as_str()?).ok()?.timestamp_millis(),
        })
    });
    let start = morning["start"].as_u64().and_then(|s| u32::try_from(s).ok()).filter(|s| *s < 24 * 60).unwrap_or(9 * 60 + 30);
    Some(View { day, first: text(&morning["first"], 200), agent, meeting, start })
}

/* ── The clock ─────────────────────────────────────────────────────────── */

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    pub minute: u32,
    pub day: NaiveDate,
}

pub fn clock_at(utc: DateTime<Utc>) -> Clock {
    let local = crate::bedtime::warsaw(utc);
    Clock { minute: local.hour() * 60 + local.minute(), day: local.date() }
}

fn clock_now(skew_ms: i64) -> Clock {
    let skew = if skew_ms.abs() > SKEW_LIMIT_MS { 0 } else { skew_ms };
    clock_at(Utc::now() - chrono::Duration::milliseconds(skew))
}

/* ── The decision ──────────────────────────────────────────────────────── */

/// What the page draws.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Showing {
    pub serial: u64,
    pub first: Option<String>,
    pub agent: Option<Agent>,
    pub meeting: Option<Meeting>,
    pub start: u32,
    /// This clock minus Helm's, so the page's clock is Helm's.
    pub skew_ms: i64,
}

struct Up {
    since: Instant,
    ready: bool,
    showing: Showing,
}

#[derive(Default)]
struct Morning {
    view: Option<View>,
    skew_ms: i64,
    /// The day it was last shown (Warsaw): once a day.
    shown_on: Option<NaiveDate>,
    up: Option<Up>,
    backoff_until: Option<Instant>,
}

static MORNING: OnceLock<Mutex<Morning>> = OnceLock::new();

/// ⚠️ Poisoning is ignored: a panic elsewhere must not leave a screen that can't come down.
fn morning() -> MutexGuard<'static, Morning> {
    MORNING.get_or_init(|| Mutex::new(Morning::default())).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Sense {
    /// A call, presenting, ambient mode or another cover.
    held: bool,
    /// A key or the mouse just now.
    at_the_pc: bool,
}

#[derive(Debug, PartialEq)]
enum Step {
    Stay,
    Show,
    Lift(Lift),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lift {
    Held,
    /// The page never said it drew.
    Broken,
    /// Idę zjeść, Escape, or after the agent started.
    Away,
}

fn step(m: &Morning, sense: &Sense, now: Instant, clock: Clock) -> Step {
    if let Some(up) = &m.up {
        if sense.held {
            return Step::Lift(Lift::Held);
        }
        if !up.ready && now.duration_since(up.since) > READY_WITHIN {
            return Step::Lift(Lift::Broken);
        }
        return Step::Stay;
    }
    let today = m.view.as_ref().is_some_and(|view| view.day == clock.day);
    let morning = (FROM..UNTIL).contains(&clock.minute);
    let resting = m.backoff_until.is_some_and(|until| now < until);
    if today && morning && m.shown_on != Some(clock.day) && sense.at_the_pc && !sense.held && !resting {
        Step::Show
    } else {
        Step::Stay
    }
}

fn showing_for(m: &Morning) -> Option<Showing> {
    let view = m.view.as_ref()?;
    Some(Showing {
        serial: SERIAL.fetch_add(1, Ordering::SeqCst) + 1,
        first: view.first.clone(),
        agent: view.agent.clone(),
        meeting: view.meeting.clone(),
        start: view.start,
        skew_ms: m.skew_ms,
    })
}

/* ── What survives a restart ───────────────────────────────────────────── */

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    shown_on: Option<NaiveDate>,
}

fn save(m: &Morning) {
    crate::config::save_beside(STATE_FILE, &Saved { shown_on: m.shown_on });
}

fn restore(m: &mut Morning) {
    if let Some(saved) = crate::config::load_beside::<Saved>(STATE_FILE) {
        m.shown_on = saved.shown_on;
    }
}

/* ── From helm.rs ──────────────────────────────────────────────────────── */

/// `/api/notch` was read: `None` is no morning (a day off, a closed day, a Helm without it).
pub fn receive(view: Option<View>, skew_ms: i64) {
    let mut m = morning();
    m.view = view;
    m.skew_ms = skew_ms;
}

/* ── The machine ───────────────────────────────────────────────────────── */

fn foreground() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let window = unsafe { GetForegroundWindow() };
    (!window.0.is_null()).then_some(window.0 as isize)
}

fn monitor_of(raw: isize) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let monitor = MonitorFromWindow(HWND(raw as *mut std::ffi::c_void), MONITOR_DEFAULTTONEAREST);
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
        || crate::bedtime::OPEN.load(Ordering::SeqCst)
        || crate::curtain::OPEN.load(Ordering::SeqCst)
        || app.try_state::<crate::call::CallState>().is_some_and(|state| state.snapshot().active)
}

pub fn spawn(app: AppHandle) {
    restore(&mut morning());
    crate::guard::spawn("morning watch", move || loop {
        std::thread::sleep(TICK);
        tick(&app);
    });
}

fn tick(app: &AppHandle) {
    let now = Instant::now();
    let sense = Sense { held: held(app), at_the_pc: crate::apptime::idle_seconds() < AT_THE_PC_SECS };
    let decided = {
        let mut m = morning();
        let clock = clock_now(m.skew_ms);
        match step(&m, &sense, now, clock) {
            Step::Show => showing_for(&m).map(|showing| {
                m.up = Some(Up { since: now, ready: false, showing: showing.clone() });
                m.shown_on = Some(clock.day);
                save(&m);
                showing
            }).map(Then::Show),
            Step::Lift(why) => Some(Then::Lift(why)),
            Step::Stay => None,
        }
    };
    match decided {
        Some(Then::Show(showing)) => {
            crate::log::note(&format!("morning: good morning{}", showing.agent.as_ref().map(|a| format!(", offering an agent on request {}", a.id)).unwrap_or_default()));
            show(app, showing, foreground().and_then(monitor_of));
        }
        Some(Then::Lift(why)) => lift(app, why),
        None => {}
    }
}

enum Then {
    Show(Showing),
    Lift(Lift),
}

/* ── The window ────────────────────────────────────────────────────────── */

fn ensure(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(found) = app.get_webview_window(LABEL) {
        return Ok(found);
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("morning.html".into()))
        .title("Codenotch — Dzień dobry")
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(true)
        .visible(false)
        .build()
        .map_err(|error| format!("Could not open the morning screen: {error}"))?;
    // Alt+F4 is Idę zjeść: put away for the day, not closed.
    let app = app.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            lift(&app, Lift::Away);
        }
    });
    Ok(window)
}

fn show(app: &AppHandle, showing: Showing, monitor: Option<(i32, i32, i32, i32)>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let screen = match ensure(&app) {
            Ok(screen) => screen,
            Err(message) => {
                crate::log::note(&format!("morning: {message}"));
                let _ = morning().up.take();
                return;
            }
        };
        if let Some(handle) = crate::win::hwnd_of(&screen) {
            SCREEN.store(handle.0 as isize, Ordering::SeqCst);
        }
        if let Some((left, top, right, bottom)) = monitor {
            let _ = screen.set_position(PhysicalPosition::new(left, top));
            let _ = screen.set_size(PhysicalSize::new((right - left).max(1) as u32, (bottom - top).max(1) as u32));
        }
        OPEN.store(true, Ordering::SeqCst);
        let _ = screen.show();
        let _ = screen.set_focus();
        crate::win::to_top(&screen);
        if let Some(handle) = crate::win::hwnd_of(&screen) {
            crate::win::force_foreground(handle);
        }
        let _ = app.emit_to(LABEL, "morning:show", &showing);
    });
}

pub fn lift(app: &AppHandle, why: Lift) {
    let taken = {
        let mut m = morning();
        if why == Lift::Broken {
            // It never drew: not shown today after all, tried again after a rest.
            m.backoff_until = Some(Instant::now() + BACKOFF);
            m.shown_on = None;
            save(&m);
        }
        m.up.take()
    };
    let Some(up) = taken else { return };
    crate::log::note(&format!("morning: put away ({why:?})"));
    if !up.ready {
        hide(app);
        return;
    }
    let _ = app.emit_to(LABEL, "morning:lift", up.showing.serial);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        if morning().up.is_none() {
            hide(&app);
        }
    });
}

fn hide(app: &AppHandle) {
    OPEN.store(false, Ordering::SeqCst);
    SCREEN.store(0, Ordering::SeqCst);
    let hand = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = hand.get_webview_window(LABEL) {
            let _ = window.hide();
        }
    });
}

/* ── Commands ──────────────────────────────────────────────────────────── */

#[tauri::command]
pub fn morning_pending() -> Option<Showing> {
    morning().up.as_ref().map(|up| up.showing.clone())
}

#[tauri::command]
pub fn morning_ready(serial: u64) {
    if let Some(up) = morning().up.as_mut().filter(|up| up.showing.serial == serial) {
        up.ready = true;
    }
}

/// Idę zjeść (and Escape): away for the day.
#[tauri::command]
pub fn morning_away(window: WebviewWindow) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("Only the morning screen puts itself away.".into());
    }
    lift(window.app_handle(), Lift::Away);
    Ok(())
}

/// Odpal agenta: the request Helm offered, started as the folders' Start does it. Only the one on
/// the screen, so the page can't start anything else. Answers where it went ("atelier · Windows
/// Terminal").
#[tauri::command]
pub async fn morning_start_agent(window: WebviewWindow) -> Result<String, String> {
    if window.label() != LABEL {
        return Err("Only the morning screen starts its agent.".into());
    }
    let id = morning().up.as_ref().and_then(|up| up.showing.agent.as_ref().map(|agent| agent.id)).ok_or("Nothing to start.")?;
    let place = crate::helm::helm_start_claude(id).await?;
    crate::log::note(&format!("morning: an agent started on request {id} ({place})"));
    Ok(place)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn helm_says_what_the_morning_offers() {
        let read = view_of(&json!({
            "day": "2026-12-09",
            "morning": {
                "first": "Zadzwonić do Oli",
                "agent": {"id": 12, "title": "Stopka", "project": "Atelier", "estimate": 90, "fromToday": true},
                "meeting": {"title": "Standup", "at": "2026-12-09T09:00:00.000Z"},
                "start": 570
            }
        }))
        .unwrap();
        assert_eq!(read.day, day("2026-12-09"));
        assert_eq!(read.first.as_deref(), Some("Zadzwonić do Oli"));
        assert_eq!(read.agent, Some(Agent { id: 12, title: "Stopka".into(), project: "Atelier".into(), estimate: Some(90), from_today: true }));
        assert_eq!(read.meeting, Some(Meeting { title: "Standup".into(), at: utc("2026-12-09T09:00:00Z").timestamp_millis() }));
        assert_eq!(read.start, 570);

        let bare = view_of(&json!({"day": "2026-12-09", "morning": {"first": null, "agent": null, "meeting": null, "start": 600}})).unwrap();
        assert_eq!((bare.first, bare.agent, bare.meeting, bare.start), (None, None, None, 600));
        assert_eq!(view_of(&json!({"day": "2026-12-09", "morning": null})), None, "a day off");
        assert_eq!(view_of(&json!({"day": "2026-12-09"})), None, "a Helm without it");
        assert_eq!(view_of(&json!({"day": "2026-12-09", "morning": {"agent": {"id": 0, "title": "x"}}})).unwrap().agent, None, "a bad id");
        assert_eq!(view_of(&json!({"day": "2026-12-09", "morning": {"agent": {"id": 4, "title": "  "}}})).unwrap().agent, None, "no title");
    }

    #[test]
    fn warsaw_mornings() {
        assert_eq!(clock_at(utc("2026-12-09T06:50:00Z")), Clock { minute: 7 * 60 + 50, day: day("2026-12-09") }, "winter, +1");
        assert_eq!(clock_at(utc("2027-06-09T05:50:00Z")), Clock { minute: 7 * 60 + 50, day: day("2027-06-09") }, "summer, +2");
        assert_eq!(clock_at(utc("2026-12-08T23:30:00Z")).day, day("2026-12-09"), "00:30 is already the 9th");
    }

    fn with_view(on: &str) -> Morning {
        Morning { view: Some(View { day: day(on), first: None, agent: None, meeting: None, start: 570 }), ..Morning::default() }
    }

    #[test]
    fn once_a_day_in_the_morning_at_the_keyboard() {
        let now = Instant::now();
        let here = Sense { held: false, at_the_pc: true };
        let m = with_view("2026-12-09");
        let at = |text: &str| clock_at(utc(text));
        assert_eq!(step(&m, &here, now, at("2026-12-09T06:50:00Z")), Step::Show, "7:50");
        assert_eq!(step(&m, &here, now, at("2026-12-09T03:30:00Z")), Step::Stay, "4:30 is the night");
        assert_eq!(step(&m, &here, now, at("2026-12-09T12:00:00Z")), Step::Stay, "13:00 is too late");
        assert_eq!(step(&m, &Sense { held: false, at_the_pc: false }, now, at("2026-12-09T06:50:00Z")), Step::Stay, "nobody at the keyboard");
        assert_eq!(step(&m, &Sense { held: true, at_the_pc: true }, now, at("2026-12-09T06:50:00Z")), Step::Stay, "a call");
        assert_eq!(step(&m, &here, now, at("2026-12-10T06:50:00Z")), Step::Stay, "Helm's word is yesterday's: wait for today's");
        assert_eq!(step(&Morning::default(), &here, now, at("2026-12-09T06:50:00Z")), Step::Stay, "no morning from Helm");

        let mut shown = with_view("2026-12-09");
        shown.shown_on = Some(day("2026-12-09"));
        assert_eq!(step(&shown, &here, now, at("2026-12-09T08:00:00Z")), Step::Stay, "once a day");
        let mut resting = with_view("2026-12-09");
        resting.backoff_until = Some(now + BACKOFF);
        assert_eq!(step(&resting, &here, now, at("2026-12-09T06:50:00Z")), Step::Stay, "after a page that didn't draw");
    }

    #[test]
    fn up_it_gives_way_and_never_goes_by_itself() {
        let now = Instant::now();
        let here = Sense { held: false, at_the_pc: true };
        let up = |ready: bool| {
            let mut m = with_view("2026-12-09");
            let showing = showing_for(&m).unwrap();
            m.up = Some(Up { since: now, ready, showing });
            m
        };
        let at = clock_at(utc("2026-12-09T06:50:00Z"));
        assert_eq!(step(&up(true), &here, now, at), Step::Stay);
        assert_eq!(step(&up(true), &Sense { held: false, at_the_pc: false }, now, clock_at(utc("2026-12-09T13:00:00Z"))), Step::Stay, "left up while he's away, past the morning");
        assert_eq!(step(&up(true), &Sense { held: true, at_the_pc: true }, now, at), Step::Lift(Lift::Held));
        assert_eq!(step(&up(false), &here, now + READY_WITHIN + Duration::from_secs(1), at), Step::Lift(Lift::Broken));
    }

    #[test]
    fn the_page_is_told_enough() {
        let mut m = with_view("2026-12-09");
        m.skew_ms = -800;
        m.view.as_mut().unwrap().agent = Some(Agent { id: 7, title: "Koszyk".into(), project: "Atelier".into(), estimate: None, from_today: false });
        let showing = showing_for(&m).unwrap();
        let text = serde_json::to_value(&showing).unwrap();
        assert_eq!(text["skewMs"], -800);
        assert_eq!(text["agent"]["fromToday"], false);
        assert_eq!(text["start"], 570);
        assert!(showing_for(&Morning::default()).is_none());
    }
}
