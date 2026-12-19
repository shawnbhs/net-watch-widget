//! nw-credsources — read-only discovery of AI credentials on disk
//! (port of aicredsources.py; spec F3-ai.md §6, invariants 4 and 8).
//!
//! Nothing here writes, decrypts or spawns by default:
//! - SQLite opened `mode=ro` + `PRAGMA query_only=1`, never `immutable=1`.
//! - Copilot `auth.db` is reported as encrypted and never opened.
//! - `gh auth token` runs only through [`GhCli`] and only when the caller
//!   passes `allow_subprocess = true`; scans never do.
//! - [`scan_all`] with `include_creds = false` and [`ui_rows`] carry no token
//!   material by construction (the UI view is a field whitelist, sidecar.py:1345-1364).

mod cli;
mod common;
mod readers;
mod store;

pub use cli::{
    CAND_ABSENT, CAND_LIVE, CAND_STALE, CAND_UNKNOWN_AGE, CAND_UNREACHABLE, CAND_UNREADABLE,
    Candidate,
};
pub use common::*;
pub use readers::{GhOutput, copilot_token_via_gh, cursor_user_id, windsurf_cached_plan};
pub use store::ro_uri;

use nw_core::{Clock, Config};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

/// Port seam for `aiaccounts.cli_cred_paths` (aiaccounts.py:630-653).
/// `None` = module unavailable (Python ImportError path).
pub trait Accounts {
    fn cli_cred_paths(&self, provider: &str) -> Option<Vec<String>>;
}

/// The real `cli_cred_paths`: `<PROVIDER>_CRED_PATHS` (`;`-list) first, then
/// `~/<tail>`, then each WSL home; duplicates dropped case-insensitively.
pub struct CliPaths<'a> {
    pub cfg: &'a Config,
    /// `None` = enumerate `\\wsl.localhost\<distro>\home\<user>` (Windows only);
    /// tests pass `Some(vec![])` so nothing outside the sandbox is touched.
    pub wsl_homes: Option<Vec<PathBuf>>,
}

impl Accounts for CliPaths<'_> {
    fn cli_cred_paths(&self, provider: &str) -> Option<Vec<String>> {
        let (tail, key): (&[&str], &str) = match provider {
            "claude" => (&[".claude", ".credentials.json"], "CLAUDE_CRED_PATHS"),
            "codex" => (&[".codex", "auth.json"], "CODEX_CRED_PATHS"),
            _ => return Some(Vec::new()),
        };
        let join = |base: PathBuf| tail.iter().fold(base, |p, t| p.join(t));
        let mut cands: Vec<String> = self
            .cfg
            .env_only(key)
            .unwrap_or_default()
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| self.cfg.expand(p))
            .collect();
        cands.push(p2s(&join(self.cfg.home())));
        let homes = self.wsl_homes.clone().unwrap_or_else(wsl_homes);
        cands.extend(homes.into_iter().map(|h| p2s(&join(h))));
        let mut seen = std::collections::HashSet::new();
        // ponytail: normcase = lowercase + `/`→`\` on every OS (Python only does it on Windows); fine for dedupe.
        // Linux file systems are case-sensitive: only fold case on Windows/macOS.
        let fold = cfg!(any(windows, target_os = "macos"));
        cands.retain(|p| {
            seen.insert(if fold {
                p.to_lowercase().replace('/', "\\")
            } else {
                p.clone()
            })
        });
        Some(cands)
    }
}

/// aiaccounts.py:603-627 — best effort, capped at 8 distros × 16 users.
fn wsl_homes() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let Ok(distros) = std::fs::read_dir(r"\\wsl.localhost") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in distros.flatten().take(8) {
        let home = d.path().join("home");
        let Ok(users) = std::fs::read_dir(&home) else {
            continue;
        };
        out.extend(users.flatten().take(16).map(|u| u.path()));
    }
    out
}

/// Seam for the `gh` subprocess (aicredsources.py:673-711). Off unless opted in.
pub trait GhCli {
    fn which(&self) -> Option<String>;
    /// Run `gh auth token`; `Err` carries an error KIND, never output.
    fn auth_token(&self, exe: &str, timeout_secs: u64) -> Result<GhOutput, String>;
}

/// Real `gh` runner — hidden window, stdin closed, stderr dropped, hard timeout.
pub struct SystemGh;

impl GhCli for SystemGh {
    fn which(&self) -> Option<String> {
        let path = std::env::var_os("PATH")?;
        let names: &[&str] = if cfg!(windows) {
            &["gh.exe", "gh"]
        } else {
            &["gh"]
        };
        std::env::split_paths(&path)
            .flat_map(|d| names.iter().map(move |n| d.join(n)))
            .find(|p| p.is_file())
            .map(|p| p2s(&p))
    }
    fn auth_token(&self, exe: &str, timeout_secs: u64) -> Result<GhOutput, String> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        let mut cmd = Command::new(exe);
        cmd.args(["auth", "token"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("{:?}", e.kind()))?;
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        // ponytail: stdout read after exit — a token is far below the pipe buffer.
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    let mut s = String::new();
                    if let Some(mut o) = child.stdout.take() {
                        let _ = o.read_to_string(&mut s);
                    }
                    return Ok(GhOutput {
                        code: st.code().unwrap_or(-1),
                        stdout: s,
                    });
                }
                Ok(None) if Instant::now() > deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("TimeoutExpired".into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(format!("{:?}", e.kind())),
            }
        }
    }
}

/// Everything a scan depends on, injected (no process-global state).
pub struct Ctx<'a> {
    pub cfg: &'a Config,
    pub clock: &'a dyn Clock,
    pub accounts: Option<&'a dyn Accounts>,
    pub gh: Option<&'a dyn GhCli>,
    /// `false` models the Python "no sqlite3 module" degrade path.
    pub sqlite: bool,
    /// `false` models the Python "no tomllib" degrade path.
    pub toml: bool,
    /// aiproviders.CRED_MAX_STALE override; non-positive / non-finite is ignored.
    pub max_stale: Option<f64>,
    /// aiproviders.cred_expiry port, tried before the built-in fields.
    pub cred_expiry: Option<fn(&str, &Value) -> Option<f64>>,
}

impl<'a> Ctx<'a> {
    pub fn new(cfg: &'a Config, clock: &'a dyn Clock, accounts: &'a dyn Accounts) -> Self {
        Ctx {
            cfg,
            clock,
            accounts: Some(accounts),
            gh: None,
            sqlite: true,
            toml: true,
            max_stale: None,
            cred_expiry: None,
        }
    }
}

/// aicredsources.py:225-232
pub fn provider_slugs() -> Vec<&'static str> {
    SLUGS.to_vec()
}

/// aicredsources.py:511-541 — every candidate location, best first; unknown slug = empty.
pub fn cred_locations(c: &Ctx, provider: &str) -> Vec<Loc> {
    match provider {
        "claude" | "codex" => readers::cli_locations(c, provider),
        "cursor" => readers::cursor_locations(c),
        "copilot" => readers::copilot_locations(c),
        "windsurf" => readers::windsurf_locations(c),
        "devin" => readers::devin_locations(c),
        "kimi" => readers::kimi_locations(c),
        "cline" => readers::cline_locations(c),
        _ => Vec::new(),
    }
}

/// aicredsources.py:1061-1079
pub fn cli_cred_candidates(c: &Ctx, provider: &str) -> Vec<Candidate> {
    cli::cli_cred_candidates(c, provider)
}

/// aicredsources.py:1196-1243 — `Ok(credential)` or `Err(reason)`. The
/// credential holds secrets: never log, Display or ship it to the renderer.
pub fn read_cred(c: &Ctx, provider: &str, allow_subprocess: bool) -> Result<Value, String> {
    match provider {
        "claude" | "codex" => cli::read_cli(c, provider),
        "copilot" => readers::read_copilot(c, allow_subprocess),
        "cursor" => readers::read_cursor(c),
        "windsurf" => readers::read_windsurf(c),
        "devin" => readers::read_devin(c),
        "kimi" => readers::read_kimi(c),
        "cline" => readers::read_cline(c),
        p if SLUGS.contains(&p) => Err(format!(
            "{R_NO_SOURCE}: no credential location has been established for '{p}' yet, so there is nothing to \
discover. Add the account by hand once its token location is known."
        )),
        p => Err(format!("{R_UNKNOWN_PROVIDER}: '{p}'")),
    }
}

/// aicredsources.py:1263-1312 — credential-free diagnostics for one slug.
#[derive(Debug, Clone, Serialize)]
pub struct Description {
    pub provider: String,
    pub known: bool,
    pub found: bool,
    pub reason: Option<String>,
    pub locations: Vec<Loc>,
    pub candidates: Vec<Candidate>,
    pub source: Option<String>,
}

pub fn describe(c: &Ctx, slug: &str) -> Description {
    let locations = cred_locations(c, slug);
    let candidates = cli_cred_candidates(c, slug);
    let r = read_cred(c, slug, false);
    Description {
        provider: slug.to_string(),
        known: SLUGS.contains(&slug),
        found: r.is_ok(),
        reason: r.err(),
        source: cli::cli_source(&candidates, &locations),
        locations,
        candidates,
    }
}

/// One provider in a scan (aicredsources.py:1345-1371).
#[derive(Debug, Clone, Serialize)]
pub struct ScanRecord {
    pub provider: String,
    pub found: bool,
    pub reason: Option<String>,
    pub locations: Vec<Loc>,
    pub source: Option<String>,
    pub source_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<Candidate>,
    /// Present only when `include_creds`; SECRET.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cred: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Scan {
    pub generated_at: Option<String>,
    /// Ordered by [`SLUGS`].
    pub providers: Vec<ScanRecord>,
    pub found: Vec<String>,
    pub missing: Vec<String>,
}

/// aicredsources.py:1315-1375. Pass `include_creds = false` for anything
/// shown or logged. Never spawns (`allow_subprocess` is always false here).
pub fn scan_all(c: &Ctx, include_creds: bool) -> Scan {
    let mut providers = Vec::new();
    for slug in SLUGS {
        let locations = cred_locations(c, slug);
        let r = read_cred(c, slug, false);
        let candidates = cli_cred_candidates(c, slug);
        let chosen = cli::cli_source(&candidates, &locations);
        let src = locations
            .iter()
            .find(|l| l.exists && chosen.as_ref().is_none_or(|ch| &l.path == ch));
        let (source, source_kind) =
            src.map_or((None, None), |l| (Some(l.path.clone()), Some(l.kind)));
        let (found, reason, cred) = match r {
            Ok(v) => (true, None, include_creds.then_some(v)),
            Err(why) => (false, Some(why), None),
        };
        providers.push(ScanRecord {
            provider: slug.to_string(),
            found,
            reason,
            locations,
            source,
            source_kind,
            candidates,
            cred,
        });
    }
    let mut found: Vec<String> = providers
        .iter()
        .filter(|r| r.found)
        .map(|r| r.provider.clone())
        .collect();
    let mut missing: Vec<String> = providers
        .iter()
        .filter(|r| !r.found)
        .map(|r| r.provider.clone())
        .collect();
    found.sort();
    missing.sort();
    Scan {
        generated_at: iso(Some(c.clock.now())),
        providers,
        found,
        missing,
    }
}

/// Whitelisted location for the UI (sidecar.py:1345-1364).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UiLoc {
    pub path: String,
    pub kind: &'static str,
    pub exists: bool,
    pub confidence: &'static str,
    pub key: Option<String>,
    pub note: Option<String>,
    pub size: Option<u64>,
    pub mtime: Option<f64>,
}

/// One `ai_cred_sources` row (sidecar.py:1454-1472). No secret field exists.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UiRow {
    pub provider: String,
    pub found: bool,
    pub reason: Option<String>,
    pub source: Option<String>,
    pub source_kind: Option<&'static str>,
    pub locations: Vec<UiLoc>,
    pub in_vault: bool,
    pub account_id: Option<String>,
    pub matched_by: Option<String>,
}

/// Vault match result: (already registered, account id, how matched).
pub type VaultMatch = (bool, Option<String>, Option<String>);

/// sidecar.py:1442-1478 — UI rows from a redacted scan, sorted by slug.
/// `in_vault(provider, source)` is the vault's identity matcher, called only when found.
pub fn ui_rows(c: &Ctx, in_vault: impl Fn(&str, Option<&str>) -> VaultMatch) -> Vec<UiRow> {
    let scan = scan_all(c, false);
    let mut rows: Vec<UiRow> = scan
        .providers
        .into_iter()
        .map(|r| {
            let (known, aid, how) = if r.found {
                in_vault(&r.provider, r.source.as_deref())
            } else {
                (false, None, None)
            };
            UiRow {
                locations: r
                    .locations
                    .into_iter()
                    .map(|l| UiLoc {
                        path: l.path,
                        kind: l.kind,
                        exists: l.exists,
                        confidence: l.confidence,
                        key: l.key,
                        note: l.note,
                        size: l.size,
                        mtime: l.mtime,
                    })
                    .collect(),
                provider: r.provider,
                found: r.found,
                reason: r.reason,
                source: r.source,
                source_kind: r.source_kind,
                in_vault: known,
                account_id: aid,
                matched_by: how,
            }
        })
        .collect();
    rows.sort_by(|a, b| a.provider.cmp(&b.provider));
    rows
}
