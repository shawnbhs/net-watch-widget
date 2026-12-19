//! Vocabulary, path resolution and the location record (aicredsources.py:122-328).

use nw_core::Config;
use serde::Serialize;
use std::path::{Path, PathBuf};

// aicredsources.py:125-130 — kind of store, not the vendor.
pub const KIND_JSON: &str = "json";
pub const KIND_TOML: &str = "toml";
pub const KIND_SQLITE_ITEMTABLE: &str = "sqlite-itemtable";
pub const KIND_SQLITE_ENCRYPTED: &str = "sqlite-encrypted";
pub const KIND_ENV: &str = "env";
pub const KIND_CLI: &str = "cli-subprocess";

// aicredsources.py:137-149 — reason prefixes, each implies a different remedy.
pub const R_NOT_FOUND: &str = "not found";
pub const R_ENCRYPTED: &str = "present but encrypted";
pub const R_UNREADABLE: &str = "present but unreadable";
pub const R_MALFORMED: &str = "present but malformed";
pub const R_NO_SOURCE: &str = "no discoverable credential source";
pub const R_UNKNOWN_PROVIDER: &str = "unknown provider";
pub const R_STALE: &str = "present but stale";

/// aicredsources.py:154-155 (order is the scan/report order).
pub const SLUGS: [&str; 12] = [
    "claude",
    "codex",
    "cursor",
    "copilot",
    "windsurf",
    "devin",
    "replit",
    "kimi",
    "glm",
    "cline",
    "antigravity",
    "railway",
];

/// aicredsources.py:167
pub const WINDSURF_PLAN_STALE_AFTER: f64 = 6.0 * 3600.0;
/// aicredsources.py:192 — refresh-token lifetime (matches aiproviders.CRED_MAX_STALE).
pub const CRED_MAX_STALE: f64 = 16.0 * 86400.0;

/// aicredsources.py:217
pub const CLINE_ENV: [&str; 2] = ["CLINE_API_KEY", "CLINE_TOKEN"];
/// aicredsources.py:219-222
pub const CLINE_HELP: &str = "Cline keeps its token in VS Code's encrypted secret storage, \
which has no readable file. Generate an API key in the Cline \
extension (Settings -> API provider) and export it as \
CLINE_API_KEY.";

/// aicredsources.py:242-247 — `~` and `%VAR%` from the injected env view.
pub(crate) fn expand(cfg: &Config, s: &str) -> String {
    cfg.expand(s)
}

/// aicredsources.py:250-254
pub(crate) fn home(cfg: &Config) -> PathBuf {
    cfg.home()
}

/// aicredsources.py:257-268
pub(crate) fn appdata(cfg: &Config) -> PathBuf {
    match cfg.env_only("APPDATA") {
        Some(v) => PathBuf::from(expand(cfg, &v)),
        None => home(cfg).join(".config"),
    }
}

/// aicredsources.py:271-275
pub(crate) fn localappdata(cfg: &Config) -> PathBuf {
    match cfg.env_only("LOCALAPPDATA") {
        Some(v) => PathBuf::from(expand(cfg, &v)),
        None => home(cfg).join(".local").join("share"),
    }
}

/// macOS: Claude Code keeps its login in the Keychain, not a file. Reported
/// (never read) so the UI says where the login is instead of "not found".
pub(crate) fn keychain_note(provider: &str, macos: bool) -> Option<&'static str> {
    (macos && provider == "claude").then_some(
        "present but unreadable: credentials in keychain (macOS Keychain item \"Claude Code-credentials\"; no readable file exists, sign in again from the CLI to create ~/.claude/.credentials.json)",
    )
}

pub(crate) fn exists(p: &Path) -> bool {
    !p.as_os_str().is_empty() && p.exists()
}

pub(crate) fn size(p: &Path) -> Option<u64> {
    std::fs::metadata(p).ok().map(|m| m.len())
}

pub(crate) fn mtime(p: &Path) -> Option<f64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs_f64())
}

/// aicredsources.py:299-305 — UTC ISO-8601, `None` for 0/absent.
pub(crate) fn iso(ts: Option<f64>) -> Option<String> {
    let ts = ts.filter(|t| *t != 0.0 && t.is_finite())?;
    let nanos = (ts * 1e9) as i128;
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()?;
    // Python isoformat(): 2026-01-02T03:04:05.123456+00:00
    let us = dt.microsecond();
    let base = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    Some(if us == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{us:06}+00:00")
    })
}

/// One candidate location (aicredsources.py:308-328). `key` is a key NAME,
/// never a value — this record is safe to show and to log.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Loc {
    pub path: String,
    pub kind: &'static str,
    pub exists: bool,
    pub confidence: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime_iso: Option<String>,
}

pub(crate) fn loc(
    cfg: &Config,
    path: impl Into<String>,
    kind: &'static str,
    confidence: &'static str,
    key: Option<&str>,
    note: Option<&str>,
) -> Loc {
    let path = path.into();
    let ex = if kind == KIND_ENV {
        cfg.env_only(&path).is_some()
    } else if kind == KIND_CLI {
        false
    } else {
        exists(Path::new(&path))
    };
    let (size_, mtime_) = if ex && kind != KIND_ENV && kind != KIND_CLI {
        (size(Path::new(&path)), mtime(Path::new(&path)))
    } else {
        (None, None)
    };
    Loc {
        path,
        kind,
        exists: ex,
        confidence,
        key: key.filter(|k| !k.is_empty()).map(str::to_string),
        note: note.filter(|n| !n.is_empty()).map(str::to_string),
        size: size_,
        mtime: mtime_,
        mtime_iso: if ex { iso(mtime_) } else { None },
    }
}

pub(crate) fn p2s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod keychain_tests {
    use super::keychain_note;
    #[test]
    fn keychain_only_on_mac_claude() {
        assert!(
            keychain_note("claude", true)
                .unwrap()
                .contains("credentials in keychain")
        );
        assert!(keychain_note("claude", false).is_none());
        assert!(keychain_note("codex", true).is_none());
    }
}
