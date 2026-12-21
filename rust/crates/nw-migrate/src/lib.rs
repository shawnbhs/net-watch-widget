//! nw-migrate: Electron -> Rust migration (W5-MIGRATE, A13).
//! detect -> plan -> apply (backup to migration/TS.json) -> rollback. All system
//! access goes through [`System`]; tests and the VM harness use [`FakeSystem`]
//! (env `NW_MIGRATE_FAKE_ROOT`). User data dirs are NEVER deleted.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const RUN_VALUE_LEGACY: &str = "IPBar";
pub const TASK_NAME: &str = "\\IPBar Watchdog";
pub const ENV_PY: &str = "NET_WATCH_PYTHON";
pub const FAKE_ROOT_ENV: &str = "NW_MIGRATE_FAKE_ROOT";
pub const EXPORT_FILE: &str = "export-for-rust.json";
/// Max accepted size of the export file.
pub const EXPORT_MAX_BYTES: u64 = 1024 * 1024;
/// Only export schema version understood.
pub const EXPORT_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub cmdline: String,
}

/// All OS access. Real impl is Windows-only; non-Windows uses [`NullSystem`].
pub trait System {
    fn run_values(&self) -> Vec<(String, String)>;
    fn set_run_value(&self, name: &str, cmd: &str) -> Result<(), String>;
    fn remove_run_value(&self, name: &str) -> Result<(), String>;
    fn task_xml(&self, name: &str) -> Option<String>;
    fn delete_task(&self, name: &str) -> Result<(), String>;
    fn create_task(&self, name: &str, xml: &str) -> Result<(), String>;
    fn user_env(&self, name: &str) -> Option<String>;
    /// `None` removes the variable; implementation broadcasts WM_SETTINGCHANGE.
    fn set_user_env(&self, name: &str, value: Option<&str>) -> Result<(), String>;
    fn processes(&self) -> Vec<Proc>;
    fn kill(&self, pid: u32) -> Result<(), String>;
}

/// Where files live (APPDATA, LOCALAPPDATA, Rust data dir).
#[derive(Debug, Clone)]
pub struct Dirs {
    pub appdata: PathBuf,
    pub local: PathBuf,
    pub rust: PathBuf,
}
impl Dirs {
    pub fn from_env() -> Option<Dirs> {
        if let Ok(r) = std::env::var(FAKE_ROOT_ENV) {
            return Some(Dirs::under(Path::new(&r)));
        }
        if !cfg!(windows) {
            return None;
        }
        let a = PathBuf::from(std::env::var_os("APPDATA")?);
        let l = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        Some(Dirs {
            rust: a.join(nw_core::APP_DIR_NAME),
            appdata: a,
            local: l,
        })
    }
    pub fn under(root: &Path) -> Dirs {
        let a = root.join("AppData").join("Roaming");
        Dirs {
            rust: a.join(nw_core::APP_DIR_NAME),
            local: root.join("AppData").join("Local"),
            appdata: a,
        }
    }
    fn old_data(&self) -> PathBuf {
        self.appdata.join(nw_core::LEGACY_APP_DIR_NAME)
    }
    fn mirror(&self) -> PathBuf {
        self.local.join("net-watch").join("node_modules")
    }
    fn watchdog(&self) -> PathBuf {
        self.local.join("ip_bar").join("watchdog.py")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub kind: String,
    pub detail: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Detection {
    pub evidence: Vec<Evidence>,
    /// Run values to remove: (name, command).
    pub run_values: Vec<(String, String)>,
    pub task_xml: Option<String>,
    pub task_command: Option<String>,
    pub env_python: Option<String>,
    pub procs: Vec<Proc>,
    pub export_file: Option<PathBuf>,
    /// Opt-in cleanup candidates; apply never touches them.
    pub cleanup_candidates: Vec<PathBuf>,
}
impl Detection {
    pub fn is_empty(&self) -> bool {
        self.evidence.is_empty()
    }
}

fn ev(kind: &str, detail: impl Into<String>) -> Evidence {
    Evidence {
        kind: kind.into(),
        detail: detail.into(),
    }
}

/// Run value names detect() may record (and rollback may restore). B15 #12.
pub const RUN_VALUE_ALLOWLIST: [&str; 4] =
    [RUN_VALUE_LEGACY, "net-watch-ui", "NetWatch", "Net Watch"];

fn run_name_allowed(name: &str) -> bool {
    RUN_VALUE_ALLOWLIST
        .iter()
        .any(|a| a.eq_ignore_ascii_case(name))
}

fn run_matches(name: &str, cmd: &str) -> bool {
    let c = cmd.to_ascii_lowercase();
    run_name_allowed(name)
        && (name.eq_ignore_ascii_case(RUN_VALUE_LEGACY)
            || c.contains("net-watch-widget")
            || (c.contains("electron.exe") && c.contains("net-watch")))
}

/// Task Scheduler XML as schtasks prints it has `\r\r\n` (lossy UTF-16 decode); `/XML`
/// recreate wants `\r\n` (B4 note).
pub fn normalize_task_xml(xml: &str) -> String {
    xml.replace("\r\r\n", "\r\n")
}

/// Path of `watchdog.py` named in a task command line, if any.
fn watchdog_path(cmd: &str) -> Option<String> {
    let cmd = cmd.replace("&quot;", "\"");
    let end = cmd.to_ascii_lowercase().find("watchdog.py")? + "watchdog.py".len();
    let pre = &cmd[..end];
    let start = pre
        .rfind('"')
        .or_else(|| pre.rfind(' '))
        .map_or(0, |i| i + 1);
    Some(pre[start..].to_string())
}

/// `p` lexically inside `root` (no `..`).
fn inside(root: &Path, p: &Path) -> bool {
    p.starts_with(root)
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}
fn proc_matches(p: &Proc) -> bool {
    let n = p.name.to_ascii_lowercase();
    let c = p.cmdline.to_ascii_lowercase();
    (n == "electron.exe" && c.contains("net-watch"))
        || (n == "pythonw.exe" && c.contains("sidecar.py") && c.contains("net-watch"))
        // The watchdog relaunches Electron, so it must die too.
        || (n == "pythonw.exe"
            && c.contains("watchdog.py")
            && (c.contains("net-watch") || c.contains("ip_bar")))
}

/// First `<tag>..</tag>` text in a Task Scheduler XML.
pub fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let s = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let e = xml[s..].find(&format!("</{tag}>"))? + s;
    Some(xml[s..e].trim().to_string())
}

pub fn detect(sys: &dyn System, dirs: Option<&Dirs>) -> Detection {
    let mut d = Detection::default();
    for (n, c) in sys.run_values() {
        if run_matches(&n, &c) {
            d.evidence.push(ev("run_value", format!("{n} = {c}")));
            d.run_values.push((n, c));
        }
    }
    if let Some(x) = sys.task_xml(TASK_NAME) {
        let cmd = xml_tag(&x, "Command").map(|c| match xml_tag(&x, "Arguments") {
            Some(a) => format!("{c} {a}"),
            None => c,
        });
        d.evidence.push(ev(
            "scheduled_task",
            format!("{TASK_NAME}: {}", cmd.clone().unwrap_or_default()),
        ));
        d.task_command = cmd;
        d.task_xml = Some(x);
    }
    if let Some(v) = sys.user_env(ENV_PY) {
        d.evidence.push(ev("env_var", format!("{ENV_PY}={v}")));
        d.env_python = Some(v);
    }
    for p in sys.processes().into_iter().filter(proc_matches) {
        d.evidence
            .push(ev("process", format!("pid {} {}", p.pid, p.name)));
        d.procs.push(p);
    }
    if let Some(dr) = dirs {
        let old = dr.old_data();
        if old.is_dir() {
            d.evidence.push(ev("data_dir", old.display().to_string()));
            d.cleanup_candidates.push(old.clone());
            let f = old.join(EXPORT_FILE);
            if f.is_file() {
                d.export_file = Some(f);
            }
        }
        if dr.mirror().is_dir() {
            d.evidence
                .push(ev("node_modules_mirror", dr.mirror().display().to_string()));
            d.cleanup_candidates.push(dr.mirror());
        }
        if dr.watchdog().is_file() {
            d.evidence
                .push(ev("watchdog_py", dr.watchdog().display().to_string()));
            d.cleanup_candidates.push(dr.local.join("ip_bar"));
        }
    }
    d
}

/// Ordered dry-run text.
pub fn plan(d: &Detection) -> Vec<String> {
    let mut s = Vec::new();
    for p in &d.procs {
        s.push(format!("stop process pid {} ({})", p.pid, p.name));
    }
    for (n, _) in &d.run_values {
        s.push(format!("remove HKCU Run value '{n}'"));
    }
    if has_legacy_autostart(d) {
        s.push(format!(
            "point autostart '{RUN_VALUE_LEGACY}' at the installed Rust exe (Velopack `current` dir, or --exe PATH)"
        ));
    }
    if d.task_xml.is_some() {
        s.push(format!(
            "delete scheduled task {TASK_NAME} (XML saved to rollback file)"
        ));
    }
    if d.env_python.is_some() {
        s.push(format!(
            "remove user env {ENV_PY} and broadcast WM_SETTINGCHANGE"
        ));
    }
    if let Some(f) = &d.export_file {
        s.push(format!(
            "import {} (pets + AI picker) into the Rust data dir",
            f.display()
        ));
    }
    if !s.is_empty() {
        s.push("write rollback file migration/<timestamp>.json".into());
    }
    for c in &d.cleanup_candidates {
        s.push(format!(
            "OPTIONAL, only with `apply --yes --cleanup` (listing + backup first): delete {}",
            c.display()
        ));
    }
    s
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Rollback {
    pub version: u32,
    pub created: String,
    pub run_values: Vec<(String, String)>,
    pub task_xml: Option<String>,
    pub env_python: Option<String>,
    pub killed: Vec<Proc>,
    /// watchdog.py path recorded from the task command; rollback requires it in the XML.
    #[serde(default)]
    pub watchdog_path: Option<String>,
    /// Run value this migration created (it did not exist before); rollback removes it.
    #[serde(default)]
    pub autostart_added: Option<String>,
    /// Imported files: path -> previous content (None = did not exist).
    pub imported: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Serialize)]
pub struct ApplyReport {
    pub rollback_file: PathBuf,
    pub steps: Vec<String>,
    pub errors: Vec<String>,
}

fn timestamp() -> String {
    let t = time::OffsetDateTime::now_utc();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year(),
        t.month() as u8,
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// Parses the Electron writer's `{version:1, exportedAt, miniAi, pets}`
/// (app/electron/rustbridge.js buildExport). Returns (file name, value) pairs; null values skipped.
pub fn read_export(f: &Path) -> Result<Vec<(&'static str, serde_json::Value)>, String> {
    let len = std::fs::metadata(f)
        .map_err(|e| format!("stat {}: {e}", f.display()))?
        .len();
    if len > EXPORT_MAX_BYTES {
        return Err(format!(
            "{EXPORT_FILE} too large ({len} bytes, max {EXPORT_MAX_BYTES})"
        ));
    }
    let txt = std::fs::read_to_string(f).map_err(|e| format!("read {}: {e}", f.display()))?;
    let v: serde_json::Value =
        serde_json::from_str(&txt).map_err(|e| format!("bad {EXPORT_FILE}: {e}"))?;
    match v.get("version").and_then(|x| x.as_u64()) {
        Some(EXPORT_VERSION) => {}
        other => {
            return Err(format!(
                "unsupported {EXPORT_FILE} version {} (supported: {EXPORT_VERSION})",
                other.map_or_else(|| "missing".to_string(), |n| n.to_string())
            ));
        }
    }
    let mut out = Vec::new();
    for (key, file) in [("miniAi", "ai_picker.json"), ("pets", "pets.json")] {
        match v.get(key) {
            None | Some(serde_json::Value::Null) => {}
            Some(x) if x.is_object() => out.push((file, x.clone())),
            Some(_) => return Err(format!("{EXPORT_FILE}: '{key}' must be a JSON object")),
        }
    }
    Ok(out)
}

/// Applies the migration. The rollback file is written BEFORE any change.
pub fn apply(sys: &dyn System, dirs: &Dirs, d: &Detection) -> Result<ApplyReport, String> {
    apply_with(sys, dirs, d, &Options::default())
}

/// Knobs for [`apply_with`].
#[derive(Debug, Default, Clone)]
pub struct Options {
    /// Installed Rust exe; legacy autostart is pointed at it. `None` = leave autostart off.
    pub exe: Option<PathBuf>,
    /// Delete the node_modules mirror and old watchdog folder (after listing + backup).
    pub cleanup: bool,
}

/// Quoted exe path, same form `nw-winshell` autostart writes on Windows.
fn run_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

fn has_legacy_autostart(d: &Detection) -> bool {
    !d.run_values.is_empty() || d.task_xml.is_some()
}

/// Recursively lists files as (relative path, size).
fn list_files(root: &Path) -> Result<Vec<(String, u64)>, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, u64)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let m = e.metadata()?;
            if m.is_dir() {
                walk(base, &e.path(), out)?;
            } else {
                let p = e.path();
                let rel = p.strip_prefix(base).unwrap_or(&p).display().to_string();
                out.push((rel, m.len()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out).map_err(|e| format!("list {}: {e}", root.display()))?;
    out.sort();
    Ok(out)
}

/// Optional cleanup. Writes the file listing to `migration/` and copies the small watchdog
/// folder BEFORE deleting. Only the two known old folders; never the old user-data dir.
fn cleanup(dirs: &Dirs, d: &Detection, ts: &str, note: &mut dyn FnMut(String, Result<(), String>)) {
    let mig = dirs.rust.join("migration");
    let watchdog_dir = dirs.local.join("ip_bar");
    for c in d
        .cleanup_candidates
        .iter()
        .filter(|c| **c == dirs.mirror() || **c == watchdog_dir)
    {
        let r = (|| -> Result<(), String> {
            let files = list_files(c)?;
            let tag = c
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let listing = mig.join(format!("{ts}-cleanup-{tag}.json"));
            nw_core::atomic_write_json(&listing, &files)
                .map_err(|e| format!("write listing: {e}"))?;
            if *c == watchdog_dir {
                let bak = mig.join(format!("{ts}-backup-ip_bar"));
                std::fs::create_dir_all(&bak).map_err(|e| e.to_string())?;
                for e in std::fs::read_dir(c).map_err(|e| e.to_string())?.flatten() {
                    if e.metadata().map_err(|e| e.to_string())?.is_dir() {
                        return Err("ip_bar has subfolders; left in place".into());
                    }
                    std::fs::copy(e.path(), bak.join(e.file_name())).map_err(|e| e.to_string())?;
                }
            }
            std::fs::remove_dir_all(c).map_err(|e| e.to_string())
        })();
        note(format!("cleanup {}", c.display()), r);
    }
}

pub fn apply_with(
    sys: &dyn System,
    dirs: &Dirs,
    d: &Detection,
    opts: &Options,
) -> Result<ApplyReport, String> {
    let ts = timestamp();
    let mut rb = Rollback {
        version: 1,
        created: ts.clone(),
        run_values: d.run_values.clone(),
        task_xml: d.task_xml.clone(),
        env_python: d.env_python.clone(),
        killed: d.procs.clone(),
        watchdog_path: d.task_command.as_deref().and_then(watchdog_path),
        autostart_added: None,
        imported: BTreeMap::new(),
    };
    let set_autostart = opts.exe.is_some() && has_legacy_autostart(d);
    if set_autostart && !d.run_values.iter().any(|(n, _)| n == RUN_VALUE_LEGACY) {
        rb.autostart_added = Some(RUN_VALUE_LEGACY.into());
    }
    let mut imports: Vec<(PathBuf, String)> = Vec::new();
    if let Some(f) = &d.export_file {
        for (out, x) in read_export(f)? {
            let p = dirs.rust.join("imported").join(out);
            let prev = std::fs::read_to_string(&p).ok();
            rb.imported.insert(p.display().to_string(), prev);
            imports.push((
                p,
                serde_json::to_string_pretty(&x).map_err(|e| e.to_string())?,
            ));
        }
    }
    let rb_path = dirs.rust.join("migration").join(format!("{ts}.json"));
    log::info!("nw-migrate: rollback file {}", rb_path.display());
    nw_core::atomic_write_json(&rb_path, &rb).map_err(|e| format!("write rollback: {e}"))?;
    let (mut steps, mut errors) = (Vec::new(), Vec::new());
    let mut note = |what: String, r: Result<(), String>| match r {
        Ok(()) => steps.push(what),
        Err(e) => errors.push(format!("{what}: {e}")),
    };
    for (n, _) in &d.run_values {
        note(format!("removed Run value {n}"), sys.remove_run_value(n));
    }
    // Task is only deleted when its XML is recorded in the rollback file on disk.
    let task_saved = d.task_xml.is_some()
        && std::fs::read_to_string(&rb_path)
            .ok()
            .and_then(|t| serde_json::from_str::<Rollback>(&t).ok())
            .is_some_and(|r| r.task_xml == d.task_xml);
    if d.task_xml.is_some() && !task_saved {
        note(
            format!("task {TASK_NAME} not deleted"),
            Err("XML not in rollback file".into()),
        );
    }
    if task_saved {
        note(
            format!("deleted task {TASK_NAME}"),
            sys.delete_task(TASK_NAME),
        );
    }
    if let (true, Some(exe)) = (set_autostart, &opts.exe) {
        note(
            format!("autostart {RUN_VALUE_LEGACY} -> {}", exe.display()),
            sys.set_run_value(RUN_VALUE_LEGACY, &run_command(exe)),
        );
    }
    // Task and Run value are gone first, so the watchdog cannot relaunch Electron.
    for p in &d.procs {
        // Never kill anything but electron.exe / pythonw.exe running net-watch.
        if !proc_matches(p) {
            note(
                format!("skipped pid {} ({})", p.pid, p.name),
                Err("not a net-watch process".into()),
            );
            continue;
        }
        note(format!("stopped pid {}", p.pid), sys.kill(p.pid));
    }
    if d.env_python.is_some() {
        note(format!("removed {ENV_PY}"), sys.set_user_env(ENV_PY, None));
    }
    for (p, body) in &imports {
        let r = nw_core::atomic_write(p, body.as_bytes()).map_err(|e| e.to_string());
        note(format!("imported {}", p.display()), r);
    }
    if opts.cleanup {
        cleanup(dirs, d, &ts, &mut note);
    }
    Ok(ApplyReport {
        rollback_file: rb_path,
        steps,
        errors,
    })
}

/// Restores everything recorded in a rollback file. Killed processes are not restarted.
/// Everything is validated before anything is applied (B15 #12).
pub fn rollback(sys: &dyn System, file: &Path, dirs: &Dirs) -> Result<Vec<String>, String> {
    let txt = std::fs::read_to_string(file).map_err(|e| format!("read {}: {e}", file.display()))?;
    let rb: Rollback = serde_json::from_str(&txt).map_err(|e| format!("bad rollback: {e}"))?;
    for (n, _) in &rb.run_values {
        if !run_name_allowed(n) {
            return Err(format!("rollback rejected: Run value '{n}' not allowed"));
        }
    }
    if let Some(x) = &rb.task_xml {
        let ok = rb.watchdog_path.as_deref().is_some_and(|w| {
            !w.is_empty()
                && x.replace("&quot;", "\"")
                    .to_ascii_lowercase()
                    .contains(&w.to_ascii_lowercase())
        });
        if !ok {
            return Err("rollback rejected: task XML lacks the recorded watchdog.py path".into());
        }
    }
    for p in rb.imported.keys() {
        if !inside(&dirs.rust, Path::new(p)) {
            return Err(format!("rollback rejected: {p} is outside the data dir"));
        }
    }
    let mut out = Vec::new();
    for (n, c) in &rb.run_values {
        sys.set_run_value(n, c)?;
        out.push(format!("restored Run value {n}"));
    }
    if let Some(n) = rb
        .autostart_added
        .as_deref()
        .filter(|n| run_name_allowed(n))
    {
        sys.remove_run_value(n)?;
        out.push(format!("removed autostart {n}"));
    }
    if let Some(x) = &rb.task_xml {
        sys.create_task(TASK_NAME, &normalize_task_xml(x))?;
        out.push(format!("recreated task {TASK_NAME}"));
    }
    if let Some(v) = &rb.env_python {
        sys.set_user_env(ENV_PY, Some(v))?;
        out.push(format!("restored {ENV_PY}"));
    }
    for (p, prev) in &rb.imported {
        let p = Path::new(p);
        match prev {
            Some(t) => nw_core::atomic_write(p, t.as_bytes()).map_err(|e| e.to_string())?,
            None => {
                let _ = std::fs::remove_file(p); // only a file this migration created
            }
        }
        out.push(format!("reverted {}", p.display()));
    }
    Ok(out)
}

// ------------------------------------------------------------------ fake

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct FakeState {
    pub run: BTreeMap<String, String>,
    pub task: Option<String>,
    pub env: BTreeMap<String, String>,
    pub procs: Vec<Proc>,
    pub killed: Vec<u32>,
}
/// In-memory system; optionally persisted to a JSON file (VM harness).
pub struct FakeSystem {
    pub state: std::cell::RefCell<FakeState>,
    persist: Option<PathBuf>,
}
impl FakeSystem {
    pub fn new(s: FakeState) -> Self {
        FakeSystem {
            state: s.into(),
            persist: None,
        }
    }
    pub fn from_root(root: &Path) -> Self {
        let f = root.join("fake-system.json");
        let s = std::fs::read_to_string(&f)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        FakeSystem {
            state: std::cell::RefCell::new(s),
            persist: Some(f),
        }
    }
    fn save(&self) -> Result<(), String> {
        match &self.persist {
            Some(f) => {
                nw_core::atomic_write_json(f, &*self.state.borrow()).map_err(|e| e.to_string())
            }
            None => Ok(()),
        }
    }
}
impl System for FakeSystem {
    fn run_values(&self) -> Vec<(String, String)> {
        self.state
            .borrow()
            .run
            .iter()
            .map(|(a, b)| (a.clone(), b.clone()))
            .collect()
    }
    fn set_run_value(&self, n: &str, c: &str) -> Result<(), String> {
        self.state.borrow_mut().run.insert(n.into(), c.into());
        self.save()
    }
    fn remove_run_value(&self, n: &str) -> Result<(), String> {
        self.state.borrow_mut().run.remove(n);
        self.save()
    }
    fn task_xml(&self, name: &str) -> Option<String> {
        if name == TASK_NAME {
            self.state.borrow().task.clone()
        } else {
            None
        }
    }
    fn delete_task(&self, _: &str) -> Result<(), String> {
        self.state.borrow_mut().task = None;
        self.save()
    }
    fn create_task(&self, _: &str, xml: &str) -> Result<(), String> {
        self.state.borrow_mut().task = Some(xml.into());
        self.save()
    }
    fn user_env(&self, n: &str) -> Option<String> {
        self.state.borrow().env.get(n).cloned()
    }
    fn set_user_env(&self, n: &str, v: Option<&str>) -> Result<(), String> {
        match v {
            Some(v) => {
                self.state.borrow_mut().env.insert(n.into(), v.into());
            }
            None => {
                self.state.borrow_mut().env.remove(n);
            }
        }
        self.save()
    }
    fn processes(&self) -> Vec<Proc> {
        self.state.borrow().procs.clone()
    }
    fn kill(&self, pid: u32) -> Result<(), String> {
        {
            let mut s = self.state.borrow_mut();
            s.procs.retain(|p| p.pid != pid);
            s.killed.push(pid);
        }
        self.save()
    }
}

/// Non-Windows without fake root: sees nothing.
pub struct NullSystem;
impl System for NullSystem {
    fn run_values(&self) -> Vec<(String, String)> {
        vec![]
    }
    fn set_run_value(&self, _: &str, _: &str) -> Result<(), String> {
        Err("unsupported OS".into())
    }
    fn remove_run_value(&self, _: &str) -> Result<(), String> {
        Err("unsupported OS".into())
    }
    fn task_xml(&self, _: &str) -> Option<String> {
        None
    }
    fn delete_task(&self, _: &str) -> Result<(), String> {
        Err("unsupported OS".into())
    }
    fn create_task(&self, _: &str, _: &str) -> Result<(), String> {
        Err("unsupported OS".into())
    }
    fn user_env(&self, _: &str) -> Option<String> {
        None
    }
    fn set_user_env(&self, _: &str, _: Option<&str>) -> Result<(), String> {
        Err("unsupported OS".into())
    }
    fn processes(&self) -> Vec<Proc> {
        vec![]
    }
    fn kill(&self, _: u32) -> Result<(), String> {
        Err("unsupported OS".into())
    }
}

#[cfg(windows)]
mod real {
    use super::*;
    use std::process::Command;
    use winreg::{RegKey, enums::*};
    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    pub struct RealSystem;
    fn hkcu() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }
    fn schtasks(args: &[&str]) -> Result<String, String> {
        let o = Command::new("schtasks")
            .args(args)
            .output()
            .map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
        }
    }
    fn broadcast() {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
        };
        let env: Vec<u16> = "Environment\0".encode_utf16().collect();
        // SAFETY: `env` is a NUL-terminated UTF-16 buffer that outlives the call; HWND(-1) is
        // HWND_BROADCAST; the result is intentionally ignored.
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND(-1isize as *mut _),
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(env.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                2000,
                None,
            );
        }
    }
    impl System for RealSystem {
        fn run_values(&self) -> Vec<(String, String)> {
            let Ok(k) = hkcu().open_subkey(RUN) else {
                return vec![];
            };
            k.enum_values()
                .flatten()
                .map(|(n, v)| (n, v.to_string()))
                .collect()
        }
        fn set_run_value(&self, n: &str, c: &str) -> Result<(), String> {
            let (k, _) = hkcu().create_subkey(RUN).map_err(|e| e.to_string())?;
            k.set_value(n, &c).map_err(|e| e.to_string())
        }
        fn remove_run_value(&self, n: &str) -> Result<(), String> {
            hkcu()
                .open_subkey_with_flags(RUN, KEY_SET_VALUE)
                .and_then(|k| k.delete_value(n))
                .map_err(|e| e.to_string())
        }
        fn task_xml(&self, name: &str) -> Option<String> {
            schtasks(&["/Query", "/TN", name, "/XML"]).ok()
        }
        fn delete_task(&self, name: &str) -> Result<(), String> {
            schtasks(&["/Delete", "/TN", name, "/F"]).map(|_| ())
        }
        fn create_task(&self, name: &str, xml: &str) -> Result<(), String> {
            let f = std::env::temp_dir().join("nw-migrate-task.xml");
            // schtasks /XML wants UTF-16LE with BOM
            let mut b = vec![0xFF, 0xFE];
            for u in xml.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            std::fs::write(&f, b).map_err(|e| e.to_string())?;
            let r = schtasks(&[
                "/Create",
                "/TN",
                name,
                "/XML",
                &f.display().to_string(),
                "/F",
            ])
            .map(|_| ());
            let _ = std::fs::remove_file(&f);
            r
        }
        fn user_env(&self, n: &str) -> Option<String> {
            hkcu()
                .open_subkey("Environment")
                .ok()?
                .get_value::<String, _>(n)
                .ok()
        }
        fn set_user_env(&self, n: &str, v: Option<&str>) -> Result<(), String> {
            let k = hkcu()
                .open_subkey_with_flags("Environment", KEY_SET_VALUE)
                .map_err(|e| e.to_string())?;
            match v {
                Some(v) => k.set_value(n, &v).map_err(|e| e.to_string())?,
                None => k.delete_value(n).map_err(|e| e.to_string())?,
            }
            broadcast();
            Ok(())
        }
        fn processes(&self) -> Vec<Proc> {
            let ps = "Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'electron.exe','python.exe','pythonw.exe' } | ForEach-Object { \"$($_.ProcessId)`t$($_.Name)`t$($_.CommandLine)\" }";
            let Ok(o) = Command::new("powershell")
                .args(["-NoProfile", "-Command", ps])
                .output()
            else {
                return vec![];
            };
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| {
                    let mut it = l.splitn(3, '\t');
                    Some(Proc {
                        pid: it.next()?.trim().parse().ok()?,
                        name: it.next()?.to_string(),
                        cmdline: it.next().unwrap_or("").to_string(),
                    })
                })
                .collect()
        }
        fn kill(&self, pid: u32) -> Result<(), String> {
            let o = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .output()
                .map_err(|e| e.to_string())?;
            if o.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
            }
        }
    }
}

/// System to use: fake root if env set, real on Windows, else null.
pub fn default_system() -> Box<dyn System> {
    if let Ok(r) = std::env::var(FAKE_ROOT_ENV) {
        return Box::new(FakeSystem::from_root(Path::new(&r)));
    }
    #[cfg(windows)]
    return Box::new(real::RealSystem);
    #[cfg(not(windows))]
    Box::new(NullSystem)
}

/// `detect | plan | apply --yes | rollback FILE`; JSON result. Returns (exit code, json).
pub fn run_cli_with(args: &[String], sys: &dyn System, dirs: Option<&Dirs>) -> (i32, String) {
    let j = |v: serde_json::Value| serde_json::to_string_pretty(&v).unwrap_or_default();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    match cmd {
        "detect" => (
            0,
            j(serde_json::to_value(detect(sys, dirs)).unwrap_or_default()),
        ),
        "plan" => {
            let d = detect(sys, dirs);
            (
                0,
                j(serde_json::json!({"found": !d.is_empty(), "steps": plan(&d)})),
            )
        }
        "apply" => {
            if !args.iter().any(|a| a == "--yes") {
                return (
                    2,
                    j(serde_json::json!({"error": "apply needs --yes (use `plan` for a dry run)"})),
                );
            }
            let Some(dirs) = dirs else {
                return (0, j(serde_json::json!({"found": false})));
            };
            let d = detect(sys, Some(dirs));
            if d.is_empty() {
                return (0, j(serde_json::json!({"found": false})));
            }
            let opts = Options {
                exe: exe_arg(args),
                cleanup: args.iter().any(|a| a == "--cleanup"),
            };
            match apply_with(sys, dirs, &d, &opts) {
                Ok(r) => (
                    if r.errors.is_empty() { 0 } else { 1 },
                    j(serde_json::to_value(r).unwrap_or_default()),
                ),
                Err(e) => (1, j(serde_json::json!({"error": e}))),
            }
        }
        "rollback" => match args.get(1) {
            None => (2, j(serde_json::json!({"error": "rollback needs FILE"}))),
            Some(f) => match dirs
                .ok_or_else(|| "no data dir".to_string())
                .and_then(|d| rollback(sys, Path::new(f), d))
            {
                Ok(s) => (0, j(serde_json::json!({"restored": s}))),
                Err(e) => (1, j(serde_json::json!({"error": e}))),
            },
        },
        _ => (
            2,
            j(
                serde_json::json!({"error": "usage: detect | plan | apply --yes [--exe PATH] [--cleanup] | rollback FILE"}),
            ),
        ),
    }
}

/// `--exe PATH` if given, else this process's exe when it sits in a Velopack `current` dir.
fn exe_arg(args: &[String]) -> Option<PathBuf> {
    if let Some(i) = args.iter().position(|a| a == "--exe") {
        return args.get(i + 1).map(PathBuf::from);
    }
    let exe = std::env::current_exe().ok()?;
    let installed = exe.parent()?.file_name().is_some_and(|n| n == "current");
    installed.then_some(exe)
}

/// CLI entry: prints JSON, returns the process exit code.
pub fn run_cli(args: &[String]) -> i32 {
    let (rc, out) = run_cli_with(args, default_system().as_ref(), Dirs::from_env().as_ref());
    println!("{out}");
    rc
}

#[cfg(test)]
mod tests {
    use super::*;
    const XML: &str = "<Task><Actions><Exec><Command>C:\\x\\pythonw.exe</Command><Arguments>watchdog.py</Arguments></Exec></Actions></Task>";

    fn old() -> FakeState {
        let mut s = FakeState::default();
        s.run.insert("IPBar".into(), "pythonw ip_bar.py".into());
        s.run.insert("Other".into(), "C:\\other.exe".into());
        s.run.insert(
            "NetWatch".into(),
            "C:\\e\\electron.exe C:\\code\\net-watch-widget\\app".into(),
        );
        s.task = Some(XML.into());
        s.env.insert(ENV_PY.into(), "C:\\py\\pythonw.exe".into());
        s.procs.push(Proc {
            pid: 7,
            name: "electron.exe".into(),
            cmdline: "electron.exe net-watch-widget\\app".into(),
        });
        s.procs.push(Proc {
            pid: 8,
            name: "electron.exe".into(),
            cmdline: "electron.exe slack".into(),
        });
        s
    }
    fn setup() -> (tempfile::TempDir, Dirs) {
        let t = tempfile::tempdir().unwrap();
        let d = Dirs::under(t.path());
        std::fs::create_dir_all(d.old_data()).unwrap();
        std::fs::write(
            d.old_data().join(EXPORT_FILE),
            r#"{"version":1,"exportedAt":"t","miniAi":{"x":1},"pets":{"a":1}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(d.mirror()).unwrap();
        std::fs::create_dir_all(d.watchdog().parent().unwrap()).unwrap();
        std::fs::write(d.watchdog(), "x").unwrap();
        (t, d)
    }

    #[test]
    fn detects_all_evidence_and_ignores_unrelated() {
        let (_t, d) = setup();
        let sys = FakeSystem::new(old());
        let det = detect(&sys, Some(&d));
        assert_eq!(det.run_values.len(), 2);
        assert_eq!(det.procs.len(), 1);
        assert_eq!(
            det.task_command.as_deref(),
            Some("C:\\x\\pythonw.exe watchdog.py")
        );
        assert!(det.export_file.is_some());
        assert_eq!(det.cleanup_candidates.len(), 3);
        let steps = plan(&det);
        assert!(steps[0].starts_with("stop process"));
        assert!(steps.iter().any(|s| s.starts_with("OPTIONAL")));
    }
    #[test]
    fn c6_helpers() {
        assert_eq!(normalize_task_xml("a\r\r\nb\r\n"), "a\r\nb\r\n");
        assert!(run_name_allowed("NETWATCH") && !run_name_allowed("evil"));
        assert_eq!(
            watchdog_path(r#"python &quot;C:\x\watchdog.py&quot; --a"#).as_deref(),
            Some(r"C:\x\watchdog.py")
        );
        assert!(inside(Path::new("/r"), Path::new("/r/a")));
        assert!(!inside(Path::new("/r"), Path::new("/r/../a")));
    }
    #[test]
    fn empty_when_nothing() {
        let sys = FakeSystem::new(FakeState::default());
        assert!(detect(&sys, None).is_empty());
        assert!(detect(&NullSystem, None).is_empty());
    }
    #[test]
    fn apply_then_rollback_restores_and_keeps_user_data() {
        let (_t, d) = setup();
        let sys = FakeSystem::new(old());
        let det = detect(&sys, Some(&d));
        let r = apply(&sys, &d, &det).unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        {
            let s = sys.state.borrow();
            assert_eq!(s.run.len(), 1);
            assert!(s.task.is_none() && s.env.is_empty());
            assert_eq!(s.killed, vec![7]);
            assert_eq!(s.procs.len(), 1);
        }
        assert!(d.old_data().join(EXPORT_FILE).is_file());
        assert!(d.mirror().is_dir() && d.watchdog().is_file());
        assert!(d.rust.join("imported/pets.json").is_file());
        assert!(d.rust.join("imported/ai_picker.json").is_file());
        rollback(&sys, &r.rollback_file, &d).unwrap();
        let s = sys.state.borrow();
        assert_eq!(
            s.run.get("IPBar").map(String::as_str),
            Some("pythonw ip_bar.py")
        );
        assert_eq!(s.task.as_deref(), Some(XML));
        assert_eq!(
            s.env.get(ENV_PY).map(String::as_str),
            Some("C:\\py\\pythonw.exe")
        );
        assert!(!d.rust.join("imported/pets.json").exists());
    }
    #[test]
    fn rollback_restores_previous_import() {
        let (_t, d) = setup();
        std::fs::create_dir_all(d.rust.join("imported")).unwrap();
        std::fs::write(d.rust.join("imported/pets.json"), "OLD").unwrap();
        let sys = FakeSystem::new(old());
        let r = apply(&sys, &d, &detect(&sys, Some(&d))).unwrap();
        rollback(&sys, &r.rollback_file, &d).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.rust.join("imported/pets.json")).unwrap(),
            "OLD"
        );
    }
    #[test]
    fn cli_needs_yes_and_runs() {
        let (_t, d) = setup();
        let sys = FakeSystem::new(old());
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_cli_with(&a(&["apply"]), &sys, Some(&d)).0, 2);
        assert_eq!(sys.state.borrow().run.len(), 3);
        let (rc, out) = run_cli_with(&a(&["plan"]), &sys, Some(&d));
        assert_eq!(rc, 0);
        assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok());
        let (rc, out) = run_cli_with(&a(&["apply", "--yes"]), &sys, Some(&d));
        assert_eq!(rc, 0, "{out}");
        let f = serde_json::from_str::<serde_json::Value>(&out).unwrap()["rollback_file"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(run_cli_with(&a(&["rollback", &f]), &sys, Some(&d)).0, 0);
        assert_eq!(run_cli_with(&a(&["bogus"]), &sys, Some(&d)).0, 2);
    }
    #[test]
    fn fake_root_persists() {
        let t = tempfile::tempdir().unwrap();
        FakeSystem::from_root(t.path())
            .set_run_value("IPBar", "x")
            .unwrap();
        assert_eq!(FakeSystem::from_root(t.path()).run_values().len(), 1);
    }

    #[test]
    fn export_rejects_bad_version_and_big_file() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("e.json");
        std::fs::write(&f, r#"{"version":2,"pets":{}}"#).unwrap();
        assert!(read_export(&f).unwrap_err().contains("version 2"));
        std::fs::write(&f, r#"{"pets":{}}"#).unwrap();
        assert!(read_export(&f).unwrap_err().contains("missing"));
        std::fs::write(&f, vec![b' '; EXPORT_MAX_BYTES as usize + 1]).unwrap();
        assert!(read_export(&f).unwrap_err().contains("too large"));
        std::fs::write(&f, r#"{"version":1,"miniAi":null,"pets":{"a":1}}"#).unwrap();
        let r = read_export(&f).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, "pets.json");
    }
    #[test]
    fn apply_skips_foreign_procs_and_saves_task_first() {
        let (_t, d) = setup();
        let sys = FakeSystem::new(old());
        let mut det = detect(&sys, Some(&d));
        det.procs.push(Proc {
            pid: 99,
            name: "chrome.exe".into(),
            cmdline: "net-watch".into(),
        });
        det.procs.push(Proc {
            pid: 98,
            name: "python.exe".into(),
            cmdline: "sidecar.py net-watch".into(),
        });
        sys.state.borrow_mut().procs.push(det.procs[1].clone());
        let r = apply(&sys, &d, &det).unwrap();
        assert_eq!(sys.state.borrow().killed, vec![7]);
        assert_eq!(r.errors.len(), 2);
        let rb: Rollback =
            serde_json::from_str(&std::fs::read_to_string(&r.rollback_file).unwrap()).unwrap();
        assert_eq!(rb.task_xml.as_deref(), Some(XML));
        assert!(sys.state.borrow().task.is_none());
    }
    #[test]
    fn apply_points_autostart_at_exe_kills_watchdog_and_rollback_undoes() {
        let (_t, d) = setup();
        let mut st = old();
        st.procs.push(Proc {
            pid: 9,
            name: "pythonw.exe".into(),
            cmdline: "pythonw.exe C:\\x\\ip_bar\\watchdog.py".into(),
        });
        let sys = FakeSystem::new(st);
        let det = detect(&sys, Some(&d));
        assert_eq!(det.procs.len(), 2);
        let o = Options {
            exe: Some(PathBuf::from("C:\\app\\current\\net-watch.exe")),
            cleanup: false,
        };
        let r = apply_with(&sys, &d, &det, &o).unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        {
            let s = sys.state.borrow();
            assert_eq!(
                s.run.get("IPBar").map(String::as_str),
                Some("\"C:\\app\\current\\net-watch.exe\"")
            );
            assert!(!s.run.contains_key("NetWatch") && s.run.contains_key("Other"));
            assert!(s.task.is_none());
            assert_eq!(s.killed, vec![7, 9]);
        }
        rollback(&sys, &r.rollback_file, &d).unwrap();
        assert_eq!(
            sys.state.borrow().run.get("IPBar").map(String::as_str),
            Some("pythonw ip_bar.py")
        );
    }
    #[test]
    fn rollback_removes_autostart_it_created() {
        let (_t, d) = setup();
        let st = FakeState {
            task: Some(XML.into()),
            ..Default::default()
        };
        let sys = FakeSystem::new(st);
        let o = Options {
            exe: Some("C:\\a\\current\\n.exe".into()),
            cleanup: false,
        };
        let r = apply_with(&sys, &d, &detect(&sys, Some(&d)), &o).unwrap();
        assert!(sys.state.borrow().run.contains_key("IPBar"));
        rollback(&sys, &r.rollback_file, &d).unwrap();
        assert!(sys.state.borrow().run.is_empty() && sys.state.borrow().task.is_some());
    }
    #[test]
    fn no_exe_means_autostart_left_off() {
        let (_t, d) = setup();
        let sys = FakeSystem::new(old());
        apply(&sys, &d, &detect(&sys, Some(&d))).unwrap();
        assert!(!sys.state.borrow().run.contains_key("IPBar"));
    }
    #[test]
    fn cleanup_lists_and_backs_up_first_and_spares_user_data() {
        let (_t, d) = setup();
        std::fs::write(d.mirror().join("a.js"), "x").unwrap();
        std::fs::write(d.local.join("net-watch").join("keep.txt"), "k").unwrap();
        let sys = FakeSystem::new(old());
        let det = detect(&sys, Some(&d));
        let o = Options {
            exe: None,
            cleanup: true,
        };
        let r = apply_with(&sys, &d, &det, &o).unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert!(!d.mirror().exists());
        assert!(!d.local.join("ip_bar").exists());
        assert!(d.local.join("net-watch/keep.txt").is_file());
        assert!(d.old_data().join(EXPORT_FILE).is_file());
        let mig = d.rust.join("migration");
        let names: Vec<String> = std::fs::read_dir(&mig)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|n| n.ends_with("cleanup-node_modules.json")),
            "{names:?}"
        );
        assert!(names.iter().any(|n| n.ends_with("cleanup-ip_bar.json")));
        let bak = names.iter().find(|n| n.ends_with("backup-ip_bar")).unwrap();
        assert!(mig.join(bak).join("watchdog.py").is_file());
    }
    #[test]
    fn cleanup_not_done_without_flag() {
        let (_t, d) = setup();
        let sys = FakeSystem::new(old());
        apply(&sys, &d, &detect(&sys, Some(&d))).unwrap();
        assert!(d.mirror().is_dir());
    }

    #[test]
    fn bad_export_aborts_before_any_change() {
        let (_t, d) = setup();
        std::fs::write(d.old_data().join(EXPORT_FILE), r#"{"version":9}"#).unwrap();
        let sys = FakeSystem::new(old());
        assert!(apply(&sys, &d, &detect(&sys, Some(&d))).is_err());
        assert_eq!(sys.state.borrow().run.len(), 3);
        assert!(sys.state.borrow().task.is_some());
    }
    /// Read-only probe of the REAL machine: `cargo test -p nw-migrate -- --ignored --nocapture`.
    /// detect() only reads: registry Run key/Environment (open_subkey, no write flags),
    /// `schtasks /Query /XML`, `Get-CimInstance Win32_Process`, and fs is_dir/is_file checks.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn real_detect_readonly() {
        let sys = real::RealSystem;
        let det = detect(&sys, Dirs::from_env().as_ref());
        println!("{}", serde_json::to_string_pretty(&det).unwrap());
        println!("{:#?}", plan(&det));
    }
}
