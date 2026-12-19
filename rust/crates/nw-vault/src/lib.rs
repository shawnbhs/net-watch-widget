//! nw-vault: the multi-account AI credential vault — port of `aiaccounts.py`
//! plus the first-run import latch from `core.py:3513-3832`.
//!
//! Durability rules (aiaccounts.py:24-35): every write is atomic, no `.bak`,
//! a corrupt vault loads as an empty store, and nothing here logs, prints or
//! formats a credential value. `Account` and `VaultDoc` have hand-written
//! `Debug` impls that never print `cred`.
//!
//! Sibling crates are reached through traits defined here (SHARED-BRIEF):
//! [`SecretStore`] (nw-secrets adapts to it), [`Identity`] (aiproviders
//! fingerprint candidates) and [`CliSource`] (paths + aicredsources aging).

use nw_core::{Config, LEGACY_APP_DIR_NAME};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// aiaccounts.py:141
pub const VERSION: i64 = 1;
/// aicredsources.py:971 — verdict name for a copy past renewal.
pub const CAND_STALE: &str = "stale";
/// aiaccounts.py:950 — providers the CLI import walks, in this order.
pub const IMPORT_PROVIDERS: [&str; 2] = ["claude", "codex"];

// ============================================================ storage seam

/// aisecrets read statuses (aisecrets.py:524-557).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadStatus {
    Ok,
    /// Missing file, path through a non-directory, or zero bytes.
    Absent,
    /// Bytes present but they did not unwrap.
    Unreadable,
    /// An OS error other than not-found.
    Error,
}

/// Write failures a [`SecretStore`] reports. `Unreadable`/`Verification`
/// are refusals (aiaccounts.py:57-93); `Io` is a transient failure.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("vault unreadable; write refused")]
    Unreadable,
    #[error("vault verification failed; write refused")]
    Verification,
    #[error("vault write failed: {0}")]
    Io(#[from] io::Error),
}

/// Where the vault bytes live. nw-secrets (DPAPI envelope) is adapted to
/// this by the controller; [`PlainStore`] is the plaintext fallback.
pub trait SecretStore: Send + Sync {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus);
    fn write(
        &self,
        path: &Path,
        data: &[u8],
        allow_unreadable_overwrite: bool,
    ) -> Result<(), StoreError>;
}

/// Atomic write; on unix the temp file is created 0600 so the vault is owner-only from the first
/// byte (task A5). Windows keeps `nw_core::atomic_write` unchanged.
#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    nw_core::atomic_write(path, bytes)
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let res = (|| {
        // A stale temp may carry looser permissions; start clean so mode(0o600) applies.
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
        return res;
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Plaintext store: the branch aiaccounts.py:259-263 / 372-394 takes when
/// aisecrets is unavailable. Atomic via `nw_core::atomic_write`.
pub struct PlainStore;

impl SecretStore for PlainStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        match fs::read(path) {
            Ok(b) if b.is_empty() => (None, ReadStatus::Absent),
            Ok(b) => (Some(b), ReadStatus::Ok),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                (None, ReadStatus::Absent)
            }
            Err(_) => (None, ReadStatus::Error),
        }
    }
    fn write(
        &self,
        path: &Path,
        data: &[u8],
        _allow_unreadable_overwrite: bool,
    ) -> Result<(), StoreError> {
        write_private(path, data).map_err(StoreError::Io)
    }
}

// ============================================================ identity seam

/// Durable account identity (aiproviders.py:745-860). Implementations must
/// return non-secret strings only.
pub trait Identity: Send + Sync {
    /// `aiproviders.cred_fingerprint_candidates` — best first.
    fn candidates(&self, provider: &str, cred: &Value, cred_path: Option<&str>) -> Vec<String>;
    /// `aiproviders.is_durable_fingerprint`.
    fn is_durable(&self, fp: &str) -> bool;
}

/// Behaviour when aiproviders is unavailable (aiaccounts.py:136-139, 745-747):
/// no extra candidates; only `codex:` fingerprints are durable.
pub struct NoProviders;

impl Identity for NoProviders {
    fn candidates(&self, _provider: &str, _cred: &Value, _cred_path: Option<&str>) -> Vec<String> {
        Vec::new()
    }
    fn is_durable(&self, fp: &str) -> bool {
        fp.starts_with("codex:")
    }
}

// ============================================================ CLI source seam

/// One aicredsources verdict for a candidate path (aiaccounts.py:866-894).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CandVerdict {
    pub state: Option<String>,
    pub reason: Option<String>,
}

/// What the CLI import needs from the filesystem and from aicredsources.
pub trait CliSource {
    /// `cli_cred_paths(provider)` — every candidate, best first.
    fn cred_paths(&self, provider: &str) -> Vec<String>;
    /// `_read_json(path)` — `None` on any failure.
    fn read_json(&self, path: &str) -> Option<Value>;
    /// `aicredsources.cli_cred_candidates(provider)` as `(path, verdict)`.
    /// Empty means "no judgement was made", never "everything is fine".
    fn verdicts(&self, provider: &str) -> Vec<(String, CandVerdict)>;
}

/// aicredsources aging hook for [`FsCliSource`].
pub type AgingFn = Box<dyn Fn(&str) -> Vec<(String, CandVerdict)> + Send + Sync>;

/// Real filesystem source: env paths + home + WSL homes (aiaccounts.py:590-661).
pub struct FsCliSource {
    cfg: Config,
    scan_wsl: bool,
    aging: Option<AgingFn>,
}

impl FsCliSource {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            scan_wsl: true,
            aging: None,
        }
    }
    /// Skip the `\\wsl.localhost` walk (tests; the Python suites stub it too).
    pub fn without_wsl(mut self) -> Self {
        self.scan_wsl = false;
        self
    }
    /// Wire aicredsources' candidate aging.
    pub fn with_aging(mut self, f: AgingFn) -> Self {
        self.aging = Some(f);
        self
    }
}

impl CliSource for FsCliSource {
    fn cred_paths(&self, provider: &str) -> Vec<String> {
        let homes = if self.scan_wsl {
            wsl_homes()
        } else {
            Vec::new()
        };
        cli_cred_paths(&self.cfg, provider, &homes)
    }
    fn read_json(&self, path: &str) -> Option<Value> {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }
    fn verdicts(&self, provider: &str) -> Vec<(String, CandVerdict)> {
        self.aging.as_ref().map(|f| f(provider)).unwrap_or_default()
    }
}

// ============================================================ errors

/// A refusal to destroy recoverable data (aiaccounts.py:77-93). Display is
/// the exact UI string `refusal_reason` returns (aiaccounts.py:105-124);
/// neither contains a path or anything from the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error(
        "vault locked: this machine could not read the accounts already stored, so nothing was overwritten"
    )]
    Unreadable,
    #[error("vault write refused: the encrypted copy did not read back")]
    Verification,
}

impl Refusal {
    /// aiaccounts.py:105-124
    pub fn reason(&self) -> &'static str {
        match self {
            Refusal::Unreadable => {
                "vault locked: this machine could not read the accounts already stored, so nothing was overwritten"
            }
            Refusal::Verification => "vault write refused: the encrypted copy did not read back",
        }
    }
    /// Python exception class name (used in `import failed (T)` notes).
    pub fn type_name(&self) -> &'static str {
        match self {
            Refusal::Unreadable => "VaultUnreadableError",
            Refusal::Verification => "VaultVerificationError",
        }
    }
}

/// Errors from operations that add rows. `NotSaved` is aiaccounts'
/// `VaultNotSavedError` (aiaccounts.py:96-102): a retry may succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("credential not saved")]
    NotSaved,
    #[error("{0}")]
    Refused(#[from] Refusal),
}

impl VaultError {
    pub fn refusal_reason(&self) -> Option<&'static str> {
        refusal_reason(self)
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            VaultError::NotSaved => "VaultNotSavedError",
            VaultError::Refused(r) => r.type_name(),
        }
    }
}

/// aiaccounts.py:105-124 — `None` means "not a refusal".
pub fn refusal_reason(err: &VaultError) -> Option<&'static str> {
    match err {
        VaultError::NotSaved => None,
        VaultError::Refused(r) => Some(r.reason()),
    }
}

// ============================================================ value helpers

/// Python truthiness of a JSON value (`None` = missing key).
pub(crate) fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_none_or(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python `repr(float)` (shortest round-trip, exponent outside 1e-4..1e16).
fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let a = f.abs();
    if a != 0.0 && !(1e-4..1e16).contains(&a) {
        let s = format!("{f:e}");
        if let Some((m, e)) = s.split_once('e')
            && let Ok(exp) = e.parse::<i32>()
        {
            let sign = if exp < 0 { '-' } else { '+' };
            return format!("{m}e{sign}{:02}", exp.abs());
        }
        return s;
    }
    let s = format!("{f}");
    if s.contains('.') { s } else { format!("{s}.0") }
}

/// Python `"%s" % value` for the JSON scalars a credential can hold.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py_float_repr(n.as_f64().unwrap_or(0.0))
            }
        }
        other => other.to_string(),
    }
}

/// `x or default` rendered with `%s`.
fn or_str(v: Option<&Value>, default: &str) -> String {
    match v {
        Some(x) if truthy(Some(x)) => py_str(x),
        _ => default.to_string(),
    }
}

/// Python `json.dumps(..., indent=2)` byte shape: serde pretty output with
/// `ensure_ascii=True` escaping (lowercase `\uXXXX`; ASCII DEL stays raw,
/// as in Python).
pub fn dumps_indent2(v: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let s = serde_json::to_string_pretty(v)?;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    Ok(out.into_bytes())
}

/// `os.path.normcase`: Windows lowercases and turns `/` into `\`.
pub fn normcase(p: &str) -> String {
    if cfg!(windows) {
        p.replace('/', "\\").to_lowercase()
    } else {
        p.to_string()
    }
}

/// `datetime.isoformat()` of a UTC time: microseconds only when non-zero.
pub fn iso_utc(dt: time::OffsetDateTime) -> String {
    let dt = dt.to_offset(time::UtcOffset::UTC);
    let micros = dt.nanosecond() / 1000;
    let base = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

/// aiaccounts.py:429-430
pub fn now_iso() -> String {
    iso_utc(time::OffsetDateTime::now_utc())
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn drop_stale_tmp(tmp: &Path) {
    // aiaccounts.py:397-409
    let _ = fs::remove_file(tmp);
}

// ============================================================ paths

/// aiaccounts.py:172-182 — `AI_ACCOUNTS_FILE` from the PROCESS env only
/// (expanded), else `<roaming>/net-watch-ui/accounts.json`. The Rust build
/// shares the Electron vault on purpose so no account is lost.
pub fn accounts_file(cfg: &Config) -> PathBuf {
    if let Some(v) = cfg.env_only("AI_ACCOUNTS_FILE") {
        return PathBuf::from(cfg.expand(&v));
    }
    nw_core::roaming_dir(cfg, LEGACY_APP_DIR_NAME).join("accounts.json")
}

fn cli_tail(provider: &str) -> Option<(&'static str, &'static str, &'static str)> {
    // aiaccounts.py:590-595 — (dir, file, env key)
    match provider {
        "claude" => Some((".claude", ".credentials.json", "CLAUDE_CRED_PATHS")),
        "codex" => Some((".codex", "auth.json", "CODEX_CRED_PATHS")),
        _ => None,
    }
}

/// aiaccounts.py:630-653 — env entries (process env, aiaccounts.py:598-600),
/// then `~/<tail>`, then each WSL home; deduped by `normcase`, first kept.
pub fn cli_cred_paths(cfg: &Config, provider: &str, wsl_homes: &[String]) -> Vec<String> {
    let Some((dir, file, key)) = cli_tail(provider) else {
        return Vec::new();
    };
    let mut cands: Vec<String> = cfg
        .env_only(key)
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| cfg.expand(p))
        .collect();
    let join = |h: &Path| h.join(dir).join(file).to_string_lossy().into_owned();
    cands.push(join(&cfg.home()));
    for h in wsl_homes {
        cands.push(join(Path::new(h)));
    }
    let mut seen = HashSet::new();
    cands
        .into_iter()
        .filter(|p| seen.insert(normcase(p)))
        .collect()
}

/// aiaccounts.py:603-627 — `\\wsl.localhost\<distro>\home\<user>`, first 8
/// distros x first 16 users, best effort. Empty off Windows.
#[cfg(windows)]
pub fn wsl_homes() -> Vec<String> {
    let root = Path::new(r"\\wsl.localhost");
    let Ok(distros) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for distro in distros.flatten().take(8) {
        let home = distro.path().join("home");
        let Ok(users) = fs::read_dir(&home) else {
            continue;
        };
        for u in users.flatten().take(16) {
            out.push(home.join(u.file_name()).to_string_lossy().into_owned());
        }
    }
    out
}

#[cfg(not(windows))]
pub fn wsl_homes() -> Vec<String> {
    Vec::new()
}

// ============================================================ fingerprints

/// aiaccounts.py:664-696 — unchanged to the character.
pub fn legacy_fingerprint(provider: &str, cred: &Value) -> Option<String> {
    let c = cred.as_object()?;
    match provider {
        "claude" => {
            let o = c.get("claudeAiOauth")?.as_object()?;
            Some(format!(
                "claude:{}:{}",
                or_str(o.get("subscriptionType"), "?"),
                or_str(o.get("expiresAt"), "0")
            ))
        }
        "codex" => {
            let t = c.get("tokens")?.as_object()?;
            let acct = t.get("account_id");
            if !truthy(acct) {
                return None;
            }
            Some(format!("codex:{}", py_str(acct?)))
        }
        _ => None,
    }
}

/// aiaccounts.py:750-776 — provider candidates + legacy, deduped (superset).
pub fn cred_fingerprint_candidates(
    ident: &dyn Identity,
    provider: &str,
    cred: &Value,
    cred_path: Option<&str>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for fp in ident.candidates(provider, cred, cred_path) {
        if !fp.is_empty() && !out.contains(&fp) {
            out.push(fp);
        }
    }
    if let Some(l) = legacy_fingerprint(provider, cred)
        && !out.contains(&l)
    {
        out.push(l);
    }
    out
}

/// aiaccounts.py:779-798 — `fps` then `fp or cred_fp` (legacy `fp` read).
pub fn stored_fingerprints(entry: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(Value::Array(fps)) = entry.get("fps") {
        for fp in fps {
            if let Some(s) = fp.as_str().filter(|s| !s.is_empty())
                && !out.iter().any(|o| o == s)
            {
                out.push(s.to_string());
            }
        }
    }
    let one = if truthy(entry.get("fp")) {
        entry.get("fp")
    } else {
        entry.get("cred_fp")
    };
    if let Some(s) = one.and_then(Value::as_str).filter(|s| !s.is_empty())
        && !out.iter().any(|o| o == s)
    {
        out.push(s.to_string());
    }
    out
}

/// aiaccounts.py:462-481 — no-op when there is nothing to record.
fn stamp_fingerprints(entry: &mut Map<String, Value>, cands: &[String]) {
    if cands.is_empty() {
        return;
    }
    entry.insert("cred_fp".into(), Value::String(cands[0].clone()));
    entry.insert(
        "fps".into(),
        Value::Array(cands.iter().cloned().map(Value::String).collect()),
    );
}

/// aiaccounts.py:1025-1040 — `provider`, then `provider N` from 2.
pub fn import_label<'a>(provider: &str, existing: impl IntoIterator<Item = &'a Account>) -> String {
    let used: HashSet<&str> = existing.into_iter().filter_map(|a| a.label()).collect();
    if !used.contains(provider) {
        return provider.to_string();
    }
    let mut n = 2;
    while used.contains(format!("{provider} {n}").as_str()) {
        n += 1;
    }
    format!("{provider} {n}")
}

// ============================================================ document

/// One vault row, kept as the raw JSON object so keys written by other
/// builds survive. `Debug` never prints `cred`.
#[derive(Clone, PartialEq)]
pub struct Account(Map<String, Value>);

impl Account {
    pub fn from_map(m: Map<String, Value>) -> Self {
        Self(m)
    }
    pub fn as_map(&self) -> &Map<String, Value> {
        &self.0
    }
    pub fn into_map(self) -> Map<String, Value> {
        self.0
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
    fn s(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }
    pub fn id(&self) -> Option<&str> {
        self.s("id")
    }
    pub fn provider(&self) -> Option<&str> {
        self.s("provider")
    }
    pub fn label(&self) -> Option<&str> {
        self.s("label")
    }
    pub fn source(&self) -> Option<&str> {
        self.s("source")
    }
    pub fn added_at(&self) -> Option<&str> {
        self.s("added_at")
    }
    pub fn cred_path(&self) -> Option<&str> {
        self.s("cred_path")
    }
    pub fn cred_fp(&self) -> Option<&str> {
        self.s("cred_fp")
    }
    pub fn cred_updated_at(&self) -> Option<&str> {
        self.s("cred_updated_at")
    }
    /// The secret credential object. Never log or display it.
    pub fn cred(&self) -> Option<&Value> {
        self.0.get("cred")
    }
    /// Secret-free projection the sidecar emits (`account` in `ai_accounts`,
    /// F2 sidecar.py:1504): id, provider, label, added_at, source, cred_path.
    pub fn redacted(&self) -> Value {
        let mut m = Map::new();
        for k in ["id", "provider", "label", "added_at", "source", "cred_path"] {
            m.insert(k.into(), self.0.get(k).cloned().unwrap_or(Value::Null));
        }
        Value::Object(m)
    }
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("id", &self.id())
            .field("provider", &self.provider())
            .field("label", &self.label())
            .finish_non_exhaustive()
    }
}

/// The vault document (aiaccounts.py:185-224). `Debug` never prints creds.
#[derive(Clone, PartialEq)]
pub struct VaultDoc {
    /// An int (future versions kept best-effort).
    pub version: Value,
    pub accounts: Vec<Account>,
    /// The only allowlisted extra top-level key.
    pub imported_from_cli: Option<Value>,
}

impl fmt::Debug for VaultDoc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultDoc")
            .field("version", &self.version)
            .field("accounts", &self.accounts)
            .field("imported_from_cli", &self.imported_from_cli)
            .finish()
    }
}

impl Default for VaultDoc {
    fn default() -> Self {
        Self::empty()
    }
}

impl VaultDoc {
    /// aiaccounts.py:185-186
    pub fn empty() -> Self {
        Self {
            version: Value::from(VERSION),
            accounts: Vec::new(),
            imported_from_cli: None,
        }
    }

    /// `_coerce` (aiaccounts.py:189-224).
    pub fn coerce(doc: &Value) -> Self {
        let Some(o) = doc.as_object() else {
            return Self::empty();
        };
        let accounts = match o.get("accounts") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|x| x.as_object())
                .filter(|x| truthy(x.get("id")))
                .cloned()
                .map(Account)
                .collect(),
            _ => Vec::new(),
        };
        // Python `isinstance(ver, int)` also accepts bools; kept.
        let version = match o.get("version") {
            Some(v @ Value::Number(n)) if n.is_i64() || n.is_u64() => v.clone(),
            Some(v @ Value::Bool(_)) => v.clone(),
            _ => Value::from(VERSION),
        };
        Self {
            version,
            accounts,
            imported_from_cli: o.get("imported_from_cli").cloned(),
        }
    }

    /// Key order `version`, `accounts`, `imported_from_cli`.
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("version".into(), self.version.clone());
        m.insert(
            "accounts".into(),
            Value::Array(
                self.accounts
                    .iter()
                    .map(|a| Value::Object(a.0.clone()))
                    .collect(),
            ),
        );
        if let Some(v) = &self.imported_from_cli {
            m.insert("imported_from_cli".into(), v.clone());
        }
        Value::Object(m)
    }
}

/// `tombstone_match` result (aiaccounts.py:1184-1258). No secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TombstoneMatch {
    /// `durable-fp`, `legacy-fp` or `cred-path`.
    pub reason: &'static str,
    pub fp: Option<String>,
    pub cred_path: Option<String>,
    pub durable: bool,
    pub removed_at: Option<String>,
}

/// A CLI copy found and deliberately not imported (aiaccounts.py:971-979).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub provider: String,
    pub path: String,
    pub state: Option<String>,
    pub reason: String,
}

/// `import_from_cli(report=True)` → `(new, skipped)`.
#[derive(Debug, Clone, Default)]
pub struct ImportOutcome {
    pub new: Vec<Account>,
    pub skipped: Vec<Skipped>,
}

// ============================================================ the vault

/// The vault. One mutex for the whole store (aiaccounts.py:143-146); public
/// methods take it, `*_locked` helpers assume it is held.
pub struct Vault {
    path: PathBuf,
    store: Box<dyn SecretStore>,
    ident: Box<dyn Identity>,
    lock: Mutex<()>,
}

impl Vault {
    pub fn new(path: PathBuf, store: Box<dyn SecretStore>, ident: Box<dyn Identity>) -> Self {
        Self {
            path,
            store,
            ident,
            lock: Mutex::new(()),
        }
    }
    /// Vault at [`accounts_file`].
    pub fn open(cfg: &Config, store: Box<dyn SecretStore>, ident: Box<dyn Identity>) -> Self {
        Self::new(accounts_file(cfg), store, ident)
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// aiaccounts.py:1068-1076 — `<vault>.forgotten`.
    pub fn tombstones_path(&self) -> PathBuf {
        sibling(&self.path, ".forgotten")
    }
    /// core.py:3514-3522 — `<vault>.imported`.
    pub fn marker_path(&self) -> PathBuf {
        sibling(&self.path, ".imported")
    }

    // ---------------------------------------------------- fingerprints

    pub fn cred_fingerprint_candidates(
        &self,
        provider: &str,
        cred: &Value,
        cred_path: Option<&str>,
    ) -> Vec<String> {
        cred_fingerprint_candidates(&*self.ident, provider, cred, cred_path)
    }
    /// aiaccounts.py:699-730 — best available form.
    pub fn cred_fingerprint(
        &self,
        provider: &str,
        cred: &Value,
        cred_path: Option<&str>,
    ) -> Option<String> {
        self.cred_fingerprint_candidates(provider, cred, cred_path)
            .into_iter()
            .next()
    }
    /// aiaccounts.py:733-747
    pub fn is_durable_fingerprint(&self, fp: &str) -> bool {
        self.ident.is_durable(fp)
    }
    /// aiaccounts.py:801-820 — recomputed ∪ recorded.
    pub fn account_fingerprints(&self, account: &Account) -> Vec<String> {
        let null = Value::Null;
        let mut out = self.cred_fingerprint_candidates(
            account.provider().unwrap_or(""),
            account.cred().unwrap_or(&null),
            account.cred_path(),
        );
        for fp in stored_fingerprints(&account.0) {
            if !out.contains(&fp) {
                out.push(fp);
            }
        }
        out
    }

    // ---------------------------------------------------- load / save

    /// aiaccounts.py:227-263 — never fails; any problem → empty store.
    pub fn load(&self) -> VaultDoc {
        let _g = self.lock.lock();
        self.load_locked()
    }

    fn load_locked(&self) -> VaultDoc {
        let (raw, _status) = self.store.read(&self.path);
        match raw.and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            Some(v) => VaultDoc::coerce(&v),
            None => VaultDoc::empty(),
        }
    }

    /// aiaccounts.py:297-394. `Ok(true)` written and read back, `Ok(false)`
    /// transient failure (retry may help), `Err` refusal (a human must act).
    pub fn save(&self, doc: &VaultDoc) -> Result<bool, Refusal> {
        let _g = self.lock.lock();
        self.save_locked(doc)
    }

    fn save_locked(&self, doc: &VaultDoc) -> Result<bool, Refusal> {
        let doc = VaultDoc::coerce(&doc.to_value());
        if let Some(d) = self.path.parent()
            && !d.as_os_str().is_empty()
            && !d.is_dir()
            && fs::create_dir_all(d).is_err()
        {
            return Ok(false);
        }
        let tmp = sibling(&self.path, ".tmp");
        drop_stale_tmp(&tmp);
        let Ok(payload) = dumps_indent2(&doc.to_value()) else {
            return Ok(false);
        };
        let res = self.store.write(&self.path, &payload, false);
        if res.is_err() {
            drop_stale_tmp(&tmp);
        }
        match res {
            Ok(()) => Ok(self.readback_ok(&doc)),
            Err(StoreError::Unreadable) => Err(Refusal::Unreadable),
            Err(StoreError::Verification) => Err(Refusal::Verification),
            Err(StoreError::Io(_)) => Ok(false),
        }
    }

    /// aiaccounts.py:266-294 — version, count, per-row `id` and `cred`.
    fn readback_ok(&self, doc: &VaultDoc) -> bool {
        let got = self.load_locked();
        if got.version != doc.version || got.accounts.len() != doc.accounts.len() {
            return false;
        }
        got.accounts
            .iter()
            .zip(&doc.accounts)
            .all(|(a, b)| a.get("id") == b.get("id") && a.cred() == b.cred())
    }

    // ---------------------------------------------------- accounts

    /// aiaccounts.py:412-419 — raw rows, secrets included (in-process only).
    pub fn list_accounts(&self) -> Vec<Account> {
        self.load().accounts
    }

    /// aiaccounts.py:422-426
    pub fn get_account(&self, account_id: &str) -> Option<Account> {
        self.list_accounts()
            .into_iter()
            .find(|a| a.id() == Some(account_id))
    }

    /// aiaccounts.py:433-459. `label` empty → provider; `source` other than
    /// `import`/`manual` → `manual`. Save failure → [`VaultError::NotSaved`].
    pub fn add_account(
        &self,
        provider: &str,
        label: &str,
        cred: Value,
        source: &str,
        cred_path: Option<&str>,
    ) -> Result<Account, VaultError> {
        let mut m = Map::new();
        m.insert(
            "id".into(),
            Value::String(uuid::Uuid::new_v4().simple().to_string()),
        );
        m.insert("provider".into(), Value::String(provider.into()));
        m.insert(
            "label".into(),
            Value::String(if label.is_empty() { provider } else { label }.into()),
        );
        m.insert("added_at".into(), Value::String(now_iso()));
        let source = if source == "import" || source == "manual" {
            source
        } else {
            "manual"
        };
        m.insert("source".into(), Value::String(source.into()));
        let cred_path = cred_path.filter(|p| !p.is_empty());
        let cands = self.cred_fingerprint_candidates(provider, &cred, cred_path);
        m.insert("cred".into(), cred);
        if let Some(p) = cred_path {
            m.insert("cred_path".into(), Value::String(p.into()));
        }
        stamp_fingerprints(&mut m, &cands);
        let acct = Account(m);
        let _g = self.lock.lock();
        let mut doc = self.load_locked();
        doc.accounts.push(acct.clone());
        if !self.save_locked(&doc)? {
            return Err(VaultError::NotSaved);
        }
        Ok(acct)
    }

    /// aiaccounts.py:484-527 — remove the row AND tombstone it. `Ok(true)`
    /// only when both persisted.
    pub fn forget_account(&self, account_id: &str) -> Result<bool, Refusal> {
        let _g = self.lock.lock();
        let mut doc = self.load_locked();
        let Some(pos) = doc
            .accounts
            .iter()
            .position(|a| a.get("id").and_then(Value::as_str) == Some(account_id))
        else {
            return Ok(false);
        };
        let target = doc.accounts.remove(pos);
        if !self.save_locked(&doc)? {
            return Ok(false);
        }
        Ok(self.add_tombstone_locked(&target))
    }

    /// aiaccounts.py:530-538 — alias; delete always durably forgets.
    pub fn remove_account(&self, account_id: &str) -> Result<bool, Refusal> {
        self.forget_account(account_id)
    }

    /// aiaccounts.py:541-570 — replace `cred` whole (never merged), stamp
    /// `cred_updated_at`, re-stamp identity when `fps` is non-empty.
    pub fn update_cred(
        &self,
        account_id: &str,
        cred: Value,
        fps: Option<&[String]>,
    ) -> Result<bool, Refusal> {
        let _g = self.lock.lock();
        let mut doc = self.load_locked();
        let Some(a) = doc.accounts.iter_mut().find(|a| a.id() == Some(account_id)) else {
            return Ok(false);
        };
        a.0.insert("cred".into(), cred);
        a.0.insert("cred_updated_at".into(), Value::String(now_iso()));
        if let Some(fps) = fps.filter(|f| !f.is_empty()) {
            stamp_fingerprints(&mut a.0, fps);
        }
        self.save_locked(&doc)
    }

    /// aiaccounts.py:573-580 — blank label → provider, else `account`.
    pub fn rename_account(&self, account_id: &str, label: &str) -> Result<bool, Refusal> {
        let _g = self.lock.lock();
        let mut doc = self.load_locked();
        let Some(a) = doc.accounts.iter_mut().find(|a| a.id() == Some(account_id)) else {
            return Ok(false);
        };
        let new = if !label.is_empty() {
            Value::String(label.into())
        } else if truthy(a.get("provider")) {
            a.0.get("provider").cloned().unwrap_or(Value::Null)
        } else {
            Value::String("account".into())
        };
        a.0.insert("label".into(), new);
        self.save_locked(&doc)
    }

    // ---------------------------------------------------- CLI import

    /// aiaccounts.py:897-1022 — register every CLI login not already known.
    /// Stale copies are refused BEFORE dedupe (order is load bearing);
    /// tombstoned ones are skipped silently; existing rows never touched.
    pub fn import_from_cli(&self, src: &dyn CliSource) -> Result<ImportOutcome, VaultError> {
        let mut out = ImportOutcome::default();
        let _g = self.lock.lock();
        let mut doc = self.load_locked();
        let mut known: HashMap<String, HashSet<String>> = HashMap::new();
        for a in &doc.accounts {
            let Some(pid) = a.provider().filter(|p| !p.is_empty()) else {
                continue;
            };
            let fps = self.account_fingerprints(a);
            known.entry(pid.to_string()).or_default().extend(fps);
        }
        for provider in IMPORT_PROVIDERS {
            let states: HashMap<String, CandVerdict> = src
                .verdicts(provider)
                .into_iter()
                .filter(|(p, _)| !p.is_empty())
                .map(|(p, v)| (normcase(&p), v))
                .collect();
            for path in src.cred_paths(provider) {
                let Some(cred) = src.read_json(&path) else {
                    continue;
                };
                if !truthy(Some(&cred)) {
                    continue;
                }
                if let Some(v) = states.get(&normcase(&path))
                    && v.state.as_deref() == Some(CAND_STALE)
                {
                    let reason = v.reason.clone().filter(|r| !r.is_empty()).unwrap_or_else(|| {
                            format!(
                                "{path} is past the refresh-token lifetime, so it cannot be renewed and only a real re-login revives it"
                            )
                        });
                    out.skipped.push(Skipped {
                        provider: provider.into(),
                        path: path.clone(),
                        state: v.state.clone(),
                        reason,
                    });
                    continue;
                }
                let cands = self.cred_fingerprint_candidates(provider, &cred, Some(&path));
                if cands.is_empty() {
                    continue;
                }
                if known
                    .get(provider)
                    .is_some_and(|b| cands.iter().any(|c| b.contains(c)))
                {
                    continue;
                }
                if self
                    .tombstone_match_locked(provider, Some(&cred), Some(&path))
                    .is_some()
                {
                    continue;
                }
                known
                    .entry(provider.to_string())
                    .or_default()
                    .extend(cands.iter().cloned());
                let mut m = Map::new();
                m.insert(
                    "id".into(),
                    Value::String(uuid::Uuid::new_v4().simple().to_string()),
                );
                m.insert("provider".into(), Value::String(provider.into()));
                m.insert(
                    "label".into(),
                    Value::String(import_label(provider, &doc.accounts)),
                );
                m.insert("added_at".into(), Value::String(now_iso()));
                m.insert("source".into(), Value::String("import".into()));
                m.insert("cred".into(), cred);
                m.insert("cred_path".into(), Value::String(path.clone()));
                stamp_fingerprints(&mut m, &cands);
                let acct = Account(m);
                doc.accounts.push(acct.clone());
                out.new.push(acct);
            }
        }
        if !out.new.is_empty() && !self.save_locked(&doc)? {
            return Err(VaultError::NotSaved);
        }
        Ok(out)
    }

    // ---------------------------------------------------- tombstones

    /// aiaccounts.py:1079-1102 — corrupt/missing → empty; entries without
    /// `provider`, or without both `fp` and `cred_path`, are dropped.
    fn load_tombstones(&self) -> Vec<Map<String, Value>> {
        let Ok(bytes) = fs::read(self.tombstones_path()) else {
            return Vec::new();
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            return Vec::new();
        };
        let Some(items) = doc
            .as_object()
            .and_then(|o| o.get("forgotten"))
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(Value::as_object)
            .filter(|t| {
                truthy(t.get("provider")) && (truthy(t.get("fp")) || truthy(t.get("cred_path")))
            })
            .cloned()
            .collect()
    }

    /// aiaccounts.py:1105-1145 — plaintext (no secrets), atomic.
    fn save_tombstones(&self, items: &[Map<String, Value>]) -> bool {
        let path = self.tombstones_path();
        drop_stale_tmp(&sibling(&path, ".tmp"));
        let mut m = Map::new();
        m.insert("version".into(), Value::from(VERSION));
        m.insert(
            "forgotten".into(),
            Value::Array(items.iter().cloned().map(Value::Object).collect()),
        );
        let Ok(payload) = dumps_indent2(&Value::Object(m)) else {
            return false;
        };
        write_private(&path, &payload).is_ok()
    }

    /// aiaccounts.py:1148-1181
    fn add_tombstone_locked(&self, account: &Account) -> bool {
        let Some(provider) = account.get("provider").filter(|p| truthy(Some(p))).cloned() else {
            return true;
        };
        let cred_path = account.cred_path().filter(|p| !p.is_empty());
        let cands = self.account_fingerprints(account);
        let fp = cands.first().cloned();
        if fp.is_none() && cred_path.is_none() {
            return true;
        }
        let fp_v = fp.map(Value::String).unwrap_or(Value::Null);
        let mut e = Map::new();
        e.insert("provider".into(), provider);
        e.insert("fp".into(), fp_v.clone());
        e.insert(
            "cred_path".into(),
            cred_path
                .map(|p| Value::String(normcase(p)))
                .unwrap_or(Value::Null),
        );
        e.insert("removed_at".into(), Value::String(now_iso()));
        stamp_fingerprints(&mut e, &cands);
        e.insert("fp".into(), fp_v);
        let mut items = self.load_tombstones();
        items.push(e);
        self.save_tombstones(&items)
    }

    /// aiaccounts.py:1184-1258 — durable-fp (3) > legacy-fp (2) > cred-path (1).
    pub fn tombstone_match(
        &self,
        provider: &str,
        cred: Option<&Value>,
        cred_path: Option<&str>,
    ) -> Option<TombstoneMatch> {
        let _g = self.lock.lock();
        self.tombstone_match_locked(provider, cred, cred_path)
    }

    fn tombstone_match_locked(
        &self,
        provider: &str,
        cred: Option<&Value>,
        cred_path: Option<&str>,
    ) -> Option<TombstoneMatch> {
        if provider.is_empty() {
            return None;
        }
        let cands: HashSet<String> = cred
            .map(|c| self.cred_fingerprint_candidates(provider, c, cred_path))
            .unwrap_or_default()
            .into_iter()
            .collect();
        let norm_path = cred_path.filter(|p| !p.is_empty()).map(normcase);
        let mut best: Option<TombstoneMatch> = None;
        let mut best_rank = -1;
        for t in self.load_tombstones() {
            if t.get("provider").and_then(Value::as_str) != Some(provider) {
                continue;
            }
            let mut hit: Option<String> = None;
            for fp in stored_fingerprints(&t) {
                if cands.contains(&fp) {
                    let better = match &hit {
                        None => true,
                        Some(h) => {
                            self.is_durable_fingerprint(&fp) && !self.is_durable_fingerprint(h)
                        }
                    };
                    if better {
                        hit = Some(fp);
                    }
                }
            }
            let t_path = t
                .get("cred_path")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty());
            let (rank, reason, durable) = if let Some(h) = &hit {
                let d = self.is_durable_fingerprint(h);
                (
                    if d { 3 } else { 2 },
                    if d { "durable-fp" } else { "legacy-fp" },
                    d,
                )
            } else if norm_path.is_some() && t_path.is_some() && t_path == norm_path.as_deref() {
                (1, "cred-path", false)
            } else {
                continue;
            };
            if rank > best_rank {
                best_rank = rank;
                best = Some(TombstoneMatch {
                    reason,
                    fp: hit,
                    cred_path: t
                        .get("cred_path")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    durable,
                    removed_at: t
                        .get("removed_at")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                });
            }
            if best_rank == 3 {
                break;
            }
        }
        best
    }

    /// aiaccounts.py:1261-1269
    pub fn is_tombstoned(
        &self,
        provider: &str,
        cred: Option<&Value>,
        cred_path: Option<&str>,
    ) -> bool {
        self.tombstone_match(provider, cred, cred_path).is_some()
    }

    /// aiaccounts.py:1272-1278 — safe for the UI (no secrets).
    pub fn list_forgotten(&self) -> Vec<Map<String, Value>> {
        let _g = self.lock.lock();
        self.load_tombstones()
    }

    /// aiaccounts.py:1281-1328 — undo; both keys `None` clears every
    /// tombstone of `provider`. Returns entries cleared; 0 when the rewrite
    /// failed (Python returned the count anyway — see report).
    pub fn allow_reimport(
        &self,
        provider: &str,
        cred_path: Option<&str>,
        fp: Option<&str>,
    ) -> usize {
        if provider.is_empty() {
            return 0;
        }
        let norm_path = cred_path.filter(|p| !p.is_empty()).map(normcase);
        let _g = self.lock.lock();
        let items = self.load_tombstones();
        let mut keep = Vec::new();
        let mut removed = 0;
        for t in items {
            if t.get("provider").and_then(Value::as_str) != Some(provider) {
                keep.push(t);
                continue;
            }
            let mut matched = fp.is_none() && norm_path.is_none();
            if let Some(f) = fp
                && stored_fingerprints(&t).iter().any(|s| s == f)
            {
                matched = true;
            }
            if let Some(np) = &norm_path
                && t.get("cred_path").and_then(Value::as_str) == Some(np.as_str())
            {
                matched = true;
            }
            if matched {
                removed += 1;
            } else {
                keep.push(t);
            }
        }
        if removed > 0 && !self.save_tombstones(&keep) {
            return 0;
        }
        removed
    }

    // ---------------------------------------------------- first-run import latch

    /// core.py:3608-3636 — a load may be written back unless it returned
    /// zero accounts while a non-empty vault file sits on disk.
    pub fn load_trustworthy(&self, doc: &VaultDoc) -> bool {
        if !doc.accounts.is_empty() {
            return true;
        }
        match fs::metadata(&self.path) {
            Ok(m) => !(m.is_file() && m.len() > 0),
            Err(_) => true,
        }
    }

    /// core.py:3525-3554 — in-vault stamp or `<vault>.imported` marker.
    pub fn migrated_already(&self) -> bool {
        if truthy(self.load().imported_from_cli.as_ref()) {
            return true;
        }
        self.marker_path().exists()
    }

    /// core.py:3557-3603 — stamp the vault (read back) when the load is
    /// trustworthy, else (or on any failure) write the marker file.
    pub fn mark_migrated(&self) -> bool {
        let stamp = nw_core::now_epoch() as i64;
        let mut doc = self.load();
        if self.load_trustworthy(&doc) {
            doc.imported_from_cli = Some(Value::from(stamp));
            let _ = self.save(&doc);
            if truthy(self.load().imported_from_cli.as_ref()) {
                return true;
            }
        }
        write_private(&self.marker_path(), stamp.to_string().as_bytes()).is_ok()
    }

    /// core.py:3781-3832 `ai_migrate_once` (minus the shell's "vault
    /// unavailable" gate). `sweep` is core's `_import_sweep` (errors → 0).
    pub fn migrate_once(
        &self,
        src: &dyn CliSource,
        sweep: &mut dyn FnMut() -> usize,
    ) -> (usize, String) {
        if self.migrated_already() {
            return (0, "already imported".into());
        }
        if !self.list_accounts().is_empty() {
            self.mark_migrated();
            return (0, "vault not empty".into());
        }
        let mut n = match self.import_from_cli(src) {
            Ok(o) => o.new.len(),
            Err(e) => return (0, format!("import failed ({})", e.type_name())),
        };
        n += sweep();
        self.mark_migrated();
        (n, "imported".into())
    }
}
