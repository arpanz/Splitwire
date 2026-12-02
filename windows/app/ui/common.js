// Shared by the panel and the Settings window: Tauri access, theme, icons, text helpers.
"use strict";

const CFG = window.__SPLITWIRE__ || {};
const TAURI = window.__TAURI__;
const invoke = (cmd, args) => TAURI.core.invoke(cmd, args);
const listen = (event, fn) => TAURI.event.listen(event, (e) => fn(e.payload));
/** Sends a controller command: send("set_on", true), send("check_now"). */
const send = (cmd, arg) => invoke("send", { command: arg === undefined ? { cmd } : { cmd, arg } }).catch(console.error);

// ---------- Theme ----------

(function theme() {
  const root = document.documentElement;
  const apply = (dark) => root.classList.toggle("dark", dark);
  if (CFG.theme === "dark" || CFG.theme === "light") {
    apply(CFG.theme === "dark");
  } else {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    apply(mq.matches);
    mq.addEventListener("change", (e) => apply(e.matches));
  }
  if (CFG.screenshot) root.classList.add("still");
})();

// ---------- WebView chrome ----------

// No browser behaviour: reload (F5, Ctrl+R), find, print, zoom, the context menu outside
// text fields. Each page handles its own shortcuts after this.
document.addEventListener("keydown", (e) => {
  const k = e.key.toLowerCase();
  const ctrl = e.ctrlKey || e.metaKey;
  if (e.key === "F5" || e.key === "F3" || e.key === "F7" || e.key === "F12" ||
      (ctrl && ["r", "f", "g", "p", "j", "u", "o", "n", "h", "=", "+", "-", "0"].includes(k))) {
    e.preventDefault();
  }
}, true);
document.addEventListener("contextmenu", (e) => {
  if (!e.target.closest("textarea, input")) e.preventDefault();
});
document.addEventListener("dragstart", (e) => e.preventDefault());
// Focus rings only once the keyboard is used to move around.
document.addEventListener("keydown", (e) => {
  if (e.key === "Tab" || e.key.startsWith("Arrow")) document.documentElement.classList.add("kbd");
}, true);
document.addEventListener("mousedown", () => document.documentElement.classList.remove("kbd"), true);

// ---------- Icons (inline SVG, 24 px grid, drawn at 16 px) ----------

const SHIELD = "M12 2.6 4.6 5.5v5.6c0 4.5 3.1 8.4 7.4 10.3 4.3-1.9 7.4-5.8 7.4-10.3V5.5Z";
const CLOUD = "M6.6 18.6a4 4 0 0 1-.4-7.98A6 6 0 0 1 17.6 9.4a4.6 4.6 0 0 1-.1 9.2Z";

function svg(inner, cls = "i", extra = "") {
  return `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" ` +
         `stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" ${extra}>${inner}</svg>`;
}

const ICON = {
  shield: svg(`<path d="${SHIELD}"/>`),
  shieldSlash: svg(`<path d="${SHIELD}"/><path d="M3.5 3.5l17 17"/>`),
  shieldX: svg(`<path d="${SHIELD}"/><path d="M9.6 9.6l4.8 4.8M14.4 9.6l-4.8 4.8"/>`),
  shieldBang: svg(`<path d="${SHIELD}"/><path d="M12 8v4.6"/><circle cx="12" cy="15.9" r=".6" fill="currentColor"/>`),
  shieldCheck: svg(`<path d="${SHIELD}" fill="currentColor"/><path d="M8.9 12.1l2.2 2.2 4.1-4.4" stroke="var(--badge-glyph)" stroke-width="1.9"/>`),

  pass: svg(`<circle cx="12" cy="12" r="9.5" fill="currentColor" stroke="none"/><path d="M8 12.3l2.7 2.7 5.3-5.6" stroke="var(--badge-glyph)" stroke-width="2"/>`),
  blocked: svg(`<circle cx="12" cy="12" r="9.5" fill="currentColor" stroke="none"/><path d="M9 9l6 6M15 9l-6 6" stroke="var(--badge-glyph)" stroke-width="2"/>`),
  unreachable: svg(`<circle cx="12" cy="12" r="9.5" fill="currentColor" stroke="none"/><path d="M8 12h8" stroke="var(--badge-glyph)" stroke-width="2"/>`),
  empty: svg(`<circle cx="12" cy="12" r="8.8"/>`),
  bang: svg(`<circle cx="12" cy="12" r="9.5" fill="currentColor" stroke="none"/><path d="M12 7.4v5.4" stroke="var(--badge-glyph)" stroke-width="2"/><circle cx="12" cy="16.3" r="1.15" fill="var(--badge-glyph)" stroke="none"/>`),
  info: svg(`<circle cx="12" cy="12" r="9.5" fill="currentColor" stroke="none"/><path d="M12 11v5.6" stroke="var(--badge-glyph)" stroke-width="2"/><circle cx="12" cy="7.7" r="1.15" fill="var(--badge-glyph)" stroke="none"/>`),

  refresh: svg(`<path d="M19.5 5v4.6h-4.6"/><path d="M19.2 9.4A7.6 7.6 0 1 0 19.6 14"/>`),
  gear: svg(`<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>`, "i", 'stroke-width="1.5"'),
  doc: svg(`<path d="M14 2.8H6.8a1.8 1.8 0 0 0-1.8 1.8v14.8a1.8 1.8 0 0 0 1.8 1.8h10.4a1.8 1.8 0 0 0 1.8-1.8V7.8Z"/><path d="M13.8 2.8v5.2H19M8.8 13h6.4M8.8 16.6h6.4"/>`),
  power: svg(`<path d="M17.7 6.6a8 8 0 1 1-11.4 0"/><path d="M12 2.8V12"/>`),
  help: svg(`<circle cx="12" cy="12" r="9"/><path d="M9.6 9.4a2.5 2.5 0 0 1 4.9.6c0 1.7-2.5 2.2-2.5 3.6"/><circle cx="12" cy="16.9" r=".6" fill="currentColor"/>`),
  chevron: svg(`<path d="M6.5 9.5l5.5 5.5 5.5-5.5"/>`, "i", 'stroke-width="2"'),
  arrowUpRight: svg(`<path d="M8 16L16 8M9.5 8H16v6.5"/>`, "i", 'stroke-width="2"'),
  download: svg(`<path d="M12 4.5v10m0 0l-4.2-4.2M12 14.5l4.2-4.2M5 19.5h14"/>`, "i", 'stroke-width="2"'),
  close: svg(`<path d="M7 7l10 10M17 7L7 17"/>`, "i", 'stroke-width="2"'),

  cloud: svg(`<path d="${CLOUD}"/>`),
  cloudCheck: svg(`<path d="${CLOUD}" fill="currentColor"/><path d="M9.3 14.1l1.9 1.9 3.6-3.8" stroke="var(--card)" stroke-width="1.9"/>`),
  cloudUp: svg(`<path d="${CLOUD}"/><path d="M12 16.8v-4.6M9.9 14.2l2.1-2.1 2.1 2.1"/>`),
  cloudSlash: svg(`<path d="${CLOUD}"/><path d="M3.5 4.5l17 16"/>`),
  cloudBang: svg(`<path d="${CLOUD}"/><path d="M12 11.6v2.9"/><circle cx="12" cy="16.4" r=".6" fill="currentColor"/>`),

  tabGeneral: null, // set below (same as gear)
  tabSites: svg(`<path d="M3.5 6.2l1.5 1.5 2.6-2.8M3.5 12.2l1.5 1.5 2.6-2.8M3.5 18.2l1.5 1.5 2.6-2.8M11 6.5h9.5M11 12.5h9.5M11 18.5h9.5"/>`),
  tabRouted: svg(`<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a13.8 13.8 0 0 1 3.6 9A13.8 13.8 0 0 1 12 21a13.8 13.8 0 0 1-3.6-9A13.8 13.8 0 0 1 12 3Z"/>`),
};
ICON.tabGeneral = ICON.gear;

function ring(cls = "") {
  return `<svg class="ring ${cls}" viewBox="0 0 16 16" aria-label="Working"><circle cx="8" cy="8" r="6.5"/></svg>`;
}

// ---------- Text ----------

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

/** Port of macOS normalizeHost: "https://Store.SteamPowered.com/app/1" -> "store.steampowered.com". */
function normalizeHost(raw) {
  let s = raw.trim();
  const i = s.indexOf("://");
  if (i >= 0) s = s.slice(i + 3);
  s = s.split(/[/?#]/)[0];
  s = s.split("@").pop();
  s = s.split(":")[0];
  s = s.toLowerCase().replace(/^\.+|\.+$/g, "");
  if (!s.includes(".") || !/^[a-z0-9.-]+$/.test(s)) return null;
  return s;
}

/** A typed list (newlines, commas, spaces): normalised, de-duplicated, in order. */
function parseHosts(text) {
  const out = [];
  for (const part of text.split(/[\n,\s]+/)) {
    const h = normalizeHost(part);
    if (h && !out.includes(h)) out.push(h);
  }
  return out;
}

/** Whitespace (newlines included) collapsed to single spaces; empty means the default. */
function normalizeFlags(text, defaults) {
  const t = text.split(/\s+/).filter(Boolean).join(" ");
  return t || defaults;
}

const sameList = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);

/** Plain text boxes: no spell check, autocorrect or capitalisation (they would mangle flags). */
function plainTextarea(t) {
  t.spellcheck = false;
  t.setAttribute("autocapitalize", "off");
  t.setAttribute("autocomplete", "off");
  t.setAttribute("autocorrect", "off");
  t.setAttribute("data-gramm", "false");
}
