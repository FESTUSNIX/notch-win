/* The morning screen (morning.rs).
 *
 * Once a day, the first time he's at the PC on a working morning: good morning, the request Helm
 * picked for an agent, and breakfast. Odpal agenta starts Claude Code on it (the folders' Start:
 * the prompt from Helm, a terminal in its repo); Idę zjeść or Escape puts the screen away for the
 * day. Soft, his call: nothing locks, nothing comes back.
 *
 * ⚠️ After the agent starts, the screen goes by itself a few seconds later: the terminal takes the
 * keyboard, and an Escape meant for this screen would interrupt Claude there.
 *
 * `morning.html?agent&first&meeting&time=7:52` draws it over a stand-in page in a browser.
 */
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { paintIcon, type TaskIcon } from "./task-icons";
import { setMotion, still } from "./motion-pref";
import "./cover.css";
import "./morning.css";

const native = isTauri();

export interface Agent {
  id: number;
  title: string;
  project: string;
  /** Minutes, as estimated in Helm. */
  estimate: number | null;
  /** From Today; false when Helm picked the best open request. */
  fromToday: boolean;
}

export interface Showing {
  serial: number;
  first: string | null;
  agent: Agent | null;
  meeting: { title: string; at: number } | null;
  /** When work starts, Warsaw minutes after midnight. */
  start: number;
  /** This clock minus Helm's. */
  skewMs: number;
}

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const screen = $("morning");

const call = <T = void>(command: string, args: Record<string, unknown> = {}): Promise<T> =>
  native ? invoke<T>(command, args) : Promise.resolve(undefined as T);

let showing: Showing | null = null;
/** Where the agent went, once it started ("atelier · Windows Terminal"). */
let started: string | null = null;

const hm = (minutes: number) => `${Math.floor(minutes / 60) % 24}:${String(minutes % 60).padStart(2, "0")}`;

/** Warsaw's minutes after midnight at an instant, whatever this PC's zone. */
export function warsawMinute(at: number) {
  const parts = new Intl.DateTimeFormat("en-GB", { timeZone: "Europe/Warsaw", hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).formatToParts(at);
  const part = (type: string) => Number(parts.find(p => p.type === type)?.value ?? 0);
  return part("hour") * 60 + part("minute");
}

/** "1 h 30 min", never broken across lines. */
export function duration(minutes: number) {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return (h ? (m ? `${h} h ${m} min` : `${h} h`) : `${m} min`).replaceAll(" ", " ");
}

const longDate = new Intl.DateTimeFormat("pl-PL", { timeZone: "Europe/Warsaw", weekday: "long", day: "numeric", month: "long" });

/** What it says, at `now` (Helm's clock). No gendered past tense: it speaks of the work, the agent and breakfast. */
export function wordsFor(s: Omit<Showing, "serial" | "skewMs">, now: number, place: string | null = null) {
  const minute = warsawMinute(now);
  const date = longDate.format(now);
  const lines = [
    s.agent && s.first ? `Potem: ${s.first}.` : null,
    s.meeting ? `Pierwsze spotkanie o ${hm(warsawMinute(s.meeting.at))}: ${s.meeting.title}.` : null,
    "Do śniadania: kreatyna i omega.",
    minute < s.start ? `Praca od ${hm(s.start)}.` : null,
  ].filter((line): line is string => !!line);
  const task = s.agent
    ? {
        from: place ? "Agent nad tym pracuje" : s.agent.fromToday ? "Pierwsze na dziś" : "Z kolejki",
        title: s.agent.title,
        meta: [s.agent.project, s.agent.estimate ? `około ${duration(s.agent.estimate)}` : null].filter(Boolean).join(" · "),
      }
    : null;
  // "atelier · Windows Terminal", as helm_start_claude answers it.
  const [folder, terminal] = (place ?? "").split(" · ");
  return {
    where: `${date.charAt(0).toUpperCase()}${date.slice(1)} · ${hm(minute)}`,
    title: place ? "Agent ruszył." : "Dzień dobry.",
    body: place
      ? `Claude pracuje w ${folder}${terminal ? ` (${terminal})` : ""}. Teraz śniadanie.`
      : s.agent
        ? "Zanim zrobisz śniadanie, daj agentowi pierwsze zadanie. Popracuje, zanim wrócisz."
        : s.first
          ? `Najpierw śniadanie, potem pierwsze na dziś: ${s.first}.`
          : "Najpierw śniadanie. Kolejka czeka w Helm.",
    task,
    lines,
  };
}

const nowMs = () => Date.now() - (showing?.skewMs ?? 0);

function draw() {
  if (!showing) return;
  const words = wordsFor(showing, nowMs(), started);
  $("where").textContent = words.where;
  $("title").textContent = words.title;
  $("body").textContent = words.body;
  $("task").hidden = !words.task;
  if (words.task) {
    $("taskFrom").textContent = words.task.from;
    $("taskTitle").textContent = words.task.title;
    $("taskMeta").textContent = words.task.meta;
  }
  $("lines").replaceChildren(...words.lines.map(line => Object.assign(document.createElement("li"), { textContent: line })));
  const agent = $<HTMLButtonElement>("agent");
  agent.hidden = !showing.agent || !!started;
  $("away").classList.toggle("is-main", agent.hidden);
  // Once Claude runs, Escape isn't offered: if the terminal kept the keyboard, it would stop Claude there.
  $("away").querySelector("kbd")!.hidden = !!started;
}

function show(next: Showing) {
  const replaying = showing?.serial === next.serial && screen.classList.contains("is-up");
  showing = next;
  if (!replaying) started = null;
  draw();
  if (replaying) {
    void call("morning_ready", { serial: next.serial }).catch(() => {});
    return;
  }
  note("");
  const agent = $<HTMLButtonElement>("agent");
  agent.disabled = false;
  agent.textContent = "Odpal agenta";
  $<HTMLButtonElement>("away").disabled = false;
  screen.hidden = false;
  screen.classList.remove("is-closing");
  requestAnimationFrame(() => requestAnimationFrame(() => screen.classList.add("is-up")));
  /* ⚠️ The column, not a button: it comes up while he's typing, and a stray Enter must not start
   * an agent. Escape is the one key it answers. */
  $("column").focus({ preventScroll: true });
  void call("morning_ready", { serial: next.serial }).catch(() => {});
}

function fadeOut() {
  screen.classList.add("is-closing");
  screen.classList.remove("is-up");
  window.setTimeout(() => {
    screen.hidden = true;
    screen.classList.remove("is-closing");
    showing = null;
    started = null;
  }, still() ? 0 : 260);
}

function note(text: string) {
  // Its line is kept while empty, so the column doesn't jump.
  $("note").textContent = text;
}

let leaving = false;
async function away() {
  if (leaving || !showing) return;
  leaving = true;
  try {
    await call("morning_away");
    if (!native) fadeOut();
  } catch (error) {
    note(`Nie udało się schować: ${String(error)}`);
  } finally {
    leaving = false;
  }
}

/** After the agent starts, this long before the screen goes by itself. */
const AWAY_AFTER_START = 4000;

let starting = false;
$("agent").addEventListener("click", async () => {
  if (starting || started || !showing?.agent) return;
  starting = true;
  const button = $<HTMLButtonElement>("agent");
  button.disabled = true;
  button.textContent = "Uruchamiam…";
  note("");
  try {
    const place = native ? await call<string>("morning_start_agent") : `${showing.agent.project.toLowerCase()} · Windows Terminal`;
    started = place || showing.agent.project;
    draw();
    // The terminal takes the keyboard: take it back, and go by itself (see the top).
    if (native) void getCurrentWindow().setFocus().catch(() => {});
    $("column").focus({ preventScroll: true });
    window.setTimeout(() => void away(), AWAY_AFTER_START);
  } catch (error) {
    note(`Nie udało się: ${String(error)}`);
    button.disabled = false;
    button.textContent = "Odpal agenta";
  } finally {
    starting = false;
  }
});
$("away").addEventListener("click", () => void away());
document.addEventListener("keydown", e => {
  if (e.key === "Escape") {
    e.preventDefault();
    void away();
  }
});

interface Prefs { accent: string; motion: string }
function applyPrefs(p: Prefs) {
  if (p.accent) document.documentElement.style.setProperty("--accent", p.accent);
  setMotion(p.motion);
}

async function boot() {
  for (const el of document.querySelectorAll<HTMLElement>("[data-glyph]")) paintIcon(el, el.dataset.glyph as TaskIcon);
  // The clock moves while it's up.
  window.setInterval(draw, 15_000);
  if (!native) return preview();
  try { applyPrefs(await call<Prefs>("get_prefs")); } catch { /* the stock accent stands */ }
  await listen<Prefs>("notch:prefs", e => applyPrefs(e.payload));
  await listen<Showing>("morning:show", e => show(e.payload));
  await listen<number>("morning:lift", e => { if (showing && e.payload === showing.serial) fadeOut(); });
  /* ⚠️ Asked for, as well as listened for: the first opening builds this window, and its event
   * is sent before the page has loaded to hear it. */
  const pending = await call<Showing | null>("morning_pending").catch(() => null);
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
  // `?time=7:52` pins the clock, through the skew, as Helm's would.
  const [h, m] = (query.get("time") ?? "7:52").split(":").map(Number);
  const behind = (warsawMinute(Date.now()) - (h * 60 + m) + 24 * 60) % (24 * 60);
  const today = Date.now() - behind * 60_000;
  show({
    serial: 1,
    first: query.has("first") ? "Zadzwonić do Oli w sprawie zdjęć" : null,
    agent: query.has("agent") ? { id: 12, title: "Koszyk: darmowa dostawa od 200 zł", project: "Atelier", estimate: 90, fromToday: !query.has("queue") } : null,
    meeting: query.has("meeting") ? { title: "Standup z Esono", at: today + (10 * 60 - (h * 60 + m)) * 60_000 } : null,
    start: 9 * 60 + 30,
    skewMs: behind * 60_000,
  });
}

void boot().catch(() => {
  // A page that can't boot says nothing, and Rust puts the window away.
});
