//! Real web view (feature `webview`): one `wry` window per account, each on
//! its own thread with its own `tao` event loop (billing.js:188-228).
//!
//! Hardening kept from billing.js: every permission, download and popup is
//! denied; every navigation must pass the injected allow-list (production:
//! `providers::navigation_allowed`); no devtools; no custom protocols; no
//! page-provided scripts - only the fixed collectors run.
//!
//! Known gaps vs Electron (see C15 report): wry has no isolated JS world
//! (ISOLATED_WORLD 1999), so a hostile page could read/forge the collector
//! result; `prepare` only proves "direct" on Windows (`--no-proxy-server`),
//! elsewhere it refuses (fail closed). The egress gate still decides first.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::WindowBuilder;
use wry::{NewWindowResponse, PermissionResponse, WebContext, WebViewBuilder};

use crate::providers::{COLLECT_TIMEOUT_MS, Kind, navigation_allowed};
use crate::webview::{LaunchSpec, Launcher, WebView, script_for};

/// Navigation allow-list: `true` = may navigate.
pub type AllowFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

enum Cmd {
    Load(String, Sender<bool>),
    Url(Sender<String>),
    /// (collector id, script wrapped by [`wrap_collector`])
    Run(String),
    Destroy,
}

type Slot = Arc<Mutex<Option<(String, Sender<Option<Value>>)>>>;

/// Wraps a fixed collector so its (possibly async) result is posted back over
/// IPC as `{"id": <id>, "r": <result>}` (billing.js:248 awaited the value).
pub fn wrap_collector(script: &str, id: &str) -> String {
    format!(
        "Promise.resolve({script}).then(r=>window.ipc.postMessage(JSON.stringify({{id:{id:?},r:r}})),\
         ()=>window.ipc.postMessage(JSON.stringify({{id:{id:?},r:null}})))"
    )
}

/// Parses an IPC body for collector `id`; `None` if it is not that reply.
pub fn parse_reply(body: &str, id: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(body).ok()?;
    if v.get("id")?.as_str()? != id {
        return None;
    }
    Some(v.get("r").cloned().unwrap_or(Value::Null))
}

pub struct WryView {
    proxy: Mutex<EventLoopProxy<Cmd>>,
    slot: Slot,
    seq: Mutex<u64>,
    dead: Arc<std::sync::atomic::AtomicBool>,
}

impl WryView {
    /// Spawns the window thread. `None` = the web view could not start.
    pub fn open(spec: &LaunchSpec, allow: AllowFn) -> Option<Arc<WryView>> {
        let (ready_tx, ready_rx) = mpsc::channel::<Option<EventLoopProxy<Cmd>>>();
        let slot: Slot = Arc::new(Mutex::new(None));
        let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (t_slot, t_dead) = (slot.clone(), dead.clone());
        let (title, dir, start) = (
            spec.title.clone(),
            spec.data_dir.clone(),
            spec.provider.start.to_owned(),
        );
        std::thread::Builder::new()
            .name("nw-billing-view".into())
            .spawn(move || {
                run_thread(title, dir, start, allow, t_slot, ready_tx);
                t_dead.store(true, std::sync::atomic::Ordering::SeqCst);
            })
            .ok()?;
        let proxy = ready_rx.recv_timeout(Duration::from_secs(20)).ok()??;
        Some(Arc::new(WryView {
            proxy: Mutex::new(proxy),
            slot,
            seq: Mutex::new(0),
            dead,
        }))
    }

    fn send(&self, c: Cmd) -> bool {
        self.proxy
            .lock()
            .map(|p| p.send_event(c).is_ok())
            .unwrap_or(false)
    }
}

fn run_thread(
    title: String,
    dir: PathBuf,
    _start: String,
    allow: AllowFn,
    slot: Slot,
    ready: Sender<Option<EventLoopProxy<Cmd>>>,
) {
    let mut lb = EventLoopBuilder::<Cmd>::with_user_event();
    #[cfg(windows)]
    {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        lb.with_any_thread(true);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use tao::platform::unix::EventLoopBuilderExtUnix;
        lb.with_any_thread(true);
    }
    let event_loop = lb.build();
    let Ok(window) = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(1000.0, 760.0))
        .build(&event_loop)
    else {
        let _ = ready.send(None);
        return;
    };
    let mut ctx = WebContext::new(Some(dir));
    let ipc_slot = slot.clone();
    let nav = allow.clone();
    let b = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_devtools(false)
        .with_navigation_handler(move |u| nav(&u))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_ipc_handler(move |req| {
            let body = req.body();
            let Ok(mut g) = ipc_slot.lock() else { return };
            if let Some((id, tx)) = g.take() {
                match parse_reply(body, &id) {
                    Some(v) => {
                        let _ = tx.send(Some(v));
                    }
                    None => *g = Some((id, tx)), // not ours: keep waiting
                }
            }
        });
    #[cfg(windows)]
    let b = {
        use wry::WebViewBuilderExtWindows;
        // billing.js:219 setProxy({mode:'direct'}).
        b.with_additional_browser_args("--no-proxy-server")
    };
    #[cfg(windows)]
    let built = b.build(&window);
    #[cfg(target_os = "macos")]
    let built = b.build(&window);
    #[cfg(all(unix, not(target_os = "macos")))]
    let built = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        match window.default_vbox() {
            Some(v) => b.build_gtk(v),
            None => Err(wry::Error::MessageSender),
        }
    };
    let Ok(webview) = built else {
        let _ = ready.send(None);
        return;
    };
    let _ = ready.send(Some(event_loop.create_proxy()));
    let loads: Mutex<Vec<Sender<bool>>> = Mutex::new(Vec::new());
    event_loop.run(move |ev, _, flow| {
        *flow = ControlFlow::Wait;
        match ev {
            Event::UserEvent(Cmd::Load(url, reply)) => {
                let ok = allow(&url) && webview.load_url(&url).is_ok();
                if let Ok(mut l) = loads.lock() {
                    l.clear();
                }
                let _ = reply.send(ok);
            }
            Event::UserEvent(Cmd::Url(reply)) => {
                let _ = reply.send(webview.url().unwrap_or_default());
            }
            Event::UserEvent(Cmd::Run(js)) => {
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(Cmd::Destroy)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

impl WebView for WryView {
    fn url(&self) -> String {
        let (tx, rx) = mpsc::channel();
        if !self.send(Cmd::Url(tx)) {
            return String::new();
        }
        rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default()
    }
    fn is_destroyed(&self) -> bool {
        self.dead.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn destroy(&self) {
        let _ = self.send(Cmd::Destroy);
    }
    fn load(&self, url: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Load(url.to_owned(), tx))
            && rx.recv_timeout(Duration::from_secs(15)).unwrap_or(false)
    }
    fn collect(&self, kind: Kind) -> Option<Value> {
        let id = {
            let mut s = self.seq.lock().ok()?;
            *s += 1;
            format!("nwc{}", *s)
        };
        let (tx, rx) = mpsc::channel();
        *self.slot.lock().ok()? = Some((id.clone(), tx));
        if !self.send(Cmd::Run(wrap_collector(&script_for(kind), &id))) {
            return None;
        }
        let r = rx
            .recv_timeout(Duration::from_millis(COLLECT_TIMEOUT_MS))
            .ok()
            .flatten();
        if let Ok(mut g) = self.slot.lock() {
            *g = None;
        }
        r
    }
}

/// Production launcher: allow-list = `providers::navigation_allowed`.
pub struct WryLauncher;

impl Launcher for WryLauncher {
    /// billing.js:218-219. Only Windows can prove direct transport
    /// (`--no-proxy-server`); elsewhere refuse (fail closed).
    fn prepare(&self, spec: &LaunchSpec) -> bool {
        cfg!(windows) && std::fs::create_dir_all(&spec.data_dir).is_ok()
    }
    fn create(&self, spec: &LaunchSpec) -> Option<Arc<dyn WebView>> {
        let key = spec.provider.key;
        let allow: AllowFn = Arc::new(move |u| navigation_allowed(key, u));
        WryView::open(spec, allow).map(|v| v as Arc<dyn WebView>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_posts_id_and_result() {
        let w = wrap_collector("(() => 1)()", "nwc7");
        assert!(w.starts_with("Promise.resolve((() => 1)())"));
        assert!(w.contains("\"nwc7\"") && w.contains("window.ipc.postMessage"));
    }

    #[test]
    fn reply_must_match_id() {
        assert_eq!(
            parse_reply(r#"{"id":"a","r":{"x":1}}"#, "a"),
            Some(serde_json::json!({"x": 1}))
        );
        assert_eq!(parse_reply(r#"{"id":"b","r":1}"#, "a"), None);
        assert_eq!(parse_reply("not json", "a"), None);
        assert_eq!(parse_reply(r#"{"id":"a"}"#, "a"), Some(Value::Null));
    }
}
