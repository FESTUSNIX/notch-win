/* The cover at his bedtime (bedtime.rs).
 *
 * Soft, his call: it tells him to go to sleep and comes back until the PC is off. Escape and
 * Jeszcze … minut put it off (10 minutes, then 5 once it's firm); Wyłącz komputer asks once more
 * and then runs Windows' own shutdown, in which a program with unsaved work still asks. Under the
 * cover the window in front keeps the keyboard, so Ctrl+S still saves.
 *
 * ⚠️ It must never be a black wall: if the page can't draw, it never says it's ready, and Rust
 * puts the window away after a few seconds and rests for a minute.
 *
 * `bedtime.html?firm&snoozes=2&left=1` draws it over a stand-in page in a browser.
 */
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { paintIcon, type TaskIcon } from "./task-icons";
import { setMotion, still } from "./motion-pref";
import "./cover.css";

const native = isTauri();

export interface Showing {
  serial: number;
  firm: boolean;
  /** Bedtime, minutes after midnight. */
  at: number;
  /** When he means to get up. */
  wake: number;
  /** Times put off tonight. */
  snoozes: number;
  /** What Jeszcze … minut gives. */
  snooze: number;
  /** This clock minus Helm's. */
  skewMs: number;
  /** Late passes left this week. */
  left: number;
}

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const cover = $("bedtime");

const call = <T = void>(command: string, args: Record<string, unknown> = {}): Promise<T> =>
  native ? invoke<T>(command, args) : Promise.resolve(undefined as T);

let showing: Showing | null = null;

const hm = (minutes: number) => `${Math.floor(minutes / 60) % 24}:${String(minutes % 60).padStart(2, "0")}`;

/** Warsaw's minutes after midnight at an instant, whatever this PC's zone. */
export function warsawMinute(at: number) {
  const parts = new Intl.DateTimeFormat("en-GB", { timeZone: "Europe/Warsaw", hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).formatToParts(at);
  const part = (type: string) => Number(parts.find(p => p.type === type)?.value ?? 0);
  return part("hour") * 60 + part("minute");
}

/** Minutes of sleep left until `wake`, from `minute` (an evening counts through midnight). */
export function sleepLeft(minute: number, wake: number) {
  return minute >= 12 * 60 ? 24 * 60 - minute + wake : Math.max(0, wake - minute);
}

/** "7 h 58 min", never broken across lines. */
export function duration(minutes: number) {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return (h ? (m ? `${h} h ${m} min` : `${h} h`) : `${m} min`).replaceAll(" ", " ");
}

/** What it says. No gendered past tense: it speaks of the screen, the time and the sleep. */
export function wordsFor(s: Pick<Showing, "firm" | "at" | "wake" | "snoozes" | "snooze" | "left">, minute: number) {
  const sleep = `Do ${hm(s.wake)} zostaje ${duration(sleepLeft(minute, s.wake))} snu`;
  const put = s.snoozes === 0 ? "" : s.snoozes === 1 ? " · odłożone dziś raz" : ` · odłożone dziś ${s.snoozes} razy`;
  const passes =
    s.left <= 0
      ? "Przepustki na ten tydzień już wykorzystane."
      : `Późna noc z ważnego powodu (deadline, goście, wyjazd)? Przepustkę bierze się u Guardiana przed 22:00. W tym tygodniu ${s.left === 1 ? "została jeszcze 1" : `zostały jeszcze ${s.left}`}.`;
  return {
    where: `${hm(minute)} · pora snu ${hm(s.at)}${put}`,
    title: s.firm ? "Idź spać." : "Pora spać.",
    body: s.firm ? `${sleep}, i co minutę mniej. Zapisz i wyłącz komputer.` : `Zapisz, co masz otwarte, i wyłącz komputer. ${sleep}.`,
    later: `Jeszcze ${s.snooze} minut`,
    hint: passes,
  };
}

const minuteNow = () => warsawMinute(Date.now() - (showing?.skewMs ?? 0));

function draw() {
  if (!showing) return;
  const words = wordsFor(showing, minuteNow());
  $("where").textContent = words.where;
  $("title").textContent = words.title;
  $("body").textContent = words.body;
  $("laterText").textContent = words.later;
  $("hint").textContent = words.hint;
  cover.classList.toggle("is-firm", showing.firm);
}

function show(next: Showing) {
  const replaying = showing?.serial === next.serial && cover.classList.contains("is-up");
  const turning = !!showing && cover.classList.contains("is-up");
  showing = next;
  draw();
  if (replaying || turning) {
    // Up already (soft turning firm): the words change, the cover stays.
    void call("bedtime_ready", { serial: next.serial }).catch(() => {});
    return;
  }
  note("");
  confirming(false);
  for (const id of ["off", "later"]) $<HTMLButtonElement>(id).disabled = false;
  cover.hidden = false;
  cover.classList.remove("is-closing");
  requestAnimationFrame(() => requestAnimationFrame(() => cover.classList.add("is-up")));
  /* ⚠️ The column, not a button: it comes up while he's typing, and a stray Enter must neither
   * put it off nor start the shutdown. Escape is the one key it answers. */
  $("column").focus({ preventScroll: true });
  void call("bedtime_ready", { serial: next.serial }).catch(() => {});
}

function fadeOut() {
  cover.classList.add("is-closing");
  cover.classList.remove("is-up");
  window.setTimeout(() => {
    cover.hidden = true;
    cover.classList.remove("is-closing");
    showing = null;
  }, still() ? 0 : 260);
}

function note(text: string) {
  // Its line is kept while empty, so the column doesn't jump.
  $("note").textContent = text;
}

/* Wyłącz komputer asks once more: a click by accident must not start a shutdown, and neither
 * must a double click (the second click has to come after CONFIRM_AFTER). */
const CONFIRM_AFTER = 700;
let confirmTimer = 0;
let askedAt = 0;
function confirming(on: boolean) {
  window.clearTimeout(confirmTimer);
  const off = $<HTMLButtonElement>("off");
  off.dataset.confirm = on ? "1" : "";
  off.textContent = on ? "Tak, wyłącz" : "Wyłącz komputer";
  if (on) {
    askedAt = performance.now();
    note("Programy z niezapisanymi zmianami jeszcze zapytają, zanim się zamkną.");
    confirmTimer = window.setTimeout(() => { confirming(false); note(""); }, 6000);
  }
}

$("off").addEventListener("click", async e => {
  const button = e.currentTarget as HTMLButtonElement;
  if (button.dataset.confirm !== "1") return confirming(true);
  if (performance.now() - askedAt < CONFIRM_AFTER) return;
  window.clearTimeout(confirmTimer);
  button.disabled = true;
  button.textContent = "Wyłączam…";
  try {
    await call("bedtime_shut_down");
  } catch (error) {
    note(`Nie udało się wyłączyć: ${String(error)}`);
    confirming(false);
    button.disabled = false;
  }
});

let snoozing = false;
async function later() {
  if (snoozing || !showing) return;
  snoozing = true;
  $<HTMLButtonElement>("later").disabled = true;
  try {
    await call("bedtime_snooze");
    if (!native) fadeOut();
  } catch (error) {
    note(`Nie udało się odłożyć: ${String(error)}`);
    $<HTMLButtonElement>("later").disabled = false;
  } finally {
    snoozing = false;
  }
}
$("later").addEventListener("click", () => void later());
document.addEventListener("keydown", e => {
  if (e.key === "Escape") {
    e.preventDefault();
    void later();
  }
});

interface Prefs { accent: string; motion: string }
function applyPrefs(p: Prefs) {
  if (p.accent) document.documentElement.style.setProperty("--accent", p.accent);
  setMotion(p.motion);
}

async function boot() {
  for (const el of document.querySelectorAll<HTMLElement>("[data-glyph]")) paintIcon(el, el.dataset.glyph as TaskIcon);
  // The clock and the sleep left move while it's up.
  window.setInterval(draw, 15_000);
  if (!native) return preview();
  try { applyPrefs(await call<Prefs>("get_prefs")); } catch { /* the stock accent stands */ }
  await listen<Prefs>("notch:prefs", e => applyPrefs(e.payload));
  await listen<Showing>("bedtime:show", e => show(e.payload));
  await listen<number>("bedtime:lift", e => { if (showing && e.payload === showing.serial) fadeOut(); });
  /* ⚠️ Asked for, as well as listened for: the first opening builds this window, and its event
   * is sent before the page has loaded to hear it. */
  const pending = await call<Showing | null>("bedtime_pending").catch(() => null);
  if (pending) show(pending);
  void getCurrentWindow().setFocus().catch(() => {});
}

/** In a browser: over a stand-in page. Never reached in the app. */
function preview() {
  const query = new URLSearchParams(location.search);
  document.body.classList.add("is-preview");
  const backdrop = document.createElement("div");
  backdrop.className = "backdrop";
  backdrop.innerHTML = `<div class="chrome"></div><div class="page"><div class="video"></div><div class="side"><i></i><i></i><i></i><i></i></div></div>`;
  document.body.prepend(backdrop);
  const firm = query.has("firm");
  // `?time=23:41` pins the clock, through the skew, as Helm's would.
  const [h, m] = (query.get("time") ?? (firm ? "23:52" : "23:34")).split(":").map(Number);
  const behind = (warsawMinute(Date.now()) - (h * 60 + m) + 24 * 60) % (24 * 60);
  show({ serial: 1, firm, at: 23 * 60 + 30, wake: 8 * 60, snoozes: Number(query.get("snoozes") ?? 0), snooze: firm ? 5 : 10, skewMs: behind * 60_000, left: Number(query.get("left") ?? 2) });
}

void boot().catch(() => {
  // A page that can't boot says nothing, and Rust puts the window away.
});
