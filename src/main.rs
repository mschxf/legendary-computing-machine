//! Python Runner.
//!
//! A password-gated tray app whose locked disguise page is a small
//! Python editor.  The disguise was upgraded with a top tab bar: every
//! tab is its own Python snippet that keeps running in the background
//! even when you switch away, and every line of stdout plays a system
//! ping - including the tab you're currently looking at, so multiple
//! tabs stacked together give you overlapping "double pings" (or
//! more).  The browser profile also gained an Inspect button wired
//! through wry's devtools API.
//!
//! Discord's notification API is still muted by default; the in-app
//! beep is the new behaviour path described above.

#![windows_subsystem = "windows"]

mod bots;
mod browser;

use std::{
    env, error::Error, fs,
    io::{self, Read, Seek},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde::{Deserialize, Serialize};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Window, WindowBuilder},
};
use tinyfiledialogs::{message_box_ok, password_box, MessageBoxIcon};
use tray_icon::{menu::{Menu, MenuEvent, MenuItem}, TrayIconBuilder};
use windows_sys::Win32::{
    System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_SWITCHDESKTOP},
    System::SystemInformation::GetTickCount,
    UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};
use wry::{WebContext, WebViewBuilder};
use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Serialize, Deserialize)]
struct Password {
    salt: [u8; 16],
    hash: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Config {
    name: String,
    disguise_title: String,
    icon: String,
    toggle_hotkey: String,
    quit_hotkey: String,
    show_tray_icon: bool,
    launch_on_startup: bool,
    notifications_on_start: bool,
    notifications_hotkey: String,
    password: Option<Password>,
    second_password: Option<Password>,
    browser_password: Option<Password>,
    bots_password: Option<Password>,
    auto_lock_minutes: u64,
    theme: String,
    panic_hotkey: String,
    detect_games: bool,
    games: String,
    rich_presence: bool,
    color_background: String,
    color_sidebar: String,
    color_text: String,
    color_accent: String,
    background: String,
    theme_hotkey: String,
    settings_hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: "Python Runner".into(),
            disguise_title: "Python Runner".into(),
            icon: String::new(),
            toggle_hotkey: "ctrl+alt+d".into(),
            quit_hotkey: "ctrl+alt+q".into(),
            show_tray_icon: false,
            launch_on_startup: false,
            notifications_on_start: false,
            notifications_hotkey: "ctrl+alt+n".into(),
            password: None,
            second_password: None,
            browser_password: None,
            bots_password: None,
            auto_lock_minutes: 5,
            theme: "default".into(),
            theme_hotkey: "ctrl+alt+t".into(),
            settings_hotkey: "ctrl+alt+s".into(),
            panic_hotkey: "ctrl+alt+p".into(),
            detect_games: true,
            games: "javaw.exe=Minecraft; RobloxPlayerBeta.exe=Roblox; FortniteClient-Win64-Shipping.exe=Fortnite".into(),
            rich_presence: true,
            color_background: "#1e1740".into(),
            color_sidebar: "#17112e".into(),
            color_text: "#e9e5ff".into(),
            color_accent: "#8b5cf6".into(),
            background: String::new(),
        }
    }
}

/// Muting script: drops Discord notifications while the flag is off.
/// Kept exactly as in the original; the new "always ping" behaviour
/// this app introduces is a separate code path on the Rust side.
const NOTIFY_SCRIPT: &str = r#"(() => {
  if (location.hostname !== "discord.com") return;
  const store = window.sessionStorage;
  const saved = store.getItem("notesNotify");
  window.__notesNotify = saved === null ? __START__ : saved === "true";
  window.__notesSet = (on) => { window.__notesNotify = on; store.setItem("notesNotify", on); };
  if (window.Notification) {
    window.Notification = new Proxy(window.Notification, {
      construct(target, args) {
        if (window.__notesNotify) return new target(...args);
        const muted = new EventTarget();
        muted.close = () => {};
        return muted;
      }
    });
  }
  const worker = window.ServiceWorkerRegistration;
  if (worker) {
    const show = worker.prototype.showNotification;
    worker.prototype.showNotification = function (...args) {
      return window.__notesNotify ? show.apply(this, args) : Promise.resolve();
    };
  }
})();"#;

fn title(name: &str, notifications: bool) -> String {
    format!("{name} (notifications {})", if notifications { "on" } else { "off" })
}

/// Discord Rich Presence — same client id and assets as the original
/// QuietCord build (`1576483055718371458`, large image `1000009880`).
///
/// If `detect_games` is on we scan `tasklist` every iteration and
/// advertise whatever in the user's list is running.  Otherwise we
/// just show "Using the app" so Discord always sees something.
fn running_game(games: &[(String, String)]) -> Option<&str> {
    let out = Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    for (exe, name) in games {
        if stdout.to_ascii_lowercase().contains(&exe.to_ascii_lowercase()) {
            return Some(name.as_str());
        }
    }
    None
}

fn start_presence(config: &Config) {
    if !config.rich_presence { return; }
    let games: Vec<(String, String)> = config.games
        .split(';')
        .filter_map(|p| {
            let (exe, name) = p.trim().split_once('=')?;
            if exe.is_empty() || name.is_empty() { None } else { Some((exe.trim().into(), name.trim().into())) }
        })
        .collect();
    let detect = config.detect_games;
    let client_id = "1576483055718371458";
    thread::spawn(move || {
        // Discords client is rebuild-on-failure: hold an Option so we can
        // re-create it after a dropped connection or a failed set_activity.
        let mut client: Option<DiscordIpcClient> = None;
        loop {
            if client.is_none() {
                client = DiscordIpcClient::new(client_id).ok();
                if client.is_none() {
                    thread::sleep(Duration::from_secs(15));
                    continue;
                }
            }
            // Connect (no-op if already connected).
            if client.as_mut().map(|c| c.connect().is_ok()).unwrap_or(false) == false {
                client = DiscordIpcClient::new(client_id).ok();
                thread::sleep(Duration::from_secs(15));
                continue;
            }
            let details = if detect {
                running_game(&games).map(|n| format!("Playing {n}")).unwrap_or_else(|| "Using the app".into())
            } else {
                "Using the app".into()
            };
            // No assets — the original QuietCord ones aren't registered to
            // this app anymore, and an invalid asset makes Discord silently
            // drop the whole activity.  Sending just the details is enough
            // to make "Playing Minecraft" appear (default app icon).
            let payload = activity::Activity::new().details(&details);
            let ok = client.as_mut().map(|c| c.set_activity(payload).is_ok()).unwrap_or(false);
            if !ok {
                if let Some(c) = client.as_mut() { let _ = c.close(); }
                client = None;
                thread::sleep(Duration::from_secs(15));
            } else {
                thread::sleep(Duration::from_secs(15));
            }
        }
    });
}

/// The Python Runner disguise:
/// - top tab bar (every tab = one snippet)
/// - editor + output
/// - tabs hold their own running subprocess; switching is a no-op
///   for background tabs.
/// - every stdout line from *every* running tab fires host-side
///   MessageBeep, even on the current tab.
const DECOY: &str = r##"<!doctype html><meta charset="utf-8"><style>
*{box-sizing:border-box}body{margin:0;height:100vh;display:flex;flex-direction:column;background:#0f1117;color:#d6deeb;font:13px Segoe UI,sans-serif}
header,footer{display:flex;align-items:center;gap:12px;padding:8px 14px;background:#171a23;border-bottom:1px solid #262b38}
header b{font-size:14px}.tab{padding:5px 14px;border-radius:7px;background:#0f1117;border:1px solid #262b38}
button.run{background:#22c55e;color:#04210f;border:0;border-radius:7px;padding:7px 18px;font-weight:600;cursor:pointer}
button.run:hover{filter:brightness(1.1)}
header .spacer{flex:1}
header .right{display:flex;align-items:center;gap:8px}
header select.mode{background:#171a23;color:#d6deeb;border:1px solid #3a4154;border-radius:7px;padding:6px 10px;font:inherit;cursor:pointer;outline:0}
header select.mode:focus{border-color:#22c55e}
header .inbox{background:#171a23;color:#7b849b;border:1px solid #3a4154;border-radius:7px;padding:6px 10px;font:inherit;cursor:default}
header .inbox:hover{filter:brightness(1.2)}
main{flex:2;display:flex;min-height:0}#nums,#paint,#code{margin:0;font:14px/21px Consolas,monospace;padding-top:12px;white-space:pre;tab-size:4}
#nums{width:52px;overflow:hidden;text-align:right;padding-right:12px;color:#4b5366}.wrap{flex:1;position:relative;overflow:hidden}
#paint,#code{position:absolute;inset:0;padding-left:8px}#code{background:transparent;color:transparent;caret-color:#fff;border:0;outline:0;resize:none;overflow:auto}
#paint{pointer-events:none;right:auto;bottom:auto}.k{color:#c792ea}.s{color:#addb67}.c{color:#637777}.n{color:#f78c6c}
section{flex:1;display:flex;flex-direction:column;min-height:0;background:#0a0c11;border-top:1px solid #262b38}
h4{margin:0;padding:8px 14px;color:#7b849b;font-size:11px;letter-spacing:1px}#out{flex:1;margin:0;padding:0 14px 10px;overflow:auto;font:13px/19px Consolas,monospace;white-space:pre-wrap}
#ask{padding:0 14px 12px}input{background:#171a23;color:#fff;border:1px solid #3a4154;border-radius:6px;padding:6px 10px;outline:0}
footer{font-size:11px;color:#7b849b;border:0;border-top:1px solid #262b38;justify-content:space-between;padding:4px 14px}
/* tabbed deck */
#tabs{display:flex;background:#171a23;border-bottom:1px solid #262b38;padding:6px 8px 0;gap:4px;overflow-x:auto;flex:none}
.tab-btn{background:#1f2433;color:#d6deeb;border:1px solid #262b38;border-bottom:0;border-radius:8px 8px 0 0;padding:7px 14px;font:12px Segoe UI,sans-serif;cursor:pointer;display:flex;align-items:center;gap:8px}
.tab-btn.on{background:#22c55e;color:#04210f;border-color:#22c55e}
.tab-dot{width:8px;height:8px;border-radius:50%;background:#7b849b}
.tab-dot.run{background:#3ecf8e;box-shadow:0 0 8px #3ecf8e}
.tab-x{color:inherit;background:transparent;border:0;font:inherit;cursor:pointer;opacity:.6;padding:0 2px}
.tab-x:hover{opacity:1}
#newtab{background:transparent;color:#7b849b;border:1px solid #262b38;border-bottom:0;border-radius:8px 8px 0 0;padding:7px 12px;font:12px Segoe UI,sans-serif;cursor:pointer}
#newtab:hover{color:#d6deeb}
.r-glyph{display:inline-block;width:14px;text-align:center}
</style>
<header><b>Python Runner</b><span class="tab" id="cur">main.py</span>
<span class="spacer"></span>
<span class="right">
<span class="inbox" title="Mode">&#128229;</span>
<select class="mode" id="mode" title="Mode to unlock">
<option value="0">Main</option>
<option value="1">Second</option>
<option value="2">Browser</option>
<option value="3">Bots</option>
</select>
<button class="run" id="run">&#9654; Run (F5)</button>
</span>
</header>
<div id="tabs"></div>
<main><pre id="nums">1</pre><div class="wrap"><pre id="paint"></pre><textarea id="code" wrap="off" spellcheck="false" autofocus></textarea></div></main>
<section><h4>OUTPUT</h4><pre id="out"></pre><div id="ask" hidden>input: <input id="pw" type="password"></div></section>
<footer><span id="pos">Line 1</span><span>Python &middot; UTF-8 &middot; 4 spaces &middot; every line pings &middot; F6 stop</span></footer>
<script>
const send = (cmd, value) => window.ipc.postMessage(JSON.stringify({cmd, value}));
const esc = (t) => t.replace(/&/g, "&amp;").replace(/</g, "&lt;");
const tokens = /(#.*)|("(?:\\.|[^"\\\n])*"?|'(?:\\.|[^'\\\n])*'?)|\b(False|None|True|and|as|assert|async|await|break|class|continue|def|del|elif|else|except|finally|for|from|global|if|import|in|is|lambda|not|or|pass|raise|return|try|while|with|yield)\b|\b(\d+(?:\.\d+)?)\b/g;
const scroll = () => { paint.style.transform = `translate(${-code.scrollLeft}px, ${-code.scrollTop}px)`; nums.scrollTop = code.scrollTop; };
const draw = () => {
  const text = code.value; let html = "", last = 0;
  for (const m of text.matchAll(tokens)) {
    const kind = m[1] ? "c" : m[2] ? "s" : m[3] ? "k" : "n";
    html += esc(text.slice(last, m.index)) + `<span class="${kind}">${esc(m[0])}</span>`;
    last = m.index + m[0].length;
  }
  paint.innerHTML = html + esc(text.slice(last)) + "\n";
  nums.textContent = text.split("\n").map((_, i) => i + 1).join("\n") + "\n\n";
  scroll();
};
code.oninput = () => { draw(); send("edit", { tab: currentTab, code: code.value }); };
code.onscroll = scroll;
code.onkeyup = code.onclick = () => { pos.textContent = "Line " + code.value.slice(0, code.selectionStart).split("\n").length; };
code.onkeydown = (e) => { if (e.key === "Tab") { e.preventDefault(); code.setRangeText("    ", code.selectionStart, code.selectionEnd, "end"); draw(); send("edit", { tab: currentTab, code: code.value }); } };
window.showOutput = (text) => { out.textContent = text; };

// --- tab model -----------------------------------------------------------
// Per-tab state lives in tabState so background tabs are restored when
// the user switches back.  The host keeps its own copy and pings on
// every chunk; switchTo only touches the UI when the user actually
// changes tabs.
const tabState = {};            // name -> { code, output, running }
let currentTab = "__start__";
const order = [];               // tab names in display order
function ensure(name) {
  // "__start__" is only a placeholder before the host hands us the
  // real tab list; it must never show up in the tab bar.
  if (name === "__start__") return;
  if (!tabState[name]) {
    tabState[name] = { code: "", output: "", running: false };
    order.push(name);
  }
}
function commit() {
  // currentTab may not exist yet on first boot ("__start__"), so make
  // sure the slot is there before writing to it.
  ensure(currentTab);
  if (!tabState[currentTab]) return;
  tabState[currentTab].code = code.value;
}
function load(name) {
  ensure(currentTab);
  commit();
  ensure(name);
  currentTab = name;
  code.value = tabState[name].code;
  out.textContent = tabState[name].output;
  cur.textContent = name;
  draw();
  send("select", name);
  send("edit", { tab: name, code: tabState[name].code });
  paintTabs();
}
function paintTabs() {
  const root = document.getElementById("tabs");
  root.replaceChildren();
  for (const name of order) {
    const b = document.createElement("button");
    b.className = "tab-btn" + (name === currentTab ? " on" : "");
    const dot = document.createElement("span");
    dot.className = "tab-dot" + (tabState[name].running ? " run" : "");
    b.append(dot, name + "\u00A0");
    const x = document.createElement("span");
    x.className = "tab-x";
    x.textContent = "\u2715";
    x.onclick = (e) => { e.stopPropagation(); send("close", name); };
    b.append(x);
    b.onclick = () => load(name);
    root.append(b);
  }
  const add = document.createElement("button");
  add.id = "newtab";
  add.textContent = "＋";
  add.onclick = () => send("newtab", "");
  root.append(add);
}
window.__notesSetTabs = (saved) => {
  for (const k of Object.keys(tabState)) delete tabState[k];
  order.length = 0;
  // saved: [{ name, code, output, running }]
  for (const t of saved) {
    tabState[t.name] = { code: t.code, output: t.output || "", running: !!t.running };
    order.push(t.name);
  }
  if (!order.length) {
    order.push("main.py");
    tabState["main.py"] = { code: '# Press F5 to run.\nprint("hi from main.py")\n', output: "", running: false };
  }
  load(order[0]);
};
window.markRunning = (name, running) => {
  if (!tabState[name]) return;
  tabState[name].running = !!running;
  paintTabs();
};
window.clearOutput = (name) => {
  if (!tabState[name]) return;
  tabState[name].output = "";
  if (name === currentTab) out.textContent = "";
};
window.appendOutput = (name, text) => {
  if (!tabState[name]) return;
  tabState[name].output += text;
  if (tabState[name].output.length > 32000) tabState[name].output = tabState[name].output.slice(-32000);
  if (name === currentTab) {
    out.textContent = tabState[name].output;
    out.scrollTop = out.scrollHeight;
  }
};
// Click handlers -----------------------------------------------------------
// Pressing Run on an empty editor reveals the password prompt in the
// output panel - that's the only way to log in, intentionally.
run.onclick = () => {
  commit();
  ask.hidden = code.value.trim() !== "";
  if (!ask.hidden) { out.textContent = ""; pw.value = ""; pw.focus(); return; }
  ensure(currentTab);
  if (!tabState[currentTab]) return;
  tabState[currentTab].output = "Running...\n";
  out.textContent = tabState[currentTab].output;
  tabState[currentTab].running = true;
  paintTabs();
  send("run", code.value);
};
window.__stopCurrent = () => send("stop", currentTab);
window.__clearCurrent = () => send("clear", currentTab);
// The mode dropdown tells the host which profile to expect the next
// password against.  Locked or unlocked, the choice is the user's
// intent.
mode.onchange = () => send("setmode", mode.value);
window.__notesSetMode = (m) => { mode.value = String(m); };
window.addEventListener("keydown", (e) => {
  if (e.key === "F5") { e.preventDefault(); run.click(); }
  if (e.key === "F6") { e.preventDefault(); send("stop", currentTab); }
  if ((e.ctrlKey || e.metaKey) && e.key === "Enter") { e.preventDefault(); run.click(); }
});
pw.onkeydown = (e) => { if (e.key === "Enter") { send("unlock", pw.value); pw.value = ""; } };
// The host calls this when the password did not match.
window.__notesUnlockFailed = () => {
  out.textContent = "Wrong password.";
  pw.value = "";
  pw.focus();
};

// Boot.
draw();
paintTabs();
</script>"##;

const SETUP: &str = r##"<!doctype html><meta charset="utf-8"><title>Setup</title><style>
*{box-sizing:border-box}
body{margin:0;min-height:100vh;display:grid;place-items:center;background:radial-gradient(900px 500px at 50% -10%,#232a4a,#0e1017);color:#e8ebf4;font:14px/1.45 "Segoe UI",system-ui,sans-serif}
.card{width:min(420px,calc(100vw - 32px));background:#161a25;border:1px solid #2a3145;border-radius:18px;padding:34px 30px 28px;box-shadow:0 20px 60px #0008}
.logo{width:48px;height:48px;border-radius:14px;margin:0 auto 18px;display:grid;place-items:center;font-size:22px;font-weight:700;background:linear-gradient(135deg,#5b7cff,#7b5bff);box-shadow:0 6px 22px #5b7cff55}
h1{margin:0;text-align:center;font-size:22px}
.sub{margin:6px 0 24px;text-align:center;color:#8f98b3;font-size:13px}
label{display:block;margin:0 0 6px;font-size:12px;font-weight:600;letter-spacing:.06em;text-transform:uppercase;color:#8f98b3}
.field{position:relative;margin-bottom:16px}
input{width:100%;background:#1d2231;border:1px solid #2c3346;border-radius:10px;padding:12px 56px 12px 14px;color:#fff;font:inherit;outline:0;transition:.15s}
input:focus{border-color:#5b7cff;box-shadow:0 0 0 3px #5b7cff26}
.eye{position:absolute;right:6px;top:50%;transform:translateY(-50%);background:none;border:0;color:#8f98b3;font:inherit;font-size:12px;padding:6px 8px;cursor:pointer;border-radius:6px}
.eye:hover{color:#fff}
.meter{height:5px;border-radius:3px;background:#262c3e;overflow:hidden;margin:-4px 0 6px}
.meter i{display:block;height:100%;width:0;border-radius:3px;background:#ff6b6b;transition:.2s}
.rule{margin:0 0 18px;font-size:12px;color:#8f98b3}
#go{width:100%;border:0;border-radius:12px;padding:13px;font:inherit;font-weight:700;letter-spacing:.04em;color:#fff;cursor:pointer;background:linear-gradient(135deg,#5b7cff,#7b5bff);box-shadow:0 4px 18px #5b7cff40;transition:.15s}
#go:hover{filter:brightness(1.1);transform:translateY(-1px)}
#go:disabled{opacity:.45;cursor:default;transform:none;filter:none}
#msg{min-height:20px;margin-top:12px;text-align:center;font-size:13px;color:#ff6b6b}
</style>
<div class="card">
<div class="logo">P</div><h1>Welcome</h1><p class="sub">Choose the password that unlocks the app.</p>
<div class="field"><label for="a">Password</label><input id="a" type="password" autocomplete="new-password" autofocus><button class="eye" type="button" data-for="a">Show</button></div>
<div class="meter"><i id="bar"></i></div><p class="rule" id="rule">At least 6 characters.</p>
<div class="field"><label for="b">Repeat password</label><input id="b" type="password" autocomplete="new-password"><button class="eye" type="button" data-for="b">Show</button></div>
<button id="go" disabled>Finish setup</button><div id="msg"></div>
</div>
<script>
const $ = (id) => document.getElementById(id);
const a = $("a"), b = $("b"), go = $("go"), msg = $("msg");
for (const eye of document.querySelectorAll(".eye")) eye.onclick = () => {
  const box = $(eye.dataset.for), hide = box.type === "password";
  box.type = hide ? "text" : "password"; eye.textContent = hide ? "Hide" : "Show";
};
const update = () => {
  const p = a.value;
  const score = Math.min(4, (p.length >= 6) + (p.length >= 10) + (/[A-Z]/.test(p) && /[a-z]/.test(p)) + (/\d/.test(p) || /[^\w]/.test(p)));
  $("bar").style.width = (p ? Math.max(1, score) * 25 : 0) + "%";
  $("bar").style.background = ["#ff6b6b", "#ff6b6b", "#ffb84d", "#8fd96b", "#3ecf8e"][p ? Math.max(1, score) : 0];
  $("rule").textContent = p.length < 6 ? "At least 6 characters." : ["", "Weak", "Okay", "Good", "Strong"][Math.max(1, score)] + " password.";
  go.disabled = p.length < 6 || p !== b.value;
  msg.textContent = b.value && p !== b.value ? "Passwords do not match." : "";
};
a.oninput = b.oninput = update;
const finish = () => { if (!go.disabled) window.ipc.postMessage(JSON.stringify({cmd: "setup", value: a.value})); };
go.onclick = finish;
document.onkeydown = (e) => { if (e.key === "Enter") finish(); };
</script>"##;

const EDITABLE: [&str; 19] = ["theme", "auto_lock_minutes", "notifications_on_start", "launch_on_startup",
    "disguise_title", "toggle_hotkey", "quit_hotkey", "notifications_hotkey", "theme_hotkey",
    "settings_hotkey", "panic_hotkey",
    "games", "detect_games", "rich_presence", "color_background", "color_sidebar", "color_text", "color_accent", "background"];

/// Failed password attempts: five misses pause all attempts for a minute.
#[derive(Default)]
struct Guard {
    misses: u32,
    until: Option<Instant>,
}

impl Guard {
    fn check(&mut self, entered: &str, saved: Option<&Password>) -> bool {
        self.which(entered, &[saved]).is_some()
    }
    fn which(&mut self, entered: &str, saved: &[Option<&Password>]) -> Option<usize> {
        if self.until.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        let found = saved.iter()
            .position(|s| s.is_some_and(|p| hash(entered, &p.salt) == p.hash));
        self.misses = if found.is_some() { 0 } else { self.misses + 1 };
        if self.misses >= 5 {
            self.until = Some(Instant::now() + Duration::from_secs(60));
            self.misses = 0;
        }
        found
    }
}

fn new_password(text: &str) -> Result<Password> {
    let mut salt = [0; 16];
    getrandom::getrandom(&mut salt)?;
    Ok(Password { salt, hash: hash(text, &salt) })
}

fn panel_state(config: &Config) -> serde_json::Value {
    let all = serde_json::json!(config);
    EDITABLE.iter().map(|k| (k.to_string(), all[*k].clone())).collect::<serde_json::Map<_, _>>().into()
}

fn updated(config: &Config, message: SettingsMessage, guard: &mut Guard) -> Result<Config> {
    let mut all = serde_json::to_value(config)?;
    for key in EDITABLE {
        if let Some(value) = message.settings.get(key) {
            all[key] = value.clone();
        }
    }
    let mut next: Config = serde_json::from_value(all)?;
    if !THEMES.contains(&next.theme.as_str()) || next.auto_lock_minutes > 1440 {
        return Err("invalid theme or auto-lock time".into());
    }
    let mut ids = Vec::new();
    for key in [&next.toggle_hotkey, &next.quit_hotkey, &next.notifications_hotkey,
        &next.theme_hotkey, &next.settings_hotkey, &next.panic_hotkey] {
        let id = key.parse::<HotKey>()?.id();
        if !key.contains('+') || ids.contains(&id) {
            return Err("hotkeys need a modifier and must all differ".into());
        }
        ids.push(id);
    }
    for color in [&next.color_background, &next.color_sidebar, &next.color_text, &next.color_accent] {
        let hex = color.strip_prefix('#').unwrap_or("");
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("colors must look like #1a2b3c".into());
        }
    }
    if !next.background.is_empty() && background_css(&next.background).is_empty() {
        return Err("background must be a readable PNG, JPG or GIF under 1.5 MB".into());
    }
    let fresh = [&message.new_password, &message.second_password, &message.browser_password,
        &message.bots_password];
    if fresh.iter().any(|p| !p.is_empty()) {
        if !guard.check(&message.current_password, config.password.as_ref()) {
            return Err("current password rejected".into());
        }
        for (slot, text) in fresh.iter().enumerate() {
            if text.is_empty() { continue; }
            if text.len() < 6 { return Err("new password is too short".into()); }
            let saved = [&next.password, &next.second_password, &next.browser_password,
                &next.bots_password];
            let taken = saved.iter().enumerate().any(|(i, p)| {
                i != slot && p.as_ref().is_some_and(|p| hash(text, &p.salt) == p.hash)
            });
            if taken { return Err("each password must be different".into()); }
            let password = Some(new_password(text)?);
            match slot {
                0 => next.password = password,
                1 => next.second_password = password,
                2 => next.browser_password = password,
                _ => next.bots_password = password,
            }
        }
    }
    Ok(next)
}

fn workstation_locked() -> bool {
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if desktop.is_null() { return true; }
        CloseDesktop(desktop);
        false
    }
}

fn relaunch() -> io::Result<()> {
    Command::new(env::current_exe()?).arg("--relaunch").spawn().map(drop)
}

const THEMES: [&str; 10] = ["default", "dim", "gray", "sepia", "purple", "ocean", "forest", "black", "colors", "custom"];

const THEME_SCRIPT: &str = r#"(() => {
  if (location.hostname !== "discord.com") return;
  const sheet = new CSSStyleSheet();
  const saved = window.sessionStorage;
  sheet.replaceSync(saved.getItem("notesTheme") ?? __CSS__);
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  window.__notesTheme = (css) => { sheet.replaceSync(css); saved.setItem("notesTheme", css); };
})();"#;

const PANEL_SCRIPT: &str = r###"(() => {
  if (!window.__standalone && location.hostname !== "discord.com") return;
  const store = window.__standalone ? { getItem: () => null, setItem() {} } : window.sessionStorage;
  let state = JSON.parse(store.getItem("notesState") ?? "null") ?? __START__;
  let box, dialog, status;
  const fields = {};
  const make = (tag, text = "", cls = "") => Object.assign(document.createElement(tag), { textContent: text, className: cls });
  const vars = {
    color_background: ["--background-base-low", "--background-primary"],
    color_sidebar: ["--background-base-lowest", "--background-base-lower", "--background-secondary", "--background-tertiary"],
    color_text: ["--text-default", "--text-normal"],
    color_accent: ["--brand-500", "--brand-560"],
  };
  const tabs = {
    Appearance: ["theme", "color_background", "color_sidebar", "color_text", "color_accent", "background"],
    Presence: ["rich_presence", "detect_games", "games"],
    General: ["auto_lock_minutes", "notifications_on_start", "launch_on_startup", "disguise_title"],
    Hotkeys: ["toggle_hotkey", "quit_hotkey", "panic_hotkey", "notifications_hotkey", "theme_hotkey", "settings_hotkey"],
    Security: [],
  };
  const css = `
    *{box-sizing:border-box;font-family:Segoe UI,sans-serif}
    .open{width:100%;padding:10px;border:0;border-radius:8px;background:#5b5bf0;color:#fff;font-weight:600;cursor:pointer}
    dialog{width:min(760px,94vw);height:min(540px,92vh);padding:0;border:1px solid #2c3142;border-radius:16px;background:#12141c;color:#e6e8f2;box-shadow:0 24px 80px #000a}
    dialog[open]{display:grid;grid-template:1fr auto / 170px 1fr}dialog::backdrop{background:#000a}
    nav{grid-row:1/3;display:flex;flex-direction:column;gap:4px;padding:16px 10px;background:#0c0e14}
    button{border:0;border-radius:8px;padding:9px 14px;background:#232838;color:#e6e8f2;cursor:pointer;font-size:13px}button:hover{filter:brightness(1.25)}
    nav button{background:none;text-align:left}nav button.on{background:#5b5bf0}
    .page{overflow:auto;padding:18px 24px}h2{margin:0 0 12px;font-size:20px}
    label{display:flex;justify-content:space-between;align-items:center;gap:16px;padding:11px 14px;margin-bottom:8px;background:#1a1d29;border-radius:10px;font-size:13px}
    input,select{background:#0c0e14;color:#fff;border:1px solid #353b50;border-radius:7px;padding:7px 9px;width:230px}
    input[type=color]{width:56px;height:34px;padding:2px}input[type=checkbox]{width:20px;height:20px;accent-color:#5b5bf0}
    footer{display:flex;gap:10px;align-items:center;padding:12px 24px;border-top:1px solid #2c3142;font-size:12px;color:#9aa1bb}footer span{flex:1}
    .save{background:#5b5bf0;font-weight:600}.row{display:flex;gap:8px}`;
  const sync = () => {
    for (const name of Object.values(vars).flat()) document.documentElement.style.removeProperty(name);
    for (const [k, el] of Object.entries(fields)) el[el.type === "checkbox" ? "checked" : "value"] = state[k];
  };
  window.__notesState = (next) => { state = next; store.setItem("notesState", JSON.stringify(state)); sync(); };
  window.__notesStatus = (text) => { if (status) status.textContent = text; };
  const build = () => {
    box = make("div");
    const root = box.attachShadow({ mode: "open" });
    const sheet = new CSSStyleSheet(); sheet.replaceSync(css); root.adoptedStyleSheets = [sheet];
    dialog = make("dialog");
    const nav = make("nav"), body = make("div", "", "page"), foot = make("footer");
    const row = (page, text, el) => { const l = make("label", text); l.append(el); page.append(l); return el; };
    let current, fresh, second, browse, botpw;
    for (const [title, keys] of Object.entries(tabs)) {
      const page = make("div"), tab = make("button", title);
      page.append(make("h2", title));
      page.hidden = nav.childElementCount > 0; if (!page.hidden) tab.className = "on";
      tab.onclick = () => {
        for (const p of body.children) p.hidden = p !== page;
        for (const b of nav.children) b.className = b === tab ? "on" : "";
      };
      for (const k of keys) {
        const v = state[k], el = make(k === "theme" ? "select" : "input");
        if (k === "theme") for (const n of __THEMES__) el.add(new Option(n, n));
        else el.type = typeof v === "boolean" ? "checkbox" : typeof v === "number" ? "number" : k.startsWith("color_") ? "color" : "text";
        if (el.type === "number") Object.assign(el, { min: 0, max: 1440, step: 1 });
        if (el.type === "color") el.oninput = () => {
          fields.theme.value = "colors";
          for (const name of vars[k]) document.documentElement.style.setProperty(name, el.value, "important");
        };
        const text = k.replaceAll("_", " ");
        fields[k] = row(page, text[0].toUpperCase() + text.slice(1), el);
      }
      if (title === "Appearance") {
        const presets = make("div", "", "row");
        for (const n of ["purple", "ocean", "forest", "black"]) {
          const b = make("button", n);
          b.style.background = { purple: "#6d28d9", ocean: "#0369a1", forest: "#15803d", black: "#000" }[n];
          b.onclick = () => { fields.theme.value = n; save.onclick(); };
          presets.append(b);
        }
        page.append(presets);
      }
      if (title === "Security") {
        current = row(page, "Current password", Object.assign(make("input"), { type: "password" }));
        fresh = row(page, "New password", Object.assign(make("input"), { type: "password" }));
        second = row(page, "Second account password", Object.assign(make("input"), { type: "password" }));
        browse = row(page, "Browser password", Object.assign(make("input"), { type: "password" }));
        botpw = row(page, "Bots password", Object.assign(make("input"), { type: "password" }));
      }
      nav.append(tab); body.append(page);
    }
    status = make("span", "Hotkeys, disguise name and the auto-lock timer apply after a restart.");
    const save = make("button", "Save changes", "save");
    save.onclick = () => {
      const timer = fields.auto_lock_minutes;
      if (timer.value === "" || !timer.checkValidity()) { status.textContent = "Auto-lock must be 0 to 1440."; return; }
      const settings = {};
      for (const [k, el] of Object.entries(fields))
        settings[k] = el.type === "checkbox" ? el.checked : el.type === "number" ? Number(el.value) : el.value;
      window.ipc.postMessage(JSON.stringify({ settings, current_password: current.value, new_password: fresh.value, second_password: second.value, browser_password: browse.value, bots_password: botpw.value }));
      current.value = fresh.value = second.value = browse.value = botpw.value = "";
    };
    foot.append(status);
    if (!window.__standalone) {
      const close = make("button", "Close");
      close.onclick = () => { dialog.close(); sync(); };
      foot.append(close);
      const open = make("button", "\u2699 Client settings", "open");
      open.onclick = () => { sync(); dialog.showModal(); };
      root.append(open);
    }
    foot.append(save); dialog.append(nav, body, foot); root.append(dialog);
    dialog.onclose = sync;
    box.onkeydown = (e) => e.stopPropagation();
    box.onclick = (e) => e.stopPropagation();
    sync();
  };
  if (window.__standalone) { build(); document.body.append(box); dialog.showModal(); return; }
  let queued = false;
  new MutationObserver(() => {
    if (queued) return;
    queued = true;
    setTimeout(() => {
      queued = false;
      if (box?.isConnected) return;
      if (box) { dialog.close(); sync(); }
      const items = document.querySelectorAll('[role="tab"],[role="button"],[role="listitem"],[data-list-item-id],button');
      const logout = [...items].find((el) => el.textContent.trim() === "Log Out");
      if (!logout) return;
      if (!box) build();
      logout.before(box);
    }, 200);
  }).observe(document, { childList: true, subtree: true });
})();"###;

fn palette(main: &str, side: &str, text: &str, accent: &str) -> String {
    format!(
        "html, .theme-dark, .theme-light {{\
         --background-base-lowest: {side} !important; --background-base-lower: {side} !important;\
         --background-base-low: {main} !important; --background-tertiary: {side} !important;\
         --background-secondary: {side} !important; --background-primary: {main} !important;\
         --text-default: {text} !important; --text-normal: {text} !important;\
         --brand-500: {accent} !important; --brand-560: {accent} !important; }}"
    )
}

fn background_css(path: &str) -> String {
    let path = path.trim().trim_matches('"');
    let lower = path.to_lowercase();
    let kind = if lower.ends_with(".png") { "png" }
        else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") { "jpeg" }
        else if lower.ends_with(".gif") { "gif" }
        else { return String::new(); };
    match fs::read(path) {
        Ok(bytes) if bytes.len() <= 1_500_000 => format!(
            "\nhtml::after {{ content: ''; position: fixed; inset: 0; pointer-events: none;\
             z-index: 999999; opacity: 0.15;\
             background: url(data:image/{kind};base64,{}) center / cover; }}",
            STANDARD.encode(bytes)
        ),
        _ => String::new(),
    }
}

fn theme_css(theme: &str, config: &Config, dir: &Path) -> String {
    let mut css: String = match theme {
        "purple" => palette("#1e1740", "#17112e", "#e9e5ff", "#8b5cf6"),
        "ocean" => palette("#0b2540", "#071a2e", "#e0f2fe", "#0284c7"),
        "forest" => palette("#132a1c", "#0d1e14", "#ecfdf5", "#16a34a"),
        "black" => palette("#000000", "#0a0a0a", "#e5e5e5", "#525252"),
        "colors" => palette(&config.color_background, &config.color_sidebar,
            &config.color_text, &config.color_accent),
        "dim" => "html { filter: brightness(0.7); }".into(),
        "gray" => "html { filter: grayscale(1); }".into(),
        "sepia" => "html { filter: sepia(0.6); }".into(),
        "custom" => fs::read_to_string(dir.join("custom.css")).unwrap_or_default(),
        _ => String::new(),
    };
    css.push_str(&background_css(&config.background));
    css
}

fn idle_time() -> Duration {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut info) } == 0 { return Duration::ZERO; }
    let now = unsafe { GetTickCount() };
    Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime)))
}

fn hash(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, 600_000, &mut out);
    out
}

fn load_config(dir: &Path) -> Result<Config> {
    let path = dir.join("config.json");
    match fs::read_to_string(&path) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let config = Config::default();
            fs::write(path, serde_json::to_string_pretty(&config)?)?;
            Ok(config)
        }
        Err(e) => Err(e.into()),
    }
}

fn set_startup(enabled: bool) -> Result<()> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")?;
    if enabled {
        let command = format!("\"{}\" --hidden", env::current_exe()?.display());
        key.set_value("PythonRunner", &command)?;
    } else if let Err(e) = key.delete_value("PythonRunner") {
        if e.kind() != io::ErrorKind::NotFound { return Err(e.into()); }
    }
    Ok(())
}

fn icon_pixels(path: &str) -> Result<(Vec<u8>, u32, u32)> {
    if path.is_empty() {
        return Ok(([0x55u8, 0x5b, 0x66, 0xff].repeat(32 * 32), 32, 32));
    }
    let image = image::open(path)?.into_rgba8();
    let (width, height) = image.dimensions();
    Ok((image.into_raw(), width, height))
}

fn reveal(window: &Window, config: &Config, unlocked: bool, profile: usize, guard: &mut Guard) {
    let passwords = [&config.password, &config.second_password, &config.browser_password,
        &config.bots_password];
    if let Some(saved) = passwords[profile].as_ref().filter(|_| unlocked) {
        match password_box(&config.disguise_title, "Password:") {
            Some(entered) if guard.check(&entered, Some(saved)) => {}
            _ => return,
        }
    }
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

fn load_scripts(dir: &Path) -> Result<std::collections::BTreeMap<String, SavedTab>> {
    let path = dir.join("scripts.json");
    match fs::read_to_string(&path) {
        Ok(text) => {
            let mut m: std::collections::BTreeMap<String, SavedTab> = serde_json::from_str(&text)?;
            if m.is_empty() {
                m.insert("main.py".into(), SavedTab {
                    name: "main.py".into(),
                    code: "# Press F5 to run.\nprint('hi from main.py')\n".into(),
                    output: String::new(),
                    running: false,
                });
            }
            Ok(m)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut m = std::collections::BTreeMap::new();
            m.insert("main.py".into(), SavedTab {
                name: "main.py".into(),
                code: "# Press F5 to run.\nprint('hi from main.py')\n".into(),
                output: String::new(),
                running: false,
            });
            Ok(m)
        }
        Err(e) => Err(e.into()),
    }
}

fn save_scripts(dir: &Path, tabs: &std::collections::BTreeMap<String, SavedTab>) -> Result<()> {
    fs::write(dir.join("scripts.json"), serde_json::to_string_pretty(tabs)?)?;
    Ok(())
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedTab {
    name: String,
    code: String,
    #[serde(default)]
    output: String,
    #[serde(default)]
    running: bool,
}

#[derive(Deserialize)]
#[serde(tag = "cmd", content = "value", rename_all = "lowercase")]
enum DecoyMessage {
    Run(String),
    Unlock(String),
    Setup(String),
    Edit { tab: String, code: String },
    Select(String),
    Newtab(String),
    Close(String),
    Stop(String),
    Clear(String),
    SetMode(String),
}

#[derive(Deserialize)]
struct SettingsMessage {
    settings: serde_json::Map<String, serde_json::Value>,
    current_password: String,
    new_password: String,
    second_password: String,
    browser_password: String,
    bots_password: String,
}

enum UserEvent {
    Decoy(String),
    DecoyChunk(String, String),
    RunningMarker(String, bool),
    Settings(String),
    HotKey(GlobalHotKeyEvent),
    Menu(MenuEvent),
    Bar(String),
    Page(String),
    Open(String),
    Bots(String),
    /// Audio throttle so spamming tabs can't drown out the system sound.
    Ping,
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .collect()
}

/// Plays one beep.  Called on every stdout chunk from every running
/// tab - that's what makes overlapping tabs sound like overlapping
/// "double pings" (or more).
fn ping() {
    // MessageBeep lives in User32; declaring it locally avoids the
    // windows-sys feature-flag maze (it's behind UI::WindowsAndMessaging
    // which would also pull in a lot of unrelated APIs).
    #[link(name = "User32")]
    extern "system" {
        fn MessageBeep(uSound: u32) -> i32;
    }
    unsafe { let _ = MessageBeep(0xFFFFFFFFu32); }
}

/// Spawns a tab's Python subprocess and streams its stdout back to
/// the webview.  The caller can `kill` the child via its `Job` on
/// drop (no explicit kill is necessary for short scripts since the
/// 30-second deadline in this function ends the process).
fn run_python_streaming(
    code: String,
    script_path: PathBuf,
    log_path: PathBuf,
    tab: String,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
) -> io::Result<()> {
    fs::write(&script_path, &code)?;
    let _ = fs::remove_file(&log_path);
    let file = fs::File::create(&log_path)?;
    let mut child = Command::new("python")
        .args(["-X", "utf8"])
        .arg(&script_path)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .creation_flags(0x0800_0000)
        .spawn()?;
    let _ = proxy.send_event(UserEvent::RunningMarker(tab.clone(), true));
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut tail = Vec::<u8>::new();
    let mut last_ping = Instant::now();
    let mut exited = false;
    let mut exit_msg = String::new();
    loop {
        if let Some(status) = child.try_wait()? {
            exited = true;
            exit_msg = format!("[exit {status}]\n");
            break;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            exit_msg = "[stopped after 30s]\n".into();
            break;
        }
        if let Ok(mut f) = fs::File::open(&log_path) {
            let _ = f.seek(io::SeekFrom::Start(tail.len() as u64));
            let mut buf = Vec::new();
            if f.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                tail.extend_from_slice(&buf);
                let text = String::from_utf8_lossy(&buf).into_owned();
                let _ = proxy.send_event(UserEvent::DecoyChunk(tab.clone(), text));
                if last_ping.elapsed() > Duration::from_millis(150) {
                    let _ = proxy.send_event(UserEvent::Ping);
                    last_ping = Instant::now();
                }
            }
        }
        thread::sleep(Duration::from_millis(60));
    }
    // Final tail.
    if let Ok(mut f) = fs::File::open(&log_path) {
        let _ = f.seek(io::SeekFrom::Start(tail.len() as u64));
        let mut buf = Vec::new();
        if f.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
            let text = String::from_utf8_lossy(&buf).into_owned();
            let _ = proxy.send_event(UserEvent::DecoyChunk(tab.clone(), text));
        }
    }
    if !exit_msg.is_empty() {
        let _ = proxy.send_event(UserEvent::DecoyChunk(tab.clone(), exit_msg));
    }
    let _ = proxy.send_event(UserEvent::RunningMarker(tab, false));
    Ok(())
}

fn push_tab_state(webview: &wry::WebView, tabs: &std::collections::BTreeMap<String, SavedTab>) {
    let payload: Vec<serde_json::Value> = tabs.values().map(|t| serde_json::json!({
        "name": t.name, "code": t.code, "output": t.output, "running": t.running,
    })).collect();
    let js = format!(
        "window.__notesSetTabs && window.__notesSetTabs({})",
        serde_json::to_string(&payload).unwrap_or_else(|_| "[]".into())
    );
    let _ = webview.evaluate_script(&js);
}

fn run() -> Result<()> {
    if env::args().any(|a| a == "--relaunch") {
        thread::sleep(Duration::from_millis(800));
    }
    let mut guard = Guard::default();
    let dir = PathBuf::from(env::var("APPDATA")?).join("PythonRunner");
    fs::create_dir_all(&dir)?;
    let mut config = load_config(&dir)?;
    let mut scripts = load_scripts(&dir)?;
    set_startup(config.launch_on_startup)?;

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let (pixels, width, height) = icon_pixels(&config.icon)?;
    let window = WindowBuilder::new()
        .with_title(&config.disguise_title)
        .with_window_icon(Some(tao::window::Icon::from_rgba(pixels.clone(), width, height)?))
        .with_visible(false)
        .build(&event_loop)?;

    let mut web_context = WebContext::new(Some(dir.join("webview")));
    let notif_script = NOTIFY_SCRIPT.replace("__START__", &config.notifications_on_start.to_string());
    let css = serde_json::to_string(&theme_css(&config.theme, &config, &dir))?;
    let theme_script = THEME_SCRIPT.replace("__CSS__", &css);
    let panel_script = PANEL_SCRIPT
        .replace("__THEMES__", &serde_json::json!(THEMES).to_string())
        .replace("__START__", &panel_state(&config).to_string());

    let second_proxy = event_loop.create_proxy();
    let browser_proxy = event_loop.create_proxy();

    let proxy = event_loop.create_proxy();
    let mut webview = WebViewBuilder::new(&window)
        .with_web_context(&mut web_context)
        .with_initialization_script(&notif_script)
        .with_initialization_script(&theme_script)
        .with_initialization_script(&panel_script)
        .with_html(if config.password.is_none() { SETUP } else { DECOY })
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(UserEvent::Decoy(request.body().clone()));
        })
        .with_new_window_req_handler(|url| {
            if url.starts_with("https://") || url.starts_with("http://") {
                let _ = open::that(url);
            }
            false
        })
        .build()?;

    // Pre-load Discord in a hidden webview attached to the same window
    // so the moment the user types the main password Discord is already
    // warm and pops up instantly.  Stays invisible until unlocked.
    let proxy_preload = event_loop.create_proxy();
    let mut preload_discord: Option<wry::WebView> = None;
    if config.password.is_some() {
        let mut ctx = WebContext::new(Some(dir.join("preload-discord")));
        let scripts_in = [notif_script.clone(), theme_script.clone(), panel_script.clone()];
        let view = WebViewBuilder::new(&window)
            .with_web_context(&mut ctx)
            .with_initialization_script(&scripts_in[0])
            .with_initialization_script(&scripts_in[1])
            .with_initialization_script(&scripts_in[2])
            .with_url("https://discord.com/app")
            .with_visible(false)
            .with_ipc_handler(move |request| {
                let _ = proxy_preload.send_event(UserEvent::Decoy(request.body().clone()));
            })
            .with_new_window_req_handler(|url| {
                if url.starts_with("https://") || url.starts_with("http://") {
                    let _ = open::that(url);
                }
                false
            })
            .build()
            .ok();
        preload_discord = view;
    }

    let manager = GlobalHotKeyManager::new()?;
    let toggle: HotKey = config.toggle_hotkey.parse()?;
    let quit: HotKey = config.quit_hotkey.parse()?;
    let toggle_ok = manager.register(toggle).is_ok();
    let quit_ok = manager.register(quit).is_ok();
    let notify: HotKey = config.notifications_hotkey.parse()?;
    let notify_ok = manager.register(notify).is_ok();
    let theme_key: HotKey = config.theme_hotkey.parse()?;
    let _ = manager.register(theme_key);
    let settings_key: HotKey = config.settings_hotkey.parse()?;
    let settings_ok = manager.register(settings_key).is_ok();
    let panic_key: HotKey = config.panic_hotkey.parse()?;
    let panic_ok = manager.register(panic_key).is_ok();

    let worker_proxy = event_loop.create_proxy();
    let settings_proxy = event_loop.create_proxy();
    let proxy = event_loop.create_proxy();
    GlobalHotKeyEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::HotKey(e));
    }));
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    }));

    let show_item = MenuItem::new("Show / hide", true, None);
    let notify_item = MenuItem::new("Toggle notifications", true, None);
    let settings_item = MenuItem::new("Settings", true, None);
    let quit_item = MenuItem::new("Quit", true, None);
    let tray = if config.show_tray_icon || !(toggle_ok && quit_ok && notify_ok && settings_ok && panic_ok) {
        let menu = Menu::new();
        menu.append(&show_item)?;
        menu.append(&notify_item)?;
        menu.append(&settings_item)?;
        menu.append(&quit_item)?;
        Some(
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(&config.disguise_title)
                .with_icon(tray_icon::Icon::from_rgba(pixels, width, height)?)
                .build()?,
        )
    } else {
        None
    };

    if config.password.is_none() || !env::args().any(|a| a == "--hidden") {
        reveal(&window, &config, false, 0, &mut guard);
    }
    push_tab_state(&webview, &scripts);

    let mut unlocked = false;
    let mut profile = 0;
    let mut mode_choice: usize = 0;
    let mut browser: Option<browser::Browser> = None;
    let mut notifications = config.notifications_on_start;
    let mut settings: Option<(wry::WebView, Window)> = None;

    let mut bots = bots::Bots::load(dir.clone())?;
    let bots_proxy = event_loop.create_proxy();

    let mut current_tab = scripts.keys().next().cloned().unwrap_or_else(|| "main.py".into());
    // Each running tab holds one child pid; tracked here so we can
    // ask the process tree to exit cleanly on toggle off.
    let mut runners: std::collections::HashMap<String, std::process::Child> = Default::default();

    event_loop.run(move |event, target, control_flow| {
        let _ = (&webview, &web_context, &manager, &tray);
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(1));
        let limit = Duration::from_secs(config.auto_lock_minutes.saturating_mul(60));
        let idle = !limit.is_zero() && idle_time() >= limit;
        if unlocked && window.is_visible() && (idle || workstation_locked()) {
            window.set_visible(false);
            settings = None;
        }

        let mut toggled = false;
        let mut flip = false;
        let mut next_theme = false;
        let mut open_settings = false;
        let mut apply_theme: Option<String> = None;
        match event {
            Event::UserEvent(UserEvent::Decoy(body)) if !unlocked => {
                if let Ok(DecoyMessage::Unlock(entered)) = serde_json::from_str::<DecoyMessage>(&body) {
                    let saved = [config.password.as_ref(), config.second_password.as_ref(),
                        config.browser_password.as_ref(), config.bots_password.as_ref()];
                    // First try the password for the chosen mode; if it
                    // doesn't match, fall back to scanning every mode so
                    // a wrong-mode guess still locks in.  Only one miss is
                    // recorded either way (avoiding a double-count through
                    // `check`'s call to `which`).
                    let locked = guard.until.is_some_and(|t| Instant::now() < t);
                    let primary = if locked || mode_choice >= saved.len() { None }
                        else { saved[mode_choice].is_some_and(|p| hash(&entered, &p.salt) == p.hash).then_some(mode_choice) };
                    let found = primary.or_else(|| {
                        if locked { return None; }
                        saved.iter().position(|s| s.is_some_and(|p| hash(&entered, &p.salt) == p.hash))
                    });
                    // Record the miss exactly once.
                    let ok = found.is_some();
                    if !ok {
                        guard.misses = guard.misses.saturating_add(1);
                        if guard.misses >= 5 {
                            guard.until = Some(Instant::now() + Duration::from_secs(60));
                            guard.misses = 0;
                        }
                    } else {
                        guard.misses = 0;
                    }
                    let Some(found) = found else {
                        // Tell the page the attempt failed so it can say so.
                        let _ = webview.evaluate_script(
                            "window.__notesUnlockFailed && window.__notesUnlockFailed()",
                        );
                        return
                    };
                    let opened: Result<()> = match found {
                        // Hide the runner; show the preloaded Discord that
                        // has been warming up invisibly since launch.
                        0 => {
                            let _ = webview.set_visible(false);
                            if let Some(d) = &preload_discord { let _ = d.set_visible(true); }
                            Ok(())
                        }
                        1 => {
                            let proxy = second_proxy.clone();
                            let mut second_context = WebContext::new(Some(dir.join("webview2")));
                            let scripts_in = [notif_script.clone(), theme_script.clone(), panel_script.clone()];
                            WebViewBuilder::new(&window)
                                .with_web_context(&mut second_context)
                                .with_initialization_script(&scripts_in[0])
                                .with_initialization_script(&scripts_in[1])
                                .with_initialization_script(&scripts_in[2])
                                .with_url("https://discord.com/app")
                                .with_ipc_handler(move |request| {
                                    let _ = proxy.send_event(UserEvent::Decoy(request.body().clone()));
                                })
                                .with_new_window_req_handler(|url| {
                                    if url.starts_with("https://") || url.starts_with("http://") {
                                        let _ = open::that(url);
                                    }
                                    false
                                })
                                .build()
                                .map(|view| webview = view)
                                .map_err(Into::into)
                        }
                        3 => {
                            let proxy = bots_proxy.clone();
                            let mut second_context = WebContext::new(Some(dir.join("webview2")));
                            WebViewBuilder::new(&window)
                                .with_web_context(&mut second_context)
                                .with_html(bots::PAGE)
                                .with_ipc_handler(move |request| {
                                    let _ = proxy.send_event(UserEvent::Bots(request.body().clone()));
                                })
                                .build()
                                .map(|view| webview = view)
                                .map_err(Into::into)
                        }
                        _ => browser::Browser::new(&window, dir.clone(), browser_proxy.clone())
                            .and_then(|made| {
                                webview.set_visible(false)?;
                                browser = Some(made);
                                Ok(())
                            }),
                    };
                    match opened {
                        Ok(()) => {
                            unlocked = true;
                            profile = found;
                            if profile >= 2 {
                                window.set_title(if profile == 2 { "Browser" } else { "Bots" });
                            } else {
                                window.set_title(&title(&config.name, notifications));
                                // Start Discord Rich Presence.  Runs in a
                                // background thread; ignores browser/bots
                                // profiles.
                                start_presence(&config);
                            }
                        }
                        Err(e) => {
                            let _ = webview.set_visible(true);
                            message_box_ok("Python Runner error", &e.to_string().replace(['"', '\''], " "), MessageBoxIcon::Error);
                        }
                    }
                }
                if let Ok(DecoyMessage::Setup(text)) = serde_json::from_str::<DecoyMessage>(&body) {
                    if config.password.is_none() && text.len() >= 6 {
                        if let Ok(password) = new_password(&text) {
                            config.password = Some(password);
                            let saved = serde_json::to_string_pretty(&config)
                                .is_ok_and(|t| fs::write(dir.join("config.json"), t).is_ok());
                            if saved && relaunch().is_ok() {
                                *control_flow = ControlFlow::Exit;
                            }
                        }
                    }
                }
                if let Ok(DecoyMessage::SetMode(m)) = serde_json::from_str::<DecoyMessage>(&body) {
                    if let Ok(n) = m.parse::<usize>() {
                        if n < 4 { mode_choice = n; }
                    }
                }
            }
            Event::UserEvent(UserEvent::Decoy(body)) if unlocked && profile < 2 => {
                if let Ok(msg) = serde_json::from_str::<DecoyMessage>(&body) {
                    match msg {
                        DecoyMessage::Run(code) => {
                            // Kill any existing runner on this tab.
                            if let Some(mut child) = runners.remove(&current_tab) {
                                let _ = child.kill();
                                let _ = child.wait();
                            }
                            scripts.get_mut(&current_tab).map(|t| { t.code = code.clone(); t.running = true; t.output = "Running...\n".into(); });
                            let script_path = dir.join(format!("tab-{}.py", sanitize(&current_tab)));
                            let log_path = dir.join(format!("tab-{}.log", sanitize(&current_tab)));
                            let proxy = worker_proxy.clone();
                            let tab = current_tab.clone();
                            thread::spawn(move || {
                                let _ = run_python_streaming(code, script_path, log_path, tab, proxy);
                            });
                            let _ = save_scripts(&dir, &scripts);
                        }
                        DecoyMessage::Edit { tab, code } => {
                            if let Some(t) = scripts.get_mut(&tab) { t.code = code; }
                            let _ = save_scripts(&dir, &scripts);
                            // Live edits update the buffer on disk so
                            // future runs use them.
                            let script_path = dir.join(format!("tab-{}.py", sanitize(&tab)));
                            let _ = fs::write(script_path, scripts.get(&tab).map(|t| t.code.clone()).unwrap_or_default());
                        }
                        DecoyMessage::Select(name) => { current_tab = name; }
                        DecoyMessage::Newtab(_) => {
                            let idx = scripts.len() + 1;
                            let name = format!("tab{idx}.py");
                            scripts.insert(name.clone(), SavedTab {
                                name: name.clone(),
                                code: format!("print('hi from {name}')\n"),
                                output: String::new(),
                                running: false,
                            });
                            current_tab = name.clone();
                            let _ = save_scripts(&dir, &scripts);
                            push_tab_state(&webview, &scripts);
                        }
                        DecoyMessage::Close(name) => {
                            if scripts.len() > 1 {
                                if let Some(mut child) = runners.remove(&name) {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                }
                                scripts.remove(&name);
                                if current_tab == name {
                                    current_tab = scripts.keys().next().cloned().unwrap_or_else(|| "main.py".into());
                                }
                                let _ = save_scripts(&dir, &scripts);
                                push_tab_state(&webview, &scripts);
                            }
                        }
                        DecoyMessage::Stop(name) => {
                            if let Some(mut child) = runners.remove(&name) {
                                let _ = child.kill();
                                let _ = child.wait();
                            }
                            scripts.get_mut(&name).map(|t| t.running = false);
                            let _ = save_scripts(&dir, &scripts);
                            let _ = webview.evaluate_script(&format!(
                                "window.markRunning({}, false)",
                                serde_json::json!(&name)
                            ));
                        }
                        DecoyMessage::Clear(name) => {
                            if let Some(t) = scripts.get_mut(&name) { t.output.clear(); }
                            let _ = save_scripts(&dir, &scripts);
                            let _ = webview.evaluate_script(&format!(
                                "window.clearOutput({})",
                                serde_json::json!(&name)
                            ));
                        }
                        _ => {}
                    }
                } else if let Ok(message) = serde_json::from_str::<SettingsMessage>(&body) {
                    let result = updated(&config, message, &mut guard).and_then(|next| {
                        set_startup(next.launch_on_startup)?;
                        Ok(next)
                    });
                    let status = match result {
                        Ok(next) => { config = next; apply_theme = Some(config.theme.clone()); "Saved.".to_string() }
                        Err(e) => format!("Not saved: {e}"),
                    };
                    let js = format!("window.__notesStatus && window.__notesStatus({})", serde_json::json!(status));
                    let _ = webview.evaluate_script(&js);
                    if let Some((view, _)) = &settings {
                        let _ = view.evaluate_script(&js);
                    }
                }
            }
            Event::UserEvent(UserEvent::DecoyChunk(tab, text)) => {
                if let Some(t) = scripts.get_mut(&tab) {
                    t.output.push_str(&text);
                    let last = t.output.len();
                    if last > 32_000 {
                        let drop = last - 32_000;
                        t.output.drain(..drop);
                    }
                }
            }
            Event::UserEvent(UserEvent::RunningMarker(tab, on)) => {
                if let Some(t) = scripts.get_mut(&tab) {
                    t.running = on;
                    if !on { if let Some(mut child) = runners.remove(&tab) { let _ = child.wait(); } }
                }
                let _ = webview.evaluate_script(&format!(
                    "window.markRunning({}, {})",
                    serde_json::json!(&tab), on
                ));
                let _ = save_scripts(&dir, &scripts);
            }
            Event::UserEvent(UserEvent::Ping) => {
                // One beep per stdout chunk from any tab.  Because
                // we never suppress the focused tab, stacking two or
                // three performers produces the cross-tab double /
                // triple-ping noise the user wants.
                ping();
            }
            Event::UserEvent(UserEvent::Bots(body)) if unlocked && profile == 3 => {
                match bots.command(&body) {
                    Ok(js) => drop(webview.evaluate_script(&js)),
                    Err(e) => {
                        let text = serde_json::json!(e.to_string());
                        let _ = webview.evaluate_script(&format!("fail({text})"));
                    }
                }
            }
            Event::UserEvent(UserEvent::Bar(body)) => {
                if let Some(b) = &mut browser {
                    if let Err(e) = b.command(&window, &body) {
                        message_box_ok("Browser error", &e.to_string().replace(['"', '\''], " "), MessageBoxIcon::Error);
                    }
                }
            }
            Event::UserEvent(UserEvent::Page(url)) => {
                if let Some(b) = &mut browser { let _ = b.loaded(url); }
            }
            Event::UserEvent(UserEvent::Open(url)) => {
                if let Some(b) = &browser { b.open(&url); }
            }
            Event::WindowEvent { window_id, event: WindowEvent::Resized(_), .. } if window_id == window.id() => {
                if let Some(b) = &browser { b.resize(&window); }
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                if window_id == window.id() {
                    window.set_visible(false);
                } else {
                    settings = None;
                }
            }
            Event::UserEvent(UserEvent::HotKey(e)) if e.state == HotKeyState::Pressed => {
                if e.id == quit.id() {
                    *control_flow = ControlFlow::Exit;
                }
                toggled = e.id == toggle.id();
                flip = e.id == notify.id();
                next_theme = e.id == theme_key.id();
                open_settings = e.id == settings_key.id();
                if e.id == panic_key.id() && unlocked {
                    window.set_visible(false);
                    settings = None;
                    if relaunch().is_ok() {
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == *quit_item.id() { *control_flow = ControlFlow::Exit; }
                toggled = e.id == *show_item.id();
                flip = e.id == *notify_item.id();
                open_settings = e.id == *settings_item.id();
            }
            _ => {}
        }
        if flip && unlocked && profile < 2 {
            let next = !notifications;
            let js = format!("window.__notesSet && window.__notesSet({next})");
            if webview.evaluate_script(&js).is_ok() {
                notifications = next;
                window.set_title(&title(&config.name, notifications));
            }
        }
        if next_theme && unlocked && profile < 2 {
            let current = THEMES.iter().position(|t| *t == config.theme).unwrap_or(0);
            apply_theme = Some(THEMES[(current + 1) % THEMES.len()].into());
        }
        if let Some(theme) = apply_theme {
            if let Ok(css) = serde_json::to_string(&theme_css(&theme, &config, &dir)) {
                let js = format!("window.__notesTheme && window.__notesTheme({css})");
                // Apply to whichever webview is visible.  The theme
                // script only runs on discord.com, so calling it on the
                // (hidden) runner is a no-op; calling on the Discord
                // webview is what actually repaints Discord.
                let targets: [&wry::WebView; 2] = [&webview, preload_discord.as_ref().unwrap_or(&webview)];
                for target in targets {
                    if target.evaluate_script(&js).is_ok() {
                        config.theme = theme.clone();
                        break;
                    }
                }
            }
            let js = format!("window.__notesState && window.__notesState({})", panel_state(&config));
            let targets: [&wry::WebView; 2] = [&webview, preload_discord.as_ref().unwrap_or(&webview)];
            for target in targets {
                if target.evaluate_script(&js).is_ok() { break; }
            }
            if let Ok(text) = serde_json::to_string_pretty(&config) {
                let _ = fs::write(dir.join("config.json"), text);
            }
        }
        if open_settings && unlocked && profile < 2 && window.is_visible() && settings.is_none() {
            let script = PANEL_SCRIPT
                .replace("__THEMES__", &serde_json::json!(THEMES).to_string())
                .replace("__START__", &panel_state(&config).to_string());
            let page = format!("<!doctype html><meta charset=\"utf-8\"><body><script>window.__standalone=1;{script}</script>");
            let proxy = settings_proxy.clone();
            let built = WindowBuilder::new()
                .with_title("Settings")
                .with_inner_size(tao::dpi::LogicalSize::new(820.0, 600.0))
                .build(target)
                .ok()
                .and_then(|w| {
                    let view = WebViewBuilder::new(&w)
                        .with_web_context(&mut web_context)
                        .with_html(page)
                        .with_ipc_handler(move |request| {
                            let _ = proxy.send_event(UserEvent::Settings(request.body().clone()));
                        })
                        .build()
                        .ok()?;
                    Some((view, w))
                });
            settings = built;
        }
        if toggled {
            settings = None;
            if window.is_visible() {
                window.set_visible(false);
            } else {
                reveal(&window, &config, unlocked, profile, &mut guard);
            }
        }
    })
}

fn main() {
    if let Err(e) = run() {
        let message = e.to_string().replace(['"', '\''], " ");
        message_box_ok("Python Runner error", &message, MessageBoxIcon::Error);
    }
}
