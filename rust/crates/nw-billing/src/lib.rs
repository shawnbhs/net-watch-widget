//! nw-billing: billing.js + main.js billing gate (main.js:1220-1240, 1504-1509).
//! Owner: W4-BILL (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Today's build is HARD-BLOCKED exactly like Electron (main.js:1227-1231):
//! the containment proof is always `blocked`, so `open`/`collect` answer
//! `blocked` and no web view is ever created. The full state machine sits
//! behind that gate so it can be enabled once `wry` lands and same-egress
//! can be proved.

pub mod gate;
pub mod parse;
pub mod providers;
pub mod webview;
#[cfg(all(
    feature = "webview",
    any(windows, target_os = "macos", target_os = "linux")
))]
pub mod wry_view;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use nw_bus::EngineSide;
use nw_shelllogic::cmd::{BILLING_VERBS, BillingAction, ai_refuse_message};
use nw_shelllogic::validate::{MAX_KEY, safe_key};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::gate::{BLOCKED_REASON, BlockedContainment, Containment, DIRECT_UNAVAILABLE};
use crate::providers::{
    Account, MAX_RESULT_CHARS, billing_account, data_dir_name, parse_https, partition_for, provider,
};
#[allow(unused_imports)] // only the non-webview default_launcher + tests use it
use crate::webview::RefusingLauncher;
use crate::webview::{LaunchSpec, Launcher, WebView};

/// Wall clock in ms (`Date.now()`).
pub type Clock = Box<dyn Fn() -> f64 + Send + Sync>;

fn wall_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `{status, reason}` of one billing.js call (only these reach the UI).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    status: &'static str,
    reason: Option<&'static str>,
}

const fn out(status: &'static str, reason: Option<&'static str>) -> Outcome {
    Outcome { status, reason }
}
const BLOCKED: Outcome = out("blocked", Some(BLOCKED_REASON));
const INVALID: Outcome = out("invalid", None);
const fn unknown(reason: &'static str) -> Outcome {
    out("unknown", Some(reason))
}

pub struct Billing {
    bus: EngineSide,
    root: PathBuf,
    containment: Box<dyn Containment>,
    launcher: Box<dyn Launcher>,
    now: Clock,
    /// main.js:1218 `billingRows`.
    rows: Mutex<HashMap<String, Value>>,
    /// main.js:1219 `lastNet`.
    last_net: Mutex<Option<Value>>,
    /// billing.js:183 partition -> window.
    windows: Mutex<HashMap<String, Arc<dyn WebView>>>,
}

#[cfg(all(
    feature = "webview",
    any(windows, target_os = "macos", target_os = "linux")
))]
fn default_launcher() -> Box<dyn Launcher> {
    Box::new(crate::wry_view::WryLauncher)
}
#[cfg(not(all(
    feature = "webview",
    any(windows, target_os = "macos", target_os = "linux")
)))]
fn default_launcher() -> Box<dyn Launcher> {
    Box::new(RefusingLauncher)
}

impl Billing {
    pub fn new(cfg: &nw_core::Config, bus: EngineSide) -> Self {
        Self::with_parts(
            cfg,
            bus,
            Box::new(BlockedContainment),
            default_launcher(),
            Box::new(wall_ms),
        )
    }

    /// Same as [`Billing::new`] with the gate, launcher and clock injected
    /// (tests; the future `wry` build).
    pub fn with_parts(
        cfg: &nw_core::Config,
        bus: EngineSide,
        containment: Box<dyn Containment>,
        launcher: Box<dyn Launcher>,
        now: Clock,
    ) -> Self {
        Self {
            bus,
            root: nw_core::app_data_dir(cfg).join("billing"),
            containment,
            launcher,
            now,
            rows: Mutex::new(HashMap::new()),
            last_net: Mutex::new(None),
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// `noteBillingSource` (main.js:1220-1226): sees every engine message.
    pub fn observe(&self, msg: &Value) {
        let t = msg.get("t").and_then(Value::as_str);
        if t == Some("net")
            && let Some(o) = msg.as_object()
        {
            let mut net = o.clone();
            net.insert("seenAt".into(), json!((self.now)() as i64));
            *self.last_net.lock() = Some(Value::Object(net));
        }
        if matches!(t, Some("ai" | "ai_accounts"))
            && let Some(list) = msg.get("accounts").and_then(Value::as_array)
        {
            let mut rows = self.rows.lock();
            rows.clear();
            for a in list {
                if let Some(id) = a.get("id").and_then(Value::as_str) {
                    rows.insert(id.to_string(), a.clone());
                }
            }
        }
    }

    /// billing.js:269 `closeAll` (main.js:1873, on quit).
    pub fn close_all(&self) {
        let all: Vec<_> = self.windows.lock().drain().map(|(_, w)| w).collect();
        for w in all {
            if !w.is_destroyed() {
                w.destroy();
            }
        }
    }

    /// billing.js:185 `gate`.
    fn gate(&self) -> bool {
        let proof = self.containment.verify(self.last_net.lock().as_ref());
        gate::containment_ok(&proof, (self.now)())
    }

    /// billing.js:186 `kill`.
    fn kill(&self, partition: &str) {
        let w = self.windows.lock().remove(partition);
        if let Some(w) = w.filter(|w| !w.is_destroyed()) {
            w.destroy();
        }
    }

    /// `None` for an unknown provider (fields of [`Account`] are public).
    fn spec(&self, a: &Account) -> Option<LaunchSpec> {
        let partition = partition_for(a.provider, &a.account_id);
        Some(LaunchSpec {
            provider: provider(a.provider)?,
            data_dir: self.root.join(data_dir_name(&partition)),
            title: format!("Billing sign-in: {}", a.provider),
            partition,
        })
    }

    /// billing.js:213-231 `open`.
    fn open(&self, spec: &LaunchSpec) -> Outcome {
        if !self.gate() {
            return BLOCKED;
        }
        if !self.launcher.prepare(spec) {
            return out("blocked", Some(DIRECT_UNAVAILABLE));
        }
        let existing = self
            .windows
            .lock()
            .get(&spec.partition)
            .filter(|w| !w.is_destroyed())
            .cloned();
        let win = match existing {
            Some(w) => w,
            // JS: a throwing `new BrowserWindow` lands in billingCommand's catch.
            None => match self.launcher.create(spec) {
                Some(w) => {
                    self.windows
                        .lock()
                        .insert(spec.partition.clone(), w.clone());
                    w
                }
                None => return out("failed", None),
            },
        };
        if !win.load(spec.provider.start) {
            return out("load_failed", None);
        }
        out(
            "login_required",
            Some("sign in in the opened window, then collect"),
        )
    }

    /// billing.js:233-259 `collect`. Even a clean collection answers
    /// `unknown` (experimental collector): no date leaves this module yet.
    fn collect(&self, a: &Account, spec: &LaunchSpec) -> Outcome {
        if !self.gate() {
            self.kill(&spec.partition);
            return BLOCKED;
        }
        if a.expected_identity.as_deref().is_none_or(str::is_empty) {
            return unknown("trusted stored identity unavailable");
        }
        let Some(kind) = spec.provider.kind else {
            return unknown("no researched browser billing route");
        };
        let win = self.windows.lock().get(&spec.partition).cloned();
        let Some(win) = win.filter(|w| !w.is_destroyed()) else {
            return out("not_open", None);
        };
        let collected_url = win.url();
        // ponytail: an unparseable page counts as off-allowlist (JS `new URL`
        // would throw -> `failed`); both fail closed.
        let on_start = match (
            parse_https(&collected_url),
            parse_https(spec.provider.start),
        ) {
            (Some(page), Some(start)) => page == start,
            _ => false,
        };
        if !on_start {
            return unknown("off-allowlist page");
        }
        let Some(raw) = win.collect(kind) else {
            return unknown("collection failed");
        };
        if !self.gate() {
            self.kill(&spec.partition);
            return BLOCKED;
        }
        let same = self
            .windows
            .lock()
            .get(&spec.partition)
            .is_some_and(|w| Arc::ptr_eq(w, &win));
        if win.is_destroyed() || !same || win.url() != collected_url {
            return unknown("page changed during collection");
        }
        let size = serde_json::to_string(&raw).map_or(usize::MAX, |s| s.encode_utf16().count());
        if !(raw.is_object() || raw.is_array()) || size > MAX_RESULT_CHARS {
            return unknown("malformed collection");
        }
        unknown("experimental collector; authenticated page not validated")
    }

    /// billing.js:261-267 `forget`: not gated; drops the window and the
    /// account's isolated data dir (`clearStorageData`).
    fn forget(&self, spec: &LaunchSpec) -> Outcome {
        self.kill(&spec.partition);
        match std::fs::remove_dir_all(&spec.data_dir) {
            Ok(()) => out("forgotten", None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => out("forgotten", None),
            Err(_) => out("failed", None),
        }
    }

    /// main.js:1232-1239 `billingCommand`.
    fn command(&self, action: BillingAction, id: &str) {
        let bound = billing_account(&self.rows.lock(), id).and_then(|a| Some((self.spec(&a)?, a)));
        let (name, o) = match action {
            BillingAction::Open => ("open", bound.map(|(s, _)| self.open(&s))),
            BillingAction::Collect => ("collect", bound.map(|(s, a)| self.collect(&a, &s))),
            BillingAction::Forget => ("forget", bound.map(|(s, _)| self.forget(&s))),
        };
        let o = o.unwrap_or(INVALID);
        self.bus.emit(
            "billing",
            json!({"cmd": name, "id": id, "status": o.status, "reason": o.reason}),
        );
    }
}

impl nw_bus::CmdHandler for Billing {
    /// `billing_open` / `billing_collect` / `billing_forget`.
    fn handle(&self, cmd: &Value) -> bool {
        let verb = cmd.get("cmd").and_then(Value::as_str);
        let Some((name, action)) = BILLING_VERBS.iter().find(|(v, _)| Some(*v) == verb) else {
            return false;
        };
        match safe_key(cmd.get("id"), MAX_KEY) {
            Some(id) => self.command(*action, &id),
            None => {
                log::info!("cmd refused {name}");
                self.bus.send(ai_refuse_message(name));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Kind;
    use nw_bus::CmdHandler;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const NOW: f64 = 1_794_830_400_000.0;
    const START: &str = "https://claude.ai/settings/billing";

    fn cfg(dir: &std::path::Path) -> nw_core::Config {
        let d = dir.to_string_lossy().to_string();
        let env = ["APPDATA", "USERPROFILE", "HOME"]
            .into_iter()
            .map(|k| (k.to_string(), d.clone()))
            .collect();
        nw_core::Config::from_maps(HashMap::new(), env)
    }

    fn rows_msg() -> Value {
        json!({"t":"ai_accounts","accounts":[
            {"id":"a1","provider":"claude","billing_identity":"person@example.test",
             "token":"sk-SECRET-cookie"},
            {"id":"c1","provider":"cursor","billing_identity":"person@example.test"},
            {"id":"n1","provider":"claude"},
            {"id":"x1","provider":"codex"},
            {"provider":"claude"}, "junk"
        ]})
    }

    fn drain(ui: &nw_bus::UiSide) -> Vec<Value> {
        ui.drain().into_iter().collect()
    }

    /// Launcher that records calls and hands out fake views.
    #[derive(Default)]
    struct Spy {
        prepared: AtomicUsize,
        created: AtomicUsize,
        direct_fails: bool,
        page: Mutex<String>,
        result: Mutex<Option<Value>>,
    }
    struct FakeView {
        url: Mutex<String>,
        dead: AtomicBool,
        result: Option<Value>,
    }
    impl WebView for FakeView {
        fn url(&self) -> String {
            self.url.lock().clone()
        }
        fn is_destroyed(&self) -> bool {
            self.dead.load(Ordering::SeqCst)
        }
        fn destroy(&self) {
            self.dead.store(true, Ordering::SeqCst);
        }
        fn load(&self, url: &str) -> bool {
            *self.url.lock() = url.to_string();
            true
        }
        fn collect(&self, _kind: Kind) -> Option<Value> {
            self.result.clone()
        }
    }
    impl Launcher for Arc<Spy> {
        fn prepare(&self, _: &LaunchSpec) -> bool {
            self.prepared.fetch_add(1, Ordering::SeqCst);
            !self.direct_fails
        }
        fn create(&self, _: &LaunchSpec) -> Option<Arc<dyn WebView>> {
            self.created.fetch_add(1, Ordering::SeqCst);
            Some(Arc::new(FakeView {
                url: Mutex::new(self.page.lock().clone()),
                dead: AtomicBool::new(false),
                result: self.result.lock().clone(),
            }))
        }
    }

    /// A permit proof that is always fresh (billing_regression.mjs:69).
    struct Permit;
    impl Containment for Permit {
        fn verify(&self, _: Option<&Value>) -> Value {
            json!({"ok":true,"ipv4Only":true,"sameEgress":true,"direct":true,"blocked":false,
                   "iran":false,"cc":"DE","ip":"203.0.113.5","expiresAt": NOW + 1000.0})
        }
    }

    fn build(
        dir: &std::path::Path,
        gate: Box<dyn Containment>,
        launcher: Box<dyn Launcher>,
    ) -> (Billing, nw_bus::UiSide) {
        let (eng, ui) = nw_bus::pair(None);
        let b = Billing::with_parts(&cfg(dir), eng, gate, launcher, Box::new(|| NOW));
        b.observe(&rows_msg());
        (b, ui)
    }

    fn billing_msg(cmd: &str, id: &str, status: &str, reason: Option<&str>) -> Value {
        json!({"t":"billing","cmd":cmd,"id":id,"status":status,"reason":reason})
    }

    #[test]
    fn blocked_build_answers_each_verb_like_electron() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::new(Spy::default());
        let (b, ui) = build(
            dir.path(),
            Box::new(BlockedContainment),
            Box::new(spy.clone()),
        );
        b.observe(&json!({"t":"net","ip":"203.0.113.5","code":"DE"}));
        for verb in ["billing_open", "billing_collect", "billing_forget"] {
            assert!(b.handle(&json!({"cmd": verb, "id": "a1"})));
        }
        assert_eq!(
            drain(&ui),
            vec![
                billing_msg("open", "a1", "blocked", Some(BLOCKED_REASON)),
                billing_msg("collect", "a1", "blocked", Some(BLOCKED_REASON)),
                // billing.js:261 forget is not gated
                billing_msg("forget", "a1", "forgotten", None),
            ]
        );
        // no web view is ever prepared or created while blocked
        assert_eq!(spy.prepared.load(Ordering::SeqCst), 0);
        assert_eq!(spy.created.load(Ordering::SeqCst), 0);
        assert!(b.windows.lock().is_empty());
    }

    #[test]
    fn new_is_blocked_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let (eng, ui) = nw_bus::pair(None);
        let b = Billing::new(&cfg(dir.path()), eng);
        b.observe(&rows_msg());
        b.observe(&json!({"t":"net","ip":"203.0.113.5","code":"DE"}));
        b.handle(&json!({"cmd":"billing_open","id":"a1"}));
        b.handle(&json!({"cmd":"billing_collect","id":"c1"}));
        assert_eq!(
            drain(&ui),
            vec![
                billing_msg("open", "a1", "blocked", Some(BLOCKED_REASON)),
                billing_msg("collect", "c1", "blocked", Some(BLOCKED_REASON)),
            ]
        );
    }

    #[test]
    fn bad_ids_refuse_and_unknown_rows_are_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let (b, ui) = build(
            dir.path(),
            Box::new(BlockedContainment),
            Box::new(RefusingLauncher),
        );
        let long = "a".repeat(MAX_KEY + 1);
        for (verb, id) in [
            ("billing_open", json!("..x")),
            ("billing_collect", json!(long)),
            ("billing_forget", Value::Null),
            ("billing_open", json!(7)),
            ("billing_open", json!("a/b")),
            ("billing_open", json!("  ")),
        ] {
            assert!(b.handle(&json!({"cmd": verb, "id": id})));
            assert_eq!(
                drain(&ui),
                vec![json!({"t":"ai_error","cmd":verb,"error":"invalid arguments"})]
            );
        }
        assert!(b.handle(&json!({"cmd":"billing_forget"})));
        assert_eq!(drain(&ui)[0]["t"], "ai_error");
        // safe id with no bound row / unsupported provider -> invalid
        let max = "a".repeat(MAX_KEY);
        for id in ["missing", "x1", max.as_str()] {
            b.handle(&json!({"cmd":"billing_open","id": id}));
            assert_eq!(drain(&ui), vec![billing_msg("open", id, "invalid", None)]);
        }
    }

    #[test]
    fn unknown_verbs_pass_through() {
        let dir = tempfile::tempdir().unwrap();
        let (b, ui) = build(
            dir.path(),
            Box::new(BlockedContainment),
            Box::new(RefusingLauncher),
        );
        for c in [
            json!({"cmd":"billing_close","id":"a1"}),
            json!({"cmd":"constructor","id":"a1"}),
            json!({"cmd":"ai_refresh"}),
            json!({"id":"a1"}),
            json!("billing_open"),
            Value::Null,
        ] {
            assert!(!b.handle(&c), "{c}");
        }
        assert!(drain(&ui).is_empty());
    }

    #[test]
    fn observe_keeps_rows_and_net() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _ui) = build(
            dir.path(),
            Box::new(BlockedContainment),
            Box::new(RefusingLauncher),
        );
        let ids = |b: &Billing| {
            let mut v: Vec<_> = b.rows.lock().keys().cloned().collect();
            v.sort();
            v
        };
        assert_eq!(ids(&b), ["a1", "c1", "n1", "x1"]);
        // non-array accounts and other kinds leave rows alone
        b.observe(&json!({"t":"ai","accounts":null}));
        b.observe(&json!({"t":"geo","accounts":[]}));
        assert_eq!(ids(&b).len(), 4);
        // `ai` with a list replaces them
        b.observe(&json!({"t":"ai","accounts":[{"id":"z","provider":"replit"}]}));
        assert_eq!(ids(&b), ["z"]);
        assert!(b.last_net.lock().is_none());
        b.observe(&json!({"t":"net","ip":"203.0.113.5","code":"DE"}));
        assert_eq!(
            b.last_net.lock().clone(),
            Some(json!({"t":"net","ip":"203.0.113.5","code":"DE","seenAt": NOW as i64}))
        );
        let proof = b.containment.verify(b.last_net.lock().as_ref());
        assert_eq!(proof["expiresAt"], json!(NOW + 5000.0));
        assert_eq!(proof["cc"], "DE");
    }

    #[test]
    fn messages_carry_no_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::new(Spy {
            page: Mutex::new(START.into()),
            result: Mutex::new(Some(json!({"identity":"person@example.test","rows":[]}))),
            ..Spy::default()
        });
        for gate in [
            Box::new(BlockedContainment) as Box<dyn Containment>,
            Box::new(Permit),
        ] {
            let (b, ui) = build(dir.path(), gate, Box::new(spy.clone()));
            for verb in ["billing_open", "billing_collect", "billing_forget"] {
                b.handle(&json!({"cmd": verb, "id": "a1"}));
                b.handle(&json!({"cmd": verb, "id": "..sk-SECRET"}));
            }
            let all = serde_json::to_string(&drain(&ui)).unwrap();
            for s in [
                "SECRET",
                "cookie",
                "person@example.test",
                "persist:",
                "nw-billing-",
            ] {
                assert!(!all.contains(s), "{s} leaked: {all}");
            }
        }
    }

    #[test]
    fn state_machine_behind_an_open_gate() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::new(Spy {
            page: Mutex::new(START.into()),
            result: Mutex::new(Some(json!({"identity":"","rows":[]}))),
            ..Spy::default()
        });
        let (b, ui) = build(dir.path(), Box::new(Permit), Box::new(spy.clone()));
        let run = |verb: &str, id: &str| {
            b.handle(&json!({"cmd": verb, "id": id}));
            drain(&ui).pop().unwrap()
        };
        assert_eq!(run("billing_collect", "a1")["status"], "not_open");
        assert_eq!(
            run("billing_open", "a1"),
            billing_msg(
                "open",
                "a1",
                "login_required",
                Some("sign in in the opened window, then collect")
            )
        );
        run("billing_open", "a1"); // reuses the live window
        assert_eq!(spy.created.load(Ordering::SeqCst), 1);
        assert_eq!(
            run("billing_collect", "a1")["reason"],
            "experimental collector; authenticated page not validated"
        );
        assert_eq!(
            run("billing_collect", "n1")["reason"],
            "trusted stored identity unavailable"
        );
        assert_eq!(
            run("billing_collect", "c1")["reason"],
            "no researched browser billing route"
        );
        // off-allowlist page
        let w = b.windows.lock().values().next().unwrap().clone();
        w.load("https://claude.ai/settings/profile");
        assert_eq!(run("billing_collect", "a1")["reason"], "off-allowlist page");
        // forget kills the window and its isolated data dir
        let acct = billing_account(&b.rows.lock(), "a1").unwrap();
        let data = b.spec(&acct).unwrap().data_dir;
        std::fs::create_dir_all(&data).unwrap();
        assert!(data.starts_with(dir.path()));
        assert_eq!(run("billing_forget", "a1")["status"], "forgotten");
        assert!(w.is_destroyed() && !data.exists());
        assert_eq!(run("billing_collect", "a1")["status"], "not_open");
        run("billing_open", "a1");
        b.close_all();
        assert!(b.windows.lock().is_empty());
    }

    #[test]
    fn malformed_or_failed_collection() {
        for (result, reason) in [
            (None, "collection failed"),
            (Some(json!("text")), "malformed collection"),
            (Some(Value::Null), "malformed collection"),
            (
                Some(json!({"x": "a".repeat(MAX_RESULT_CHARS)})),
                "malformed collection",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let spy = Arc::new(Spy {
                page: Mutex::new(START.into()),
                result: Mutex::new(result),
                ..Spy::default()
            });
            let (b, ui) = build(dir.path(), Box::new(Permit), Box::new(spy));
            b.handle(&json!({"cmd":"billing_open","id":"a1"}));
            b.handle(&json!({"cmd":"billing_collect","id":"a1"}));
            assert_eq!(drain(&ui).pop().unwrap()["reason"], reason);
        }
    }

    #[test]
    fn direct_transport_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let spy = Arc::new(Spy {
            direct_fails: true,
            ..Spy::default()
        });
        let (b, ui) = build(dir.path(), Box::new(Permit), Box::new(spy.clone()));
        b.handle(&json!({"cmd":"billing_open","id":"a1"}));
        assert_eq!(
            drain(&ui),
            vec![billing_msg(
                "open",
                "a1",
                "blocked",
                Some(DIRECT_UNAVAILABLE)
            )]
        );
        assert_eq!(spy.created.load(Ordering::SeqCst), 0);
        // the shipped stub launcher refuses the same way
        let (b, ui) = build(dir.path(), Box::new(Permit), Box::new(RefusingLauncher));
        b.handle(&json!({"cmd":"billing_open","id":"a1"}));
        assert_eq!(drain(&ui)[0]["reason"], DIRECT_UNAVAILABLE);
        assert!(b.windows.lock().is_empty());
    }

    /// Gate that can be closed mid-test (billing_regression.mjs:104-110).
    struct Switch(Arc<AtomicBool>);
    impl Containment for Switch {
        fn verify(&self, n: Option<&Value>) -> Value {
            if self.0.load(Ordering::SeqCst) {
                Permit.verify(n)
            } else {
                BlockedContainment.verify(n)
            }
        }
    }

    #[test]
    fn closing_gate_destroys_window_and_blocks_collect() {
        let dir = tempfile::tempdir().unwrap();
        let open = Arc::new(AtomicBool::new(true));
        let spy = Arc::new(Spy {
            page: Mutex::new(START.into()),
            result: Mutex::new(Some(json!({"identity":"","rows":[]}))),
            ..Spy::default()
        });
        let (b, ui) = build(dir.path(), Box::new(Switch(open.clone())), Box::new(spy));
        b.handle(&json!({"cmd":"billing_open","id":"a1"}));
        let w = b.windows.lock().values().next().unwrap().clone();
        open.store(false, Ordering::SeqCst);
        b.handle(&json!({"cmd":"billing_collect","id":"a1"}));
        let last = drain(&ui).pop().unwrap();
        assert_eq!(last["status"], "blocked");
        assert!(w.is_destroyed() && b.windows.lock().is_empty());
    }

    /// billing_regression.mjs:101-102: the page moved while collecting.
    #[test]
    fn page_change_during_collection_is_unknown() {
        struct Mover(FakeView);
        impl WebView for Mover {
            fn url(&self) -> String {
                self.0.url()
            }
            fn is_destroyed(&self) -> bool {
                self.0.is_destroyed()
            }
            fn destroy(&self) {
                self.0.destroy()
            }
            fn load(&self, u: &str) -> bool {
                self.0.load(u)
            }
            fn collect(&self, _: Kind) -> Option<Value> {
                self.0.load("https://claude.ai/other");
                Some(json!({"identity":"person@example.test","rows":[]}))
            }
        }
        struct L;
        impl Launcher for L {
            fn prepare(&self, _: &LaunchSpec) -> bool {
                true
            }
            fn create(&self, _: &LaunchSpec) -> Option<Arc<dyn WebView>> {
                Some(Arc::new(Mover(FakeView {
                    url: Mutex::new(START.into()),
                    dead: AtomicBool::new(false),
                    result: None,
                })))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (b, ui) = build(dir.path(), Box::new(Permit), Box::new(L));
        b.handle(&json!({"cmd":"billing_open","id":"a1"}));
        b.handle(&json!({"cmd":"billing_collect","id":"a1"}));
        assert_eq!(
            drain(&ui).pop().unwrap()["reason"],
            "page changed during collection"
        );
    }
}
