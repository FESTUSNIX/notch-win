//! The keeper: a browser in front whose Helm Focus has gone quiet is covered until it's back.
//!
//! Helm Focus (the site blocker, `helm-os/extension`) can be switched off in one click, and a
//! browser without it (another one, a private window it isn't allowed in) blocks nothing. So the
//! extension says it's alive every half minute, and at once when its browser comes to the front:
//! `POST http://127.0.0.1:47831/alive` with `X-Helm-Focus: 1`. This listens on that address, and
//! while a browser is in front with no beat from it for `FRESH` (or one saying private windows
//! aren't covered), it covers the monitor that browser is on (`keeper.html`): what's wrong, Open
//! extensions, Close this window. Every other program works as usual.
//!
//! ⚠️ **Which browser a beat is from is never taken from what it says.** The beat's connection is
//! looked up in the TCP table: the process that opened it is the browser's network service, and
//! its oldest ancestor with the same executable is the browser process that owns its windows. So a
//! beat counts for exactly that browser instance; a second Chrome started with its own profile
//! folder and no extension doesn't ride on the first one's beats, and a script on this PC can't
//! beat for a browser at all. A web page can't either: it can't add the header without a
//! preflight, which is refused, and a page's `Origin` is never `chrome-extension://`.
//!
//! ⚠️ **Firm, unlike the curtain.** No Escape, no quiet period after closing, the hide key doesn't
//! touch it. Its ways out are the fix itself (Open extensions types the Extensions page into a
//! new tab, and it and the Web Store are never covered), closing the window, or another program in
//! front, and then the browser's windows are minimized, so a quiet browser can't play on a second
//! monitor. Another window of the same browser in front is covered in its turn.
//!
//! ⚠️ **But it never traps him.** It's off until Helm Guard's config says `coverBrowsers` (so
//! switching it off is the guard's business, and waits a day once the guard is hardened), it stays
//! down during a call or while presenting, and a page that never says it drew is put away and the
//! keeper rests for `BACKOFF`: a broken webview must not be a black wall.
//!
//! What it knows survives codenotch being closed (`keeper.json`): a browser covered before the
//! guard started codenotch again is covered again at once, with no grace.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, VIRTUAL_KEY};

pub const LABEL: &str = "keeper";
/// Where the extension's beats come in. The extension's `/vouch` (keyword titles left open on
/// purpose) reaches the same address and is answered, but nothing is done with it yet.
pub const PORT: u16 = 47831;

/// Whether the cover is up. Read by `win::harden` and the curtain.
pub static OPEN: AtomicBool = AtomicBool::new(false);
static SERIAL: AtomicU64 = AtomicU64::new(0);
static KEEPER: AtomicIsize = AtomicIsize::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();

const TICK: Duration = Duration::from_secs(1);
/// A quiet browser has to stay in front this long the first time. After that it's covered at once.
const DWELL: Duration = Duration::from_secs(2);
/// A beat younger than this keeps its browser open. Beats come every 30 s and on coming to the front.
const FRESH: Duration = Duration::from_secs(75);
/// A browser just started (or codenotch just started) gets this long to beat before it's quiet.
const GRACE: Duration = Duration::from_secs(25);
const READY_WITHIN: Duration = Duration::from_secs(6);
/// After a page that never drew: this long before trying again.
const BACKOFF: Duration = Duration::from_secs(60);
/// Helm Guard's config is read again this often.
const SETTINGS_EVERY: Duration = Duration::from_secs(10);
const STATE_FILE: &str = "keeper.json";

/* ── What Helm Guard says ──────────────────────────────────────────────── */

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// Cover browsers whose Helm Focus is quiet.
    pub cover: bool,
    /// The Web Store id the guard forces into the browsers: then only beats from it count.
    pub extension: Option<String>,
}

/// Helm Guard's config (`%ProgramData%\Helm Guard\config.json`): readable by everyone, written only
/// by the guard's service. No guard, no cover.
pub fn settings_of(text: &str) -> Settings {
    let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    Settings {
        cover: value["coverBrowsers"].as_bool().unwrap_or(false),
        extension: value["extension"].as_str().map(str::to_owned).filter(|id| !id.is_empty()),
    }
}

fn guard_config() -> PathBuf {
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    PathBuf::from(base).join("Helm Guard").join("config.json")
}

fn read_settings() -> Settings {
    std::fs::read_to_string(guard_config()).map(|text| settings_of(&text)).unwrap_or_default()
}

/* ── The beats ─────────────────────────────────────────────────────────── */

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BeatBody {
    pub browser: String,
    /// Whether the extension may run in private windows.
    pub incognito: bool,
    pub version: String,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    /// A beat, with the extension id its `Origin` carried.
    Beat(Option<String>),
    /// Heard, nothing to do (`/vouch`).
    Heard,
    Refused,
    Missing,
}

/// What a request to the listener is. ⚠️ OPTIONS is refused, so no web page's preflight passes;
/// without the header a page's simple POST is refused; a page's own `Origin` is refused.
pub fn answer(method: &str, path: &str, header: impl Fn(&str) -> Option<String>) -> Answer {
    if method.eq_ignore_ascii_case("OPTIONS") || header("x-helm-focus").as_deref() != Some("1") {
        return Answer::Refused;
    }
    let origin = header("origin");
    let extension = match origin.as_deref() {
        None => None,
        Some(origin) => match origin.strip_prefix("chrome-extension://") {
            Some(id) => Some(id.trim_end_matches('/').to_string()),
            None => return Answer::Refused,
        },
    };
    match (method.to_ascii_uppercase().as_str(), path.split('?').next().unwrap_or("")) {
        ("POST", "/alive") => Answer::Beat(extension),
        ("POST", "/vouch") => Answer::Heard,
        _ => Answer::Missing,
    }
}

#[derive(Clone, Debug)]
struct Beat {
    at: Instant,
    /// The last beat that said private windows aren't covered.
    private_off: Option<Instant>,
    browser: String,
    extension: Option<String>,
}

/* ── The decision ──────────────────────────────────────────────────────── */

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// No beat: switched off, never installed, or not this browser's kind.
    Quiet,
    /// Beating, but not allowed in private windows, so they'd be open.
    Private,
}

/// What the page draws.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Showing {
    pub serial: u64,
    /// As people call it ("Brave").
    pub browser: String,
    pub why: Why,
    /// A Chromium browser: Helm Focus can run in it, so Open extensions is offered.
    pub fixable: bool,
}

struct Up {
    hwnd: isize,
    pid: u32,
    since: Instant,
    ready: bool,
    monitor: Option<(i32, i32, i32, i32)>,
    showing: Showing,
}

struct Watch {
    settings: Settings,
    settings_at: Option<Instant>,
    /// By the browser process that owns the windows.
    beats: HashMap<u32, Beat>,
    /// When each browser process was first seen in front.
    first_seen: HashMap<u32, Instant>,
    /// Browsers covered while quiet: covered again at once, until they beat.
    covered: HashSet<u32>,
    started: Instant,
    pending: Option<(isize, Instant)>,
    up: Option<Up>,
    backoff_until: Option<Instant>,
}

impl Watch {
    fn new(now: Instant) -> Watch {
        Watch {
            settings: Settings::default(),
            settings_at: None,
            beats: HashMap::new(),
            first_seen: HashMap::new(),
            covered: HashSet::new(),
            started: now,
            pending: None,
            up: None,
            backoff_until: None,
        }
    }
}

static WATCH: OnceLock<Mutex<Watch>> = OnceLock::new();

/// ⚠️ Poisoning is ignored: a panic elsewhere must not leave a cover that can't come down.
fn watch() -> MutexGuard<'static, Watch> {
    WATCH.get_or_init(|| Mutex::new(Watch::new(Instant::now()))).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Why a browser process would be covered now, or `None` when its Helm Focus is fine (or it's
/// still within its grace).
fn quiet(watch: &Watch, pid: u32, now: Instant) -> Option<Why> {
    match watch.beats.get(&pid) {
        Some(beat) if now.duration_since(beat.at) <= FRESH => {
            beat.private_off.filter(|off| now.duration_since(*off) <= FRESH).map(|_| Why::Private)
        }
        Some(_) => Some(Why::Quiet),
        None if watch.covered.contains(&pid) => Some(Why::Quiet),
        None => {
            let seen = watch.first_seen.get(&pid).copied().unwrap_or(now).max(watch.started);
            (now.duration_since(seen) >= GRACE).then_some(Why::Quiet)
        }
    }
}

/// The pages that are never covered, because they're how it's fixed: the Extensions page (its
/// details, where private windows are allowed, too) and the Chrome Web Store.
pub fn exempt(title: &str) -> bool {
    let parts = crate::curtain::title_parts(title);
    let first = parts.first().map(|p| p.to_lowercase()).unwrap_or_default();
    first == "extensions" || first == "rozszerzenia" || parts.iter().any(|p| p.eq_ignore_ascii_case("Chrome Web Store"))
}

/// Browsers Helm Focus runs in. Firefox and its kin can't run it, so they're covered with only
/// Close this window to offer.
pub fn chromium(browser: &str) -> bool {
    matches!(browser, "Chrome" | "Edge" | "Brave" | "Opera" | "Vivaldi" | "Arc" | "Chromium" | "Thorium")
}

/// Browsers driven by test tools (Playwright, Puppeteer): never covered.
pub fn automated(exe: &str) -> bool {
    let path = exe.to_ascii_lowercase();
    ["ms-playwright", "puppeteer", "chrome-for-testing", "chrome-headless-shell"].iter().any(|word| path.contains(word))
}

/// One look at the machine.
struct Sense<'a> {
    /// The window in front and its process.
    front: Option<(isize, u32)>,
    /// The front window's title, when it's a browser that may be covered.
    browser_title: Option<&'a str>,
    /// The keeper's own window.
    keeper: Option<isize>,
    /// The covered window's title now; `None` once it's gone.
    covered: Option<&'a str>,
    /// A call, or presenting.
    held: bool,
}

#[derive(Debug, PartialEq)]
enum Step {
    Stay,
    Show { hwnd: isize, pid: u32, why: Why },
    /// Another window of the covered browser came to the front: the cover goes with it.
    Follow(isize),
    Lift(Lift),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lift {
    /// The guard's switch is off.
    Off,
    /// A call, or presenting.
    Held,
    /// The page never said it drew.
    Broken,
    /// The covered window went away.
    Gone,
    /// The covered window is on the Extensions page or the Web Store.
    Fixing,
    /// Helm Focus beats again.
    Fine,
    /// Another program in front: the browser's windows are minimized.
    MovedOn,
}

fn step(watch: &mut Watch, sense: &Sense, now: Instant) -> Step {
    if let Some(up) = &watch.up {
        if !watch.settings.cover {
            return Step::Lift(Lift::Off);
        }
        if sense.held {
            return Step::Lift(Lift::Held);
        }
        if !up.ready && now.duration_since(up.since) > READY_WITHIN {
            return Step::Lift(Lift::Broken);
        }
        let Some(title) = sense.covered else { return Step::Lift(Lift::Gone) };
        if exempt(title) {
            return Step::Lift(Lift::Fixing);
        }
        if quiet(watch, up.pid, now).is_none() {
            return Step::Lift(Lift::Fine);
        }
        /* ⚠️ Nothing in front is not "moved on": the foreground is nobody's for a moment while it
         * changes hands. The browser itself in front (clicked on the taskbar) stays covered. */
        if let Some((front, pid)) = sense.front {
            if Some(front) != sense.keeper && front != up.hwnd {
                /* ⚠️ Another window of the same browser is not "moved on": minimizing then is what
                 * left him stuck (a new window, a tab dragged out, the browser handing the front
                 * around while it opens something). It's covered in its turn, or it's the fix. A
                 * window with no title is a menu or a popup of the covered one, which stays. */
                if pid == up.pid {
                    return match sense.browser_title {
                        Some(title) if exempt(title) => Step::Lift(Lift::Fixing),
                        Some(title) if !title.trim().is_empty() => Step::Follow(front),
                        _ => Step::Stay,
                    };
                }
                return Step::Lift(Lift::MovedOn);
            }
        }
        return Step::Stay;
    }
    let resting = watch.backoff_until.is_some_and(|until| now < until);
    let target = match (sense.front, sense.browser_title) {
        (Some((hwnd, pid)), Some(title)) if watch.settings.cover && !sense.held && !resting && !exempt(title) => {
            quiet(watch, pid, now).map(|why| (hwnd, pid, why))
        }
        _ => None,
    };
    let Some((hwnd, pid, why)) = target else {
        watch.pending = None;
        return Step::Stay;
    };
    if watch.covered.contains(&pid) {
        watch.pending = None;
        return Step::Show { hwnd, pid, why };
    }
    match watch.pending {
        Some((seen, since)) if seen == hwnd => {
            if now.duration_since(since) >= DWELL {
                watch.pending = None;
                Step::Show { hwnd, pid, why }
            } else {
                Step::Stay
            }
        }
        _ => {
            watch.pending = Some((hwnd, now));
            Step::Stay
        }
    }
}

/* ── The machine ───────────────────────────────────────────────────────── */

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn foreground() -> Option<(isize, u32)> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let window = GetForegroundWindow();
        if window.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        Some((window.0 as isize, pid))
    }
}

fn title_if_alive(raw: isize) -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;
    unsafe { IsWindow(Some(hwnd(raw))).as_bool() }.then(|| crate::win::title_of(hwnd(raw)))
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

fn file_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase()
}

/// The browser process a beat's connection came from: the process that opened it (the browser's
/// network service), then up through its parents while they're the same executable.
fn browser_of_connection(peer_port: u16) -> Option<(u32, String)> {
    let mut pid = owner_of(peer_port)?;
    let mut exe = crate::call::exe_of(pid);
    let file = file_of(&exe);
    let parents = crate::win::parents();
    for _ in 0..16 {
        let Some(&parent) = parents.get(&pid) else { break };
        if parent == 0 || parent == pid {
            break;
        }
        let parent_exe = crate::call::exe_of(parent);
        if file_of(&parent_exe) != file {
            break;
        }
        pid = parent;
        exe = parent_exe;
    }
    Some((pid, exe))
}

/// Which process opened the loopback connection from this port to the listener.
fn owner_of(peer_port: u16) -> Option<u32> {
    use windows::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS};
    // AF_INET: the listener is IPv4 only.
    const AF_INET: u32 = 2;
    let port_of = |raw: u32| u16::from_be((raw & 0xffff) as u16);
    unsafe {
        let mut size = 0u32;
        let _ = GetExtendedTcpTable(None, &mut size, false, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS, 0);
        for _ in 0..3 {
            // u64s, so the table is aligned for its rows.
            let mut buffer = vec![0u64; size as usize / 8 + 64];
            let mut capacity = (buffer.len() * 8) as u32;
            let result = GetExtendedTcpTable(Some(buffer.as_mut_ptr().cast()), &mut capacity, false, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS, 0);
            if result != 0 {
                // Grew between the two calls.
                size = capacity;
                continue;
            }
            let table = &*(buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
            let rows: &[MIB_TCPROW_OWNER_PID] = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            return rows
                .iter()
                .find(|row| port_of(row.dwLocalPort) == peer_port && port_of(row.dwRemotePort) == PORT)
                .map(|row| row.dwOwningPid);
        }
        None
    }
}

/// A call, or presenting: never then. (Not a meeting on the calendar: a call in the browser is
/// what would need it, and that's the microphone.)
fn held(app: &AppHandle) -> bool {
    crate::helm::presenting() || app.try_state::<crate::call::CallState>().is_some_and(|state| state.snapshot().active)
}

/// The browser's windows out of sight, but the one under the cover (`keep`).
fn minimize(pid: u32, keep: Option<isize>) {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, ShowWindowAsync, SW_MINIMIZE};
    for (window, owner) in crate::win::visible_windows() {
        if owner != pid || Some(window.0 as isize) == keep {
            continue;
        }
        unsafe {
            if !IsIconic(window).as_bool() {
                let _ = ShowWindowAsync(window, SW_MINIMIZE);
            }
        }
    }
}

/* ── What survives a restart ───────────────────────────────────────────── */

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    beats: Vec<SavedBeat>,
    covered: Vec<SavedProcess>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedBeat {
    pid: u32,
    started: u64,
    at: u64,
    private_off: Option<u64>,
    browser: String,
    extension: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SavedProcess {
    pid: u32,
    started: u64,
}

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// An `Instant` that long ago (by the wall clock).
fn back(now: Instant, now_ms: u64, at_ms: u64) -> Instant {
    now.checked_sub(Duration::from_millis(now_ms.saturating_sub(at_ms))).unwrap_or(now)
}

fn save(watch: &Watch) {
    let now = Instant::now();
    let now_ms = unix_ms();
    let ms = |at: Instant| now_ms.saturating_sub(now.duration_since(at).as_millis() as u64);
    let saved = Saved {
        beats: watch
            .beats
            .iter()
            .filter_map(|(&pid, beat)| {
                Some(SavedBeat {
                    pid,
                    started: crate::sessions::process_start_ticks(pid)?,
                    at: ms(beat.at),
                    private_off: beat.private_off.map(ms),
                    browser: beat.browser.clone(),
                    extension: beat.extension.clone(),
                })
            })
            .collect(),
        covered: watch.covered.iter().filter_map(|&pid| Some(SavedProcess { pid, started: crate::sessions::process_start_ticks(pid)? })).collect(),
    };
    crate::config::save_beside(STATE_FILE, &saved);
}

/// What was known before codenotch was closed, for the processes that are still the same ones.
fn restore(watch: &mut Watch) {
    let Some(saved) = crate::config::load_beside::<Saved>(STATE_FILE) else { return };
    let now = Instant::now();
    let now_ms = unix_ms();
    let same = |pid: u32, started: u64| crate::sessions::process_start_ticks(pid) == Some(started);
    for beat in saved.beats.into_iter().filter(|b| same(b.pid, b.started)) {
        watch.beats.insert(
            beat.pid,
            Beat {
                at: back(now, now_ms, beat.at),
                private_off: beat.private_off.map(|off| back(now, now_ms, off)),
                browser: beat.browser,
                extension: beat.extension,
            },
        );
    }
    for process in saved.covered.into_iter().filter(|p| same(p.pid, p.started)) {
        watch.covered.insert(process.pid);
    }
}

/* ── The listener ──────────────────────────────────────────────────────── */

const RESPONSE_204: &[u8] = b"HTTP/1.1 204 No Content\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
const RESPONSE_403: &[u8] = b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
const RESPONSE_404: &[u8] = b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";

/// A request as far as the listener cares: the method, the path, the headers (names lowercased)
/// and the body. `None` until all of it is in (or it's too big to be a beat).
pub fn parse(bytes: &[u8]) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':').map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string())))
        .collect();
    let length: usize = headers.iter().find(|(name, _)| name == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    let body = bytes.get(end + 4..end + 4 + length)?.to_vec();
    Some((method, path, headers, body))
}

fn serve() {
    let mut said = false;
    loop {
        match TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT)) {
            Ok(listener) => {
                crate::log::note(&format!("keeper: listening on 127.0.0.1:{PORT}"));
                for stream in listener.incoming().flatten() {
                    handle(stream);
                }
            }
            Err(error) => {
                if !said {
                    // Without it no beat arrives, so with the cover on every browser is covered.
                    crate::log::note(&format!("keeper: can't listen on 127.0.0.1:{PORT} ({error}); trying every 30 s"));
                    said = true;
                }
                std::thread::sleep(Duration::from_secs(30));
            }
        }
    }
}

fn handle(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 2048];
    let request = loop {
        if let Some(request) = parse(&bytes) {
            break Some(request);
        }
        if bytes.len() > 16 * 1024 {
            break None;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break None,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
        }
    };
    let Some((method, path, headers, body)) = request else {
        let _ = stream.write_all(RESPONSE_403);
        return;
    };
    let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    let response = match answer(&method, &path, header) {
        Answer::Beat(extension) => {
            let port = stream.peer_addr().map(|addr| addr.port()).unwrap_or(0);
            let body: BeatBody = serde_json::from_slice(&body).unwrap_or_default();
            if receive(port, extension, body) {
                RESPONSE_204
            } else {
                RESPONSE_403
            }
        }
        Answer::Heard => RESPONSE_204,
        Answer::Refused => {
            // A beat refused for its origin: said once, so a browser sending something unexpected shows.
            if header("x-helm-focus").as_deref() == Some("1") && method.eq_ignore_ascii_case("POST") {
                note_once(format!("keeper: refused a beat from origin {}", header("origin").unwrap_or_default()));
            }
            RESPONSE_403
        }
        Answer::Missing => RESPONSE_404,
    };
    let _ = stream.write_all(response);
}

/// Lines said once per run, so a refused beat every half minute doesn't fill the log.
static SAID: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn note_once(line: String) {
    let mut said = SAID.lock().unwrap_or_else(|p| p.into_inner());
    if said.get_or_insert_with(HashSet::new).insert(line.clone()) {
        crate::log::note(&line);
    }
}

/// A beat: counted for the browser process it came from, if it's a browser and the extension is
/// the one the guard keeps (when it keeps one).
fn receive(peer_port: u16, extension: Option<String>, body: BeatBody) -> bool {
    let Some((pid, exe)) = browser_of_connection(peer_port) else {
        note_once(format!("keeper: a beat whose sender couldn't be found (port {peer_port})"));
        return false;
    };
    let Some(browser) = crate::curtain::browser_name(&exe) else {
        note_once(format!("keeper: a beat from {}, which isn't a browser", file_of(&exe)));
        return false;
    };
    let mut watch = watch();
    if let Some(kept) = &watch.settings.extension {
        if extension.as_deref() != Some(kept.as_str()) {
            note_once(format!("keeper: a beat from {browser} by another extension ({}), not counted", extension.as_deref().unwrap_or("no origin")));
            return false;
        }
    }
    let now = Instant::now();
    let first = !watch.beats.contains_key(&pid);
    let private_off = if body.incognito { None } else { Some(now) };
    let earlier = watch.beats.get(&pid).and_then(|b| b.private_off);
    watch.beats.insert(pid, Beat { at: now, private_off: private_off.or(earlier), browser: browser.to_string(), extension: extension.clone() });
    if first {
        crate::log::note(&format!(
            "keeper: Helm Focus {} alive in {browser} (pid {pid}, {}, private windows {})",
            body.version,
            extension.as_deref().unwrap_or("no origin"),
            if body.incognito { "covered" } else { "NOT covered" }
        ));
    }
    if watch.beats.len() > 64 {
        watch.beats.retain(|_, beat| now.duration_since(beat.at) <= FRESH * 4);
    }
    save(&watch);
    true
}

/* ── The watch ─────────────────────────────────────────────────────────── */

pub fn spawn(app: AppHandle) {
    let _ = APP.set(app.clone());
    restore(&mut watch());
    crate::guard::spawn("keeper listener", serve);
    crate::guard::spawn("keeper watch", move || {
        let mut exes: HashMap<u32, String> = HashMap::new();
        loop {
            std::thread::sleep(TICK);
            if exes.len() > 256 {
                exes.clear();
            }
            tick(&app, &mut exes);
        }
    });
}

fn tick(app: &AppHandle, exes: &mut HashMap<u32, String>) {
    let now = Instant::now();
    {
        let mut watch = watch();
        if watch.settings_at.is_none_or(|at| now.duration_since(at) >= SETTINGS_EVERY) {
            let next = read_settings();
            if next != watch.settings {
                crate::log::note(&format!(
                    "keeper: {}{}",
                    if next.cover { "covering browsers without Helm Focus" } else { "not covering browsers" },
                    next.extension.as_deref().map(|id| format!(", counting beats from {id} only")).unwrap_or_default()
                ));
            }
            watch.settings = next;
            watch.settings_at = Some(now);
        }
    }

    let front = foreground();
    let exe = front.map(|(_, pid)| exes.entry(pid).or_insert_with(|| crate::call::exe_of(pid)).clone()).unwrap_or_default();
    let browser = crate::curtain::browser_name(&exe).filter(|_| !automated(&exe));
    let title = match (front, browser) {
        (Some((window, _)), Some(_)) => Some(crate::win::title_of(hwnd(window))),
        _ => None,
    };
    let covered_window = watch().up.as_ref().map(|up| up.hwnd);
    let covered = covered_window.and_then(title_if_alive);
    let keeper = KEEPER.load(Ordering::SeqCst);
    let sense = Sense {
        front,
        browser_title: title.as_deref(),
        keeper: (keeper != 0).then_some(keeper),
        covered: covered.as_deref(),
        held: held(app),
    };

    let decided = {
        let mut watch = watch();
        if let (Some((_, pid)), Some(_)) = (front, browser) {
            watch.first_seen.entry(pid).or_insert(now);
            if watch.first_seen.len() > 256 {
                watch.first_seen.retain(|_, seen| now.duration_since(*seen) < GRACE * 2);
            }
        }
        let stepped = step(&mut watch, &sense, now);
        match stepped {
            Step::Show { hwnd: window, pid, why } => {
                let name = browser.unwrap_or("").to_string();
                let showing = Showing { serial: SERIAL.fetch_add(1, Ordering::SeqCst) + 1, browser: name.clone(), why, fixable: chromium(&name) };
                watch.covered.insert(pid);
                watch.up = Some(Up { hwnd: window, pid, since: now, ready: false, monitor: monitor_of(window), showing: showing.clone() });
                save(&watch);
                Some(Then::Show(window, pid, showing))
            }
            Step::Follow(window) => watch.up.as_mut().map(|up| {
                up.hwnd = window;
                up.monitor = monitor_of(window);
                Then::Follow(window, up.pid, up.monitor)
            }),
            Step::Lift(why) => {
                if why == Lift::MovedOn {
                    crate::log::note(&format!("keeper: {} came to the front", if exe.is_empty() { "a program".into() } else { file_of(&exe) }));
                }
                Some(Then::Lift(why))
            }
            Step::Stay => {
                // Up and staying: over the monitor the browser is on now, and above it.
                if let Some(up) = watch.up.as_mut() {
                    let monitor = monitor_of(up.hwnd);
                    if monitor.is_some() && monitor != up.monitor {
                        up.monitor = monitor;
                        place(app, monitor);
                    }
                    if front.is_some_and(|(window, _)| window == up.hwnd) {
                        raise(app);
                    }
                }
                None
            }
        }
    };
    match decided {
        Some(Then::Show(window, pid, showing)) => {
            crate::log::note(&format!("keeper: covering {} ({:?})", showing.browser, showing.why));
            minimize(pid, Some(window));
            show(app, window, showing);
        }
        Some(Then::Follow(window, pid, monitor)) => {
            minimize(pid, Some(window));
            place(app, monitor);
            raise(app);
        }
        Some(Then::Lift(why)) => lift(app, why),
        None => {}
    }
}

/// What a tick does once the watch is let go.
enum Then {
    Show(isize, u32, Showing),
    Follow(isize, u32, Option<(i32, i32, i32, i32)>),
    Lift(Lift),
}

/* ── The window ────────────────────────────────────────────────────────── */

fn ensure(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(found) = app.get_webview_window(LABEL) {
        return Ok(found);
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("keeper.html".into()))
        .title("Codenotch — Helm Focus")
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(true)
        .visible(false)
        .build()
        .map_err(|error| format!("Could not open the keeper: {error}"))?;
    // ⚠️ Alt+F4 would destroy it while the browser stays uncovered: only the watch puts it away.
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

/// Back above the browser, which was clicked to the front under it. The browser keeps the
/// keyboard (so the Extensions page can be typed to), not the view.
///
/// ⚠️ Without activating (`win::to_top` activates): taking the front back would steal the keys
/// Open extensions types into the browser, and the keeper would type them into itself.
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

fn show(app: &AppHandle, window: isize, showing: Showing) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let keeper = match ensure(&app) {
            Ok(keeper) => keeper,
            Err(message) => {
                crate::log::note(&format!("keeper: {message}"));
                let _ = watch().up.take();
                return;
            }
        };
        if let Some(handle) = crate::win::hwnd_of(&keeper) {
            KEEPER.store(handle.0 as isize, Ordering::SeqCst);
        }
        if let Some((left, top, right, bottom)) = monitor_of(window) {
            let _ = keeper.set_position(PhysicalPosition::new(left, top));
            let _ = keeper.set_size(PhysicalSize::new((right - left).max(1) as u32, (bottom - top).max(1) as u32));
        }
        OPEN.store(true, Ordering::SeqCst);
        // The curtain gives way: one cover at a time.
        crate::curtain::lift(&app, crate::curtain::Lift::Held);
        let _ = keeper.show();
        let _ = keeper.set_focus();
        crate::win::to_top(&keeper);
        if let Some(handle) = crate::win::hwnd_of(&keeper) {
            crate::win::force_foreground(handle);
        }
        let _ = app.emit_to(LABEL, "keeper:show", &showing);
    });
}

pub fn lift(app: &AppHandle, why: Lift) {
    let taken = {
        let mut watch = watch();
        let up = watch.up.take();
        match why {
            Lift::Broken => watch.backoff_until = Some(Instant::now() + BACKOFF),
            Lift::Fine => {
                if let Some(up) = &up {
                    watch.covered.remove(&up.pid);
                }
            }
            _ => {}
        }
        watch.pending = None;
        if up.is_some() {
            save(&watch);
        }
        up
    };
    let Some(up) = taken else { return };
    crate::log::note(&format!("keeper: lifted ({why:?})"));
    if why == Lift::MovedOn {
        minimize(up.pid, None);
    }
    if !up.ready {
        hide(app);
        return;
    }
    let _ = app.emit_to(LABEL, "keeper:lift", up.showing.serial);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        if watch().up.is_none() {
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
pub fn keeper_pending() -> Option<Showing> {
    watch().up.as_ref().map(|up| up.showing.clone())
}

#[tauri::command]
pub fn keeper_ready(serial: u64) {
    if let Some(up) = watch().up.as_mut().filter(|up| up.showing.serial == serial) {
        up.ready = true;
    }
}

/// Opens the Extensions page in the covered browser, at Helm Focus's details when its id is known
/// (where private windows are allowed). The page's title then lifts the cover.
#[tauri::command]
pub async fn keeper_fix(window: WebviewWindow) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("Only the keeper opens this.".into());
    }
    let (covered, pid, id) = {
        let watch = watch();
        let Some(up) = watch.up.as_ref() else { return Ok(()) };
        let id = watch
            .beats
            .get(&up.pid)
            .and_then(|beat| beat.extension.clone())
            .or_else(|| watch.settings.extension.clone())
            .or_else(|| watch.beats.values().find_map(|beat| beat.extension.clone()));
        (up.hwnd, up.pid, id)
    };
    let url = extensions_page(id.as_deref());
    tauri::async_runtime::spawn_blocking(move || type_into(covered, pid, &url))
        .await
        .map_err(|error| error.to_string())?
}

/// The Extensions page, at one extension's details when its id is known. `chrome://` works in
/// every Chromium browser (Brave and Edge turn it into their own).
fn extensions_page(id: Option<&str>) -> String {
    match id.filter(|id| id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))) {
        Some(id) => format!("chrome://extensions/?id={id}"),
        None => "chrome://extensions/".to_string(),
    }
}

/// Types an address into a new tab of the covered window, as he would: Ctrl+T, the address, Enter.
///
/// ⚠️ Not the browser's command line: Chromium drops a `chrome://` address given there and opens
/// an empty tab, which is how Open extensions first failed. And the keys go only while that
/// browser is in front: never typed into whatever else has the keyboard.
fn type_into(covered: isize, pid: u32, url: &str) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_DELETE, VK_RETURN, VK_T};
    const AWAY: &str = "The browser didn't stay in front.";
    if !crate::win::force_foreground(hwnd(covered)) {
        return Err("Windows wouldn't bring the browser to the front.".into());
    }
    let in_front = || foreground().is_some_and(|(_, front)| front == pid);
    std::thread::sleep(Duration::from_millis(150));
    if !in_front() {
        return Err(AWAY.into());
    }
    send(&chord(&[VK_CONTROL, VK_T]))?;
    // The new tab opens with the address box focused.
    std::thread::sleep(Duration::from_millis(400));
    if !in_front() {
        return Err(AWAY.into());
    }
    send(&typed(url))?;
    std::thread::sleep(Duration::from_millis(80));
    // Anything the box completed by itself is selected after what was typed: Delete takes it off.
    let mut finish = chord(&[VK_DELETE]);
    finish.extend(chord(&[VK_RETURN]));
    send(&finish)
}

fn send(input: &[INPUT]) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::SendInput;
    let sent = unsafe { SendInput(input, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == input.len() {
        Ok(())
    } else {
        Err("Windows blocked the keystrokes.".into())
    }
}

/// Keys down in order, then up in reverse (see `call::send_keys`: the other order types a bare letter).
fn chord(keys: &[VIRTUAL_KEY]) -> Vec<INPUT> {
    let down = keys.iter().map(|key| key_input(*key, 0, false));
    let up = keys.iter().rev().map(|key| key_input(*key, 0, true));
    down.chain(up).collect()
}

/// Text as characters, not keys, so the keyboard layout doesn't matter.
fn typed(text: &str) -> Vec<INPUT> {
    text.encode_utf16().flat_map(|unit| [key_input(VIRTUAL_KEY(0), unit, false), key_input(VIRTUAL_KEY(0), unit, true)]).collect()
}

fn key_input(key: VIRTUAL_KEY, unit: u16, up: bool) -> INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE};
    let mut flags = if unit != 0 { KEYEVENTF_UNICODE } else { KEYBD_EVENT_FLAGS(0) };
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// Closes the covered browser window, with its tabs.
#[tauri::command]
pub fn keeper_close_window(window: WebviewWindow) -> Result<(), String> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    if window.label() != LABEL {
        return Err("Only the keeper closes this.".into());
    }
    let Some(covered) = watch().up.as_ref().map(|up| up.hwnd) else { return Ok(()) };
    unsafe { PostMessageW(Some(hwnd(covered)), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers<'a>(list: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name: &str| list.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
    }

    const ID: &str = "abcdefghijklmnopabcdefghijklmnop";

    #[test]
    fn only_an_extension_beats() {
        let origin = format!("chrome-extension://{ID}");
        let ok = [("x-helm-focus", "1"), ("origin", origin.as_str())];
        assert_eq!(answer("POST", "/alive", headers(&ok)), Answer::Beat(Some(ID.into())));
        assert_eq!(answer("POST", "/alive", headers(&[("x-helm-focus", "1")])), Answer::Beat(None), "no origin: the sender's process decides");
        assert_eq!(answer("POST", "/vouch", headers(&ok)), Answer::Heard);
        assert_eq!(answer("OPTIONS", "/alive", headers(&ok)), Answer::Refused, "a page's preflight");
        assert_eq!(answer("POST", "/alive", headers(&[("origin", origin.as_str())])), Answer::Refused, "no header");
        assert_eq!(answer("POST", "/alive", headers(&[("x-helm-focus", "1"), ("origin", "https://example.com")])), Answer::Refused, "a web page");
        assert_eq!(answer("GET", "/", headers(&ok)), Answer::Missing);
    }

    #[test]
    fn a_request_is_read_whole() {
        let text = b"POST /alive HTTP/1.1\r\nHost: 127.0.0.1:47831\r\nX-Helm-Focus: 1\r\nContent-Length: 18\r\n\r\n{\"incognito\":tru";
        assert!(parse(text).is_none(), "the body isn't all in yet");
        let whole = [&text[..], b"e}"].concat();
        let (method, path, headers, body) = parse(&whole).unwrap();
        assert_eq!((method.as_str(), path.as_str()), ("POST", "/alive"));
        assert!(headers.contains(&("x-helm-focus".into(), "1".into())), "names lowercased");
        let beat: BeatBody = serde_json::from_slice(&body).unwrap();
        assert!(beat.incognito);
        assert!(parse(b"GET / HTTP/1.1\r\n").is_none());
    }

    #[test]
    fn the_guard_decides_whether_it_covers() {
        assert_eq!(settings_of(&format!(r#"{{"hard":true,"coverBrowsers":true,"extension":"{ID}"}}"#)), Settings { cover: true, extension: Some(ID.into()) });
        assert_eq!(settings_of(r#"{"hard":true,"extension":null}"#), Settings::default(), "an older guard");
        assert_eq!(settings_of("not json"), Settings::default());
    }

    #[test]
    fn the_way_to_fix_it_is_never_covered() {
        assert!(exempt("Extensions - Brave"));
        assert!(exempt("Rozszerzenia - Google Chrome"));
        assert!(exempt("Helm Focus - Chrome Web Store - Brave"));
        assert!(!exempt("Some video - YouTube - Brave"));
        assert!(!exempt("Browser extensions explained - Medium - Brave"), "only the first part");
        assert!(automated(r"C:\Users\m\AppData\Local\ms-playwright\chromium-1200\chrome-win\chrome.exe"));
        assert!(!automated(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"));
        assert!(chromium("Brave") && !chromium("Firefox"));
    }

    fn covering(now: Instant) -> Watch {
        let mut watch = Watch::new(now);
        watch.settings.cover = true;
        watch
    }

    fn front(window: isize, pid: u32, title: Option<&str>) -> Sense<'_> {
        Sense { front: Some((window, pid)), browser_title: title, keeper: Some(99), covered: None, held: false }
    }

    const PAGE: &str = "Docs - Brave";

    #[test]
    fn a_browser_without_beats_is_covered_after_its_grace() {
        let t0 = Instant::now();
        let mut w = covering(t0);
        w.first_seen.insert(5, t0);
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), t0), Step::Stay, "just started");
        let late = t0 + GRACE;
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), late), Step::Stay, "first seen quiet");
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), late + DWELL), Step::Show { hwnd: 7, pid: 5, why: Why::Quiet });
        // Covered once, it's covered again at once.
        w.covered.insert(5);
        assert_eq!(step(&mut w, &front(8, 5, Some(PAGE)), late + DWELL), Step::Show { hwnd: 8, pid: 5, why: Why::Quiet });
    }

    #[test]
    fn a_beat_keeps_it_open_and_private_windows_count() {
        let t0 = Instant::now() + GRACE * 4;
        let mut w = covering(t0 - GRACE * 2);
        w.beats.insert(5, Beat { at: t0, private_off: None, browser: "Brave".into(), extension: None });
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), t0), Step::Stay);
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), t0 + DWELL), Step::Stay, "fine");
        // Gone quiet.
        let stale = t0 + FRESH + Duration::from_secs(1);
        step(&mut w, &front(7, 5, Some(PAGE)), stale);
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), stale + DWELL), Step::Show { hwnd: 7, pid: 5, why: Why::Quiet });
        // Beating, but not in private windows.
        let mut w = covering(t0 - GRACE * 2);
        w.beats.insert(5, Beat { at: t0, private_off: Some(t0), browser: "Brave".into(), extension: None });
        step(&mut w, &front(7, 5, Some(PAGE)), t0);
        assert_eq!(step(&mut w, &front(7, 5, Some(PAGE)), t0 + DWELL), Step::Show { hwnd: 7, pid: 5, why: Why::Private });
    }

    #[test]
    fn never_while_off_held_resting_or_on_the_fix() {
        let t0 = Instant::now() + GRACE * 4;
        let start = t0 - GRACE * 2;
        let mut off = Watch::new(start);
        step(&mut off, &front(7, 5, Some(PAGE)), t0);
        assert_eq!(step(&mut off, &front(7, 5, Some(PAGE)), t0 + DWELL), Step::Stay, "the guard's switch is off");

        let mut held = covering(start);
        let sense = Sense { held: true, ..front(7, 5, Some(PAGE)) };
        step(&mut held, &sense, t0);
        assert_eq!(step(&mut held, &sense, t0 + DWELL), Step::Stay, "a call");

        let mut resting = covering(start);
        resting.backoff_until = Some(t0 + BACKOFF);
        step(&mut resting, &front(7, 5, Some(PAGE)), t0);
        assert_eq!(step(&mut resting, &front(7, 5, Some(PAGE)), t0 + DWELL), Step::Stay, "after a page that didn't draw");

        let mut fixing = covering(start);
        fixing.covered.insert(5);
        assert_eq!(step(&mut fixing, &front(7, 5, Some("Extensions - Brave")), t0), Step::Stay, "the Extensions page");

        let mut other = covering(start);
        assert_eq!(step(&mut other, &front(7, 5, None), t0 + DWELL), Step::Stay, "not a browser");
    }

    fn up(t0: Instant, ready: bool) -> Watch {
        let mut watch = covering(t0 - GRACE * 2);
        let showing = Showing { serial: 1, browser: "Brave".into(), why: Why::Quiet, fixable: true };
        watch.covered.insert(5);
        watch.up = Some(Up { hwnd: 7, pid: 5, since: t0, ready, monitor: None, showing });
        watch
    }

    fn over(front: Option<(isize, u32)>, covered: Option<&str>) -> Sense<'_> {
        Sense { front, browser_title: None, keeper: Some(99), covered, held: false }
    }

    #[test]
    fn up_it_stays_until_fixed_closed_or_left() {
        let t0 = Instant::now() + GRACE * 4;
        let t = t0 + Duration::from_secs(3);
        assert_eq!(step(&mut up(t0, true), &over(Some((99, 1)), Some(PAGE)), t), Step::Stay, "it has the focus");
        assert_eq!(step(&mut up(t0, true), &over(Some((7, 5)), Some(PAGE)), t), Step::Stay, "the browser clicked to the front stays covered");
        assert_eq!(step(&mut up(t0, true), &over(None, Some(PAGE)), t), Step::Stay, "nobody in front, briefly");
        assert_eq!(step(&mut up(t0, true), &over(Some((42, 9)), Some(PAGE)), t), Step::Lift(Lift::MovedOn));
        assert_eq!(step(&mut up(t0, true), &over(Some((99, 1)), Some("Extensions - Brave")), t), Step::Lift(Lift::Fixing));
        assert_eq!(step(&mut up(t0, true), &over(Some((99, 1)), None), t), Step::Lift(Lift::Gone));
        let mut fixed = up(t0, true);
        fixed.beats.insert(5, Beat { at: t, private_off: None, browser: "Brave".into(), extension: None });
        assert_eq!(step(&mut fixed, &over(Some((99, 1)), Some(PAGE)), t), Step::Lift(Lift::Fine));
        let held = Sense { held: true, ..over(Some((99, 1)), Some(PAGE)) };
        assert_eq!(step(&mut up(t0, true), &held, t), Step::Lift(Lift::Held));
        let mut off = up(t0, true);
        off.settings.cover = false;
        assert_eq!(step(&mut off, &over(Some((99, 1)), Some(PAGE)), t), Step::Lift(Lift::Off));
        assert_eq!(step(&mut up(t0, false), &over(Some((99, 1)), Some(PAGE)), t0 + READY_WITHIN + Duration::from_secs(1)), Step::Lift(Lift::Broken));
    }

    #[test]
    fn another_window_of_the_browser_is_followed_not_minimized() {
        let t0 = Instant::now() + GRACE * 4;
        let t = t0 + Duration::from_secs(3);
        let other = |title: &'static str| Sense { browser_title: Some(title), ..over(Some((8, 5)), Some(PAGE)) };
        assert_eq!(step(&mut up(t0, true), &other("New Tab - Brave"), t), Step::Follow(8), "a new window");
        assert_eq!(step(&mut up(t0, true), &other("Extensions - Brave"), t), Step::Lift(Lift::Fixing), "the fix in a window of its own");
        assert_eq!(step(&mut up(t0, true), &other(""), t), Step::Stay, "a menu or a popup of the covered one");
        let elsewhere = Sense { browser_title: Some("Docs - Google Chrome"), ..over(Some((42, 9)), Some(PAGE)) };
        assert_eq!(step(&mut up(t0, true), &elsewhere, t), Step::Lift(Lift::MovedOn), "another browser is another program");
    }

    #[test]
    fn the_extensions_page_is_typed_as_characters() {
        assert_eq!(extensions_page(Some(ID)), format!("chrome://extensions/?id={ID}"));
        assert_eq!(extensions_page(Some("not-an-id")), "chrome://extensions/");
        assert_eq!(extensions_page(None), "chrome://extensions/");
        let keys = typed("c:/");
        assert_eq!(keys.len(), 6, "down and up per character");
        let first = unsafe { keys[0].Anonymous.ki };
        assert_eq!((first.wScan, first.wVk), (u16::from(b'c'), VIRTUAL_KEY(0)));
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_T};
        let order: Vec<_> = chord(&[VK_CONTROL, VK_T]).iter().map(|input| unsafe { input.Anonymous.ki.wVk }).collect();
        assert_eq!(order, [VK_CONTROL, VK_T, VK_T, VK_CONTROL], "released in reverse");
    }

    #[test]
    fn a_wall_clock_time_comes_back_as_an_instant() {
        let now = Instant::now() + Duration::from_secs(100);
        let back_then = back(now, 50_000, 20_000);
        assert_eq!(now.duration_since(back_then), Duration::from_secs(30));
        assert_eq!(back(now, 10, 50), now, "a time in the future is now");
    }
}
