//! The password-opened browser: a toolbar webview above a page webview.
use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};
use tao::{event_loop::EventLoopProxy, window::Window};
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
};

use crate::{Result, UserEvent};

const BAR_HEIGHT: f64 = 46.0;
const HOME: &str = "https://duckduckgo.com/";

const AD_HOSTS: [&str; 16] = [
    "doubleclick.net", "googlesyndication.com", "googleadservices.com", "google-analytics.com",
    "adservice.google.com", "amazon-adsystem.com", "adnxs.com", "adsrvr.org", "criteo.com",
    "taboola.com", "outbrain.com", "pubmatic.com", "rubiconproject.com", "openx.net",
    "scorecardresearch.com", "moatads.com",
];

/// Hides leftover ad boxes.
const HIDE_ADS: &str = r#"document.addEventListener("DOMContentLoaded", () => {
  const s = new CSSStyleSheet();
  s.replaceSync('ins.adsbygoogle,[id^="google_ads"],[id^="div-gpt-ad"],iframe[src*="doubleclick"],.ad-banner,.advertisement{display:none!important}');
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, s];
});"#;

const BAR: &str = r#"<!doctype html><meta charset="utf-8"><style>
body{margin:0;display:flex;gap:6px;align-items:center;height:46px;padding:0 8px;background:#171a23;color:#eee;font:13px Segoe UI,sans-serif}
button,select,input{background:#262b38;color:#eee;border:0;border-radius:6px;padding:6px 9px}#url{flex:1;min-width:80px}select{max-width:150px}
#inspect{background:#22c55e;color:#04210f;font-weight:600}#inspect.on{background:#5b7cff;color:#fff}</style>
<button id="back" title="Back">←</button><button id="fwd" title="Forward">→</button><button id="reload" title="Reload">⟳</button>
<input id="url" placeholder="Search or type an address">
<button id="star" title="Add or remove bookmark">☆</button><select id="marks"></select>
<button id="clear" title="Clear all browsing data">Clear data</button>
<button id="inspect" title="Inspect current page (Ctrl+Shift+I)">🛠 Inspect</button>
<label><input type="checkbox" id="inc"> Incognito</label>
<script>
const send = (cmd, value = "") => window.ipc.postMessage(JSON.stringify({ cmd, value }));
for (const id of ["back", "fwd", "reload", "star", "clear"]) document.getElementById(id).onclick = () => send(id);
url.onkeydown = (e) => {
  if (e.key === "Enter") { send("go", url.value); }
  if ((e.ctrlKey || e.metaKey) && e.shiftKey && (e.key === "I" || e.key === "i")) { e.preventDefault(); send("inspect"); }
};
insp.onclick = () => send("inspect");
document.addEventListener("contextmenu", (e) => { e.preventDefault(); send("inspect"); });
inc.onchange = () => send("incognito", String(inc.checked));
marks.onchange = () => { if (marks.value) send("go", marks.value); marks.selectedIndex = 0; };
window.show = (address, list, incognito, inspecting) => {
  if (document.activeElement !== url) url.value = address;
  star.textContent = list.includes(address) ? "★" : "☆";
  marks.replaceChildren(new Option("Bookmarks", ""), ...list.map((u) => new Option(u, u)));
  inc.checked = incognito;
  insp.classList.toggle("on", !!inspecting);
  insp.textContent = inspecting ? "🛠 Hide inspect" : "🛠 Inspect";
};
send("ready");
</script>"#;

#[derive(Serialize, Deserialize)]
struct Message {
    cmd: String,
    value: String,
}

pub(crate) struct Browser {
    bar: WebView,
    page: WebView,
    context: WebContext,
    proxy: EventLoopProxy<UserEvent>,
    bookmarks: Vec<String>,
    file: PathBuf,
    address: String,
    incognito: bool,
    /// Remembered by the app because WebView::is_devtools_open() is not
    /// implemented on Windows in wry 0.45.  Toggling "Inspect" reflects
    /// here and the next call re-opens or simply remains open.
    inspect_open: bool,
}

fn bounds(window: &Window, top: f64, height: Option<f64>) -> Rect {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let height = height.unwrap_or((size.height - top).max(0.0));
    Rect {
        position: LogicalPosition::new(0.0, top).into(),
        size: LogicalSize::new(size.width, height).into(),
    }
}

/// Blocked hosts resolve to nowhere. Both webviews must use identical arguments.
fn browser_args() -> String {
    let rules: Vec<String> = AD_HOSTS
        .iter()
        .flat_map(|h| [format!("MAP {h} 0.0.0.0"), format!("MAP *.{h} 0.0.0.0")])
        .collect();
    format!("--disable-features=msWebOAuth,msPdfOOUI --host-resolver-rules=\"{}\"", rules.join(", "))
}

fn page_view(
    window: &Window,
    context: &mut WebContext,
    proxy: &EventLoopProxy<UserEvent>,
    url: &str,
    incognito: bool,
) -> Result<WebView> {
    let (loaded, popup) = (proxy.clone(), proxy.clone());
    // No IPC handler here: websites cannot send commands to the app.
    Ok(WebViewBuilder::new_as_child(window)
        .with_web_context(context)
        .with_additional_browser_args(&browser_args())
        .with_incognito(incognito)
        .with_devtools(true)
        .with_bounds(bounds(window, BAR_HEIGHT, None))
        .with_initialization_script(HIDE_ADS)
        .with_on_page_load_handler(move |_, url| {
            let _ = loaded.send_event(UserEvent::Page(url));
        })
        .with_new_window_req_handler(move |url| {
            let _ = popup.send_event(UserEvent::Open(url));
            false
        })
        .with_url(url)
        .build()?)
}

/// Turns address bar text into a web address or a search.
fn address_for(text: &str) -> String {
    let text = text.trim();
    if text.starts_with("https://") || text.starts_with("http://") {
        text.into()
    } else if text.contains('.') && !text.contains(' ') {
        format!("https://{text}")
    } else {
        let query: String = text.bytes().map(|b| format!("%{b:02X}")).collect();
        format!("{HOME}?q={query}")
    }
}

impl Browser {
    pub(crate) fn new(window: &Window, dir: PathBuf, proxy: EventLoopProxy<UserEvent>) -> Result<Self> {
        let mut context = WebContext::new(Some(dir.join("browser")));
        let file = dir.join("bookmarks.json");
        let bookmarks = match fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let ipc = proxy.clone();
        let bar = WebViewBuilder::new_as_child(window)
            .with_web_context(&mut context)
            .with_additional_browser_args(&browser_args())
            .with_bounds(bounds(window, 0.0, Some(BAR_HEIGHT)))
            .with_html(BAR)
            .with_ipc_handler(move |request| {
                let _ = ipc.send_event(UserEvent::Bar(request.body().clone()));
            })
            .build()?;
        let page = page_view(window, &mut context, &proxy, HOME, false)?;
        Ok(Self { bar, page, context, proxy, bookmarks, file, address: HOME.into(), incognito: false, inspect_open: false })
    }

    pub(crate) fn resize(&self, window: &Window) {
        // A failed resize is corrected by the next resize event.
        let _ = self.bar.set_bounds(bounds(window, 0.0, Some(BAR_HEIGHT)));
        let _ = self.page.set_bounds(bounds(window, BAR_HEIGHT, None));
    }

    pub(crate) fn open(&self, url: &str) {
        if url.starts_with("https://") || url.starts_with("http://") {
            let _ = self.page.load_url(url);
        }
    }

    pub(crate) fn loaded(&mut self, url: String) -> Result<()> {
        self.address = url;
        self.refresh()
    }

    fn refresh(&self) -> Result<()> {
        let js = format!(
            "window.show && window.show({}, {}, {}, {})",
            serde_json::to_string(&self.address)?,
            serde_json::to_string(&self.bookmarks)?,
            self.incognito,
            self.inspect_open,
        );
        Ok(self.bar.evaluate_script(&js)?)
    }

    pub(crate) fn command(&mut self, window: &Window, body: &str) -> Result<()> {
        let message: Message = serde_json::from_str(body)?;
        match message.cmd.as_str() {
            "go" => self.open(&address_for(&message.value)),
            "back" => self.page.evaluate_script("history.back()")?,
            "fwd" => self.page.evaluate_script("history.forward()")?,
            "reload" => self.page.evaluate_script("location.reload()")?,
            "clear" => {
                self.page.clear_all_browsing_data()?;
                self.open(HOME);
            }
            "star" => {
                match self.bookmarks.iter().position(|u| *u == self.address) {
                    Some(i) => drop(self.bookmarks.remove(i)),
                    None => self.bookmarks.push(self.address.clone()),
                }
                fs::write(&self.file, serde_json::to_string_pretty(&self.bookmarks)?)?;
            }
            "incognito" => {
                // Privacy mode is fixed per webview, so open a new one on the home page.
                let incognito = message.value == "true";
                self.page = page_view(window, &mut self.context, &self.proxy, HOME, incognito)?;
                self.incognito = incognito;
                self.address = HOME.into();
                // The new webview starts with devtools closed, so reset our flag too.
                self.inspect_open = false;
            }
            "inspect" => {
                // wry 0.45 supports open_devtools on Windows but exposes
                // neither close_devtools nor is_devtools_open there.  The
                // best we can do is open it once and remember that the
                // user wanted it on; the button label will keep showing
                // "Hide inspect" so the UI matches the intent.  Closing
                // still works through F12 / the WebView2 native menu.
                self.page.open_devtools();
                self.inspect_open = !self.inspect_open;
            }
            _ => {}
        }
        self.refresh()
    }
}
