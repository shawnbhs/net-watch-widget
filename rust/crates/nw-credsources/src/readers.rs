//! Per-vendor location tables and readers (aicredsources.py:430-964).
//! Each reader returns `Ok(credential)` or `Err(reason)`. The credential is a
//! `serde_json::Value` holding secrets; it is never logged or Displayed.

use crate::Ctx;
use crate::common::*;
use crate::store::*;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

fn vscdb(cfg: &nw_core::Config, app: &str) -> PathBuf {
    appdata(cfg)
        .join(app)
        .join("User")
        .join("globalStorage")
        .join("state.vscdb")
}
fn copilot_base(cfg: &nw_core::Config) -> PathBuf {
    localappdata(cfg).join("github-copilot")
}
fn devin_toml(cfg: &nw_core::Config) -> PathBuf {
    appdata(cfg).join("devin").join("credentials.toml")
}
fn kimi_base(cfg: &nw_core::Config) -> PathBuf {
    home(cfg).join(".kimi-code")
}

// ---------------------------------------------------------------- locations

/// aicredsources.py:432-436
pub(crate) fn cursor_locations(c: &Ctx) -> Vec<Loc> {
    let p = p2s(&vscdb(c.cfg, "Cursor"));
    vec![loc(
        c.cfg,
        p,
        KIND_SQLITE_ITEMTABLE,
        "observed",
        Some("cursorAuth/accessToken"),
        Some("VS Code global storage inherited by the Cursor fork"),
    )]
}

/// aicredsources.py:439-455
pub(crate) fn copilot_locations(c: &Ctx) -> Vec<Loc> {
    let b = copilot_base(c.cfg);
    vec![
        loc(
            c.cfg,
            p2s(&b.join("apps.json")),
            KIND_JSON,
            "observed",
            Some("oauth_token"),
            Some("current readable layout; keys are host identifiers"),
        ),
        loc(
            c.cfg,
            p2s(&b.join("hosts.json")),
            KIND_JSON,
            "observed",
            Some("oauth_token"),
            Some("older installs used this filename"),
        ),
        loc(
            c.cfg,
            p2s(&b.join("auth.db")),
            KIND_SQLITE_ENCRYPTED,
            "observed",
            Some("oauth_tokens.token_ciphertext"),
            Some("newer installs; the column is encrypted and is not read"),
        ),
        loc(
            c.cfg,
            "GH_TOKEN",
            KIND_ENV,
            "observed",
            None,
            Some("a token exported by hand is used if present"),
        ),
        loc(
            c.cfg,
            "gh auth token",
            KIND_CLI,
            "observed",
            None,
            Some("opt-in only; never run during a scan"),
        ),
    ]
}

/// aicredsources.py:458-468
pub(crate) fn windsurf_locations(c: &Ctx) -> Vec<Loc> {
    let p = p2s(&vscdb(c.cfg, "Windsurf"));
    vec![
        loc(
            c.cfg,
            p.clone(),
            KIND_SQLITE_ITEMTABLE,
            "observed",
            Some("windsurfAuthStatus"),
            Some("JSON document carrying apiKey"),
        ),
        loc(
            c.cfg,
            p.clone(),
            KIND_SQLITE_ITEMTABLE,
            "observed",
            Some("windsurf.settings.cachedPlanInfo"),
            Some("cached quota; lets a row render with no network request"),
        ),
        loc(
            c.cfg,
            p,
            KIND_SQLITE_ITEMTABLE,
            "observed",
            Some("codeium.windsurf"),
            Some("account email"),
        ),
    ]
}

/// aicredsources.py:471-481
pub(crate) fn devin_locations(c: &Ctx) -> Vec<Loc> {
    vec![
        loc(
            c.cfg,
            p2s(&devin_toml(c.cfg)),
            KIND_TOML,
            "documented",
            Some("windsurf_api_key"),
            Some("the only officially published Windows path in this file"),
        ),
        loc(
            c.cfg,
            p2s(&vscdb(c.cfg, "Devin")),
            KIND_SQLITE_ITEMTABLE,
            "inferred",
            Some("windsurfAuthStatus"),
            Some("desktop app state store; pattern borrowed from Windsurf, not confirmed"),
        ),
    ]
}

/// aicredsources.py:484-491
pub(crate) fn kimi_locations(c: &Ctx) -> Vec<Loc> {
    let b = kimi_base(c.cfg);
    vec![
        loc(
            c.cfg,
            p2s(&b.join("credentials").join("kimi-code.json")),
            KIND_JSON,
            "observed",
            None,
            Some("login document"),
        ),
        loc(
            c.cfg,
            p2s(&b.join("device_id")),
            KIND_JSON,
            "observed",
            None,
            Some("plain text; sent as a device header on the usage request"),
        ),
    ]
}

/// aicredsources.py:494-496
pub(crate) fn cline_locations(c: &Ctx) -> Vec<Loc> {
    CLINE_ENV
        .iter()
        .map(|n| loc(c.cfg, *n, KIND_ENV, "documented", None, Some(CLINE_HELP)))
        .collect()
}

/// aicredsources.py:499-508 — delegated to the injected aiaccounts port.
pub(crate) fn cli_locations(c: &Ctx, provider: &str) -> Vec<Loc> {
    match c.accounts.and_then(|a| a.cli_cred_paths(provider)) {
        Some(paths) => paths
            .into_iter()
            .map(|p| {
                loc(
                    c.cfg,
                    p,
                    KIND_JSON,
                    "documented",
                    None,
                    Some("CLI credential file"),
                )
            })
            .collect(),
        None => Vec::new(),
    }
}

// ---------------------------------------------------------------- readers

/// aicredsources.py:552-558
pub(crate) fn b64_json(seg: &str) -> Option<Value> {
    use base64::Engine;
    let t = seg.trim_end_matches('=');
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(t)
        .ok()?;
    serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
}

/// aicredsources.py:561-583 — part after `|` in the JWT `sub` claim.
pub fn cursor_user_id(jwt: &str) -> Option<String> {
    let parts: Vec<&str> = jwt.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let payload = b64_json(parts[1])?;
    let sub = payload.get("sub")?.as_str()?;
    if !sub.contains('|') {
        return None;
    }
    let id = sub.split('|').nth(1)?;
    (!id.is_empty()).then(|| id.to_string())
}

/// aicredsources.py:586-598
pub(crate) fn read_cursor(c: &Ctx) -> Result<Value, String> {
    let path = vscdb(c.cfg, "Cursor");
    let key = "cursorAuth/accessToken";
    let vals = itemtable(c.sqlite, &path, &[key])?;
    let token = vals.get(key).filter(|t| !t.is_empty()).ok_or_else(|| {
        format!(
            "{R_NOT_FOUND}: {} has no ItemTable row for key {key} -- log in inside the Cursor app",
            p2s(&path)
        )
    })?;
    Ok(json!({"cursorAuth": {"accessToken": token, "userId": cursor_user_id(token)}}))
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// aicredsources.py:601-670 — apps.json, hosts.json, encrypted auth.db, GH_TOKEN, opt-in gh.
pub(crate) fn read_copilot(c: &Ctx, allow_subprocess: bool) -> Result<Value, String> {
    let base = copilot_base(c.cfg);
    let names = ["apps.json", "hosts.json"];
    for name in names {
        let path = base.join(name);
        if !exists(&path) {
            continue;
        }
        let doc = read_json_file(&path)?;
        let Some(obj) = doc.as_object() else {
            return Err(format!(
                "{R_MALFORMED}: {} is not a JSON object",
                p2s(&path)
            ));
        };
        let mut best: Option<(&String, &Map<String, Value>)> = None;
        for (hk, hv) in obj {
            let Some(hv) = hv.as_object() else { continue };
            if !truthy(hv.get("oauth_token")) {
                continue;
            }
            if hk.starts_with("github.com") {
                best = Some((hk, hv));
                break;
            }
            if best.is_none() {
                best = Some((hk, hv));
            }
        }
        let Some((hk, hv)) = best else {
            return Err(format!(
                "{R_MALFORMED}: {} has no entry carrying an oauth_token field",
                p2s(&path)
            ));
        };
        let mut inner = Map::new();
        inner.insert("oauth_token".into(), hv["oauth_token"].clone());
        inner.insert("host".into(), Value::String(hk.clone()));
        if truthy(hv.get("user")) {
            inner.insert("user".into(), hv["user"].clone());
        }
        return Ok(json!({"copilotAuth": inner}));
    }
    let authdb = base.join("auth.db");
    if exists(&authdb) {
        // Deliberately never opened, never decrypted (F3 §10 inv. 4).
        return Err(format!(
            "{R_ENCRYPTED}: {} holds the Copilot login in table oauth_tokens, column token_ciphertext, \
which newer Copilot builds encrypt. This module does not decrypt another application's secrets. \
Supply a token instead: export GH_TOKEN, or opt in to reading it from 'gh auth token'.",
            p2s(&authdb)
        ));
    }
    if let Some(tok) = c
        .cfg
        .env_only("GH_TOKEN")
        .or_else(|| c.cfg.env_only("GITHUB_TOKEN"))
    {
        return Ok(json!({"copilotAuth": {"oauth_token": tok, "host": "env"}}));
    }
    if allow_subprocess {
        return copilot_token_via_gh(c.gh, 10)
            .map(|tok| json!({"copilotAuth": {"oauth_token": tok, "host": "gh-cli"}}));
    }
    Err(format!(
        "{R_NOT_FOUND}: no {} in {}, no auth.db, and GH_TOKEN is unset -- run 'gh auth login' or export GH_TOKEN",
        names.join(" or "),
        p2s(&base)
    ))
}

/// Outcome of running `gh auth token`; the subprocess lives behind
/// [`crate::GhCli`] so tests never spawn anything.
pub struct GhOutput {
    pub code: i32,
    pub stdout: zeroize::Zeroizing<String>,
}

/// aicredsources.py:673-711 — explicit opt-in only; `None` runner = gh unavailable.
pub fn copilot_token_via_gh(
    gh: Option<&dyn crate::GhCli>,
    timeout_secs: u64,
) -> Result<String, String> {
    let Some(gh) = gh else {
        return Err(format!(
            "{R_NOT_FOUND}: the GitHub CLI ('gh') is not on PATH"
        ));
    };
    let Some(exe) = gh.which() else {
        return Err(format!(
            "{R_NOT_FOUND}: the GitHub CLI ('gh') is not on PATH"
        ));
    };
    let out = gh
        .auth_token(&exe, timeout_secs)
        .map_err(|kind| format!("{R_UNREADABLE}: 'gh auth token' failed ({kind})"))?;
    if out.code != 0 {
        // stderr is never forwarded.
        return Err(format!(
            "{R_NOT_FOUND}: 'gh auth token' exited {} -- run 'gh auth login'",
            out.code
        ));
    }
    let tok = out.stdout.trim();
    if tok.is_empty() {
        return Err(format!("{R_NOT_FOUND}: 'gh auth token' printed nothing"));
    }
    Ok(tok.to_string())
}

/// aicredsources.py:714-752
pub(crate) fn read_windsurf(c: &Ctx) -> Result<Value, String> {
    let path = vscdb(c.cfg, "Windsurf");
    let ps = p2s(&path);
    let (k_auth, k_plan, k_acct) = (
        "windsurfAuthStatus",
        "windsurf.settings.cachedPlanInfo",
        "codeium.windsurf",
    );
    let vals = itemtable(c.sqlite, &path, &[k_auth, k_plan, k_acct])?;
    let raw = vals.get(k_auth).filter(|s| !s.is_empty()).ok_or_else(|| {
        format!("{R_NOT_FOUND}: {ps} has no ItemTable row for key {k_auth} -- log in inside the Windsurf app")
    })?;
    let doc = json_blob(raw, &ps, k_auth)?;
    let api_key = doc
        .as_object()
        .and_then(|o| o.get("apiKey"))
        .filter(|v| truthy(Some(v)));
    let Some(api_key) = api_key else {
        return Err(format!(
            "{R_MALFORMED}: key {k_auth} in {ps} carries no apiKey field"
        ));
    };
    let mut inner = Map::new();
    inner.insert("apiKey".into(), api_key.clone());
    if let Some(acct) = vals.get(k_acct).filter(|s| !s.is_empty()) {
        let email = match json_blob(acct, &ps, k_acct) {
            Ok(Value::Object(o)) => o
                .get("email")
                .filter(|v| truthy(Some(v)))
                .or_else(|| o.get("userEmail"))
                .filter(|v| truthy(Some(v)))
                .cloned(),
            // Not a JSON object: the raw row is a bare string email.
            _ => Some(Value::String(acct.clone())),
        };
        if let Some(e) = email {
            inner.insert("email".into(), e);
        }
    }
    if let Some(plan) = vals.get(k_plan).filter(|s| !s.is_empty())
        && let Ok(obj) = json_blob(plan, &ps, k_plan)
        && !obj.is_null()
    {
        inner.insert("cachedPlanInfo".into(), obj);
        inner.insert(
            "cachedPlanInfoAt".into(),
            mtime(&path).map_or(Value::Null, |m| json!(m)),
        );
    }
    Ok(json!({"windsurfAuth": inner}))
}

/// aicredsources.py:755-825 — cached quota + mandatory staleness stamp.
/// Always returns an object with `ok`; unknown age counts as stale.
pub fn windsurf_cached_plan(c: &Ctx) -> Value {
    let path = vscdb(c.cfg, "Windsurf");
    let ps = p2s(&path);
    let key = "windsurf.settings.cachedPlanInfo";
    let vals = match itemtable(c.sqlite, &path, &[key]) {
        Ok(v) => v,
        Err(why) => return json!({"ok": false, "reason": why, "path": ps, "key": key}),
    };
    let Some(raw) = vals.get(key).filter(|s| !s.is_empty()) else {
        return json!({"ok": false, "path": ps, "key": key, "reason": format!(
            "{R_NOT_FOUND}: {ps} has no ItemTable row for key {key} -- open the Windsurf app once to populate it")});
    };
    let doc = match json_blob(raw, &ps, key) {
        Ok(d) => d,
        Err(why) => return json!({"ok": false, "reason": why, "path": ps, "key": key}),
    };
    let ts = mtime(&path).filter(|t| *t != 0.0);
    let age = ts.map(|t| c.clock.now() - t);
    json!({
        "ok": true,
        "path": ps,
        "key": key,
        "plan": doc,
        "written_at": ts,
        "written_at_iso": iso(ts),
        "age_seconds": age,
        "stale": age.is_none_or(|a| a > WINDSURF_PLAN_STALE_AFTER),
        "stale_after_seconds": WINDSURF_PLAN_STALE_AFTER as i64,
        "reason": Value::Null,
    })
}

/// aicredsources.py:828-868 — credentials.toml, then the inferred state store.
pub(crate) fn read_devin(c: &Ctx) -> Result<Value, String> {
    let tp = devin_toml(c.cfg);
    let tps = p2s(&tp);
    if exists(&tp) {
        if !c.toml {
            return Err(format!(
                "{R_UNREADABLE}: {tps} needs the tomllib module, which this Python build does not provide (Python 3.11+ has it)"
            ));
        }
        let text =
            std::fs::read(&tp).map_err(|e| format!("{R_MALFORMED}: {tps} ({:?})", e.kind()))?;
        let text = String::from_utf8(text)
            .map_err(|_| format!("{R_MALFORMED}: {tps} (UnicodeDecodeError)"))?;
        let doc: toml::Table = text
            .parse()
            .map_err(|_| format!("{R_MALFORMED}: {tps} (TOMLDecodeError)"))?;
        let key = doc.get("windsurf_api_key").filter(|v| toml_truthy(v));
        let Some(key) = key else {
            return Err(format!("{R_MALFORMED}: {tps} has no windsurf_api_key key"));
        };
        let mut inner = Map::new();
        inner.insert("api_key".into(), toml_to_json(key));
        if let Some(u) = doc.get("api_server_url").filter(|v| toml_truthy(v)) {
            inner.insert("api_server_url".into(), toml_to_json(u));
        }
        return Ok(json!({"devinAuth": inner}));
    }
    let db = vscdb(c.cfg, "Devin");
    let dbs = p2s(&db);
    let k = "windsurfAuthStatus";
    if exists(&db) {
        let vals = itemtable(c.sqlite, &db, &[k])?;
        if let Some(raw) = vals.get(k).filter(|s| !s.is_empty()) {
            let doc = json_blob(raw, &dbs, k)?;
            if let Some(ak) = doc
                .as_object()
                .and_then(|o| o.get("apiKey"))
                .filter(|v| truthy(Some(v)))
            {
                return Ok(json!({"devinAuth": {"api_key": ak}}));
            }
            return Err(format!(
                "{R_MALFORMED}: key {k} in {dbs} carries no apiKey field"
            ));
        }
    }
    Err(format!(
        "{R_NOT_FOUND}: neither {tps} nor {dbs} exists -- log in with the Devin app or CLI"
    ))
}

fn toml_truthy(v: &toml::Value) -> bool {
    match v {
        toml::Value::String(s) => !s.is_empty(),
        toml::Value::Integer(i) => *i != 0,
        toml::Value::Float(f) => *f != 0.0,
        toml::Value::Boolean(b) => *b,
        toml::Value::Array(a) => !a.is_empty(),
        toml::Value::Table(t) => !t.is_empty(),
        toml::Value::Datetime(_) => true,
    }
}

fn toml_to_json(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// aicredsources.py:871-895 — login doc + device_id (absence reported inside).
pub(crate) fn read_kimi(c: &Ctx) -> Result<Value, String> {
    let base = kimi_base(c.cfg);
    let cp = base.join("credentials").join("kimi-code.json");
    let doc = read_json_file(&cp)?;
    if !doc.is_object() {
        return Err(format!("{R_MALFORMED}: {} is not a JSON object", p2s(&cp)));
    }
    let mut inner = Map::new();
    inner.insert("credentials".into(), doc);
    let dp = base.join("device_id");
    let dev = std::fs::read(&dp)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|s| s.trim().to_string());
    match dev.filter(|d| !d.is_empty()) {
        Some(d) => inner.insert("device_id".into(), Value::String(d)),
        None => inner.insert("device_id_missing".into(), Value::String(p2s(&dp))),
    };
    Ok(json!({"kimiAuth": inner}))
}

/// aicredsources.py:898-904
pub(crate) fn read_cline(c: &Ctx) -> Result<Value, String> {
    for name in CLINE_ENV {
        if let Some(v) = c.cfg.env_only(name) {
            return Ok(json!({"clineAuth": {"apiKey": v, "source_env": name}}));
        }
    }
    Err(format!(
        "{R_NO_SOURCE}: {CLINE_HELP} Checked: {}.",
        CLINE_ENV.join(", ")
    ))
}

/// aicredsources.py:907-925 — refresh-token KEY presence; never reads the value out.
pub(crate) fn cli_refresh_key_present(provider: &str, doc: &Value) -> bool {
    match provider {
        "claude" => truthy(
            doc.get("claudeAiOauth")
                .filter(|o| o.is_object())
                .and_then(|o| o.get("refreshToken")),
        ),
        "codex" => truthy(
            doc.get("tokens")
                .filter(|o| o.is_object())
                .and_then(|o| o.get("refresh_token")),
        ),
        _ => false,
    }
}

/// aicredsources.py:928-964 — injected aiproviders.cred_expiry first, then the
/// two plain timestamp fields. `None` = cannot tell (never "dead").
pub(crate) fn cli_cred_expiry(c: &Ctx, provider: &str, doc: &Value) -> Option<f64> {
    if let Some(f) = c.cred_expiry
        && let Some(v) = f(provider, doc)
    {
        return Some(v);
    }
    match provider {
        "claude" => {
            let v = doc.get("claudeAiOauth")?.as_object()?.get("expiresAt")?;
            // bool is not a number in serde_json; 0 is the gutted-file marker (1970).
            v.as_f64().map(|ms| ms / 1000.0)
        }
        "codex" => {
            let s = doc
                .get("last_refresh")?
                .as_str()
                .filter(|s| !s.is_empty())?;
            parse_iso(s)
        }
        _ => None,
    }
}

/// Python `datetime.fromisoformat(s.replace("Z","+00:00")).timestamp()`.
/// ponytail: a naive (no offset) stamp is read as UTC, Python uses local time; add local offset if Codex ever writes naive stamps.
pub(crate) fn parse_iso(s: &str) -> Option<f64> {
    use time::format_description::well_known::Iso8601;
    let s = s.replace('Z', "+00:00");
    if let Ok(dt) = time::OffsetDateTime::parse(&s, &Iso8601::DEFAULT) {
        return Some(dt.unix_timestamp_nanos() as f64 / 1e9);
    }
    let dt = time::PrimitiveDateTime::parse(&s, &Iso8601::DEFAULT).ok()?;
    Some(dt.assume_utc().unix_timestamp_nanos() as f64 / 1e9)
}

/// aicredsources.py:978-999 — could we see far enough to tell "absent" from "out of reach"?
pub(crate) fn cli_path_reachable(path: &Path) -> bool {
    let Some(d) = path.parent() else { return false };
    exists(d) || d.parent().is_some_and(exists)
}
