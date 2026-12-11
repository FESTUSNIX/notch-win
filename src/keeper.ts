/* The keeper: a cover over a browser whose Helm Focus is quiet (keeper.rs).
 *
 * Firm, unlike the curtain: no Escape, no way out after a few seconds. What it offers is the
 * fix (the Extensions page, which is never covered) and closing the window; Alt+Tab to any other
 * program works, and Rust then minimizes the browser.
 *
 * ⚠️ It must still never be a black wall: if the page can't draw, it never says it's ready, and
 * Rust puts the window away after a few seconds and rests for a minute.
 *
 * `keeper.html?why=quiet|private&browser=Brave` draws it over a stand-in page in a browser.
 */
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { paintIcon, type TaskIcon } from "./task-icons";
import { setMotion, still } from "./motion-pref";
import "./keeper.css";

const native = isTauri();

interface Showing {
  serial: number;
  browser: string;
  why: "quiet" | "private";
  fixable: boolean;
}

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const keeper = $("keeper");

const call = <T = void>(command: string, args: Record<string, unknown> = {}): Promise<T> =>
  native ? invoke<T>(command, args) : Promise.resolve(undefined as T);

let showing: Showing | null = null;

/** What it says, by why and whether Helm Focus can run in this browser at all. */
export function wordsFor(s: Pick<Showing, "browser" | "why" | "fixable">) {
  const page = s.browser === "Brave" ? "brave://extensions" : s.browser === "Edge" ? "edge://extensions" : "chrome://extensions";
  if (!s.fixable)
    return {
      title: "Ta przeglądarka nie ma Helm Focus",
      body: "Helm Focus działa w Brave i Chrome. Tutaj nic nie jest blokowane, więc ta przeglądarka zostaje zasłonięta.",
      hint: "Inne programy działają normalnie: Alt+Tab.",
    };
  if (s.why === "private")
    return {
      title: "Helm Focus nie działa w oknach prywatnych",
      body: "W szczegółach rozszerzenia włącz dostęp w oknach prywatnych (incognito). Do tego czasu ta przeglądarka zostaje zasłonięta.",
      hint: `Nie otwiera się? Alt+Tab do przeglądarki, Ctrl+T, wpisz ${page} i Enter.`,
    };
  return {
    title: `Helm Focus nie działa w ${s.browser || "tej przeglądarce"}`,
    body: "Dopóki rozszerzenie znowu nie ruszy, ta przeglądarka zostaje zasłonięta. Włącz je w rozszerzeniach albo zamknij to okno.",
    hint: `Nie otwiera się? Alt+Tab do przeglądarki, Ctrl+T, wpisz ${page} i Enter.`,
  };
}

function show(next: Showing) {
  const replaying = showing?.serial === next.serial && keeper.classList.contains("is-up");
  showing = next;
  const words = wordsFor(next);
  $("where").textContent = next.browser;
  $("title").textContent = words.title;
  $("body").textContent = words.body;
  $("hint").textContent = words.hint;
  $("fix").hidden = !next.fixable;
  $("shut").classList.toggle("is-main", !next.fixable);
  if (replaying) return;
  note("");
  for (const id of ["fix", "shut"]) $<HTMLButtonElement>(id).disabled = false;
  keeper.hidden = false;
  keeper.classList.remove("is-closing");
  requestAnimationFrame(() => requestAnimationFrame(() => keeper.classList.add("is-up")));
  (next.fixable ? $("fix") : $("shut")).focus({ preventScroll: true });
  void call("keeper_ready", { serial: next.serial }).catch(() => {});
}

function fadeOut() {
  keeper.classList.add("is-closing");
  keeper.classList.remove("is-up");
  window.setTimeout(() => {
    keeper.hidden = true;
    keeper.classList.remove("is-closing");
    showing = null;
  }, still() ? 0 : 260);
}

function note(text: string) {
  $("note").textContent = text;
  $("note").hidden = !text;
}

async function act(command: string, button: HTMLButtonElement, failed: string) {
  button.disabled = true;
  try {
    await call(command);
  } catch (error) {
    note(`${failed} ${String(error)}`);
  } finally {
    window.setTimeout(() => (button.disabled = false), 1500);
  }
}

$("fix").addEventListener("click", e => void act("keeper_fix", e.currentTarget as HTMLButtonElement, "Nie udało się otworzyć rozszerzeń."));
$("shut").addEventListener("click", e => void act("keeper_close_window", e.currentTarget as HTMLButtonElement, "Nie udało się zamknąć okna."));
// ⚠️ Firm: Escape does nothing here (the curtain's Escape is the curtain's).
document.addEventListener("keydown", e => {
  if (e.key === "Escape") e.preventDefault();
});

interface Prefs { accent: string; motion: string }
function applyPrefs(p: Prefs) {
  if (p.accent) document.documentElement.style.setProperty("--accent", p.accent);
  setMotion(p.motion);
}

async function boot() {
  for (const el of document.querySelectorAll<HTMLElement>("[data-glyph]")) paintIcon(el, el.dataset.glyph as TaskIcon);
  if (!native) return preview();
  try { applyPrefs(await call<Prefs>("get_prefs")); } catch { /* the stock accent stands */ }
  await listen<Prefs>("notch:prefs", e => applyPrefs(e.payload));
  await listen<Showing>("keeper:show", e => show(e.payload));
  await listen<number>("keeper:lift", e => { if (showing && e.payload === showing.serial) fadeOut(); });
  /* ⚠️ Asked for, as well as listened for: the first opening builds this window, and its event
   * is sent before the page has loaded to hear it. */
  const pending = await call<Showing | null>("keeper_pending").catch(() => null);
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
  const browser = query.get("browser") || "Brave";
  show({ serial: 1, browser, why: query.get("why") === "private" ? "private" : "quiet", fixable: !["Firefox", "Zen", "LibreWolf"].includes(browser) });
}

void boot().catch(() => {
  // A page that can't boot says nothing, and Rust puts the window away.
});
