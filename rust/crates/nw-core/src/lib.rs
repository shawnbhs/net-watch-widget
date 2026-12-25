//! nw-core: shared, controller-owned contract for every Net Watch crate.
//!
//! IMPORT-ONLY for subagents. Changes go through the controller (report a
//! `CONTRACT ISSUES` line instead of editing). Ports of core.py:43-105
//! (`.env` parser, env_str/env_float/_expand/env_paths) plus the one atomic
//! writer every on-disk state file uses.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Net Watch app id used for the Rust build's OWN data dir while it runs side
/// by side with the Electron widget (Shawn 4-a). Electron uses `net-watch-ui`.
pub const APP_DIR_NAME: &str = "net-watch-rs";
/// Electron data dir name; read-only source for migration (P3) and the
/// shared AI vault default (aiaccounts.py:160-182).
pub const LEGACY_APP_DIR_NAME: &str = "net-watch-ui";

/// core.py:119 / 120 / 126
pub const REFRESH_SECS: u64 = 3;
pub const PING_N: u32 = 2;
pub const HIST_MAX: usize = 10;

// ---------------------------------------------------------------- .env

/// Parse `.env` text exactly like core.py:43-69:
/// `KEY=VALUE`, skip blank and `#` lines, optional `export ` prefix,
/// strip ONE matched pair of `'` or `"`. Later keys win.
pub fn parse_env(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        let mut v = v.trim();
        if v.len() >= 2 {
            let b = v.as_bytes();
            if (b[0] == b'"' && b[v.len() - 1] == b'"')
                || (b[0] == b'\'' && b[v.len() - 1] == b'\'')
            {
                v = &v[1..v.len() - 1];
            }
        }
        out.insert(k.to_string(), v.to_string());
    }
    out
}

/// Config source: `.env` map first, then process env, then default
/// (core.py:72-75). An empty value counts as unset.
#[derive(Debug, Clone, Default)]
pub struct Config {
    file: HashMap<String, String>,
    /// When `Some`, used INSTEAD of the real process env (tests).
    env: Option<HashMap<String, String>>,
}

impl Config {
    /// The real `.env` files (see [`load_env_files`]). Missing file = empty.
    pub fn load_default() -> Self {
        Self {
            file: load_env_files(),
            env: None,
        }
    }
    pub fn from_file(path: &Path) -> Self {
        let text = fs::read_to_string(path).unwrap_or_default();
        Self {
            file: parse_env(&text),
            env: None,
        }
    }
    /// Test constructor: no file, explicit fake process env.
    pub fn from_maps(file: HashMap<String, String>, env: HashMap<String, String>) -> Self {
        Self {
            file,
            env: Some(env),
        }
    }
    fn env_var(&self, key: &str) -> Option<String> {
        match &self.env {
            Some(m) => m.get(key).cloned(),
            None => std::env::var(key).ok(),
        }
    }
    /// core.py:72-75
    pub fn str(&self, key: &str, default: &str) -> String {
        if let Some(v) = self.file.get(key).filter(|v| !v.is_empty()) {
            return v.clone();
        }
        if let Some(v) = self.env_var(key).filter(|v| !v.is_empty()) {
            return v;
        }
        default.to_string()
    }
    /// Raw lookup (no default) — `None` when unset or empty.
    pub fn get(&self, key: &str) -> Option<String> {
        let v = self.str(key, "");
        (!v.is_empty()).then_some(v)
    }
    /// Process-env-only lookup (keys that Python reads from os.environ only,
    /// e.g. AI_ACCOUNTS_FILE, NET_WATCH_SECRETS_PLAINTEXT — F8 §1).
    pub fn env_only(&self, key: &str) -> Option<String> {
        self.env_var(key).filter(|v| !v.is_empty())
    }
    /// core.py:77-92: default when the value does not parse (or is not finite).
    pub fn float(&self, key: &str, default: f64) -> f64 {
        match self.get(key) {
            Some(v) => v
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .unwrap_or(default),
            None => default,
        }
    }
    /// core.py:94-96: expand `~` and `%VAR%` (VAR from this config's env view).
    pub fn expand(&self, s: &str) -> String {
        expand_with(s, |k| self.env_var(k), self.home())
    }
    /// core.py:99-102: `;`-separated list, expand each, drop empties.
    pub fn paths(&self, key: &str, default: &str) -> Vec<PathBuf> {
        self.str(key, default)
            .split(';')
            .map(|p| self.expand(p.trim()))
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .collect()
    }
    /// Home dir from this config's env view (USERPROFILE, then HOME).
    pub fn home(&self) -> PathBuf {
        self.env_var("USERPROFILE")
            .or_else(|| self.env_var("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Expand a leading `~` and every `%VAR%` (unknown vars are left verbatim,
/// like os.path.expandvars).
pub fn expand_with(s: &str, var: impl Fn(&str) -> Option<String>, home: PathBuf) -> String {
    let mut s = s.to_string();
    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
        s = format!("{}{}", home.display(), &s[1..]);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 => {
                let name = &after[..j];
                match var(name) {
                    Some(v) => out.push_str(&v),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `.env` beside the executable, then the one in the app data dir. The second
/// wins: an update replaces the program folder, the data dir survives it.
pub fn load_env_files() -> HashMap<String, String> {
    merge_env_files(&[exe_dir(), app_data_dir(&Config::default())])
}

fn merge_env_files(dirs: &[PathBuf]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for d in dirs {
        out.extend(parse_env(
            &fs::read_to_string(d.join(".env")).unwrap_or_default(),
        ));
    }
    out
}

#[cfg(test)]
mod env_files_tests {
    use super::*;

    #[test]
    fn data_dir_env_wins_and_missing_files_are_empty() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dirs = [a.path().to_path_buf(), b.path().to_path_buf()];
        assert!(merge_env_files(&dirs).is_empty());
        fs::write(a.path().join(".env"), "K=exe\nONLY=1\n").unwrap();
        fs::write(b.path().join(".env"), "K=data\n").unwrap();
        let m = merge_env_files(&dirs);
        assert_eq!((m["K"].as_str(), m["ONLY"].as_str()), ("data", "1"));
    }
}

/// Process-wide config, loaded once.
pub fn config() -> &'static Config {
    static CFG: OnceLock<Config> = OnceLock::new();
    CFG.get_or_init(Config::load_default)
}

// ---------------------------------------------------------------- paths

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `%APPDATA%\<name>` on Windows, `~/.config/<name>` elsewhere.
pub fn roaming_dir(cfg: &Config, name: &str) -> PathBuf {
    if cfg!(windows)
        && let Some(a) = cfg.env_only("APPDATA")
    {
        return PathBuf::from(a).join(name);
    }
    if cfg!(target_os = "macos") {
        return cfg.home().join("Library/Application Support").join(name);
    }
    if let Some(x) = cfg
        .env_only("XDG_CONFIG_HOME")
        .filter(|x| x.starts_with('/'))
    {
        return PathBuf::from(x).join(name);
    }
    cfg.home().join(".config").join(name)
}

/// The Rust build's own data dir (position.json, logs, pets/picker settings).
pub fn app_data_dir(cfg: &Config) -> PathBuf {
    roaming_dir(cfg, APP_DIR_NAME)
}

// ---------------------------------------------------------------- atomic write

/// Atomic replace: unique `<name>.<rand>.tmp` in the same dir (`create_new`, so
/// a pre-planted file/symlink is never followed) → write → flush → fsync →
/// rename over target. On unix an existing target keeps its mode. On failure
/// the temp file is removed. Never keeps a backup copy (aisecrets.py:444-449).
/// Parent dir is created if missing.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_impl(path, bytes, false)
}

/// Like [`atomic_write`] but for secrets: on unix the file is always mode 0600
/// (created 0600, so never briefly readable). Windows: same as `atomic_write`.
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_impl(path, bytes, true)
}

fn tmp_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}{:x}", std::process::id(), nanos, n)
}

fn atomic_write_impl(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!("{name}.{}.tmp", tmp_suffix()));
    let res = (|| {
        let mut oo = fs::OpenOptions::new();
        oo.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            oo.mode(0o600);
        }
        let mut f = oo.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if private {
                0o600
            } else {
                fs::metadata(path).map_or(0o600, |m| m.permissions().mode() & 0o7777)
            };
            f.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = private;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Atomic JSON write (pretty, UTF-8, `ensure_ascii=False` equivalent).
pub fn atomic_write_json<T: serde::Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    atomic_write(path, &bytes)
}

// ---------------------------------------------------------------- time

/// Seconds since the UNIX epoch as f64 (Python `time.time()`).
pub fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Injectable clock: every scheduler takes `&dyn Clock` so tests are deterministic.
pub trait Clock: Send + Sync {
    fn now(&self) -> f64;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> f64 {
        now_epoch()
    }
}

/// `clock12` (sidecar/core): `1:30:05 pm` — no zero padding on the hour,
/// lowercase am/pm. `with_secs=false` gives `1:30 pm`.
pub fn clock12(h24: u32, m: u32, s: u32, with_secs: bool) -> String {
    let ap = if h24 < 12 { "am" } else { "pm" };
    let h = match h24 % 12 {
        0 => 12,
        h => h,
    };
    if with_secs {
        format!("{h}:{m:02}:{s:02} {ap}")
    } else {
        format!("{h}:{m:02} {ap}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parser_matches_python() {
        let m = parse_env("# c\n\nexport A = 1\nB='x y'\nC=\"q\"\nD=\"unbalanced\nE\n=F\nA=2\n");
        assert_eq!(m["A"], "2");
        assert_eq!(m["B"], "x y");
        assert_eq!(m["C"], "q");
        assert_eq!(m["D"], "\"unbalanced");
        assert!(!m.contains_key("E"));
        assert_eq!(m.len(), 4);
    }

    #[test]
    fn config_order_and_expand() {
        let file = HashMap::from([("K".into(), "file".into()), ("EMPTY".into(), String::new())]);
        let env = HashMap::from([
            ("K".into(), "env".into()),
            ("EMPTY".into(), "fromenv".into()),
            ("USERPROFILE".into(), "C:\\U".into()),
            ("X".into(), "xx".into()),
        ]);
        let c = Config::from_maps(file, env);
        assert_eq!(c.str("K", "d"), "file");
        assert_eq!(c.str("EMPTY", "d"), "fromenv");
        assert_eq!(c.str("NOPE", "d"), "d");
        assert_eq!(
            c.expand("~\\a\\%X%\\%NOPE%\\50%"),
            "C:\\U\\a\\xx\\%NOPE%\\50%"
        );
        assert_eq!(c.float("K", 1.5), 1.5);
        assert_eq!(
            c.paths("NOPE", "a; ;%X%"),
            vec![PathBuf::from("a"), PathBuf::from("xx")]
        );
    }

    #[test]
    fn atomic_tmp_names_unique_and_no_leftovers() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f.txt");
        assert_ne!(tmp_suffix(), tmp_suffix());
        atomic_write(&p, b"1").unwrap();
        atomic_write(&p, b"2").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"2");
        let n = fs::read_dir(d.path()).unwrap().count();
        assert_eq!(n, 1);
        // fixed legacy tmp name is not touched
        fs::write(d.path().join("g.txt.tmp"), b"x").unwrap();
        atomic_write(&d.path().join("g.txt"), b"y").unwrap();
        assert_eq!(fs::read(d.path().join("g.txt.tmp")).unwrap(), b"x");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_modes() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a");
        fs::write(&p, b"o").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        atomic_write(&p, b"n").unwrap();
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let q = d.path().join("secret");
        atomic_write_private(&q, b"t").unwrap();
        assert_eq!(
            fs::metadata(&q).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&q, fs::Permissions::from_mode(0o644)).unwrap();
        atomic_write_private(&q, b"t2").unwrap();
        assert_eq!(
            fs::metadata(&q).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn atomic_write_roundtrip_no_tmp_left() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("f.json");
        atomic_write_json(&p, &serde_json::json!({"a": "سلام"})).unwrap();
        assert!(fs::read_to_string(&p).unwrap().contains("سلام"));
        assert!(!d.path().join("sub").join("f.json.tmp").exists());
    }

    #[test]
    fn clock12_format() {
        assert_eq!(clock12(13, 30, 5, true), "1:30:05 pm");
        assert_eq!(clock12(0, 5, 0, false), "12:05 am");
        assert_eq!(clock12(12, 0, 0, false), "12:00 pm");
    }
}
