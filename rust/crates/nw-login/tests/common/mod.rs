#![allow(dead_code)]
//! Port of tests/ai_login_sandbox_regression.py, k1_login_open_regression.py
//! (login rows) and account_save_failure_regression.py (retry rows) with
//! fakes: no real CLI, no network, no real home. Every sandbox lives under a
//! private `tempfile` tree that stands in for the machine.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nw_login::sandbox::*;
use nw_login::spec::*;
use parking_lot::Mutex;
use serde_json::{Value, json};

// ------------------------------------------------------------------ fakes

/// Virtual clock: `sleep` advances time instantly.
#[derive(Default)]
pub struct FakeTicker(AtomicU64);
impl Ticker for FakeTicker {
    fn now(&self) -> f64 {
        self.0.load(Ordering::SeqCst) as f64 / 1000.0
    }
    fn sleep(&self, secs: f64) {
        self.0.fetch_add((secs * 1000.0) as u64, Ordering::SeqCst);
    }
}

#[derive(Default, Debug)]
pub struct ChildState {
    pub exit: Option<Option<i32>>,
    pub terminated: bool,
    pub killed: bool,
    /// Ignores terminate (forces the kill path).
    pub stubborn: bool,
}

pub struct FakeChild(pub Arc<Mutex<ChildState>>);
impl ChildProc for FakeChild {
    fn poll(&mut self) -> Result<Option<Option<i32>>, ()> {
        Ok(self.0.lock().exit)
    }
    fn terminate(&mut self) -> Result<(), ()> {
        let mut s = self.0.lock();
        s.terminated = true;
        if !s.stubborn && s.exit.is_none() {
            s.exit = Some(Some(1));
        }
        Ok(())
    }
    fn kill_tree(&mut self) -> Result<(), ()> {
        let mut s = self.0.lock();
        s.killed = true;
        if s.exit.is_none() {
            s.exit = Some(Some(-9));
        }
        Ok(())
    }
    fn wait(&mut self, _grace: f64) -> bool {
        self.0.lock().exit.is_some()
    }
}

/// What the fake launcher saw for one spawn.
#[derive(Debug, Clone)]
pub struct Spawned {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub console: bool,
    pub state: Arc<Mutex<ChildState>>,
}

/// argv = [mode, cred_path, ...]. Modes: "ok" (writes a codex cred, keeps
/// running), "ok-exit" (writes, exits 0), "error" (exit 3), "cancel"
/// (exit 0, nothing written), "hang", "stubborn" (hangs, ignores terminate).
#[derive(Default)]
pub struct FakeLauncher {
    pub spawns: Mutex<Vec<Spawned>>,
    pub fail: Mutex<bool>,
}
impl Launcher for FakeLauncher {
    fn spawn(
        &self,
        argv: &[String],
        env: &BTreeMap<String, String>,
        cwd: &Path,
        console: bool,
    ) -> std::io::Result<Box<dyn ChildProc>> {
        if *self.fail.lock() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "fake-cli not found",
            ));
        }
        let st = Arc::new(Mutex::new(ChildState::default()));
        let mode = argv.first().cloned().unwrap_or_default();
        let write = |p: &str, acct: &str| {
            let p = Path::new(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, serde_json::to_string(&codex_cred(acct, "rt-1")).unwrap()).unwrap();
        };
        match mode.as_str() {
            "ok" => write(&argv[1], argv.get(2).map(String::as_str).unwrap_or(ACCT_A)),
            "ok-exit" => {
                write(&argv[1], ACCT_A);
                st.lock().exit = Some(Some(0));
            }
            "error" => st.lock().exit = Some(Some(3)),
            "cancel" => st.lock().exit = Some(Some(0)),
            "stubborn" => st.lock().stubborn = true,
            _ => {}
        }
        self.spawns.lock().push(Spawned {
            argv: argv.to_vec(),
            env: env.clone(),
            cwd: cwd.to_path_buf(),
            console,
            state: st.clone(),
        });
        Ok(Box::new(FakeChild(st)))
    }
}

pub struct FakeWsl(pub Option<String>);
impl WslPath for FakeWsl {
    fn to_wsl(&self, _root: &Path) -> Option<String> {
        self.0.clone()
    }
}

/// `aiaccounts.cred_fingerprint` stand-in: codex → tokens.account_id,
/// claude → claudeAiOauth.accountUuid. Token values never used.
pub struct FakeVault;
impl CredFingerprint for FakeVault {
    fn fingerprint(&self, provider: &str, cred: &Value) -> Option<String> {
        let v = match provider {
            "codex" => cred.pointer("/tokens/account_id"),
            "claude" => cred.pointer("/claudeAiOauth/accountUuid"),
            _ => None,
        }?;
        v.as_str()
            .filter(|s| !s.is_empty())
            .map(|s| format!("{provider}:{s}"))
    }
}

pub struct FakeProviders(pub HashMap<String, String>);
impl ProviderStatus for FakeProviders {
    fn status(&self, p: &str) -> Option<String> {
        self.0.get(p).cloned()
    }
}

pub const ACCT_A: &str = "acct-aaaa";
pub const ACCT_B: &str = "acct-bbbb";

pub fn codex_cred(acct: &str, refresh: &str) -> Value {
    json!({"tokens": {"account_id": acct, "refresh_token": refresh, "access_token": "at"}})
}

/// A fake machine: home, temp, repo, all under one private tempdir.
pub struct Machine {
    pub _root: tempfile::TempDir,
    pub home: PathBuf,
    pub temp: PathBuf,
    pub repo: PathBuf,
}
impl Machine {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let temp = root.path().join("tmp");
        let repo = root.path().join("repo");
        for d in [&home, &temp, &repo] {
            std::fs::create_dir_all(d).unwrap();
        }
        // The fake machine must never be the real home.
        if let Some(real) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let real = PathBuf::from(real);
            assert!(
                !is_within(&temp, &real.join(".claude")) && !is_within(&temp, &real.join(".codex"))
            );
        }
        Self {
            _root: root,
            home,
            temp,
            repo,
        }
    }
    pub fn ctx(&self) -> PathContext {
        PathContext {
            home: Some(self.home.clone()),
            temp: self.temp.clone(),
            env_roots: vec![self.home.join("AppData")],
            cred_dirs: vec![self.home.join(".claude"), self.home.join(".codex")],
            app_dir: Some(self.repo.clone()),
        }
    }
}

pub fn settings(pairs: &[(&str, &str)]) -> LoginSettings {
    LoginSettings::from_maps(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        HashMap::new(),
    )
}

pub fn default_settings() -> LoginSettings {
    settings(&[
        ("AI_LOGIN_CMD_CLAUDE", "claude"),
        ("AI_LOGIN_CMD_CODEX", "codex login"),
    ])
}

pub struct Rig {
    pub m: Machine,
    pub launcher: Arc<FakeLauncher>,
    pub mgr: Arc<SandboxManager>,
}

pub fn rig_with(
    settings: LoginSettings,
    base_env: HashMap<String, String>,
    windows: bool,
    wsl: Option<&str>,
) -> Rig {
    let m = Machine::new();
    let launcher = Arc::new(FakeLauncher::default());
    let mut provs = HashMap::new();
    provs.insert("claude".to_string(), "live".to_string());
    provs.insert("codex".to_string(), "live".to_string());
    provs.insert("gemini".to_string(), "planned".to_string());
    let mut mgr = SandboxManager::new(
        m.ctx(),
        settings,
        base_env,
        launcher.clone(),
        Arc::new(FakeWsl(wsl.map(String::from))),
        Some(Arc::new(FakeVault)),
        Some(Arc::new(FakeProviders(provs))),
        Arc::new(FakeTicker::default()),
    );
    mgr.windows = windows;
    Rig {
        m,
        launcher,
        mgr: Arc::new(mgr),
    }
}

pub fn rig() -> Rig {
    rig_with(default_settings(), HashMap::new(), false, None)
}

impl Rig {
    pub fn launch(&self, b: &Sandbox, mode: &str) {
        let argv = vec![mode.to_string(), b.cred_path.to_string_lossy().into_owned()];
        self.mgr
            .launch_login(&b.provider, b, Some(argv), false)
            .unwrap();
    }
    pub fn wait(&self, b: &Sandbox, timeout: f64) -> WaitOutcome {
        self.mgr.wait_for_cred(b, timeout, 0.2, &|| false)
    }
    pub fn last(&self) -> Spawned {
        self.launcher.spawns.lock().last().cloned().unwrap()
    }
}

pub fn under(p: &Path, root: &Path) -> bool {
    is_within(p, root) && norm_path(p) != norm_path(root)
}
