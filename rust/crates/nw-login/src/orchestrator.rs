//! Sidecar login orchestration: single slot, gate, cancel, duplicate and
//! account-mismatch refusal, unconditional teardown, save-retry schedule.
//! Port of sidecar.py:1681-2388 (`isolated_login`, `ai_login_cancel`,
//! `_login_gate`, `_start_save_retry`, `_retry_save_later`,
//! `_default_login_label`). The Python duck-typed role binding
//! (`_LOGIN_ROLES`/`_takes`/`_wait_result`) collapses to the typed
//! [`LoginApi`] trait.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;

use crate::sandbox::{AccountStatus, Sandbox, SandboxManager, Ticker, WaitOutcome};

/// sidecar.py:1703 — one `wait` slice.
pub const LOGIN_SLICE: f64 = 5.0;
/// sidecar.py:2165 — floor on the whole wait.
pub const LOGIN_WAIT_FLOOR: f64 = 10.0;
/// sidecar.py:2302 — 2,5,15,30,60,120 then 11×300 s (~1 h).
pub const SAVE_RETRY_DELAYS: [f64; 17] = [
    2.0, 5.0, 15.0, 30.0, 60.0, 120.0, 300.0, 300.0, 300.0, 300.0, 300.0, 300.0, 300.0, 300.0,
    300.0, 300.0, 300.0,
];
/// core.py:3856.
pub const AI_UNSAVED_DEFAULT: &str = "credential not saved";

/// sidecar.py:1895-1898.
pub fn duplicate_msg(name: &str) -> String {
    format!(
        "This is the same account you are already signed in as{}. Sign out in your browser, or open a private/incognito window, before signing in with the other email address.",
        paren(name)
    )
}
/// sidecar.py:1905-1909.
pub fn wrong_account_msg(name: &str) -> String {
    format!(
        "That sign-in came back as a different account{}, not this one, so nothing was changed. Sign out in your browser, or open a private/incognito window, then sign in with this account's own email address.",
        paren(name)
    )
}
fn paren(name: &str) -> String {
    if name.is_empty() {
        String::new()
    } else {
        format!(" ({name})")
    }
}

/// One `ai_accounts` envelope beat (sidecar.py:1753-1763, 1912-1923).
/// Never carries token material.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AccountsEvent {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolated: Option<bool>,
}
impl AccountsEvent {
    pub fn err(e: impl Into<String>) -> Self {
        Self {
            err: Some(e.into()),
            ..Default::default()
        }
    }
    pub fn note(n: impl Into<String>) -> Self {
        Self {
            note: Some(n.into()),
            ..Default::default()
        }
    }
    fn progress(stage: &str, note: &str, provider: &str, isolated: bool) -> Self {
        Self {
            note: Some(note.into()),
            status: Some("login".into()),
            stage: Some(stage.into()),
            provider: Some(provider.into()),
            isolated: isolated.then_some(true),
            ..Default::default()
        }
    }
    fn refused(stage: &str, message: String, provider: &str) -> Self {
        Self {
            err: Some(message),
            note: Some(stage.into()),
            status: Some("refused".into()),
            stage: Some(stage.into()),
            provider: Some(provider.into()),
            ..Default::default()
        }
    }
}

/// Vault write failure, by kind (the Python exception classes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// `VaultNotSavedError` — nothing persisted, retry is safe.
    NotSaved,
    /// `core._vault_refusal(exc)` returned this reason — final.
    Refused(String),
    /// Anything else; carries only the error TYPE name (sidecar.py:2279-2281).
    Other(String),
}

/// Everything the orchestrator needs from the sidecar/vault/geo side.
pub trait LoginHost: Send + Sync {
    fn emit(&self, ev: AccountsEvent);
    /// `core.ai_vault_ready()`.
    fn vault_ready(&self) -> bool;
    /// `core.AI_LATCH` — `Some(reason)` when blocked ("" = no reason given).
    fn latch(&self) -> Option<String>;
    /// `core.geo_verdict(ip, code, force=True)` → (ok, cc, why); Err = the
    /// exception TYPE name.
    fn geo_verdict(&self) -> Result<(bool, String, String), String>;
    /// The same while a sign-in runs; may answer from a recent check.
    fn geo_recheck(&self) -> Result<(bool, String, String), String> {
        self.geo_verdict()
    }
    /// `core.ai_provider_login_error(pid)` — non-empty = refuse.
    fn provider_login_error(&self, pid: &str) -> Result<String, String>;
    fn get_account(&self, id: &str) -> Result<Option<Value>, String>;
    fn list_accounts(&self) -> Result<Vec<Value>, String>;
    /// `_capture_identity(pid, cred, cred_path)`.
    fn capture_identity(
        &self,
        pid: &str,
        cred: Value,
        cred_path: Option<&std::path::Path>,
    ) -> Value;
    /// `_fp_candidates(pid, cred, cred_path)`.
    fn fp_candidates(
        &self,
        pid: &str,
        cred: &Value,
        cred_path: Option<&std::path::Path>,
    ) -> Vec<String>;
    /// `True` only once read back off disk.
    fn update_cred(&self, id: &str, cred: &Value) -> Result<bool, VaultError>;
    fn add_account(&self, pid: &str, label: &str, cred: &Value) -> Result<(), VaultError>;
    /// `core._default_label(pid)`; `None` = it failed.
    fn default_label(&self, pid: &str) -> Option<String>;
    /// `_ai_now.set()` — poll quotas now.
    fn refresh_now(&self);
    /// `emit("error", where=..., err=<type name>)`.
    fn emit_error(&self, where_: &str, err: &str);
    /// `_save_retry_sleep` (patched in tests).
    fn retry_sleep(&self, secs: f64);
}

/// The sandbox operations, by role (sidecar.py:1681-1696).
pub trait LoginApi: Send + Sync + 'static {
    type Handle: Send + Sync + 'static;
    fn supported(&self, pid: &str) -> Result<bool, String>;
    fn create(&self, pid: &str) -> Result<Self::Handle, String>;
    fn launch(&self, pid: &str, h: &Self::Handle) -> Result<(), String>;
    fn wait(&self, h: &Self::Handle, timeout: f64, abort: &dyn Fn() -> bool) -> WaitOutcome;
    /// `_kill_proc_tree` on cancel. Never fails.
    fn kill(&self, h: &Self::Handle);
    fn teardown(&self, h: &Self::Handle) -> Result<(), String>;
    /// (duplicate, matching id). Err/unknown = not duplicate (sidecar.py:1825-1878).
    fn duplicate(&self, pid: &str, cred: &Value, accounts: &[Value]) -> (bool, String);
    fn dir(&self, h: &Self::Handle) -> String;
    fn cred_path(&self, h: &Self::Handle) -> Option<PathBuf>;
}

/// The production binding onto [`SandboxManager`].
impl LoginApi for Arc<SandboxManager> {
    type Handle = Arc<Sandbox>;
    fn supported(&self, pid: &str) -> Result<bool, String> {
        Ok(self.isolated_login_supported(pid))
    }
    fn create(&self, pid: &str) -> Result<Arc<Sandbox>, String> {
        self.create_sandbox(pid)
    }
    fn launch(&self, pid: &str, h: &Arc<Sandbox>) -> Result<(), String> {
        self.launch_login(pid, h, None, true)
    }
    fn wait(&self, h: &Arc<Sandbox>, timeout: f64, abort: &dyn Fn() -> bool) -> WaitOutcome {
        self.wait_for_cred(h, timeout, crate::LOGIN_POLL, abort)
    }
    fn kill(&self, h: &Arc<Sandbox>) {
        self.kill_login(h);
    }
    fn teardown(&self, h: &Arc<Sandbox>) -> Result<(), String> {
        self.destroy_sandbox(h);
        Ok(())
    }
    fn duplicate(&self, pid: &str, cred: &Value, accounts: &[Value]) -> (bool, String) {
        let c = self.classify_account(pid, cred, accounts);
        match c.status {
            AccountStatus::Duplicate => (true, c.account_id.unwrap_or_default()),
            _ => (false, String::new()),
        }
    }
    fn dir(&self, h: &Arc<Sandbox>) -> String {
        h.dir.to_string_lossy().into_owned()
    }
    fn cred_path(&self, h: &Arc<Sandbox>) -> Option<PathBuf> {
        Some(h.cred_path.clone())
    }
}

/// sidecar.py:1812-1822.
pub fn is_timeout(reason: &str) -> bool {
    let low = reason.to_lowercase();
    low.contains("timeout")
        || low.contains("timed out")
        || low.contains("pending")
        || low.contains("waiting")
        || low.is_empty()
        || low == "none"
}

/// sidecar.py:2027-2051 — "" when the sign-in may proceed.
pub fn login_gate(host: &dyn LoginHost, where_: &str) -> String {
    if !host.vault_ready() {
        return format!("account vault unavailable ({where_})");
    }
    if let Some(r) = host.latch() {
        return if r.is_empty() { "blocked".into() } else { r };
    }
    match host.geo_verdict() {
        Err(t) => format!("geo check failed ({t})"),
        Ok((false, cc, _)) if cc == "IR" => "VPN required".into(),
        Ok((false, _, why)) => format!("VPN required ({why})"),
        Ok(_) => String::new(),
    }
}

struct Slot<H> {
    busy: bool,
    cancel: Option<Arc<AtomicBool>>,
    handle: Option<Arc<H>>,
}

/// One per sidecar: the single login slot plus the bound seams.
pub struct LoginOrchestrator<A: LoginApi> {
    pub api: Arc<A>,
    pub host: Arc<dyn LoginHost>,
    pub ticker: Arc<dyn Ticker>,
    /// `core.AI_LOGIN_WAIT` (300).
    pub login_wait: f64,
    /// `_SAVE_RETRY_DELAYS`; tests shorten it.
    pub save_retry_delays: Vec<f64>,
    slot: Mutex<Slot<A::Handle>>,
    retries: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl<A: LoginApi> LoginOrchestrator<A> {
    pub fn new(api: Arc<A>, host: Arc<dyn LoginHost>, ticker: Arc<dyn Ticker>) -> Self {
        Self {
            api,
            host,
            ticker,
            login_wait: crate::LOGIN_WAIT,
            save_retry_delays: SAVE_RETRY_DELAYS.to_vec(),
            slot: Mutex::new(Slot {
                busy: false,
                cancel: None,
                handle: None,
            }),
            retries: Mutex::new(Vec::new()),
        }
    }

    pub fn busy(&self) -> bool {
        self.slot.lock().busy
    }

    fn claim(&self) -> Option<Arc<AtomicBool>> {
        let mut s = self.slot.lock();
        if s.busy {
            return None;
        }
        let ev = Arc::new(AtomicBool::new(false));
        *s = Slot {
            busy: true,
            cancel: Some(ev.clone()),
            handle: None,
        };
        Some(ev)
    }
    fn release(&self) {
        *self.slot.lock() = Slot {
            busy: false,
            cancel: None,
            handle: None,
        };
    }

    /// sidecar.py:2371-2387.
    pub fn cancel(&self) {
        let (ev, h) = {
            let s = self.slot.lock();
            if !s.busy {
                drop(s);
                self.host.emit(AccountsEvent::err("no sign-in is running"));
                return;
            }
            (s.cancel.clone(), s.handle.clone())
        };
        if let Some(ev) = ev {
            ev.store(true, Ordering::SeqCst);
        }
        if let Some(h) = h {
            self.api.kill(&h);
        }
        self.host.emit(AccountsEvent::progress(
            "cancelling",
            "cancelling the sign-in",
            "",
            false,
        ));
    }

    /// sidecar.py:2353-2368.
    pub fn default_login_label(&self, pid: &str) -> String {
        if let Some(l) = self.host.default_label(pid) {
            return l;
        }
        let n = 1 + self
            .host
            .list_accounts()
            .map(|a| {
                a.iter()
                    .filter(|x| x.get("provider").and_then(Value::as_str) == Some(pid))
                    .count()
            })
            .unwrap_or(0);
        format!("{} {}", if pid.is_empty() { "account" } else { pid }, n)
    }

    /// sidecar.py:1926-1956.
    fn fp_owners(
        &self,
        pid: &str,
        cred: &Value,
        accounts: &[Value],
        cred_path: Option<&std::path::Path>,
    ) -> Vec<String> {
        let cands = self.host.fp_candidates(pid, cred, cred_path);
        if cands.is_empty() {
            return vec![];
        }
        let mut owners: Vec<String> = Vec::new();
        for acct in accounts {
            if acct.get("provider").and_then(Value::as_str) != Some(pid) {
                continue;
            }
            let other =
                self.host
                    .fp_candidates(pid, acct.get("cred").unwrap_or(&Value::Null), None);
            if other.iter().any(|o| cands.contains(o)) {
                let aid = id_str(acct.get("id"));
                if !aid.is_empty() && !owners.contains(&aid) {
                    owners.push(aid);
                }
            }
        }
        owners
    }

    /// sidecar.py:1959-1988 — the OTHER row this cred provably belongs to.
    #[allow(clippy::too_many_arguments)]
    fn reauth_conflict(
        &self,
        dup: bool,
        dup_id: &str,
        pid: &str,
        cred: &Value,
        accounts: &[Value],
        account_id: &str,
        cred_path: Option<&std::path::Path>,
    ) -> String {
        let mut owners = self.fp_owners(pid, cred, accounts, cred_path);
        if dup && !dup_id.is_empty() && !owners.iter().any(|o| o == dup_id) {
            owners.push(dup_id.to_string());
        }
        owners
            .into_iter()
            .find(|o| !o.is_empty() && o != account_id)
            .unwrap_or_default()
    }

    /// sidecar.py:2074-2297. Blocking; the caller puts it on its own thread.
    pub fn isolated_login(self: &Arc<Self>, provider: &str, label: &str, account_id: Option<&str>) {
        let account_id = account_id.filter(|a| !a.is_empty());
        let what = if account_id.is_some() { "login" } else { "add" };
        let Some(cancel) = self.claim() else {
            self.host.emit(AccountsEvent::err(
                "a sign-in is already running; finish or cancel it first",
            ));
            return;
        };
        let mut handle: Option<Arc<A::Handle>> = None;
        let mut keep_box = false;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.login_body(
                provider,
                label,
                account_id,
                what,
                &cancel,
                &mut handle,
                &mut keep_box,
            )
        }));
        if r.is_err() {
            self.host.emit(AccountsEvent::err("login failed"));
        }
        // sidecar.py:2287-2297 — unconditional teardown.
        if let Some(h) = &handle
            && !keep_box
            && let Err(e) = self.api.teardown(h)
        {
            self.host.emit_error("ai_login_teardown", &e);
        }
        self.release();
    }

    #[allow(clippy::too_many_arguments)]
    fn login_body(
        &self,
        provider: &str,
        label: &str,
        account_id: Option<&str>,
        what: &str,
        cancel: &Arc<AtomicBool>,
        handle: &mut Option<Arc<A::Handle>>,
        keep_box: &mut bool,
    ) {
        let host = &*self.host;
        let why = login_gate(host, what);
        if !why.is_empty() {
            host.emit(AccountsEvent::err(why));
            return;
        }
        let mut provider = provider.to_string();
        if let Some(aid) = account_id {
            let acct = match host.get_account(aid) {
                Ok(a) => a,
                Err(e) => {
                    host.emit_error("ai_account_login", &e);
                    None
                }
            };
            let Some(acct) = acct.filter(|a| a.as_object().is_some_and(|m| !m.is_empty())) else {
                host.emit(AccountsEvent::err("no such account"));
                return;
            };
            if let Some(p) = acct
                .get("provider")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
            {
                provider = p.to_string();
            }
        }
        let pid = provider.trim().to_string();
        let bad = host.provider_login_error(&pid).unwrap_or_else(|e| {
            if e.is_empty() {
                "provider check failed".into()
            } else {
                e
            }
        });
        if !bad.is_empty() {
            host.emit(AccountsEvent::err(bad));
            return;
        }
        match self.api.supported(&pid) {
            Err(t) => {
                host.emit(AccountsEvent::err(format!(
                    "isolated login not available ({t})"
                )));
                return;
            }
            Ok(false) => {
                host.emit(AccountsEvent::err(format!(
                    "isolated login not available for {pid}"
                )));
                return;
            }
            Ok(true) => {}
        }
        let h = match self.api.create(&pid) {
            Ok(h) => Arc::new(h),
            Err(e) => {
                host.emit(AccountsEvent::err(format!(
                    "sandbox could not be created ({e})"
                )));
                return;
            }
        };
        *handle = Some(h.clone());
        host.emit(AccountsEvent::progress(
            "sandbox",
            "isolated sign-in prepared",
            &pid,
            true,
        ));
        if let Err(e) = self.api.launch(&pid, &h) {
            host.emit(AccountsEvent::err(format!(
                "login could not be launched ({e})"
            )));
            return;
        }
        self.slot.lock().handle = Some(h.clone());
        host.emit(AccountsEvent::progress(
            "console",
            "a sign-in window is open: complete the sign-in there, then come back",
            &pid,
            true,
        ));

        let mut cred: Option<Value> = None;
        let mut reason = String::from("login not completed");
        let t = &self.ticker;
        let deadline = t.now() + self.login_wait.max(LOGIN_WAIT_FLOOR);
        let abort = || cancel.load(Ordering::SeqCst);
        let mut unsure = 0;
        while t.now() < deadline && !abort() {
            let slice = LOGIN_SLICE.min((deadline - t.now()).max(1.0));
            match self.api.wait(&h, slice, &abort) {
                WaitOutcome::Ok(c) => {
                    cred = Some(c.0);
                    break;
                }
                WaitOutcome::Failed(r) => {
                    if !is_timeout(&r) {
                        reason = r;
                        break;
                    }
                    reason = "login timed out".into();
                }
            }
            // The sign-in program has its own network access, so it must not
            // outlive the VPN. One unclear check may be a hiccup, two are not.
            unsure = match host.geo_recheck() {
                Ok((true, _, _)) => 0,
                Ok((_, cc, _)) if cc == "IR" => 2,
                _ => unsure + 1,
            };
            if unsure >= 2 {
                self.api.kill(&h);
                host.emit(AccountsEvent::err("VPN required: the sign-in was stopped"));
                return;
            }
        }
        if abort() {
            host.emit(AccountsEvent::err("sign-in cancelled"));
            return;
        }
        let Some(cred) = cred.filter(|c| c.as_object().is_some_and(|m| !m.is_empty())) else {
            host.emit(AccountsEvent::err(if reason.is_empty() {
                "login not completed".into()
            } else {
                reason
            }));
            return;
        };
        let known = host.list_accounts().unwrap_or_default();
        let cred_path = self.api.cred_path(&h);
        let cred = host.capture_identity(&pid, cred, cred_path.as_deref());
        let (dup, dup_id) = self.api.duplicate(&pid, &cred, &known);
        if let Some(aid) = account_id {
            let other =
                self.reauth_conflict(dup, &dup_id, &pid, &cred, &known, aid, cred_path.as_deref());
            if !other.is_empty() {
                let name = account_label(&known, &other);
                host.emit(AccountsEvent::refused(
                    "account-mismatch",
                    wrong_account_msg(&name),
                    &pid,
                ));
                return;
            }
        } else {
            let owners = self.fp_owners(&pid, &cred, &known, cred_path.as_deref());
            if dup || !owners.is_empty() {
                let which = if !dup_id.is_empty() {
                    dup_id.clone()
                } else {
                    owners.first().cloned().unwrap_or_default()
                };
                let name = account_label(&known, &which);
                host.emit(AccountsEvent::refused(
                    "duplicate",
                    duplicate_msg(&name),
                    &pid,
                ));
                return;
            }
        }

        let shown = if account_id.is_some() {
            String::new()
        } else if label.is_empty() {
            self.default_login_label(&pid)
        } else {
            label.to_string()
        };
        let res = match account_id {
            Some(aid) => match host.update_cred(aid, &cred) {
                Ok(true) => Ok("account re-authenticated"),
                Ok(false) => Err(VaultError::NotSaved),
                Err(e) => Err(e),
            },
            None => host
                .add_account(&pid, &shown, &cred)
                .map(|_| "account added"),
        };
        match res {
            Ok(note) => {
                host.emit(AccountsEvent::note(note));
                host.refresh_now();
            }
            Err(VaultError::NotSaved) => {
                *keep_box = true;
                self.start_save_retry(pid, shown, account_id.map(String::from), cred, h);
            }
            Err(VaultError::Refused(r)) => host.emit(AccountsEvent::err(r)),
            Err(VaultError::Other(t)) => {
                host.emit(AccountsEvent::err(format!("vault write failed ({t})")))
            }
        }
    }

    /// sidecar.py:2306-2316.
    fn start_save_retry(
        &self,
        pid: String,
        shown: String,
        account_id: Option<String>,
        cred: Value,
        h: Arc<A::Handle>,
    ) {
        self.host.emit(AccountsEvent::err(format!(
            "{AI_UNSAVED_DEFAULT}; retrying, sign-in kept at {}",
            self.api.dir(&h)
        )));
        let api = self.api.clone();
        let host = self.host.clone();
        let delays = self.save_retry_delays.clone();
        let jh = std::thread::Builder::new()
            .name("ai-save-retry".into())
            .spawn(move || {
                retry_save_later(
                    &*api,
                    &*host,
                    &delays,
                    &pid,
                    &shown,
                    account_id.as_deref(),
                    &cred,
                    &h,
                )
            })
            .ok();
        if let Some(j) = jh {
            self.retries.lock().push(j);
        }
    }

    /// Test/shutdown helper: wait for background save retries.
    pub fn join_retries(&self) {
        let hs: Vec<_> = self.retries.lock().drain(..).collect();
        for h in hs {
            let _ = h.join();
        }
    }
}

/// sidecar.py:2319-2350.
#[allow(clippy::too_many_arguments)]
pub fn retry_save_later<A: LoginApi>(
    api: &A,
    host: &dyn LoginHost,
    delays: &[f64],
    pid: &str,
    shown: &str,
    account_id: Option<&str>,
    cred: &Value,
    h: &A::Handle,
) {
    for &d in delays {
        host.retry_sleep(d);
        let ok = match account_id {
            Some(aid) => host.update_cred(aid, cred),
            None => host.add_account(pid, shown, cred).map(|_| true),
        };
        let ok = match ok {
            Ok(v) => v,
            Err(VaultError::Refused(r)) => {
                host.emit(AccountsEvent::err(r));
                return;
            }
            Err(_) => false,
        };
        if ok {
            host.emit(AccountsEvent::note(if account_id.is_some() {
                "account re-authenticated"
            } else {
                "account added"
            }));
            host.refresh_now();
            if let Err(e) = api.teardown(h) {
                host.emit_error("ai_login_teardown", &e);
            }
            return;
        }
    }
    host.emit(AccountsEvent::err(format!(
        "{AI_UNSAVED_DEFAULT}; retries exhausted, sign-in kept at {} until the widget exits",
        api.dir(h)
    )));
}

fn id_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// sidecar.py:1881-1888.
fn account_label(accounts: &[Value], aid: &str) -> String {
    for a in accounts {
        if id_str(a.get("id")) == aid {
            let s = |k: &str| {
                a.get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            };
            return s("label").or_else(|| s("provider")).unwrap_or_default();
        }
    }
    String::new()
}
