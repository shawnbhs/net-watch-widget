//! Settings, the per-provider env table and the sandbox path guard.
//! Port of ailogin.py:69-448.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// ailogin.py:110-126 — wait window, poll interval, exit grace, stop grace,
/// removal retries.
pub const LOGIN_WAIT: f64 = 300.0;
pub const LOGIN_POLL: f64 = 1.0;
pub const EXIT_GRACE: f64 = 3.0;
pub const STOP_GRACE: f64 = 5.0;
pub const REMOVE_TRIES: u32 = 10;
pub const REMOVE_DELAY: f64 = 0.2;

/// The `.env` view ailogin reads (ailogin.py:77-103). Kept separate from
/// `nw_core::Config` because `provider_env_spec` must tell "unset" from
/// "set to empty" (ailogin.py:283-288), which `Config` cannot.
#[derive(Debug, Clone, Default)]
pub struct LoginSettings {
    file: HashMap<String, String>,
    env: HashMap<String, String>,
}

impl LoginSettings {
    /// `.env` beside the executable (same parser as core: `nw_core::parse_env`)
    /// plus the real process environment.
    pub fn load_default() -> Self {
        let text = std::fs::read_to_string(nw_core::exe_dir().join(".env")).unwrap_or_default();
        Self {
            file: nw_core::parse_env(&text),
            env: std::env::vars().collect(),
        }
    }
    /// Test constructor.
    pub fn from_maps(file: HashMap<String, String>, env: HashMap<String, String>) -> Self {
        Self { file, env }
    }
    fn raw(&self, key: &str) -> Option<&str> {
        self.file
            .get(key)
            .or_else(|| self.env.get(key))
            .map(String::as_str)
    }
    /// ailogin.py:100-103 — `.env`, else process env, else default; stripped;
    /// empty means default. Note: a key present-but-empty in `.env` hides the
    /// process env (Python `ENV.get(key, os.environ.get(...))`).
    pub fn env_str(&self, key: &str, default: &str) -> String {
        let v = self.raw(key).unwrap_or("").trim();
        if v.is_empty() {
            default.to_string()
        } else {
            v.to_string()
        }
    }
    fn present(&self, key: &str) -> bool {
        self.file.contains_key(key) || self.env.contains_key(key)
    }
}

/// ailogin.py:129-143 — a usable provider slug or None.
pub fn slug(value: &str) -> Option<String> {
    let s = value.trim().to_lowercase();
    (!s.is_empty()).then_some(s)
}

/// ailogin.py:178 / 183-188.
pub const HOME_ROOT_VARS: [&str; 2] = ["HOME", "USERPROFILE"];
pub const XDG_DIRS: [(&str, &[&str]); 4] = [
    ("XDG_CONFIG_HOME", &[".config"]),
    ("XDG_DATA_HOME", &[".local", "share"]),
    ("XDG_STATE_HOME", &[".local", "state"]),
    ("XDG_CACHE_HOME", &[".cache"]),
];

/// One row of the per-provider override table (ailogin.py:233-262).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSpec {
    pub provider: String,
    pub home_vars: Vec<String>,
    /// Empty string = disabled (ailogin.py:283-288).
    pub config_var: String,
    pub config_rel: String,
    pub cred_rel: String,
    pub cmd_key: String,
    pub unset_vars: Vec<String>,
    pub login_suffix: Vec<String>,
}

/// Providers in the table, in table order (ailogin.py:233-262).
pub const TABLE_PROVIDERS: [&str; 2] = ["claude", "codex"];

fn base_row(slug: &str) -> Option<ProviderSpec> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match slug {
        "claude" => Some(ProviderSpec {
            provider: "claude".into(),
            home_vars: s(&["HOME"]),
            config_var: "CLAUDE_CONFIG_DIR".into(),
            config_rel: ".claude".into(),
            cred_rel: ".claude/.credentials.json".into(),
            cmd_key: "AI_LOGIN_CMD_CLAUDE".into(),
            unset_vars: s(&[
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_API_KEY",
                "CLAUDE_CODE_OAUTH_TOKEN",
            ]),
            login_suffix: s(&["auth", "login"]),
        }),
        "codex" => Some(ProviderSpec {
            provider: "codex".into(),
            home_vars: s(&["HOME"]),
            config_var: "CODEX_HOME".into(),
            config_rel: ".codex".into(),
            cred_rel: ".codex/auth.json".into(),
            cmd_key: "AI_LOGIN_CMD_CODEX".into(),
            unset_vars: s(&["OPENAI_API_KEY", "OPENAI_BASE_URL"]),
            login_suffix: vec![],
        }),
        _ => None,
    }
}

fn split_semis(raw: &str) -> Vec<String> {
    raw.split(';')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect()
}

/// ailogin.py:265-302 — the table row with `.env` overrides folded in.
pub fn provider_env_spec(settings: &LoginSettings, provider: &str) -> Option<ProviderSpec> {
    let slug = slug(provider)?;
    let mut spec = base_row(&slug)?;
    let up = slug.to_uppercase();
    let raw_home = settings.env_str(&format!("AI_LOGIN_HOME_VARS_{up}"), "");
    if !raw_home.is_empty() {
        spec.home_vars = split_semis(&raw_home);
    }
    let key = format!("AI_LOGIN_CONFIG_VAR_{up}");
    if settings.present(&key) {
        spec.config_var = settings.raw(&key).unwrap_or("").trim().to_string();
    }
    spec.config_rel = settings.env_str(&format!("AI_LOGIN_CONFIG_REL_{up}"), &spec.config_rel);
    spec.cred_rel = settings.env_str(&format!("AI_LOGIN_CRED_REL_{up}"), &spec.cred_rel);
    let raw_unset = settings.env_str(&format!("AI_LOGIN_UNSET_VARS_{up}"), "");
    if !raw_unset.is_empty() {
        spec.unset_vars = split_semis(&raw_unset);
    }
    let raw_suffix = settings.env_str(&format!("AI_LOGIN_SUBCOMMAND_{up}"), "");
    if !raw_suffix.is_empty()
        && let Some(words) = shlex_split(&raw_suffix)
    {
        spec.login_suffix = words;
    }
    Some(spec)
}

/// ailogin.py:562-578 — configured login argv, never a shell string.
pub fn login_command(settings: &LoginSettings, provider: &str) -> Option<Vec<String>> {
    let spec = provider_env_spec(settings, provider)?;
    // ailogin.py:571 reads with default "" — NOT core.py's defaults; an
    // isolated login needs an explicitly configured command.
    let raw = settings.env_str(&spec.cmd_key, "");
    let argv = shlex_split(raw.trim())?;
    (!argv.is_empty()).then_some(argv)
}

/// POSIX `shlex.split` (quotes, backslash escapes, `#` is NOT a comment —
/// Python's `shlex.split` default `comments=False`). `None` on an unclosed
/// quote or trailing escape, like Python's ValueError.
pub fn shlex_split(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut have = false;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            c if c.is_whitespace() => {
                if have {
                    out.push(std::mem::take(&mut cur));
                    have = false;
                }
            }
            '\'' => {
                have = true;
                loop {
                    match it.next()? {
                        '\'' => break,
                        ch => cur.push(ch),
                    }
                }
            }
            '"' => {
                have = true;
                loop {
                    match it.next()? {
                        '"' => break,
                        '\\' => {
                            let n = it.next()?;
                            if !matches!(n, '\\' | '"' | '$' | '`' | '\n') {
                                cur.push('\\');
                            }
                            cur.push(n);
                        }
                        ch => cur.push(ch),
                    }
                }
            }
            '\\' => {
                have = true;
                cur.push(it.next()?);
            }
            ch => {
                have = true;
                cur.push(ch);
            }
        }
    }
    if have {
        out.push(cur);
    }
    Some(out)
}

/// ailogin.py:305-315 — split a relative path, rejecting `..` and absolutes.
pub fn rel_parts(rel: &str) -> Result<Vec<String>, String> {
    let norm = rel.replace('\\', "/");
    let parts: Vec<String> = norm
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .map(String::from)
        .collect();
    let abs = rel.starts_with('/')
        || rel.starts_with('\\')
        || Path::new(rel).is_absolute()
        || has_drive(rel);
    if parts.iter().any(|p| p == "..") || abs {
        return Err(format!("relative path escapes the sandbox: {rel:?}"));
    }
    Ok(parts)
}

fn has_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Lexical `os.path.abspath` + `normcase` (ailogin.py:409-419). No symlink
/// resolution, `..` collapsed textually, case-folded on Windows.
pub fn norm_path(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn norm_key(p: &Path) -> String {
    let s = norm_path(p).to_string_lossy().into_owned();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s
    }
}

/// ailogin.py:409-419 — child is parent or underneath it; separator-aware so
/// `C:\foo` never matches `C:\foobar`.
pub fn is_within(child: &Path, parent: &Path) -> bool {
    let c = norm_key(child);
    let p = norm_key(parent);
    let sep = std::path::MAIN_SEPARATOR;
    c == p || c.starts_with(&format!("{}{sep}", p.trim_end_matches(sep)))
}

/// Everything the guard needs to know about the machine, injected so tests
/// never consult the real home (ailogin.py:349-406).
#[derive(Debug, Clone, Default)]
pub struct PathContext {
    /// `os.path.expanduser("~")`.
    pub home: Option<PathBuf>,
    /// `tempfile.gettempdir()` — the only place a sandbox may live.
    pub temp: PathBuf,
    /// USERPROFILE / APPDATA / LOCALAPPDATA / XDG_CONFIG_HOME values.
    pub env_roots: Vec<PathBuf>,
    /// Parent dirs of every CLI credential file the vault reads
    /// (`aiaccounts.cli_cred_paths`), incl. `\\wsl.localhost` homes.
    pub cred_dirs: Vec<PathBuf>,
    /// The application directory (ailogin.py:391 — "this repository").
    pub app_dir: Option<PathBuf>,
}

impl PathContext {
    /// The real machine. Credential dirs come from the vault crate later.
    pub fn from_system(cred_dirs: Vec<PathBuf>) -> Self {
        let env = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = env("USERPROFILE").or_else(|| env("HOME"));
        let env_roots = ["USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME"]
            .iter()
            .filter_map(|k| env(k))
            .collect();
        Self {
            home,
            temp: std::env::temp_dir(),
            env_roots,
            cred_dirs,
            app_dir: Some(nw_core::exe_dir()),
        }
    }

    /// ailogin.py:349-406 — protected roots minus any ancestor of temp.
    pub fn protected_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(home) = &self.home {
            roots.push(home.clone());
            for p in TABLE_PROVIDERS {
                if let Some(row) = base_row(p)
                    && let Ok(parts) = rel_parts(&row.config_rel)
                {
                    roots.push(parts.iter().fold(home.clone(), |a, b| a.join(b)));
                }
            }
        }
        roots.extend(self.env_roots.iter().cloned());
        roots.extend(self.cred_dirs.iter().cloned());
        if let Some(a) = &self.app_dir {
            roots.push(a.clone());
        }
        roots
            .into_iter()
            .filter(|r| !is_within(&self.temp, r))
            .map(|r| norm_path(&r))
            .collect()
    }

    /// ailogin.py:422-448 — raise (Err) rather than return a flag; the
    /// strings are verbatim.
    pub fn assert_sandbox_path_safe(&self, path: &Path) -> Result<(), String> {
        if path.as_os_str().is_empty() {
            return Err("sandbox path is empty".into());
        }
        let full = norm_path(path);
        for root in self.protected_roots() {
            if is_within(&full, &root) {
                return Err(format!(
                    "refusing sandbox inside a protected directory: {}",
                    full.display()
                ));
            }
        }
        if !is_within(&full, &self.temp) {
            return Err(format!(
                "refusing sandbox outside the temporary directory: {}",
                full.display()
            ));
        }
        Ok(())
    }
}

/// ailogin.py:318-344 — every home-resolution variable pointing at the
/// sandbox; XDG dirs are created (failure tolerated, the name is still set).
pub fn home_override_env(root: &Path) -> Vec<(String, String)> {
    let r = root.to_string_lossy().into_owned();
    let mut over: Vec<(String, String)> = HOME_ROOT_VARS
        .iter()
        .map(|n| (n.to_string(), r.clone()))
        .collect();
    let (drive, tail) = splitdrive(&r);
    over.push(("HOMEDRIVE".into(), drive.to_string()));
    over.push((
        "HOMEPATH".into(),
        if tail.is_empty() {
            r.clone()
        } else {
            tail.to_string()
        },
    ));
    for (name, parts) in XDG_DIRS {
        let path = parts.iter().fold(root.to_path_buf(), |a, b| a.join(b));
        let _ = create_private_dir_all(&path);
        over.push((name.to_string(), path.to_string_lossy().into_owned()));
    }
    over
}

/// `os.path.splitdrive` for `C:\x` and `\\server\share\x`; POSIX → ("", p).
pub fn splitdrive(p: &str) -> (&str, &str) {
    if cfg!(windows) {
        if has_drive(p) {
            return p.split_at(2);
        }
        let b = p.as_bytes();
        if b.len() > 2 && (b[0] == b'\\' || b[0] == b'/') && (b[1] == b'\\' || b[1] == b'/') {
            // \\server\share
            let rest = &p[2..];
            let mut seps = rest.match_indices(['\\', '/']).map(|(i, _)| i + 2);
            if let Some(_s1) = seps.next() {
                let end = seps.next().unwrap_or(p.len());
                return p.split_at(end);
            }
        }
    }
    ("", p)
}

/// `os.makedirs(path, mode=0o700, exist_ok=True)`.
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}
