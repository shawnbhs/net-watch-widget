//! Durable credential identity / fingerprints (aiproviders.py:536-864).
//!
//! A Claude credential file carries no account id, so the legacy fingerprint
//! (`claude:<tier>:<expiresAt>`) moves on every token refresh. The durable id
//! lives in the CLI's own state file `~/.claude.json` under `oauthAccount`;
//! it is read READ-ONLY, only `accountUuid` / `emailAddress` are kept, and an
//! email is only ever exposed as a truncated SHA-256 digest. Nothing here
//! reads, returns or hashes a token.

use crate::creds::{as_dict, claude_oauth, codex_tokens};
use crate::py::{Dict, normcase, py_str, truthy, truthy_opt};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// aiproviders.py:579
pub const CLAUDE_STATE_FILE: &str = ".claude.json";
/// aiproviders.py:585 — most durable first. organizationUuid is NOT used:
/// two accounts in one organisation share it.
pub const CLAUDE_ID_KEYS: [&str; 2] = ["accountUuid", "emailAddress"];
/// aiproviders.py:593
pub const CLAUDE_STATE_CACHE_MAX: usize = 32;

/// Cache value: only the two id fields (possibly empty), never the document.
type StateKey = (String, u128, u64);
type StateCache = HashMap<StateKey, Vec<(String, String)>>;
static STATE_CACHE: Mutex<Option<StateCache>> = Mutex::new(None);

/// aiproviders.py:596-625 `_claude_state_paths`: best-first candidates.
pub fn claude_state_paths(cred_path: Option<&Path>) -> Vec<PathBuf> {
    let Some(cp) = cred_path.filter(|p| !p.as_os_str().is_empty()) else {
        return Vec::new();
    };
    let Ok(abs) = std::path::absolute(cp) else {
        return Vec::new();
    };
    let d = abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| abs.clone());
    // os.path.dirname of a root is the root itself.
    let parent = d
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| d.clone());
    let base = d
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut cands = Vec::new();
    if base == ".claude" || base == "claude" {
        cands.push(parent.join(CLAUDE_STATE_FILE));
    }
    cands.push(d.join(CLAUDE_STATE_FILE));
    cands.push(parent.join(CLAUDE_STATE_FILE));
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for p in cands {
        let k = normcase(&p.to_string_lossy());
        if !seen.contains(&k) {
            seen.push(k);
            out.push(p);
        }
    }
    out
}

/// aiproviders.py:628-659 `_read_claude_state`: the id fields of one state
/// file, cached by (normcased path, mtime ns, size); cache cleared at 32.
fn read_claude_state(path: &Path) -> Option<Vec<(String, String)>> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let key = (normcase(&path.to_string_lossy()), mtime, md.len());
    if let Some(hit) = STATE_CACHE
        .lock()
        .as_ref()
        .and_then(|m| m.get(&key).cloned())
    {
        return (!hit.is_empty()).then_some(hit);
    }
    let doc: Option<Value> = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let mut out = Vec::new();
    if let Some(acct) = doc
        .as_ref()
        .and_then(|d| d.get("oauthAccount"))
        .and_then(Value::as_object)
    {
        for k in CLAUDE_ID_KEYS {
            if let Some(Value::String(v)) = acct.get(k)
                && !v.trim().is_empty()
            {
                out.push((k.to_string(), v.trim().to_string()));
            }
        }
    }
    let mut g = STATE_CACHE.lock();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() >= CLAUDE_STATE_CACHE_MAX {
        m.clear();
    }
    m.insert(key, out.clone());
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
pub(crate) fn state_cache_len() -> usize {
    STATE_CACHE.lock().as_ref().map_or(0, HashMap::len)
}

fn nonblank(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

/// aiproviders.py:662-695 `_claude_account_ids`: stapled ids first (no file
/// access), else the CLI state file beside `cred_path`.
fn claude_account_ids(cred: &Value, cred_path: Option<&Path>) -> Vec<(String, String)> {
    let empty = Dict::new();
    let c = as_dict(cred).unwrap_or(&empty);
    let acct = match c.get("oauthAccount") {
        Some(Value::Object(o)) => o,
        _ => match claude_oauth(cred).and_then(|o| o.get("oauthAccount")) {
            Some(Value::Object(o)) => o,
            _ => &empty,
        },
    };
    let mut out = Vec::new();
    for k in CLAUDE_ID_KEYS {
        if let Some(v) = nonblank(acct.get(k)).or_else(|| nonblank(c.get(k))) {
            out.push((k.to_string(), v));
        }
    }
    if !out.is_empty() {
        return out;
    }
    for p in claude_state_paths(cred_path) {
        if let Some(got) = read_claude_state(&p) {
            return got;
        }
    }
    Vec::new()
}

/// aiproviders.py:698-714 `_email_digest`: sha256(lower(strip(email)))[:16].
pub fn email_digest(email: &str) -> Option<String> {
    let norm = email.trim().to_lowercase();
    if norm.is_empty() {
        return None;
    }
    let h = Sha256::digest(norm.as_bytes());
    Some(hex::encode(h)[..16].to_string())
}

/// aiproviders.py:717-731 — byte-for-byte the pre-existing claude fingerprint
/// (vault rows and tombstones on disk contain it).
pub fn claude_legacy_fp(cred: &Value) -> Option<String> {
    let o = claude_oauth(cred)?;
    let tier = o
        .get("subscriptionType")
        .filter(|v| truthy(v))
        .map(py_str)
        .unwrap_or_else(|| "?".into());
    let exp = o
        .get("expiresAt")
        .filter(|v| truthy(v))
        .map(py_str)
        .unwrap_or_else(|| "0".into());
    Some(format!("claude:{tier}:{exp}"))
}

/// aiproviders.py:734-742
fn codex_fp(cred: &Value) -> Option<String> {
    let acct = codex_tokens(cred)?
        .get("account_id")
        .filter(|v| truthy(v))?;
    Some(format!("codex:{}", py_str(acct)))
}

/// aiproviders.py:745-796 result. No field is a secret (email -> digest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredIdentity {
    pub provider: String,
    /// `account_uuid` | `email` | `account_id` | `expiry` | None
    pub kind: Option<&'static str>,
    /// True when the fingerprint survives a token refresh.
    pub durable: bool,
    pub fp: Option<String>,
    /// `cred` | `cli-state` | `legacy`
    pub source: &'static str,
}

impl CredIdentity {
    /// The Python dict shape.
    pub fn to_value(&self) -> Value {
        json!({"provider": self.provider, "kind": self.kind, "durable": self.durable,
               "fp": self.fp, "source": self.source})
    }
}

/// aiproviders.py:745-796 `cred_identity`. Never fails.
pub fn cred_identity(provider_id: &str, cred: &Value, cred_path: Option<&Path>) -> CredIdentity {
    let mut out = CredIdentity {
        provider: provider_id.to_string(),
        kind: None,
        durable: false,
        fp: None,
        source: "legacy",
    };
    if provider_id == "codex" {
        if let Some(fp) = codex_fp(cred) {
            out = CredIdentity {
                kind: Some("account_id"),
                durable: true,
                fp: Some(fp),
                source: "cred",
                ..out
            };
        }
        return out;
    }
    if provider_id != "claude" || claude_oauth(cred).is_none() {
        return out;
    }
    let ids = claude_account_ids(cred, cred_path);
    let c = as_dict(cred);
    let stapled = c.is_some_and(|c| {
        matches!(c.get("oauthAccount"), Some(Value::Object(_))) || truthy_opt(c.get("accountUuid"))
    });
    let src = if stapled { "cred" } else { "cli-state" };
    let get = |k: &str| ids.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    if let Some(uid) = get("accountUuid") {
        return CredIdentity {
            kind: Some("account_uuid"),
            durable: true,
            fp: Some(format!("claude:acct:{uid}")),
            source: src,
            ..out
        };
    }
    if let Some(dig) = get("emailAddress").and_then(email_digest) {
        return CredIdentity {
            kind: Some("email"),
            durable: true,
            fp: Some(format!("claude:email:{dig}")),
            source: src,
            ..out
        };
    }
    if let Some(fp) = claude_legacy_fp(cred) {
        out = CredIdentity {
            kind: Some("expiry"),
            durable: false,
            fp: Some(fp),
            source: "legacy",
            ..out
        };
    }
    out
}

/// aiproviders.py:799-806
pub fn cred_fingerprint(
    provider_id: &str,
    cred: &Value,
    cred_path: Option<&Path>,
) -> Option<String> {
    cred_identity(provider_id, cred, cred_path).fp
}

/// aiproviders.py:809-819: answers from the stored string alone.
pub fn is_durable_fingerprint(fp: &str) -> bool {
    !fp.is_empty()
        && (fp.starts_with("codex:")
            || fp.starts_with("claude:acct:")
            || fp.starts_with("claude:email:"))
}

/// aiproviders.py:822-848: every form this credential answers to, durable first.
pub fn cred_fingerprint_candidates(
    provider_id: &str,
    cred: &Value,
    cred_path: Option<&Path>,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(fp) = cred_identity(provider_id, cred, cred_path).fp {
        out.push(fp);
    }
    if provider_id == "claude"
        && let Some(legacy) = claude_legacy_fp(cred)
        && !out.contains(&legacy)
    {
        out.push(legacy);
    }
    out
}

/// aiproviders.py:851-864: does `stored` (vault row / tombstone) name this account?
pub fn cred_fingerprint_matches(
    provider_id: &str,
    cred: &Value,
    stored: &str,
    cred_path: Option<&Path>,
) -> bool {
    !stored.is_empty()
        && cred_fingerprint_candidates(provider_id, cred, cred_path)
            .iter()
            .any(|c| c == stored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FAKE_ACCESS: &str = "FAKE-ACCESS-TOKEN-DO-NOT-USE";
    const FAKE_REFRESH: &str = "FAKE-REFRESH-TOKEN-DO-NOT-USE";
    const ACCT_A: &str = "11111111-2222-3333-4444-555555555555";
    const ACCT_B: &str = "99999999-8888-7777-6666-555555555555";
    const MAIL_A: &str = "Nobody.A@example.invalid";
    const MAIL_B: &str = "nobody.b@example.invalid";
    const EXP_OLD: i64 = 1800000000000;
    const EXP_NEW: i64 = 1900000000000;
    const LEGACY_FP_OLD: &str = "claude:pro:1800000000000";

    fn claude_cred(tier: &str, expires_at: i64, oauth_account: Option<Value>) -> Value {
        let mut c = json!({"claudeAiOauth": {
            "accessToken": FAKE_ACCESS, "refreshToken": FAKE_REFRESH, "expiresAt": expires_at,
            "scopes": ["user:inference", "user:profile"], "subscriptionType": tier,
            "rateLimitTier": "default_claude_ai"}});
        if let Some(a) = oauth_account {
            c["oauthAccount"] = a;
        }
        c
    }
    fn cc() -> Value {
        claude_cred("pro", EXP_OLD, None)
    }

    struct Sandbox(tempfile::TempDir, AtomicUsize);
    impl Sandbox {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap(), AtomicUsize::new(0))
        }
        /// <home>/.claude/.credentials.json beside <home>/.claude.json
        fn home(&self, uuid: Option<&str>, email: Option<&str>, state: bool) -> PathBuf {
            let n = self.1.fetch_add(1, Ordering::SeqCst);
            let home = self.0.path().join("homes").join(format!("h{n:02}"));
            std::fs::create_dir_all(home.join(".claude")).unwrap();
            let cpath = home.join(".claude").join(".credentials.json");
            std::fs::write(&cpath, cc().to_string()).unwrap();
            if state {
                let mut doc = json!({"numStartups": 7, "installMethod": "synthetic"});
                let mut acct = serde_json::Map::new();
                if let Some(u) = uuid {
                    acct.insert("accountUuid".into(), json!(u));
                }
                if let Some(e) = email {
                    acct.insert("emailAddress".into(), json!(e));
                }
                if !acct.is_empty() {
                    acct.insert(
                        "organizationUuid".into(),
                        json!("00000000-0000-4000-8000-0000000000ff"),
                    );
                    doc["oauthAccount"] = Value::Object(acct);
                }
                std::fs::write(home.join(".claude.json"), doc.to_string()).unwrap();
            }
            cpath
        }
        fn bare(&self) -> PathBuf {
            self.home(None, None, false)
        }
    }

    fn fp(c: &Value, p: &Path) -> Option<String> {
        cred_fingerprint("claude", c, Some(p))
    }

    // t33: THE BUG — fingerprint survives an expiresAt change
    #[test]
    fn stable_across_token_refresh() {
        let s = Sandbox::new();
        let bare = s.bare();
        let (d_old, d_new) = (
            fp(&claude_cred("pro", EXP_OLD, None), &bare),
            fp(&claude_cred("pro", EXP_NEW, None), &bare),
        );
        assert_ne!(d_old, d_new, "precondition: legacy fp must drift");
        let path = s.home(Some(ACCT_A), None, true);
        let before = fp(&claude_cred("pro", EXP_OLD, None), &path).unwrap();
        let after = fp(&claude_cred("pro", EXP_NEW, None), &path).unwrap();
        assert_eq!(before, after);
        assert!(is_durable_fingerprint(&before));
        let id = cred_identity("claude", &claude_cred("pro", EXP_NEW, None), Some(&path));
        assert_eq!(
            (id.kind, id.durable, id.source),
            (Some("account_uuid"), true, "cli-state")
        );
        assert!(before.contains(ACCT_A));
    }

    // t34
    #[test]
    fn distinct_accounts_stay_distinct() {
        let s = Sandbox::new();
        let a = fp(&cc(), &s.home(Some(ACCT_A), None, true)).unwrap();
        let b = fp(&cc(), &s.home(Some(ACCT_B), None, true)).unwrap();
        assert_ne!(a, b);
        let ea = fp(&cc(), &s.home(None, Some(MAIL_A), true)).unwrap();
        let eb = fp(&cc(), &s.home(None, Some(MAIL_B), true)).unwrap();
        assert_ne!(ea, eb);
        assert!(!cred_fingerprint_matches(
            "claude",
            &cc(),
            &b,
            Some(&s.home(Some(ACCT_A), None, true))
        ));
    }

    // t35: legacy stored fp still matches, byte-for-byte
    #[test]
    fn legacy_back_compat() {
        let s = Sandbox::new();
        let bare = s.bare();
        assert_eq!(fp(&cc(), &bare).as_deref(), Some(LEGACY_FP_OLD));
        let known = s.home(Some(ACCT_A), None, true);
        assert!(cred_fingerprint_matches(
            "claude",
            &cc(),
            LEGACY_FP_OLD,
            Some(&known)
        ));
        assert!(cred_fingerprint_matches(
            "claude",
            &cc(),
            LEGACY_FP_OLD,
            Some(&bare)
        ));
        let cands = cred_fingerprint_candidates("claude", &cc(), Some(&known));
        assert_eq!(
            cands,
            vec![format!("claude:acct:{ACCT_A}"), LEGACY_FP_OLD.to_string()]
        );
        assert!(!cred_fingerprint_matches(
            "claude",
            &claude_cred("max", EXP_OLD, None),
            LEGACY_FP_OLD,
            Some(&s.bare())
        ));
        assert!(!cred_fingerprint_matches(
            "claude",
            &cc(),
            "claude:pro:1",
            Some(&bare)
        ));
        // legacy formatting of falsy fields
        assert_eq!(
            claude_legacy_fp(&json!({"claudeAiOauth": {}})).as_deref(),
            Some("claude:?:0")
        );
        assert_eq!(
            claude_legacy_fp(&json!({"claudeAiOauth": {"expiresAt": 1.5e12}})).as_deref(),
            Some("claude:?:1500000000000.0")
        );
    }

    // t36
    #[test]
    fn durable_flag_discriminates() {
        for f in [
            format!("claude:acct:{ACCT_A}"),
            "claude:email:0123456789abcdef".into(),
            "codex:acct-synthetic-1".into(),
        ] {
            assert!(is_durable_fingerprint(&f));
        }
        for f in [
            LEGACY_FP_OLD,
            "claude:max:1",
            "claude:?:0",
            "",
            "claude:",
            "nonsense",
        ] {
            assert!(!is_durable_fingerprint(f), "{f}");
        }
    }

    // t37
    #[test]
    fn degrades_without_cli_state() {
        let s = Sandbox::new();
        let bare = s.bare();
        let id = cred_identity("claude", &cc(), Some(&bare));
        assert_eq!(id.fp.as_deref(), Some(LEGACY_FP_OLD));
        assert!(!id.durable && id.source == "legacy" && id.kind == Some("expiry"));
        assert!(!is_durable_fingerprint(id.fp.as_deref().unwrap()));
        let empty = cred_identity(
            "claude",
            &claude_cred("pro", EXP_OLD, Some(json!({}))),
            Some(&bare),
        );
        assert!(!empty.durable);
        let missing =
            s.0.path()
                .join("homes")
                .join("absent")
                .join(".claude")
                .join(".credentials.json");
        let m = cred_identity("claude", &cc(), Some(&missing));
        assert_eq!((m.fp.as_deref(), m.durable), (Some(LEGACY_FP_OLD), false));
    }

    // t38
    #[test]
    fn junk_never_panics_and_corrupt_state_falls_back() {
        let s = Sandbox::new();
        let creds = [
            Value::Null,
            json!(0),
            json!(""),
            json!([]),
            json!(true),
            json!({}),
            json!({"claudeAiOauth": []}),
            json!({"claudeAiOauth": {}}),
            json!({"claudeAiOauth": {"expiresAt": null}}),
            json!({"claudeAiOauth": {"subscriptionType": null, "expiresAt": {}}}),
            json!({"oauthAccount": "not-a-dict"}),
            claude_cred("pro", EXP_OLD, Some(json!({"accountUuid": 12345}))),
            claude_cred("pro", EXP_OLD, Some(json!({"accountUuid": "   "}))),
        ];
        let good = s.home(Some(ACCT_A), None, true);
        let nope = s.0.path().join("homes").join("nope").join("x.json");
        let paths: [Option<&Path>; 4] = [None, Some(Path::new("")), Some(&good), Some(&nope)];
        for pid in ["claude", "codex", "cursor", "nope"] {
            for c in &creds {
                for p in paths {
                    let _ = cred_identity(pid, c, p);
                    let _ = cred_fingerprint(pid, c, p);
                    let _ = cred_fingerprint_candidates(pid, c, p);
                    let _ = cred_fingerprint_matches(pid, c, "x", p);
                    let _ = cred_fingerprint_matches(pid, c, "", p);
                }
            }
        }
        // `{}` expiresAt is truthy-false -> "0"; numeric uuid not used
        assert_eq!(
            cred_fingerprint(
                "claude",
                &json!({"claudeAiOauth": {"subscriptionType": null, "expiresAt": {}}}),
                None
            )
            .as_deref(),
            Some("claude:?:0")
        );
        let corrupt = s.home(Some(ACCT_A), None, true);
        let state = corrupt
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(".claude.json");
        std::fs::write(&state, "{not json at all").unwrap();
        assert_eq!(
            cred_identity("claude", &cc(), Some(&corrupt)).fp.as_deref(),
            Some(LEGACY_FP_OLD)
        );
    }

    // t39
    #[test]
    fn no_secret_or_email_in_fingerprint() {
        let s = Sandbox::new();
        let mut fps: Vec<String> = Vec::new();
        for p in [
            s.home(Some(ACCT_A), None, true),
            s.home(None, Some(MAIL_A), true),
            s.home(Some(ACCT_B), Some(MAIL_B), true),
            s.bare(),
        ] {
            fps.extend(fp(&cc(), &p));
            fps.extend(cred_fingerprint_candidates("claude", &cc(), Some(&p)));
            fps.push(
                cred_identity("claude", &cc(), Some(&p))
                    .to_value()
                    .to_string(),
            );
        }
        fps.extend(cred_fingerprint(
            "claude",
            &claude_cred("pro", EXP_OLD, Some(json!({"emailAddress": MAIL_A}))),
            None,
        ));
        let blob = fps.join(" ").to_lowercase();
        for n in [
            FAKE_ACCESS,
            FAKE_REFRESH,
            "fake-access",
            "fake-refresh",
            MAIL_A,
            MAIL_B,
            "nobody.a",
            "example.invalid",
            "@",
        ] {
            assert!(!blob.contains(&n.to_lowercase()), "{n} leaked");
        }
        let e1 = fp(&cc(), &s.home(None, Some(MAIL_A), true)).unwrap();
        let e2 = fp(&cc(), &s.home(None, Some(&MAIL_A.to_lowercase()), true)).unwrap();
        assert_eq!(e1, e2);
        assert_ne!(Some(e1.clone()), fp(&cc(), &s.bare()));
        assert!(is_durable_fingerprint(&e1));
        assert_eq!(
            e1,
            format!("claude:email:{}", email_digest(MAIL_A).unwrap())
        );
    }

    // t40: Windows + WSL copies collapse to one identity
    #[test]
    fn two_homes_collapse() {
        let s = Sandbox::new();
        let win = s.home(Some(ACCT_A), Some(MAIL_A), true);
        let wsl = s.home(Some(ACCT_A), Some(MAIL_A), true);
        let cw = claude_cred("pro", EXP_OLD, None);
        let cl = claude_cred("pro", EXP_NEW, None);
        let fw = fp(&cw, &win).unwrap();
        assert_eq!(Some(fw.clone()), fp(&cl, &wsl));
        assert_ne!(fp(&cw, &s.bare()), fp(&cl, &s.bare()));
        assert!(cred_fingerprint_matches("claude", &cl, &fw, Some(&wsl)));
        let inline = cred_fingerprint(
            "claude",
            &claude_cred("pro", EXP_OLD, Some(json!({"accountUuid": ACCT_A}))),
            None,
        );
        assert_eq!(inline, Some(fw));
        let id = cred_identity(
            "claude",
            &claude_cred("pro", EXP_OLD, Some(json!({"accountUuid": ACCT_A}))),
            None,
        );
        assert_eq!(id.source, "cred");
    }

    #[test]
    fn codex_identity_and_state_paths() {
        let id = cred_identity("codex", &json!({"tokens": {"account_id": "a1"}}), None);
        assert_eq!(
            (id.fp.as_deref(), id.durable, id.kind),
            (Some("codex:a1"), true, Some("account_id"))
        );
        assert_eq!(
            cred_fingerprint("codex", &json!({"tokens": {"account_id": 7}}), None).as_deref(),
            Some("codex:7")
        );
        assert_eq!(
            cred_fingerprint("codex", &json!({"tokens": {"account_id": ""}}), None),
            None
        );
        assert_eq!(cred_fingerprint("cursor", &json!({"x": 1}), None), None);
        let d = tempfile::tempdir().unwrap();
        let p = d
            .path()
            .join("home")
            .join(".claude")
            .join(".credentials.json");
        let c = claude_state_paths(Some(&p));
        assert_eq!(c.len(), 2);
        assert_eq!(
            c[0],
            std::path::absolute(d.path().join("home").join(".claude.json")).unwrap()
        );
        assert!(c[1].ends_with(Path::new(".claude").join(".claude.json")));
        let p = d.path().join("cfg").join("creds.json");
        assert_eq!(claude_state_paths(Some(&p)).len(), 2);
        assert!(claude_state_paths(None).is_empty());
    }

    #[test]
    fn state_cache_is_bounded() {
        let s = Sandbox::new();
        for _ in 0..(CLAUDE_STATE_CACHE_MAX + 5) {
            let p = s.home(Some(ACCT_A), None, true);
            assert!(fp(&cc(), &p).unwrap().starts_with("claude:acct:"));
        }
        assert!(state_cache_len() <= CLAUDE_STATE_CACHE_MAX);
    }
}
