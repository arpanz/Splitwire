// The Settings window. Port of GeneralPane / ListPane in ../../../Sources/Views.swift.
// Text boxes are reset from the backend only when their own value changed there, so the
// frequent state events (checks, WARP polling) never wipe an edit in progress.
"use strict";

const $ = (id) => document.getElementById(id);
let S = null;
let pane = "general";

// ---------- Tabs ----------

const PANES = ["general", "sites", "routed"];
const PANE_TITLES = { general: "General", sites: "Test Sites", routed: "Sites for the bypass" };

function selectPane(name) {
  pane = name;
  for (const t of document.querySelectorAll(".tab")) {
    const on = t.dataset.pane === name;
    t.setAttribute("aria-selected", String(on));
    t.tabIndex = on ? 0 : -1;
  }
  for (const p of PANES) $(`pane-${p}`).hidden = p !== name;
}

for (const t of document.querySelectorAll(".tab")) {
  t.innerHTML = `${ICON[t.dataset.icon]}<span>${t.textContent}</span>`;
  t.addEventListener("click", () => selectPane(t.dataset.pane));
}

// ---------- General ----------

const flags = $("flags");
plainTextarea(flags);
let shownFlags = null;      // the backend value the text box was last loaded from
let dismissedError = null;  // an error hidden by editing (macOS clears it on edit)

function renderGeneral(s) {
  const upd = $("update-checks");
  upd.setAttribute("aria-checked", String(s.update_checks));
  $("update-state").textContent = s.update_checks ? "On" : "Off";
  $("update-caption").textContent = `This is version ${s.version}. Once a day, asks GitHub for the newest release. ` +
    "Nothing about you is sent, but GitHub sees your IP address.";

  const login = $("login");
  login.setAttribute("aria-checked", String(s.login_enabled));
  $("login-state").textContent = s.login_enabled ? "On" : "Off";
  const lc = $("login-caption");
  lc.textContent = s.login_message ||
    "Splitwire opens when you log in. If the bypass was on when you quit, it turns back on. WARP keeps its own on/off state.";
  lc.classList.toggle("warn", !!s.login_message);

  for (const r of document.querySelectorAll('input[name="route"]')) r.checked = (r.value === "only") === s.only_routed;
  $("only-label").textContent = `Only your chosen sites (${s.routed.length})`;
  $("route-caption").textContent = s.only_routed
    ? "Other sites don't use the bypass. Edit the list under Sites for the bypass."
    : "Sites you didn't list work too. Local addresses never use the bypass.";
  $("warp-address").textContent = s.warp.endpoint || "None";

  if (s.flags !== shownFlags) {
    shownFlags = s.flags;
    flags.value = s.flags;
  }
  if (s.validating_flags) dismissedError = null;
  renderFlagsStatus();
}

function renderFlagsStatus() {
  const s = S;
  if (!s) return;
  const st = $("flags-status");
  let html, error = false;
  if (s.validating_flags) {
    html = `${ring("small")}<span class="msg">Testing the flags…</span>`;
  } else if (s.flags_error && s.flags_error !== dismissedError) {
    html = `<span class="c-red">${ICON.bang}</span><span class="msg">${esc(s.flags_error)}</span>`;
    error = true;
  } else {
    html = `<span class="msg">Added after “${esc(CFG.fixedArgs || "-i 127.0.0.1 -p <port>")}”. New flags are test-run before use.</span>`;
  }
  if (st.innerHTML !== html) st.innerHTML = html;
  st.classList.toggle("error", error);
  const dirty = normalizeFlags(flags.value, s.default_flags) !== s.flags;
  $("flags-default").disabled = flags.value === s.default_flags || s.validating_flags;
  $("flags-apply").disabled = !dirty || s.validating_flags;
}

flags.addEventListener("input", () => {
  if (S && S.flags_error) dismissedError = S.flags_error;
  renderFlagsStatus();
});
$("flags-default").addEventListener("click", () => {
  flags.value = S.default_flags;
  flags.dispatchEvent(new Event("input"));
});
$("flags-apply").addEventListener("click", () => {
  if (!$("flags-apply").disabled) send("save_flags", flags.value);
});
$("login").addEventListener("click", () => send("set_login", !(S && S.login_enabled)));
$("update-checks").addEventListener("click", () => send("set_update_checks", !(S && S.update_checks)));
for (const r of document.querySelectorAll('input[name="route"]')) {
  r.addEventListener("change", () => { if (r.checked) send("set_only_routed", r.value === "only"); });
}

// ---------- List panes ----------

class ListEditor {
  constructor(prefix, key, defaultsKey, command) {
    this.text = $(`${prefix}-text`);
    this.count = $(`${prefix}-count`);
    this.defaultsBtn = $(`${prefix}-defaults`);
    this.revertBtn = $(`${prefix}-revert`);
    this.saveBtn = $(`${prefix}-save`);
    this.key = key;
    this.defaultsKey = defaultsKey;
    this.command = command;
    this.shown = null;
    plainTextarea(this.text);
    this.text.addEventListener("input", () => this.refresh());
    this.defaultsBtn.addEventListener("click", () => this.set(S[this.defaultsKey]));
    this.revertBtn.addEventListener("click", () => this.set(S[this.key]));
    this.saveBtn.addEventListener("click", () => this.save());
  }
  set(list) { this.text.value = list.join("\n"); this.refresh(); }
  save() { if (!this.saveBtn.disabled) send(this.command, this.text.value); }
  render(s) {
    const value = s[this.key];
    if (!this.shown || !sameList(this.shown, value)) {
      this.shown = value.slice();
      this.text.value = value.join("\n");
    }
    this.refresh();
  }
  refresh() {
    if (!S) return;
    const lines = parseHosts(this.text.value);
    const n = lines.length;
    this.count.textContent = `${n} ${n === 1 ? "entry" : "entries"}`;
    const dirty = !sameList(lines, S[this.key]);
    this.defaultsBtn.disabled = sameList(lines, S[this.defaultsKey]);
    this.revertBtn.disabled = !dirty;
    this.saveBtn.disabled = !dirty;
  }
}

const sites = new ListEditor("sites", "sites", "default_sites", "save_sites");
const routed = new ListEditor("routed", "routed", "default_routed", "save_routed");

// ---------- State, keys, start ----------

function render(s) {
  S = s;
  renderGeneral(s);
  sites.render(s);
  routed.render(s);
}

document.addEventListener("keydown", (e) => {
  const ctrl = e.ctrlKey || e.metaKey;
  const k = e.key.toLowerCase();
  if (ctrl && k === "s") {
    e.preventDefault();
    if (pane === "general") $("flags-apply").click();
    else (pane === "sites" ? sites : routed).save();
  } else if (ctrl && e.key === "Tab") {
    e.preventDefault();
    const i = PANES.indexOf(pane);
    selectPane(PANES[(i + (e.shiftKey ? PANES.length - 1 : 1)) % PANES.length]);
  }
});

async function screenshots() {
  const theme = document.documentElement.classList.contains("dark") ? "dark" : "light";
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  await wait(900);
  for (const p of PANES) {
    selectPane(p);
    await wait(450);
    await invoke("snap", { name: `settings-${PANE_TITLES[p].replace(/ /g, "")}-${theme}` }).catch(console.error);
  }
}

(async function start() {
  selectPane("general");
  await listen("state", render);
  try {
    render(await invoke("get_state"));
  } catch (e) {
    console.error(e);
  }
  await invoke("window_ready");
  if (CFG.screenshot) screenshots();
})();

// Linux: some tooltips name Linux's own way of doing things.
if (CFG.platform === "linux") {
  for (const el of document.querySelectorAll("[data-linux-title]")) el.title = el.dataset.linuxTitle;
}
