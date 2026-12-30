//! Sidecar orchestration rows: k1_login_open_regression.py (login gate +
//! refusal rows), account_save_failure_regression.py (save-retry rows), and
//! the single-slot / cancel / duplicate / account-mismatch rules of
//! sidecar.py:2074-2387, all against fakes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use nw_login::orchestrator::*;
use nw_login::sandbox::{Ticker, WaitOutcome};
use parking_lot::Mutex;
use serde_json::{Value, json};

#[derive(Default)]
struct Clock(AtomicU64);
impl Ticker for Clock {
    fn now(&self) -> f64 {
        self.0.load(Ordering::SeqCst) as f64 / 1000.0
    }
    fn sleep(&self, s: f64) {
        self.0.fetch_add((s * 1000.0) as u64, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Wait {
    Cred(Value),
    Timeout,
    Fail(&'static str),
    /// Blocks until `go` is set (lets a test hold the slot).
    Block,
}

struct FakeApi {
    log: Mutex<Vec<String>>,
    wait: Mutex<Wait>,
    supported: Result<bool, String>,
    dup: (bool, String),
    go: AtomicBool,
    killed: AtomicUsize,
}
impl FakeApi {
    fn new(wait: Wait) -> Self {
        Self {
            log: Mutex::new(vec![]),
            wait: Mutex::new(wait),
            supported: Ok(true),
            dup: (false, String::new()),
            go: AtomicBool::new(false),
            killed: AtomicUsize::new(0),
        }
    }
    fn torn(&self) -> usize {
        self.log.lock().iter().filter(|l| *l == "teardown").count()
    }
}
impl LoginApi for FakeApi {
    type Handle = PathBuf;
    fn supported(&self, _: &str) -> Result<bool, String> {
        self.supported.clone()
    }
    fn create(&self, pid: &str) -> Result<PathBuf, String> {
        self.log.lock().push(format!("create {pid}"));
        Ok(PathBuf::from(format!("/tmp/ailogin-{pid}-x")))
    }
    fn launch(&self, _: &str, _: &PathBuf) -> Result<(), String> {
        self.log.lock().push("launch".into());
        Ok(())
    }
    fn wait(&self, _: &PathBuf, timeout: f64, abort: &dyn Fn() -> bool) -> WaitOutcome {
        let w = self.wait.lock().clone();
        match w {
            Wait::Cred(c) => WaitOutcome::Ok(nw_login::sandbox::Cred(c)),
            Wait::Timeout => WaitOutcome::Failed(format!("timeout after {}s", timeout as i64)),
            Wait::Fail(r) => WaitOutcome::Failed(r.into()),
            Wait::Block => {
                while !self.go.load(Ordering::SeqCst) && !abort() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                WaitOutcome::Failed(if abort() {
                    "aborted".into()
                } else {
                    "cli-error: exit 1".into()
                })
            }
        }
    }
    fn kill(&self, _: &PathBuf) {
        self.killed.fetch_add(1, Ordering::SeqCst);
    }
    fn teardown(&self, _: &PathBuf) -> Result<(), String> {
        self.log.lock().push("teardown".into());
        Ok(())
    }
    fn duplicate(&self, _: &str, _: &Value, _: &[Value]) -> (bool, String) {
        self.dup.clone()
    }
    fn dir(&self, h: &PathBuf) -> String {
        h.to_string_lossy().into_owned()
    }
    fn cred_path(&self, h: &PathBuf) -> Option<PathBuf> {
        Some(h.join("auth.json"))
    }
}

type Geo = Result<(bool, String, String), String>;

struct FakeHost {
    events: Mutex<Vec<AccountsEvent>>,
    geo: Mutex<Geo>,
    /// Scripted rechecks, consumed front first; empty = `geo`.
    rechecks: Mutex<Vec<Geo>>,
    vault_ready: bool,
    latch: Option<String>,
    accounts: Mutex<Vec<Value>>,
    /// Scripted add/update results, consumed front first; empty = Ok(true).
    saves: Mutex<Vec<Result<bool, VaultError>>>,
    attempts: AtomicUsize,
    sleeps: Mutex<Vec<f64>>,
    refreshed: AtomicUsize,
    prov_err: String,
}
impl Default for FakeHost {
    fn default() -> Self {
        Self {
            events: Mutex::new(vec![]),
            geo: Mutex::new(Ok((true, "DE".into(), String::new()))),
            rechecks: Mutex::new(vec![]),
            vault_ready: true,
            latch: None,
            accounts: Mutex::new(vec![]),
            saves: Mutex::new(vec![]),
            attempts: AtomicUsize::new(0),
            sleeps: Mutex::new(vec![]),
            refreshed: AtomicUsize::new(0),
            prov_err: String::new(),
        }
    }
}
impl FakeHost {
    fn errs(&self) -> Vec<String> {
        self.events
            .lock()
            .iter()
            .filter_map(|e| e.err.clone())
            .collect()
    }
    fn notes(&self) -> Vec<String> {
        self.events
            .lock()
            .iter()
            .filter_map(|e| e.note.clone())
            .collect()
    }
    fn stages(&self) -> Vec<String> {
        self.events
            .lock()
            .iter()
            .filter_map(|e| e.stage.clone())
            .collect()
    }
    fn next_save(&self) -> Result<bool, VaultError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let mut s = self.saves.lock();
        if s.is_empty() { Ok(true) } else { s.remove(0) }
    }
}
fn fp(cred: &Value) -> Vec<String> {
    cred.pointer("/tokens/account_id")
        .and_then(Value::as_str)
        .map(|s| vec![s.to_string()])
        .unwrap_or_default()
}
impl LoginHost for FakeHost {
    fn emit(&self, ev: AccountsEvent) {
        self.events.lock().push(ev);
    }
    fn vault_ready(&self) -> bool {
        self.vault_ready
    }
    fn latch(&self) -> Option<String> {
        self.latch.clone()
    }
    fn geo_verdict(&self) -> Result<(bool, String, String), String> {
        self.geo.lock().clone()
    }
    fn geo_recheck(&self) -> Result<(bool, String, String), String> {
        let mut r = self.rechecks.lock();
        if r.is_empty() {
            self.geo_verdict()
        } else {
            r.remove(0)
        }
    }
    fn provider_login_error(&self, _: &str) -> Result<String, String> {
        Ok(self.prov_err.clone())
    }
    fn get_account(&self, id: &str) -> Result<Option<Value>, String> {
        Ok(self.accounts.lock().iter().find(|a| a["id"] == id).cloned())
    }
    fn list_accounts(&self) -> Result<Vec<Value>, String> {
        Ok(self.accounts.lock().clone())
    }
    fn capture_identity(&self, _: &str, cred: Value, _: Option<&Path>) -> Value {
        cred
    }
    fn fp_candidates(&self, _: &str, cred: &Value, _: Option<&Path>) -> Vec<String> {
        fp(cred)
    }
    fn update_cred(&self, _: &str, _: &Value) -> Result<bool, VaultError> {
        self.next_save()
    }
    fn add_account(&self, _: &str, _: &str, _: &Value) -> Result<(), VaultError> {
        self.next_save().and_then(|ok| {
            if ok {
                Ok(())
            } else {
                Err(VaultError::NotSaved)
            }
        })
    }
    fn default_label(&self, pid: &str) -> Option<String> {
        Some(format!("{pid} 1"))
    }
    fn refresh_now(&self) {
        self.refreshed.fetch_add(1, Ordering::SeqCst);
    }
    fn emit_error(&self, _: &str, _: &str) {}
    fn retry_sleep(&self, s: f64) {
        self.sleeps.lock().push(s);
    }
}

fn cred(acct: &str) -> Value {
    json!({"tokens": {"account_id": acct, "refresh_token": "FAKE-SECRET-DO_NOT_LOG"}})
}

fn orch(
    api: FakeApi,
    host: FakeHost,
) -> (Arc<LoginOrchestrator<FakeApi>>, Arc<FakeApi>, Arc<FakeHost>) {
    let api = Arc::new(api);
    let host = Arc::new(host);
    let o = Arc::new(LoginOrchestrator::new(
        api.clone(),
        host.clone(),
        Arc::new(Clock::default()),
    ));
    (o, api, host)
}

fn no_secret(h: &FakeHost) {
    assert!(!format!("{:?}", h.events.lock()).contains("DO_NOT_LOG"));
}

// ---------------------------------------------------------------- k1 rows

// k1: gate passes with forced geo; any refusal reason blocks; IR wording
#[test]
fn k1_login_gate_reasons() {
    let h = FakeHost::default();
    assert_eq!(login_gate(&h, "add"), "");
    *h.geo.lock() = Ok((false, "IR".into(), "country restriction".into()));
    assert_eq!(login_gate(&h, "add"), "VPN required");
    *h.geo.lock() = Ok((false, "XX".into(), "country restriction".into()));
    assert_eq!(login_gate(&h, "add"), "VPN required (country restriction)");
    *h.geo.lock() = Err("OSError".into());
    assert_eq!(login_gate(&h, "add"), "geo check failed (OSError)");
    let h2 = FakeHost {
        vault_ready: false,
        ..Default::default()
    };
    assert_eq!(
        login_gate(&h2, "login"),
        "account vault unavailable (login)"
    );
    let h3 = FakeHost {
        latch: Some(String::new()),
        ..Default::default()
    };
    assert_eq!(login_gate(&h3, "add"), "blocked");
}

// k1: a refused gate never creates a sandbox, launches or waits; add and
// re-login both refuse with exactly one err each, no secret in events
#[test]
fn k1_refused_gate_touches_nothing() {
    let h = FakeHost {
        latch: Some("geo blocked".into()),
        ..Default::default()
    };
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    o.isolated_login("claude", "", None);
    o.isolated_login("claude", "", Some("1"));
    assert_eq!(host.events.lock().len(), 2);
    assert!(
        host.events
            .lock()
            .iter()
            .all(|e| e.err.as_deref() == Some("geo blocked"))
    );
    assert!(api.log.lock().is_empty());
    assert!(!o.busy());
    no_secret(&host);
}

// ------------------------------------------------------- orchestration rows

#[test]
fn o01_add_happy_path_stages_and_teardown() {
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), FakeHost::default());
    o.isolated_login("codex", "", None);
    assert_eq!(host.stages(), vec!["sandbox", "console"]);
    assert_eq!(host.notes().last().unwrap(), "account added");
    assert_eq!(api.torn(), 1);
    assert_eq!(host.refreshed.load(Ordering::SeqCst), 1);
    assert!(!o.busy());
    no_secret(&host);
}

#[test]
fn o02_single_slot_refuses_a_second_login() {
    let (o, api, host) = orch(FakeApi::new(Wait::Block), FakeHost::default());
    let o2 = o.clone();
    let t = std::thread::spawn(move || o2.isolated_login("codex", "", None));
    while !o.busy() || !api.log.lock().contains(&"launch".to_string()) {
        std::thread::yield_now();
    }
    o.isolated_login("claude", "", None);
    assert!(
        host.errs()
            .contains(&"a sign-in is already running; finish or cancel it first".to_string())
    );
    api.go.store(true, Ordering::SeqCst);
    t.join().unwrap();
    assert!(!o.busy());
    assert_eq!(api.torn(), 1);
}

#[test]
fn o03_cancel_with_nothing_running() {
    let (o, _api, host) = orch(FakeApi::new(Wait::Timeout), FakeHost::default());
    o.cancel();
    assert_eq!(host.errs(), vec!["no sign-in is running"]);
}

#[test]
fn o04_cancel_kills_tree_reports_and_tears_down() {
    let (o, api, host) = orch(FakeApi::new(Wait::Block), FakeHost::default());
    let o2 = o.clone();
    let t = std::thread::spawn(move || o2.isolated_login("codex", "", None));
    while !api.log.lock().contains(&"launch".to_string()) {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    o.cancel();
    t.join().unwrap();
    assert_eq!(api.killed.load(Ordering::SeqCst), 1);
    assert!(host.stages().contains(&"cancelling".to_string()));
    assert!(host.errs().contains(&"sign-in cancelled".to_string()));
    assert_eq!(api.torn(), 1);
    assert!(!o.busy());
}

#[test]
fn o05_duplicate_add_is_refused_and_torn_down() {
    let mut api = FakeApi::new(Wait::Cred(cred("a")));
    api.dup = (true, "1".into());
    let h = FakeHost::default();
    h.accounts
        .lock()
        .push(json!({"id": "1", "provider": "codex", "label": "work", "cred": cred("a")}));
    let (o, api, host) = orch(api, h);
    o.isolated_login("codex", "", None);
    let ev = host.events.lock().last().cloned().unwrap();
    assert_eq!(ev.status.as_deref(), Some("refused"));
    assert_eq!(ev.stage.as_deref(), Some("duplicate"));
    assert_eq!(ev.err.unwrap(), duplicate_msg("work"));
    assert_eq!(
        host.attempts.load(Ordering::SeqCst),
        0,
        "duplicate was saved"
    );
    assert_eq!(api.torn(), 1);
}

#[test]
fn o06_duplicate_by_fingerprint_owner_even_when_api_says_new() {
    let h = FakeHost::default();
    h.accounts
        .lock()
        .push(json!({"id": "7", "provider": "codex", "label": "", "cred": cred("a")}));
    let (o, _api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    o.isolated_login("codex", "", None);
    assert_eq!(host.stages().last().unwrap(), "duplicate");
    assert!(
        host.errs().last().unwrap().contains("(codex)"),
        "label falls back to provider"
    );
}

#[test]
fn o07_reauth_as_other_account_is_account_mismatch() {
    let h = FakeHost::default();
    h.accounts
        .lock()
        .push(json!({"id": "1", "provider": "codex", "label": "mine", "cred": cred("a")}));
    h.accounts
        .lock()
        .push(json!({"id": "2", "provider": "codex", "label": "other", "cred": cred("b")}));
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("b"))), h);
    o.isolated_login("codex", "", Some("1"));
    let ev = host.events.lock().last().cloned().unwrap();
    assert_eq!(ev.stage.as_deref(), Some("account-mismatch"));
    assert_eq!(ev.err.unwrap(), wrong_account_msg("other"));
    assert_eq!(host.attempts.load(Ordering::SeqCst), 0);
    assert_eq!(api.torn(), 1);
}

#[test]
fn o08_reauth_same_account_updates() {
    let h = FakeHost::default();
    h.accounts
        .lock()
        .push(json!({"id": "1", "provider": "codex", "label": "mine", "cred": cred("a")}));
    let mut api = FakeApi::new(Wait::Cred(cred("a")));
    api.dup = (true, "1".into()); // its own row is not a conflict
    let (o, api, host) = orch(api, h);
    o.isolated_login("whatever", "", Some("1"));
    assert_eq!(
        api.log.lock()[0],
        "create codex",
        "provider comes from the account row"
    );
    assert_eq!(host.notes().last().unwrap(), "account re-authenticated");
    assert_eq!(api.torn(), 1);
}

#[test]
fn o09_reauth_unknown_account() {
    let (o, api, host) = orch(FakeApi::new(Wait::Timeout), FakeHost::default());
    o.isolated_login("codex", "", Some("nope"));
    assert_eq!(host.errs(), vec!["no such account"]);
    assert!(api.log.lock().is_empty());
}

#[test]
fn o10_timeout_slices_until_deadline_then_reports() {
    let (o, api, host) = orch(FakeApi::new(Wait::Timeout), FakeHost::default());
    // FakeApi's Timeout does not advance the clock; give the orchestrator a
    // floor-sized wait with a clock that advances per slice instead.
    drop(o);
    let api2 = Arc::new(TickingApi(api.clone(), Arc::new(Clock::default())));
    let o = Arc::new(LoginOrchestrator::new(
        api2.clone(),
        host.clone(),
        api2.1.clone(),
    ));
    o.isolated_login("codex", "", None);
    assert_eq!(host.errs().last().unwrap(), "login timed out");
    assert_eq!(api.torn(), 1);
    let slices = api2.1.now() / LOGIN_SLICE;
    assert!(
        (59.0..=61.0).contains(&slices),
        "300 s / 5 s slices, got {slices}"
    );
}

#[test]
fn o11_cli_error_reason_passes_through() {
    let (o, api, host) = orch(
        FakeApi::new(Wait::Fail("cli-error: exit 3")),
        FakeHost::default(),
    );
    o.isolated_login("codex", "", None);
    assert_eq!(host.errs().last().unwrap(), "cli-error: exit 3");
    assert_eq!(api.torn(), 1);
}

#[test]
fn o12_unsupported_and_provider_error_refuse_before_sandbox() {
    let mut a = FakeApi::new(Wait::Timeout);
    a.supported = Ok(false);
    let (o, api, host) = orch(a, FakeHost::default());
    o.isolated_login("codex", "", None);
    assert_eq!(host.errs(), vec!["isolated login not available for codex"]);
    assert!(api.log.lock().is_empty());
    let h = FakeHost {
        prov_err: "provider disabled".into(),
        ..Default::default()
    };
    let (o, api, host) = orch(FakeApi::new(Wait::Timeout), h);
    o.isolated_login("codex", "", None);
    assert_eq!(host.errs(), vec!["provider disabled"]);
    assert!(api.log.lock().is_empty());
}

#[test]
fn o13_default_label_fallback_counts_provider_rows() {
    let h = FakeHost::default();
    h.accounts
        .lock()
        .push(json!({"id": "1", "provider": "codex"}));
    h.accounts
        .lock()
        .push(json!({"id": "2", "provider": "claude"}));
    let (o, _, _) = orch(FakeApi::new(Wait::Timeout), h);
    assert_eq!(o.default_login_label("codex"), "codex 1"); // host label wins
    assert!(
        is_timeout("timeout after 5s")
            && is_timeout("")
            && is_timeout("None")
            && !is_timeout("cancelled")
    );
}

/// Advances the shared clock by the slice length on every timeout.
struct TickingApi(Arc<FakeApi>, Arc<Clock>);
impl LoginApi for TickingApi {
    type Handle = PathBuf;
    fn supported(&self, p: &str) -> Result<bool, String> {
        self.0.supported(p)
    }
    fn create(&self, p: &str) -> Result<PathBuf, String> {
        self.0.create(p)
    }
    fn launch(&self, p: &str, h: &PathBuf) -> Result<(), String> {
        self.0.launch(p, h)
    }
    fn wait(&self, h: &PathBuf, t: f64, a: &dyn Fn() -> bool) -> WaitOutcome {
        self.1.sleep(t);
        self.0.wait(h, t, a)
    }
    fn kill(&self, h: &PathBuf) {
        self.0.kill(h)
    }
    fn teardown(&self, h: &PathBuf) -> Result<(), String> {
        self.0.teardown(h)
    }
    fn duplicate(&self, p: &str, c: &Value, a: &[Value]) -> (bool, String) {
        self.0.duplicate(p, c, a)
    }
    fn dir(&self, h: &PathBuf) -> String {
        self.0.dir(h)
    }
    fn cred_path(&self, h: &PathBuf) -> Option<PathBuf> {
        self.0.cred_path(h)
    }
}

// ------------------------------------------- account_save_failure rows

#[test]
fn r01_add_not_saved_keeps_sandbox_and_reports_retrying() {
    let h = FakeHost::default();
    h.saves.lock().extend([Ok(false)]);
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    // ponytail: `_SAVE_RETRY_DELAYS = ()` in the Python row == empty schedule here.
    let o = Arc::new({
        let mut x = Arc::try_unwrap(o).ok().unwrap();
        x.save_retry_delays = vec![];
        x
    });
    o.isolated_login("codex", "t", None);
    o.join_retries();
    assert!(!host.notes().contains(&"account added".to_string()));
    assert!(
        host.errs()
            .iter()
            .any(|e| e == "credential not saved; retrying, sign-in kept at /tmp/ailogin-codex-x")
    );
    assert_eq!(
        api.torn(),
        0,
        "sandbox destroyed although credential was not saved"
    );
    assert!(!o.busy());
}

#[test]
fn r02_add_fails_once_then_retry_saves_and_tears_down() {
    let h = FakeHost::default();
    h.saves.lock().extend([Ok(false)]);
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    o.isolated_login("codex", "t", None);
    o.join_retries();
    assert!(host.notes().contains(&"account added".to_string()));
    assert_eq!(api.torn(), 1);
    assert!(host.errs().iter().any(|e| e.contains("retrying")));
    assert_eq!(*host.sleeps.lock(), vec![2.0]);
    no_secret(&host);
}

#[test]
fn r03_relogin_update_not_saved_then_retry_saves() {
    let h = FakeHost::default();
    h.accounts
        .lock()
        .push(json!({"id": "1", "provider": "codex", "cred": cred("a")}));
    h.saves.lock().extend([Ok(false), Ok(false)]);
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    o.isolated_login("codex", "", Some("1"));
    o.join_retries();
    let notes = host.notes();
    assert!(notes.contains(&"account re-authenticated".to_string()));
    assert_eq!(api.torn(), 1);
    assert_eq!(*host.sleeps.lock(), vec![2.0, 5.0]);
    assert_eq!(host.attempts.load(Ordering::SeqCst), 3);
}

#[test]
fn r04_refusal_during_retry_stops_and_names_reason() {
    let h = FakeHost::default();
    h.saves.lock().extend([
        Ok(false),
        Err(VaultError::Refused("vault locked by policy".into())),
    ]);
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    o.isolated_login("codex", "t", None);
    o.join_retries();
    assert!(host.errs().contains(&"vault locked by policy".to_string()));
    assert_eq!(
        host.attempts.load(Ordering::SeqCst),
        2,
        "a refusal was retried"
    );
    assert_eq!(api.torn(), 0);
    assert!(!host.notes().contains(&"account added".to_string()));
}

#[test]
fn r05_retries_exhausted_keeps_sandbox_and_says_so() {
    let h = FakeHost::default();
    h.saves.lock().extend([Ok(false), Ok(false), Ok(false)]);
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    let o = Arc::new({
        let mut x = Arc::try_unwrap(o).ok().unwrap();
        x.save_retry_delays = vec![0.0, 0.0];
        x
    });
    o.isolated_login("codex", "t", None);
    o.join_retries();
    assert_eq!(*host.sleeps.lock(), vec![0.0, 0.0]);
    assert_eq!(api.torn(), 0);
    assert!(!host.notes().contains(&"account added".to_string()));
    let last = host.errs().last().cloned().unwrap();
    assert_eq!(
        last,
        "credential not saved; retries exhausted, sign-in kept at /tmp/ailogin-codex-x until the widget exits"
    );
}

#[test]
fn r06_schedule_matches_sidecar() {
    assert_eq!(
        &SAVE_RETRY_DELAYS[..6],
        &[2.0, 5.0, 15.0, 30.0, 60.0, 120.0]
    );
    assert!(SAVE_RETRY_DELAYS[6..].iter().all(|d| *d == 300.0) && SAVE_RETRY_DELAYS.len() == 17);
    assert_eq!(LOGIN_SLICE, 5.0);
    assert_eq!(LOGIN_WAIT_FLOOR, 10.0);
}

#[test]
fn r07_other_vault_error_is_final_and_named_by_type() {
    let h = FakeHost::default();
    h.saves
        .lock()
        .push(Err(VaultError::Other("PermissionError".into())));
    let (o, api, host) = orch(FakeApi::new(Wait::Cred(cred("a"))), h);
    o.isolated_login("codex", "t", None);
    assert_eq!(
        host.errs().last().unwrap(),
        "vault write failed (PermissionError)"
    );
    assert_eq!(api.torn(), 1);
}

/// The VPN drops while the sign-in window is open: the program is killed.
#[test]
fn losing_the_vpn_stops_a_running_sign_in() {
    for closed in [
        Ok((false, "IR".to_string(), "ip in Iranian range".to_string())),
        Ok((false, "?".to_string(), "geo check failed".to_string())),
        Err("OSError".to_string()),
    ] {
        let (o, api, host) = orch(FakeApi::new(Wait::Timeout), FakeHost::default());
        let o2 = o.clone();
        let t = std::thread::spawn(move || o2.isolated_login("codex", "", None));
        while !host.stages().contains(&"console".to_string()) {
            std::thread::yield_now();
        }
        assert_eq!(api.killed.load(Ordering::SeqCst), 0);
        *host.geo.lock() = closed;
        t.join().unwrap();
        assert_eq!(
            host.errs(),
            vec!["VPN required: the sign-in was stopped".to_string()]
        );
        assert_eq!(api.killed.load(Ordering::SeqCst), 1);
        assert_eq!(api.torn(), 1);
        assert_eq!(host.attempts.load(Ordering::SeqCst), 0);
        assert!(!o.busy());
    }
}

/// One unclear check at a time is a slow network, not a lost VPN.
#[test]
fn a_single_unclear_check_keeps_the_sign_in_alive() {
    let host = FakeHost::default();
    for _ in 0..20 {
        host.rechecks.lock().extend([
            Ok((false, "?".into(), "geo check failed".into())),
            Ok((true, "DE".into(), String::new())),
            Err("OSError".into()),
            Ok((true, "DE".into(), String::new())),
        ]);
    }
    let (o, api, host) = orch(FakeApi::new(Wait::Timeout), host);
    drop(o);
    let ticking = Arc::new(TickingApi(api.clone(), Arc::new(Clock::default())));
    let o = Arc::new(LoginOrchestrator::new(
        ticking.clone(),
        host.clone(),
        ticking.1.clone(),
    ));
    o.isolated_login("codex", "", None);
    assert_eq!(host.errs(), vec!["login timed out".to_string()]);
    assert_eq!(api.killed.load(Ordering::SeqCst), 0);
    assert!(host.rechecks.lock().len() < 40, "the route was rechecked");
}
