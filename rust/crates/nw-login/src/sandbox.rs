//! The sandbox handle, the live/leftover registries, launch, credential
//! polling and tear-down. Port of ailogin.py:451-1111.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use serde_json::Value;

use crate::spec::{
    LoginSettings, PathContext, ProviderSpec, create_private_dir_all, home_override_env,
    login_command, provider_env_spec, rel_parts, shlex_split, slug,
};
use crate::{EXIT_GRACE, LOGIN_POLL, LOGIN_WAIT, REMOVE_DELAY, REMOVE_TRIES, STOP_GRACE};

// ------------------------------------------------------------------ seams

/// A launched login CLI. Real impl: [`crate::proc::RealChild`] (job object).
// `()` errors mirror Popen's opaque OSError: callers only branch on ok/err.
#[allow(clippy::result_unit_err)]
pub trait ChildProc: Send {
    /// `Popen.poll()`: `None` while running, `Some(code)` once exited
    /// (`code` is `None` when the OS gives none). `Err` = handle unusable.
    fn poll(&mut self) -> Result<Option<Option<i32>>, ()>;
    /// Polite stop (`Popen.terminate`).
    fn terminate(&mut self) -> Result<(), ()>;
    /// Hard stop of the whole process tree (`Popen.kill` + job object).
    fn kill_tree(&mut self) -> Result<(), ()>;
    /// `Popen.wait(timeout)`: true when it exited within `grace` seconds.
    fn wait(&mut self, grace: f64) -> bool;
}

/// Spawns an argv (never a shell) with exactly `env`, in `cwd`.
pub trait Launcher: Send + Sync {
    fn spawn(
        &self,
        argv: &[String],
        env: &BTreeMap<String, String>,
        cwd: &Path,
        console: bool,
    ) -> std::io::Result<Box<dyn ChildProc>>;
}

/// `wsl.exe wslpath -a -u <root>` (ailogin.py:716-731). `None` = no WSL.
pub trait WslPath: Send + Sync {
    fn to_wsl(&self, root: &Path) -> Option<String>;
    /// Absolute in-distro path of a login CLI, `None` when not installed.
    fn find_cli(&self, _name: &str) -> Option<String> {
        None
    }
}

/// `aiaccounts.cred_fingerprint` — non-secret identity, `None` when the
/// shape is not recognised (ailogin.py:904-910, 1114-1133).
pub trait CredFingerprint: Send + Sync {
    fn fingerprint(&self, provider: &str, cred: &Value) -> Option<String>;
}

/// `aiproviders.provider(slug)["status"]` (ailogin.py:597-605).
pub trait ProviderStatus: Send + Sync {
    fn status(&self, provider: &str) -> Option<String>;
}

/// Monotonic time + sleep, injected so the wait loop is testable without
/// real sleeping.
pub trait Ticker: Send + Sync {
    fn now(&self) -> f64;
    fn sleep(&self, secs: f64);
}

/// Real clock.
pub struct RealTicker(std::time::Instant);
impl Default for RealTicker {
    fn default() -> Self {
        Self(std::time::Instant::now())
    }
}
impl Ticker for RealTicker {
    fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&self, secs: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs.max(0.0)));
    }
}

// ------------------------------------------------------------------ cred

/// A captured credential document. Debug/Display never show the body
/// (ailogin.py:31-33: "the credential body is not [safe to surface]").
#[derive(Clone, PartialEq)]
pub struct Cred(pub Value);
impl fmt::Debug for Cred {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cred(<redacted>)")
    }
}

// ------------------------------------------------------------------ handle

/// ailogin.py:453-496 — a disposable fake home for exactly one login.
pub struct Sandbox {
    pub provider: String,
    pub dir: PathBuf,
    /// Complete child environment (the child gets exactly this map).
    pub env: BTreeMap<String, String>,
    pub cred_path: PathBuf,
    pub config_dir: PathBuf,
    pub wsl_root: Option<String>,
    proc: Mutex<Option<Box<dyn ChildProc>>>,
    closed: AtomicBool,
    lock: Mutex<()>,
}

impl fmt::Debug for Sandbox {
    /// ailogin.py:490-492 — path and state only, never the env values.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "<Sandbox {} dir={} closed={}>",
            self.provider,
            self.dir.display(),
            self.closed()
        )
    }
}

impl Sandbox {
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
    /// Test/diagnostic: is a CLI attached?
    pub fn has_proc(&self) -> bool {
        self.proc.lock().is_some()
    }
    /// An UNREGISTERED handle at an arbitrary path — used only to prove the
    /// teardown guard refuses a forged/poisoned handle (rows s02/z04).
    #[doc(hidden)]
    pub fn detached(provider: &str, dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            provider: provider.into(),
            cred_path: dir.join("cred.json"),
            config_dir: dir.clone(),
            dir,
            env: BTreeMap::new(),
            wsl_root: None,
            proc: Mutex::new(None),
            closed: AtomicBool::new(false),
            lock: Mutex::new(()),
        })
    }
}

fn norm_key(p: &Path) -> String {
    let s = crate::spec::norm_path(p).to_string_lossy().into_owned();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// Outcome of [`SandboxManager::wait_for_cred`] (ailogin.py:914-964).
#[derive(Debug, Clone, PartialEq)]
pub enum WaitOutcome {
    Ok(Cred),
    /// Reason string, verbatim Python texts: "no sandbox", "cancelled",
    /// "cli-error: exit N", "timeout after Ns", plus "aborted" for the
    /// caller-side cancel hook (sidecar slices, see orchestrator).
    Failed(String),
}

impl WaitOutcome {
    pub fn reason(&self) -> &str {
        match self {
            WaitOutcome::Ok(_) => "ok",
            WaitOutcome::Failed(r) => r,
        }
    }
}

// ------------------------------------------------------------------ manager

/// Owns the registries (`_LIVE`, `_LEFTOVER`) and the seams. Its `Drop`
/// is the `atexit` hook (ailogin.py:538-557): hold ONE for the process
/// lifetime.
pub struct SandboxManager {
    pub ctx: PathContext,
    pub settings: LoginSettings,
    /// Base environment the child inherits before overrides
    /// (ailogin.py:664 `dict(os.environ)`).
    pub base_env: HashMap<String, String>,
    pub launcher: Arc<dyn Launcher>,
    pub wsl: Arc<dyn WslPath>,
    pub vault: Option<Arc<dyn CredFingerprint>>,
    pub providers: Option<Arc<dyn ProviderStatus>>,
    pub ticker: Arc<dyn Ticker>,
    /// Windows semantics for WSLENV and console flags (`os.name == "nt"`).
    pub windows: bool,
    live: Mutex<HashMap<String, Arc<Sandbox>>>,
    leftover: Mutex<Vec<PathBuf>>,
    /// Discovered login argv per provider + when it was looked up.
    found: Mutex<HashMap<String, Lookup>>,
}

/// When a CLI was looked up, and its login argv if there is one.
type Lookup = (f64, Option<Vec<String>>);

/// Seconds a "CLI not found" answer is kept (a hit is kept for good).
const NOT_FOUND_TTL: f64 = 30.0;

impl SandboxManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: PathContext,
        settings: LoginSettings,
        base_env: HashMap<String, String>,
        launcher: Arc<dyn Launcher>,
        wsl: Arc<dyn WslPath>,
        vault: Option<Arc<dyn CredFingerprint>>,
        providers: Option<Arc<dyn ProviderStatus>>,
        ticker: Arc<dyn Ticker>,
    ) -> Self {
        Self {
            ctx,
            settings,
            base_env,
            launcher,
            wsl,
            vault,
            providers,
            ticker,
            windows: cfg!(windows),
            live: Mutex::new(HashMap::new()),
            leftover: Mutex::new(Vec::new()),
            found: Mutex::new(HashMap::new()),
        }
    }

    pub fn spec(&self, provider: &str) -> Option<ProviderSpec> {
        provider_env_spec(&self.settings, provider)
    }

    /// ailogin.py:515-523 — paths only, oldest first.
    pub fn leftover_sandboxes(&self) -> Vec<PathBuf> {
        self.leftover.lock().clone()
    }
    fn note_leftover(&self, root: &Path) {
        let mut l = self.leftover.lock();
        if !l.iter().any(|p| p == root) {
            l.push(root.to_path_buf());
        }
    }
    fn clear_leftover(&self, root: &Path) {
        self.leftover.lock().retain(|p| p != root);
    }
    /// Number of registered live sandboxes.
    pub fn live_count(&self) -> usize {
        self.live.lock().len()
    }

    /// ailogin.py:581-618.
    pub fn isolated_login_supported(&self, provider: &str) -> bool {
        let Some(s) = slug(provider) else {
            return false;
        };
        if !crate::spec::TABLE_PROVIDERS.contains(&s.as_str()) {
            return false;
        }
        if let Some(p) = &self.providers
            && p.status(&s).unwrap_or_else(|| "planned".into()) != "live"
        {
            return false;
        }
        if self.login_argv(&s).is_none() {
            return false;
        }
        let Ok(probe) = mkdtemp(&self.ctx.temp, "ailogin-probe-") else {
            return false;
        };
        let ok = self.ctx.assert_sandbox_path_safe(&probe).is_ok();
        let _ = std::fs::remove_dir_all(&probe);
        ok
    }

    /// ailogin.py:621-736.
    pub fn create_sandbox(&self, provider: &str) -> Result<Arc<Sandbox>, String> {
        let spec = self.spec(provider).ok_or_else(|| {
            format!(
                "unknown provider: {}",
                slug(provider).unwrap_or_else(|| "?".into())
            )
        })?;
        let provider = spec.provider.clone();
        let cred_parts = rel_parts(&spec.cred_rel)?;
        let cfg_parts = rel_parts(&spec.config_rel)?;
        if cred_parts.is_empty() {
            return Err(format!("no credential path configured for {provider}"));
        }
        let root = mkdtemp(&self.ctx.temp, &format!("ailogin-{provider}-"))
            .map_err(|e| format!("sandbox path is not usable: {e}"))?;
        if let Err(e) = self.ctx.assert_sandbox_path_safe(&root) {
            let _ = std::fs::remove_dir_all(&root);
            return Err(e);
        }
        let config_dir = if cfg_parts.is_empty() {
            root.clone()
        } else {
            cfg_parts.iter().fold(root.clone(), |a, b| a.join(b))
        };
        let cred_path = cred_parts.iter().fold(root.clone(), |a, b| a.join(b));
        for d in [Some(config_dir.as_path()), cred_path.parent()]
            .into_iter()
            .flatten()
        {
            let _ = create_private_dir_all(d);
        }

        let root_s = root.to_string_lossy().into_owned();
        let mut env: BTreeMap<String, String> = self
            .base_env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // Rust addition (see report): the provider's interfering variables are
        // removed from the child env as well as in-distro (ailogin.py:813-819).
        for v in &spec.unset_vars {
            env.remove(v);
        }
        let mut names: Vec<String> = Vec::new();
        for (name, value) in home_override_env(&root) {
            env.insert(name.clone(), value);
            names.push(name);
        }
        for name in spec.home_vars.iter().filter(|n| !n.is_empty()) {
            env.insert(name.clone(), root_s.clone());
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        if !spec.config_var.is_empty() {
            env.insert(
                spec.config_var.clone(),
                config_dir.to_string_lossy().into_owned(),
            );
            names.push(spec.config_var.clone());
        }
        // ailogin.py:689-701 — carry overrides across the WSL boundary.
        if self.windows && !names.is_empty() {
            let mut existing: Vec<String> = env
                .get("WSLENV")
                .map(|w| {
                    w.split(':')
                        .filter(|p| !p.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            for name in &names {
                if name == "HOMEDRIVE" || name == "HOMEPATH" {
                    continue;
                }
                let entry = format!("{name}/p");
                if !existing.contains(&entry) {
                    existing.push(entry);
                }
            }
            env.insert("WSLENV".into(), existing.join(":"));
        }
        let wsl_root = if self.windows {
            self.wsl.to_wsl(&root).filter(|s| !s.is_empty())
        } else {
            None
        };

        let bx = Arc::new(Sandbox {
            provider,
            dir: root.clone(),
            env,
            cred_path,
            config_dir,
            wsl_root,
            proc: Mutex::new(None),
            closed: AtomicBool::new(false),
            lock: Mutex::new(()),
        });
        self.live.lock().insert(norm_key(&root), bx.clone());
        Ok(bx)
    }

    /// ailogin.py:832-883. `argv` is for tests (trusted verbatim, not
    /// wrapped); production reads `AI_LOGIN_CMD_<PROV>`.
    pub fn launch_login(
        &self,
        provider: &str,
        sandbox: &Sandbox,
        argv: Option<Vec<String>>,
        console: bool,
    ) -> Result<(), String> {
        if sandbox.closed() {
            return Err("sandbox is not usable".into());
        }
        let p = slug(provider).unwrap_or_default();
        if sandbox.provider != p {
            return Err(format!(
                "sandbox belongs to provider {}, not {}",
                sandbox.provider, p
            ));
        }
        self.ctx.assert_sandbox_path_safe(&sandbox.dir)?;
        let from_env = argv.is_none();
        let mut args = match argv {
            Some(a) if !a.is_empty() => a,
            _ => self
                .login_argv(&p)
                .ok_or_else(|| format!("no login command configured for {p}"))?,
        };
        if from_env {
            args = wrap_wsl_login_command(&self.settings, &p, &args, sandbox.wsl_root.as_deref());
        }
        let mut env = sandbox.env.clone();
        // A GUI app's PATH is short on macOS/Linux; an npm-installed CLI
        // still needs `node` from the same folders.
        if !self.windows
            && let Some(path) = self.search_path()
        {
            env.insert("PATH".into(), path.to_string_lossy().into_owned());
        }
        if cfg!(target_os = "macos") && !self.windows {
            hide_keychain(&sandbox.dir, &mut env)
                .map_err(|e| format!("could not prepare the login sandbox: {e}"))?;
        }
        let child = self
            .launcher
            .spawn(&args, &env, &self.ctx.temp, self.windows && console)
            .map_err(|e| format!("could not start the login command: {e}"))?;
        *sandbox.proc.lock() = Some(child);
        Ok(())
    }

    /// The configured command, else a CLI found on this machine.
    fn login_argv(&self, provider: &str) -> Option<Vec<String>> {
        login_command(&self.settings, provider).or_else(|| self.discover_cli(provider))
    }

    fn search_path(&self) -> Option<std::ffi::OsString> {
        let path = self
            .base_env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.as_ref());
        crate::proc::cli_search_path(path, self.ctx.home.as_deref())
    }

    /// No configured command: `claude`/`codex` on this machine, then (Windows)
    /// inside the default WSL distro.
    fn discover_cli(&self, provider: &str) -> Option<Vec<String>> {
        let mut found = self.found.lock();
        if let Some((at, hit)) = found.get(provider)
            && (hit.is_some() || self.ticker.now() - at < NOT_FOUND_TTL)
        {
            return hit.clone();
        }
        let suffix = self.spec(provider)?.login_suffix;
        let argv =
            crate::proc::discover_login_argv(provider, &suffix, self.search_path().as_deref())
                .or_else(|| {
                    let exe = self.windows.then(|| self.wsl.find_cli(provider))??;
                    let mut cmd = shlex_quote(&exe);
                    // Any other suffix is added by `wrap_wsl_login_command`.
                    if suffix.is_empty() && provider == "codex" {
                        cmd += " login";
                    }
                    Some(
                        ["wsl.exe", "--", "bash", "-lic", &cmd]
                            .map(String::from)
                            .to_vec(),
                    )
                });
        found.insert(provider.into(), (self.ticker.now(), argv.clone()));
        argv
    }

    /// ailogin.py:886-911.
    pub fn read_sandbox_cred(&self, sandbox: &Sandbox) -> Option<Cred> {
        let text = std::fs::read_to_string(&sandbox.cred_path).ok()?;
        let doc: Value = serde_json::from_str(&text).ok()?;
        match &doc {
            Value::Object(m) if !m.is_empty() => {}
            _ => return None,
        }
        if let Some(v) = &self.vault {
            v.fingerprint(&sandbox.provider, &doc)?;
        }
        Some(Cred(doc))
    }

    /// ailogin.py:914-964, plus `abort`: a caller hook polled every tick so
    /// the sidecar's cancel lands within one poll instead of one 5 s slice
    /// (sidecar.py `_LOGIN_SLICE`). `abort` firing returns "aborted".
    pub fn wait_for_cred(
        &self,
        sandbox: &Sandbox,
        timeout: f64,
        poll: f64,
        abort: &dyn Fn() -> bool,
    ) -> WaitOutcome {
        let timeout = if timeout.is_finite() {
            timeout.max(1.0)
        } else {
            LOGIN_WAIT
        };
        let poll = if poll.is_finite() {
            poll.max(0.05)
        } else {
            LOGIN_POLL
        };
        let t = &self.ticker;
        let deadline = t.now() + timeout;
        let mut exited_at: Option<f64> = None;
        loop {
            if let Some(c) = self.read_sandbox_cred(sandbox) {
                return WaitOutcome::Ok(c);
            }
            let status = sandbox.proc.lock().as_mut().map(|p| p.poll());
            if let Some(Ok(Some(code))) = status {
                match exited_at {
                    None => exited_at = Some(t.now()),
                    Some(at) if t.now() - at >= EXIT_GRACE => {
                        return WaitOutcome::Failed(match code {
                            Some(0) => "cancelled".into(),
                            Some(n) => format!("cli-error: exit {n}"),
                            None => "cli-error: exit None".into(),
                        });
                    }
                    _ => {}
                }
            }
            if t.now() >= deadline {
                return WaitOutcome::Failed(format!("timeout after {}s", timeout as i64));
            }
            if abort() {
                return WaitOutcome::Failed("aborted".into());
            }
            t.sleep(poll);
        }
    }

    /// ailogin.py:987-1019 — terminate, wait, then kill the tree.
    fn stop_process(&self, proc: &mut Option<Box<dyn ChildProc>>, grace: f64) -> bool {
        let Some(p) = proc.as_mut() else { return true };
        match p.poll() {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) => {}
        }
        let _ = p.terminate();
        if p.wait(grace) {
            return true;
        }
        let _ = p.kill_tree();
        if p.wait(grace) {
            return true;
        }
        matches!(p.poll(), Ok(Some(_)))
    }

    /// Cancel path (sidecar.py:1991-2024 `_kill_proc_tree`): kill the whole
    /// tree now, no grace. Never fails; teardown still runs after.
    pub fn kill_login(&self, sandbox: &Sandbox) {
        if let Some(p) = sandbox.proc.lock().as_mut() {
            let _ = p.kill_tree();
        }
    }

    /// ailogin.py:1022-1051.
    pub fn remove_tree(&self, root: &Path) -> bool {
        for attempt in 0..REMOVE_TRIES {
            if !root.exists() {
                return true;
            }
            shred_all(root);
            match std::fs::remove_dir_all(root) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
                _ => {}
            }
            if !root.exists() {
                return true;
            }
            if attempt + 1 < REMOVE_TRIES {
                self.ticker.sleep(REMOVE_DELAY);
            }
        }
        !root.exists()
    }

    /// ailogin.py:1054-1111 — idempotent, never panics; `true` when nothing
    /// is left on disk, otherwise the path lands in `leftover_sandboxes()`.
    pub fn destroy_sandbox(&self, sandbox: &Sandbox) -> bool {
        let _g = sandbox.lock.lock();
        let root = sandbox.dir.clone();
        if sandbox.closed() && !root.exists() {
            return true;
        }
        if self.ctx.assert_sandbox_path_safe(&root).is_err() {
            sandbox.closed.store(true, Ordering::SeqCst);
            self.live.lock().remove(&norm_key(&root));
            self.note_leftover(&root);
            return false;
        }
        {
            let mut proc = sandbox.proc.lock();
            // A panicking fake/real child must not skip the removal (the
            // Python `finally`).
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.stop_process(&mut proc, STOP_GRACE)
            }));
            *proc = None;
        }
        let removed = self.remove_tree(&root);
        sandbox.closed.store(true, Ordering::SeqCst);
        self.live.lock().remove(&norm_key(&root));
        if removed {
            self.clear_leftover(&root);
        } else {
            self.note_leftover(&root);
        }
        removed
    }

    /// ailogin.py:538-555 — the atexit body; also run by `Drop`.
    pub fn cleanup_all(&self) {
        let boxes: Vec<Arc<Sandbox>> = self.live.lock().values().cloned().collect();
        for b in boxes {
            self.destroy_sandbox(&b);
        }
        for root in self.leftover_sandboxes() {
            if self.ctx.assert_sandbox_path_safe(&root).is_ok() && self.remove_tree(&root) {
                self.clear_leftover(&root);
            }
        }
    }

    /// ailogin.py:1114-1133.
    pub fn fingerprint(&self, provider: &str, cred: &Value) -> Option<String> {
        let v = self.vault.as_ref()?;
        let s = slug(provider)?;
        v.fingerprint(&s, cred).filter(|f| !f.is_empty())
    }

    /// ailogin.py:1136-1215. `accounts` rows are `{provider,id,label,cred}`.
    pub fn classify_account(
        &self,
        provider: &str,
        cred: &Value,
        accounts: &[Value],
    ) -> Classification {
        let s = slug(provider);
        let mut out = Classification {
            status: AccountStatus::Unknown,
            fingerprint: None,
            account_id: None,
            label: None,
            detail: String::new(),
        };
        if self.vault.is_none() {
            out.detail = "account vault unavailable; cannot compare".into();
            return out;
        }
        let Some(fp) = s.as_deref().and_then(|s| self.fingerprint(s, cred)) else {
            out.detail = format!(
                "credential shape not recognised for {}; cannot tell whether this is a new account",
                s.as_deref().unwrap_or("?")
            );
            return out;
        };
        out.fingerprint = Some(fp.clone());
        let s = s.unwrap_or_default();
        for acct in accounts.iter().filter_map(Value::as_object) {
            if acct
                .get("provider")
                .and_then(Value::as_str)
                .and_then(slug)
                .as_deref()
                != Some(s.as_str())
            {
                continue;
            }
            let other = acct.get("cred").and_then(|c| self.fingerprint(&s, c));
            if other.as_deref() == Some(fp.as_str()) {
                let id = acct.get("id").and_then(Value::as_str).map(String::from);
                let label = acct
                    .get("label")
                    .and_then(Value::as_str)
                    .filter(|l| !l.is_empty())
                    .map(String::from);
                let shown = label
                    .clone()
                    .or_else(|| id.clone())
                    .unwrap_or_else(|| "?".into());
                out.status = AccountStatus::Duplicate;
                out.detail = format!(
                    "this is the account already registered as {}; the CLI signed the same account in again",
                    py_repr(&shown)
                );
                out.account_id = id;
                out.label = label;
                return out;
            }
        }
        out.status = AccountStatus::New;
        out.detail = "a different account from every one already registered".into();
        out
    }

    /// ailogin.py:1218-1251 — provider inferred from shape when absent.
    pub fn is_duplicate_account(
        &self,
        cred: &Value,
        accounts: &[Value],
        provider: Option<&str>,
    ) -> bool {
        let s = provider.and_then(slug).or_else(|| {
            crate::spec::TABLE_PROVIDERS
                .iter()
                .find(|p| self.fingerprint(p, cred).is_some())
                .map(|p| p.to_string())
        });
        match s {
            Some(s) => self.classify_account(&s, cred, accounts).status == AccountStatus::Duplicate,
            None => false,
        }
    }
}

impl Drop for SandboxManager {
    fn drop(&mut self) {
        self.cleanup_all();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    New,
    Duplicate,
    Unknown,
}

/// ailogin.py:1153-1163 — no token value in any field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub status: AccountStatus,
    pub fingerprint: Option<String>,
    pub account_id: Option<String>,
    pub label: Option<String>,
    pub detail: String,
}
impl Classification {
    pub fn duplicate(&self) -> bool {
        self.status == AccountStatus::Duplicate
    }
}

/// Python `%r` of a plain str (single quotes unless it contains one).
fn py_repr(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// macOS: a sandboxed HOME has no keychain, and `claude` then drops the new
/// login instead of saving it. A `security` that answers "item not found" and
/// refuses writes makes it use its own 0600 file, inside the sandbox, as on
/// Linux. Only the login child sees it; the real keychain is never touched.
fn hide_keychain(root: &Path, env: &mut BTreeMap<String, String>) -> std::io::Result<()> {
    let bin = root.join("bin");
    create_private_dir_all(&bin)?;
    let tool = bin.join("security");
    std::fs::write(
        &tool,
        "#!/bin/sh\n[ \"$1\" = find-generic-password ] && exit 44\nexit 1\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = env.get("PATH").map_or("/usr/bin:/bin", String::as_str);
    let path = format!("{}:{path}", bin.display());
    env.insert("PATH".into(), path);
    Ok(())
}

/// `tempfile.mkdtemp(prefix=…)` in `base`, mode 0700 on unix.
pub fn mkdtemp(base: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    for _ in 0..100 {
        let name = format!(
            "{prefix}{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let p = base.join(name);
        #[allow(unused_mut)]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        match b.create(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free temporary name",
    ))
}

/// ailogin.py:967-984 + 1037-1041 — zero every file before removal.
fn shred_all(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => shred_all(&p),
            Ok(t) if t.is_file() => shred(&p),
            // Drop the link itself, never its target. Windows puts a
            // deny-listed junction (INetCache\\Content.IE5) in a new profile
            // and `remove_dir_all` cannot open that one.
            Ok(t) if t.is_symlink() => {
                let _ = std::fs::remove_dir(&p).or_else(|_| std::fs::remove_file(&p));
            }
            _ => {}
        }
    }
}

fn shred(path: &Path) {
    use std::io::Write;
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.write_all(&vec![0u8; meta.len() as usize]);
        let _ = f.flush();
        let _ = f.sync_all();
    }
}

/// ailogin.py:739-744.
pub fn is_wsl_launcher(argv: &[String]) -> bool {
    argv.first()
        .map(|a| {
            let base = a.rsplit(['/', '\\']).next().unwrap_or(a).to_lowercase();
            base == "wsl" || base == "wsl.exe"
        })
        .unwrap_or(false)
}

/// POSIX `shlex.quote`.
pub fn shlex_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c))
    {
        return s.into();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// ailogin.py:747-829 — rewrite `wsl.exe … -- bash -<flags>c "<cmd>"` so
/// the in-distro command unsets interfering vars and forces HOME.
pub fn wrap_wsl_login_command(
    settings: &LoginSettings,
    provider: &str,
    argv: &[String],
    wsl_root: Option<&str>,
) -> Vec<String> {
    if !is_wsl_launcher(argv) {
        return argv.to_vec();
    }
    let Some(dd) = argv.iter().position(|a| a == "--") else {
        return argv.to_vec();
    };
    let rest = &argv[dd + 1..];
    if rest.len() < 3 {
        return argv.to_vec();
    }
    let shell = rest[0]
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&rest[0])
        .to_lowercase();
    if shell != "bash" && shell != "bash.exe" {
        return argv.to_vec();
    }
    if !rest[1].contains('c') {
        return argv.to_vec();
    }
    let base_cmd = rest[2..].join(" ");
    let spec = provider_env_spec(settings, provider);
    let unset_vars = spec
        .as_ref()
        .map(|s| s.unset_vars.clone())
        .unwrap_or_default();
    let suffix = spec
        .as_ref()
        .map(|s| s.login_suffix.clone())
        .unwrap_or_default();
    let mut cmd = base_cmd;
    if !suffix.is_empty() {
        let words = if cmd.is_empty() {
            vec![]
        } else {
            shlex_split(&cmd).unwrap_or_default()
        };
        let already =
            words.len() >= suffix.len() && words[words.len() - suffix.len()..] == suffix[..];
        if !already {
            cmd = format!(
                "{cmd} {}",
                suffix
                    .iter()
                    .map(|w| shlex_quote(w))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    }
    let mut prefix = String::new();
    if !unset_vars.is_empty() {
        prefix += &format!(
            "unset {}; ",
            unset_vars
                .iter()
                .map(|v| shlex_quote(v))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    if let Some(r) = wsl_root.filter(|r| !r.is_empty()) {
        prefix += &format!("env HOME={} ", shlex_quote(r));
    }
    let mut out: Vec<String> = argv[..=dd].to_vec();
    out.extend(rest[..2].iter().cloned());
    out.push(prefix + &cmd);
    out
}

#[cfg(all(test, unix))]
mod keychain_tests {
    use super::*;

    #[test]
    fn child_sees_an_empty_read_only_keychain() {
        let d = tempfile::tempdir().unwrap();
        let mut env = BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
        hide_keychain(d.path(), &mut env).unwrap();
        let first = std::env::split_paths(&env["PATH"]).next().unwrap();
        assert_eq!(first, d.path().join("bin"));
        for (verb, code) in [("find-generic-password", 44), ("-i", 1)] {
            let st = std::process::Command::new(first.join("security"))
                .arg(verb)
                .status()
                .unwrap();
            assert_eq!(st.code(), Some(code), "{verb}");
        }
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    /// A link inside the sandbox goes away, what it points to stays.
    #[test]
    fn links_are_dropped_without_touching_their_target() {
        let (root, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let keep = outside.path().join("keep.txt");
        std::fs::write(&keep, "keep").unwrap();
        let link = root.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        #[cfg(windows)]
        {
            let run = |exe: &str, args: &[&std::ffi::OsStr]| {
                let out = std::process::Command::new(exe).args(args).output().unwrap();
                assert!(out.status.success(), "{exe}: {out:?}");
            };
            let l = link.as_os_str();
            run(
                "cmd",
                &[
                    "/c".as_ref(),
                    "mklink".as_ref(),
                    "/J".as_ref(),
                    l,
                    outside.path().as_os_str(),
                ],
            );
            // Same ACL Windows sets: Everyone may not list it.
            run(
                "icacls",
                &[l, "/deny".as_ref(), "*S-1-1-0:(RD)".as_ref(), "/L".as_ref()],
            );
        }
        shred_all(root.path());
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "link still there"
        );
        std::fs::remove_dir_all(root.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&keep).unwrap(), "keep");
    }
}
