//! Runs the user's Node.js and Python bots for as long as the app is open.
use std::{
    ffi::c_void,
    fs::{self, File},
    io,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

use crate::Result;

#[derive(Serialize, Deserialize)]
struct Bot {
    name: String,
    kind: String,
    path: String,
    enabled: bool,
}

/// A running bot. Closing its job (on drop, or when the app exits) ends the whole process tree.
struct Running {
    child: Child,
    job: *mut c_void,
}

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed only here.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.job) };
        // Reaps the process; nothing useful can be done if this fails.
        let _ = self.child.wait();
    }
}

pub(crate) struct Bots {
    dir: PathBuf,
    list: Vec<(Bot, Option<Running>, String)>, // saved bot, process, last error
    picked: String,
}

fn start(bot: &Bot, log: &Path) -> Result<Running> {
    let program = if bot.kind == "node" { "node" } else { "python" };
    let output = File::create(log)?;
    let mut command = Command::new(program);
    if bot.kind != "node" {
        command.arg("-u");
    }
    if let Some(folder) = Path::new(&bot.path).parent() {
        command.current_dir(folder);
    }
    // SAFETY: null attributes and name create a new private job.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: this plain C structure is valid when zeroed.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the pointer and size describe `limits`, which outlives the call.
    let set = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    };
    let spawned = command
        .arg(&bot.path)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .creation_flags(0x0800_0000) // no console window
        .spawn();
    let mut child = match spawned {
        Ok(child) if set != 0 => child,
        other => {
            // SAFETY: closing the unused job.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(job) };
            let mut child = other?;
            let _ = child.kill();
            return Err("could not set up the bot process".into());
        }
    };
    // SAFETY: both handles are live.
    if unsafe { AssignProcessToJobObject(job, child.as_raw_handle().cast()) } == 0 {
        let error = io::Error::last_os_error();
        let _ = child.kill();
        drop(Running { child, job });
        return Err(error.into());
    }
    Ok(Running { child, job })
}

#[derive(Deserialize)]
struct Message {
    cmd: String,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
}

impl Bots {
    /// Loads the saved bots and starts the ones that were left running.
    pub(crate) fn load(dir: PathBuf) -> Result<Self> {
        let saved: Vec<Bot> = match fs::read_to_string(dir.join("bots.json")) {
            Ok(text) => serde_json::from_str(&text)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let list = saved.into_iter().map(|b| (b, None, String::new())).collect();
        let mut bots = Self { dir, list, picked: String::new() };
        for i in 0..bots.list.len() {
            if bots.list[i].0.enabled {
                bots.launch(i);
            }
        }
        Ok(bots)
    }

    fn log(&self, index: usize) -> PathBuf {
        self.dir.join(format!("bot-{index}.log"))
    }

    fn launch(&mut self, index: usize) {
        let log = self.log(index);
        let (bot, running, error) = &mut self.list[index];
        match start(bot, &log) {
            Ok(process) => {
                *running = Some(process);
                error.clear();
            }
            Err(e) => *error = e.to_string(),
        }
    }

    fn save(&self) -> Result<()> {
        let saved: Vec<&Bot> = self.list.iter().map(|entry| &entry.0).collect();
        fs::write(self.dir.join("bots.json"), serde_json::to_string_pretty(&saved)?)?;
        Ok(())
    }

    /// Handles a message from the bot screen and returns the script that redraws it.
    pub(crate) fn command(&mut self, body: &str) -> Result<String> {
        let m: Message = serde_json::from_str(body)?;
        let exists = m.index < self.list.len();
        match m.cmd.as_str() {
            "pick" => {
                let filter: (&[&str], &str) = (&["*.js", "*.mjs", "*.cjs", "*.py"], "Bot files");
                if let Some(path) = tinyfiledialogs::open_file_dialog("Select bot file", "", Some(filter)) {
                    self.picked = path;
                }
            }
            "add" => {
                if m.name.trim().is_empty() || self.picked.is_empty() || !["node", "python"].contains(&m.kind.as_str()) {
                    return Ok("fail('Enter a name, choose a type and select a file.')".into());
                }
                let path = std::mem::take(&mut self.picked);
                let bot = Bot { name: m.name.trim().into(), kind: m.kind, path, enabled: true };
                self.list.push((bot, None, String::new()));
                self.launch(self.list.len() - 1);
                self.save()?;
            }
            "start" if exists => {
                self.list[m.index].0.enabled = true;
                self.list[m.index].1 = None;
                self.launch(m.index);
                self.save()?;
            }
            "stop" if exists => {
                self.list[m.index].0.enabled = false;
                self.list[m.index].1 = None;
                self.save()?;
            }
            "remove" if exists => {
                // Logs are numbered by position, so a later start rewrites the right one.
                self.list.remove(m.index);
                self.save()?;
            }
            "log" if exists => open::that(self.log(m.index))?,
            _ => {}
        }
        let mut rows = Vec::new();
        for (bot, running, error) in &mut self.list {
            let status = match running {
                Some(r) => match r.child.try_wait()? {
                    None => "Running".to_string(),
                    Some(code) => format!("Exited ({code})"),
                },
                None if error.is_empty() => "Stopped".to_string(),
                None => error.clone(),
            };
            rows.push(serde_json::json!({ "name": bot.name, "status": status }));
        }
        Ok(format!("show({}, {})", serde_json::to_string(&rows)?, serde_json::to_string(&self.picked)?))
    }
}

pub(crate) const PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>Bots</title><style>
:root{--bg:#10131b;--panel:#171b26;--card:#1d2230;--line:#2c3346;--text:#e8ebf4;--dim:#8f98b3;--accent:#5b7cff;--accent2:#7b5bff;--ok:#3ecf8e;--bad:#ff6b6b}
*{box-sizing:border-box}
body{margin:0;display:flex;height:100vh;background:var(--bg);color:var(--text);font:14px/1.4 "Segoe UI",system-ui,sans-serif;overflow:hidden}
button{font:inherit;color:inherit;cursor:pointer}
aside{width:290px;background:var(--panel);border-right:1px solid var(--line);display:flex;flex-direction:column}
aside header{padding:20px 20px 12px;display:flex;align-items:baseline;justify-content:space-between}
aside h2{margin:0;font-size:12px;letter-spacing:.12em;text-transform:uppercase;color:var(--dim);font-weight:600}
#count{font-size:12px;color:var(--dim)}
#list{flex:1;overflow:auto;padding:4px 14px 16px;display:grid;gap:10px;align-content:start}
.empty{margin:30px 10px;text-align:center;color:var(--dim);font-size:13px}
.empty b{display:block;font-size:30px;margin-bottom:6px;opacity:.6}
.bot{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:12px 14px}
.top{display:flex;align-items:center;gap:9px}
.dot{width:9px;height:9px;border-radius:50%;background:var(--dim);flex:none}
.dot.run{background:var(--ok);box-shadow:0 0 8px var(--ok)}.dot.bad{background:var(--bad)}
.name{font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.status{margin:3px 0 0 18px;font-size:12px;color:var(--dim);overflow-wrap:anywhere}
.acts{display:flex;gap:6px;margin:10px 0 0 18px}
.acts button{background:transparent;border:1px solid var(--line);border-radius:7px;padding:3px 10px;font-size:12px;color:var(--dim);transition:.15s}
.acts button:hover{color:var(--text);border-color:var(--dim)}.acts .danger:hover{color:var(--bad);border-color:var(--bad)}
main{flex:1;position:relative;overflow:auto;padding:28px 32px}
.bar{display:flex;align-items:center;justify-content:space-between;margin-bottom:26px}
.bar h1{margin:0;font-size:22px}.bar p{margin:4px 0 0;color:var(--dim);font-size:13px}
#add{background:linear-gradient(135deg,var(--accent),var(--accent2));border:0;border-radius:10px;padding:10px 18px;font-weight:600;box-shadow:0 4px 18px #5b7cff40;transition:.15s}
#add:hover{transform:translateY(-1px);filter:brightness(1.1)}
form{max-width:480px;background:var(--panel);border:1px solid var(--line);border-radius:16px;padding:24px;display:grid;gap:20px;box-shadow:0 10px 40px #0006}
form[hidden]{display:none}
label.f{display:grid;gap:7px;font-size:12px;color:var(--dim);font-weight:600;letter-spacing:.06em;text-transform:uppercase}
#name{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:11px 13px;color:var(--text);font:inherit;text-transform:none;letter-spacing:0;font-weight:400;outline:0}
#name:focus{border-color:var(--accent)}
.seg{display:grid;grid-template-columns:1fr 1fr;gap:8px}
.seg label{position:relative}.seg input{position:absolute;opacity:0}
.seg span{display:flex;align-items:center;justify-content:center;gap:8px;padding:12px;background:var(--card);border:1px solid var(--line);border-radius:10px;cursor:pointer;color:var(--text);text-transform:none;letter-spacing:0;font-weight:500;transition:.15s}
.seg input:checked+span{border-color:var(--accent);background:#5b7cff1f}
.seg input:focus-visible+span{outline:2px solid var(--accent)}
#pick{display:flex;align-items:center;gap:10px;width:100%;background:var(--card);border:1px dashed #44506c;border-radius:10px;padding:12px 13px;text-align:left;text-transform:none;letter-spacing:0;font-weight:400;transition:.15s}
#pick:hover{border-color:var(--accent)}
#file{color:var(--dim);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;direction:rtl;text-align:left;flex:1}
#file.set{color:var(--text)}
#run{background:linear-gradient(135deg,var(--accent),var(--accent2));border:0;border-radius:12px;padding:13px;font-weight:700;letter-spacing:.1em;box-shadow:0 4px 18px #5b7cff40;transition:.15s}
#run:hover{filter:brightness(1.1)}
#msg{min-height:18px;color:var(--bad);font-size:13px}
.hint{max-width:480px;margin-top:22px;color:var(--dim);font-size:12.5px}
</style>
<aside><header><h2>Running apps</h2><span id="count"></span></header><div id="list"></div></aside>
<main>
<div class="bar"><div><h1>Bots</h1><p>Node.js and Python bots that run while this app is open.</p></div><button id="add">＋ Add app</button></div>
<form id="form" hidden>
<label class="f">Name<input id="name" placeholder="My bot" autocomplete="off"></label>
<div class="f" style="display:grid;gap:7px"><span style="font-size:12px;color:var(--dim);font-weight:600;letter-spacing:.06em;text-transform:uppercase">Type</span>
<div class="seg"><label><input type="radio" name="kind" value="node" checked><span>⬢ Node.js</span></label><label><input type="radio" name="kind" value="python"><span>🐍 Python</span></label></div></div>
<div class="f" style="display:grid;gap:7px"><span style="font-size:12px;color:var(--dim);font-weight:600;letter-spacing:.06em;text-transform:uppercase">File</span>
<button type="button" id="pick">📄 <span id="file">Select file…</span></button></div>
<button id="run">RUN</button><div id="msg"></div>
</form>
<div class="hint">Bots restart with the app and stop when it quits. Use Log to see a bot's output or errors.</div>
</main>
<script>
const $ = (id) => document.getElementById(id);
const send = (cmd, extra = {}) => window.ipc.postMessage(JSON.stringify({ cmd, ...extra }));
$("add").onclick = () => { $("form").hidden = !$("form").hidden; if (!$("form").hidden) $("name").focus(); };
$("pick").onclick = () => send("pick");
$("form").onsubmit = (e) => { e.preventDefault(); $("msg").textContent = ""; send("add", { name: $("name").value, kind: $("form").elements.kind.value }); };
window.fail = (text) => { $("msg").textContent = text; };
const el = (tag, props = {}, ...kids) => { const n = Object.assign(document.createElement(tag), props); n.append(...kids); return n; };
let last = "";
window.show = (rows, picked) => {
  const file = $("file");
  file.textContent = picked ? "\u202A" + picked : "Select file…";
  file.className = picked ? "set" : "";
  const now = JSON.stringify(rows);
  if (now === last) return;
  if (last && rows.length > JSON.parse(last).length) { $("form").reset(); $("form").hidden = true; file.textContent = "Select file…"; file.className = ""; }
  last = now;
  $("count").textContent = rows.length ? rows.length + (rows.length === 1 ? " bot" : " bots") : "";
  if (!rows.length) { $("list").replaceChildren(el("div", { className: "empty" }, el("b", { textContent: "🤖" }), "No bots yet.", el("br"), "Click Add app to start one.")); return; }
  $("list").replaceChildren(...rows.map((bot, index) => {
    const running = bot.status === "Running";
    const dot = running ? "dot run" : bot.status === "Stopped" ? "dot" : "dot bad";
    const acts = [[running ? "stop" : "start", running ? "Stop" : "Start"], ["log", "Log"], ["remove", "Remove"]].map(([cmd, label]) =>
      el("button", { textContent: label, className: cmd === "remove" ? "danger" : "", onclick: () => send(cmd, { index }) }));
    return el("div", { className: "bot" },
      el("div", { className: "top" }, el("span", { className: dot }), el("span", { className: "name", textContent: bot.name })),
      el("div", { className: "status", textContent: bot.status }),
      el("div", { className: "acts" }, ...acts));
  }));
};
send("list"); setInterval(() => send("list"), 2000);
</script>"##;
