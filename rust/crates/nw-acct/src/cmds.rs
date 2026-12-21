//! Verbs list/show/add/remove/rename/import/usage/providers (aiacct.py:214-700).

use crate::util::{
    EXIT_FAIL, EXIT_OK, EXIT_USAGE, Io, dumps, fmt_iso, fmt_time, py_str, sanitize, table,
};
use nw_core::{Config, now_epoch};
use nw_providers::{
    AiHttp, CRED_MAX_STALE, PROVIDERS, cred_expiry, is_unrecoverable, provider, provider_ids,
};
use nw_vault::{Account, CliSource, Vault};
use serde_json::{Map, Value, json};

/// Injected network side of `usage` (geo gate + HTTP). Real run: no evidence.
pub struct Net<'a> {
    pub allowed: bool,
    pub http: &'a dyn AiHttp,
}

pub struct Ctx<'a> {
    pub vault: &'a Vault,
    pub cfg: &'a Config,
}

fn s(a: &Account, k: &str) -> Option<String> {
    a.get(k).and_then(Value::as_str).map(str::to_string)
}

pub fn short(id: Option<&str>) -> String {
    id.unwrap_or("").chars().take(8).collect()
}

fn cred_of(a: &Account) -> Value {
    a.cred().cloned().unwrap_or(Value::Null)
}

/// aiacct.py:248 `_expiry_of`.
pub fn expiry_of(a: &Account) -> Option<f64> {
    cred_expiry(a.provider()?, &cred_of(a))
}

/// aiacct.py:214 `_status_word`.
pub fn status_word(a: &Account) -> &'static str {
    let pid = a.provider().unwrap_or("");
    let Some(meta) = provider(pid) else {
        return "unknown-provider";
    };
    if meta.status != "live" {
        return "planned";
    }
    let cred = cred_of(a);
    if is_unrecoverable(pid, &cred) {
        return "unrecoverable";
    }
    match cred_expiry(pid, &cred) {
        None => "unknown",
        Some(e) if e > now_epoch() => "live",
        Some(_) => "stale",
    }
}

/// aiacct.py:259 `_resolve`; Err carries the exit code (message already printed).
pub fn resolve(io: &mut Io, c: &Ctx, wanted: &str) -> Result<Account, i32> {
    if wanted.is_empty() {
        return Err(io.fail("no account id given", EXIT_USAGE));
    }
    let accounts = c.vault.list_accounts();
    if let Some(a) = accounts.iter().find(|a| a.id() == Some(wanted)) {
        return Ok(a.clone());
    }
    let mut hits: Vec<Account> = accounts
        .into_iter()
        .filter(|a| a.id().unwrap_or("").starts_with(wanted))
        .collect();
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => Err(io.fail(
            &format!("no account matches id '{wanted}' (try: aiacct list --full-ids)"),
            EXIT_FAIL,
        )),
        _ => {
            let ids: Vec<String> = hits.iter().map(|a| short(a.id())).collect();
            Err(io.fail(
                &format!("id '{wanted}' is ambiguous: {}", ids.join(", ")),
                EXIT_FAIL,
            ))
        }
    }
}

/// aiacct.py:284 `_safe_view`: named safe keys only.
fn safe_view(a: &Account) -> Value {
    json!({
        "id": a.get("id"),
        "provider": a.get("provider"),
        "label": a.get("label"),
        "added_at": a.get("added_at"),
        "source": a.get("source"),
        "cred_path": a.get("cred_path"),
        "expires_at": expiry_of(a),
        "status": status_word(a),
    })
}

fn or_q(o: Option<String>, d: &str) -> String {
    o.filter(|x| !x.is_empty()).unwrap_or_else(|| d.to_string())
}

fn render_list(io: &mut Io, c: &Ctx, full: bool, prov: Option<&str>, json_out: bool) -> i32 {
    let mut accounts = c.vault.list_accounts();
    if let Some(p) = prov {
        accounts.retain(|a| a.provider() == Some(p));
    }
    if json_out {
        let v = Value::Array(accounts.iter().map(safe_view).collect());
        io.p(&dumps(&v, Some(2)));
        return EXIT_OK;
    }
    if accounts.is_empty() {
        io.p("No accounts registered.");
        io.p(&format!(
            "Vault: {}",
            nw_vault::accounts_file(c.cfg).display()
        ));
        io.p("Run 'aiacct import' to register logins the CLIs already have.");
        return EXIT_OK;
    }
    let now = now_epoch();
    let rows: Vec<Vec<String>> = accounts
        .iter()
        .map(|a| {
            let id = if full {
                a.id().unwrap_or("").to_string()
            } else {
                short(a.id())
            };
            vec![
                id,
                or_q(s(a, "provider"), "?"),
                s(a, "label").unwrap_or_default(),
                fmt_time(expiry_of(a), now),
                status_word(a).to_string(),
            ]
        })
        .collect();
    io.p(&table(
        &rows,
        &["ID", "PROVIDER", "LABEL", "EXPIRES", "STATUS"],
    ));
    if !full {
        io.p(&format!(
            "\n{} account(s). Ids are shortened; any unique prefix works as an ACCOUNT_ID, or use --full-ids.",
            rows.len()
        ));
    }
    EXIT_OK
}

/// aiacct.py:416 `cmd_list`.
pub fn list(
    io: &mut Io,
    c: &Ctx,
    full: bool,
    prov: Option<&str>,
    json_out: bool,
    watch: Option<f64>,
) -> i32 {
    let Some(iv) = watch else {
        return render_list(io, c, full, prov, json_out);
    };
    if iv < 0.5 {
        return io.fail(
            "--watch needs an interval of at least 0.5 seconds.",
            EXIT_USAGE,
        );
    }
    if json_out {
        return io.fail(
            "--watch and --json cannot be combined: a repeating render is not a parseable JSON document.",
            EXIT_USAGE,
        );
    }
    // ponytail: Ctrl-C ends the process via the OS default (no "Stopped watching."
    // line / exit 0); add a ctrlc handler when the app gets a signal layer.
    loop {
        io.p("");
        io.p(&format!(
            "aiacct list -- {}, refreshing every {}s (Ctrl-C to stop)",
            crate::clock_hms(),
            crate::g(iv)
        ));
        io.p("");
        render_list(io, c, full, prov, json_out);
        let _ = io.out.flush();
        std::thread::sleep(std::time::Duration::from_secs_f64(iv));
    }
}

fn days() -> i64 {
    (CRED_MAX_STALE / 86400.0) as i64
}

/// aiacct.py:467 `cmd_show`.
pub fn show(io: &mut Io, c: &Ctx, id: &str) -> i32 {
    let a = match resolve(io, c, id) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let now = now_epoch();
    let pid = a.provider().unwrap_or("").to_string();
    let meta = provider(&pid);
    let exp = expiry_of(&a);
    let dead = is_unrecoverable(&pid, &cred_of(&a));
    io.p(&format!(
        "id:          {}",
        py_str(a.get("id").unwrap_or(&Value::Null))
    ));
    io.p(&format!(
        "provider:    {} ({}, {})",
        a.get("provider").map(py_str).unwrap_or("None".into()),
        meta.map_or("unknown", |m| m.name),
        meta.map_or("unregistered", |m| m.status)
    ));
    io.p(&format!(
        "label:       {}",
        s(&a, "label").unwrap_or_default()
    ));
    io.p(&format!("added:       {}", fmt_iso(a.added_at(), now)));
    io.p(&format!(
        "source:      {}",
        or_q(s(&a, "source"), "unknown")
    ));
    io.p(&format!(
        "imported from: {}",
        or_q(s(&a, "cred_path"), "not imported from a file")
    ));
    if let Some(u) = a.cred_updated_at().filter(|u| !u.is_empty()) {
        io.p(&format!("refreshed:   {}", fmt_iso(Some(u), now)));
    }
    io.p(&format!("expires:     {}", fmt_time(exp, now)));
    io.p(&format!("status:      {}", status_word(&a)));
    if dead {
        io.p(&format!("refreshable: no -- unrecoverable. The refresh token is absent or has itself lapsed (max {} days); only a fresh browser login with the vendor's CLI will restore this account.", days()));
    } else if let Some(e) = exp {
        if e > now {
            io.p("refreshable: not needed -- the access token is still valid.");
        } else {
            io.p(&format!("refreshable: yes -- inside the {}-day refresh window; the next poll should renew it without any login.", days()));
        }
    } else {
        io.p("refreshable: unknown -- the credential shape is not one this build recognises, so no claim is made either way.");
    }
    io.p("\nThe credential itself is never printed by this tool.");
    EXIT_OK
}

/// aiacct.py:510 `cmd_add`.
pub fn add(io: &mut Io, c: &Ctx, pid: &str, label: &str, from_file: Option<&str>) -> i32 {
    let Some(meta) = provider(pid) else {
        return io.fail(
            &format!(
                "unknown provider '{pid}'. Known: {}",
                provider_ids().join(", ")
            ),
            EXIT_USAGE,
        );
    };
    let Some(ff) = from_file else {
        io.p(&format!(
            "Cannot register '{pid}' without a credential file."
        ));
        io.p("");
        io.p("OAuth logins for these vendors need an interactive browser session, which this tool deliberately does not fake. Do the login with the vendor's own CLI, then bring the result in:");
        io.p("");
        io.p(&format!(
            "  1. {}",
            or_q(Some(meta.hint.to_string()), "Complete the vendor login.")
        ));
        io.p("  2. aiacct import");
        io.p("     ...which scans the known CLI credential locations and registers anything not already in the vault.");
        io.p("");
        io.p("If the credential file is somewhere non-standard (a WSL home, an encrypted volume), point at it directly instead:");
        io.p("");
        io.p(&format!(
            "  aiacct add {pid} {} --from-file PATH",
            or_q(Some(label.to_string()), "LABEL")
        ));
        io.p("");
        if meta.status != "live" {
            io.p(&format!("Note: '{pid}' is registered as '{}'. It can be stored and listed, but polling it returns 'not supported yet' until a verified usage endpoint exists.", meta.status));
        }
        return EXIT_USAGE;
    };
    let path = expand(c.cfg, ff);
    if !std::path::Path::new(&path).is_file() {
        return io.fail(&format!("no such credential file: {path}"), EXIT_FAIL);
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            return io.fail(
                &format!("cannot read {path} ({})", crate::os_reason(&e)),
                EXIT_FAIL,
            );
        }
    };
    let cred: Value =
        match std::str::from_utf8(&bytes)
            .ok()
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        {
            Some(v) => v,
            None => return io.fail(
                &format!(
                    "{path} is not valid JSON, so it is not a credential file this tool can read."
                ),
                EXIT_FAIL,
            ),
        };
    let Some(obj) = cred.as_object() else {
        return io.fail(
            &format!("{path} does not contain a JSON object."),
            EXIT_FAIL,
        );
    };
    if pid == "railway" || pid == "glm" {
        let inner = obj.get(pid).unwrap_or(&cred);
        let Some(inner) = inner.as_object() else {
            return io.fail("billing credential must be an object", EXIT_USAGE);
        };
        if pid == "railway" {
            let ok = inner
                .get("workspace_id")
                .and_then(Value::as_str)
                .is_some_and(|w| !w.trim().is_empty() && w.chars().count() <= 128);
            if !ok {
                return io.fail(
                    "Railway import requires workspace_id in credential JSON",
                    EXIT_USAGE,
                );
            }
        } else if !matches!(
            inner.get("region").and_then(Value::as_str),
            None | Some("global") | Some("cn")
        ) || inner.get("region").is_some_and(|r| !r.is_string())
        {
            return io.fail("GLM region must be global or cn", EXIT_USAGE);
        }
    }
    let acct = match c
        .vault
        .add_account(pid, label, cred.clone(), "import", Some(&path))
    {
        Ok(a) => a,
        Err(e) => return io.fail(&format!("{e}"), EXIT_FAIL),
    };
    io.p(&format!(
        "Registered {pid} as '{}'.",
        acct.label().unwrap_or("None")
    ));
    io.p(&format!("id:      {}", acct.id().unwrap_or("None")));
    io.p(&format!(
        "expires: {}",
        fmt_time(expiry_of(&acct), now_epoch())
    ));
    io.p(&format!("status:  {}", status_word(&acct)));
    EXIT_OK
}

fn expand(cfg: &Config, p: &str) -> String {
    let mut out = p.to_string();
    let tilde = out == "~" || out.starts_with("~/") || out.starts_with("~\\");
    if let (true, Some(h)) = (
        tilde,
        cfg.env_only("USERPROFILE").or_else(|| cfg.env_only("HOME")),
    ) {
        out = format!("{h}{}", &out[1..]);
    }
    out
}

/// aiacct.py:574 `cmd_remove`.
pub fn remove(io: &mut Io, c: &Ctx, id: &str, yes: bool) -> i32 {
    let a = match resolve(io, c, id) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let label = or_q(s(&a, "label"), &or_q(s(&a, "provider"), "None"));
    if !yes {
        io.raw(&format!(
            "Remove {} account '{label}' ({})? [y/N] ",
            s(&a, "provider").unwrap_or("None".into()),
            short(a.id())
        ));
        let mut line = String::new();
        if io.input.read_line(&mut line).unwrap_or(0) == 0 {
            io.p("");
            return io.fail(
                "no terminal to confirm on; pass --yes to remove non-interactively.",
                EXIT_FAIL,
            );
        }
        if !matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
            io.p("Left alone.");
            return EXIT_OK;
        }
    }
    if !matches!(c.vault.remove_account(a.id().unwrap_or("")), Ok(true)) {
        return io.fail(
            "removal failed; the account is no longer in the vault.",
            EXIT_FAIL,
        );
    }
    io.p(&format!("Removed '{label}' ({}).", short(a.id())));
    EXIT_OK
}

/// aiacct.py:597 `cmd_rename`.
pub fn rename(io: &mut Io, c: &Ctx, id: &str, label: &str) -> i32 {
    let a = match resolve(io, c, id) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if !matches!(
        c.vault.rename_account(a.id().unwrap_or(""), label),
        Ok(true)
    ) {
        return io.fail(
            "rename failed; the account is no longer in the vault.",
            EXIT_FAIL,
        );
    }
    io.p(&format!(
        "Renamed '{}' to '{label}' ({}).",
        a.get("label").map(py_str).unwrap_or("None".into()),
        short(a.id())
    ));
    EXIT_OK
}

/// aiacct.py:607 `cmd_import`.
pub fn import(io: &mut Io, c: &Ctx, src: &dyn CliSource) -> i32 {
    let before = c.vault.list_accounts().len();
    let out = match c.vault.import_from_cli(src) {
        Ok(o) => o,
        Err(e) => {
            return io.fail(&format!("import failed ({})", e.type_name()), EXIT_FAIL);
        }
    };
    let after = c.vault.list_accounts().len();
    let new = out.new;
    if new.is_empty() {
        if before > 0 {
            io.p("Added 0 accounts: every CLI login found on this machine is already registered in the vault.");
        } else {
            io.p("Added 0 accounts: no CLI credential file was found in any known location.");
            io.p("Log in with the vendor CLI first ('claude', or 'codex login'), then run this again.");
        }
    } else {
        io.p(&format!("Added {} account(s):", new.len()));
        let rows: Vec<Vec<String>> = new
            .iter()
            .map(|a| {
                vec![
                    short(a.id()),
                    or_q(s(a, "provider"), "?"),
                    s(a, "label").unwrap_or_default(),
                    or_q(s(a, "cred_path"), "?"),
                ]
            })
            .collect();
        io.p(&table(&rows, &["ID", "PROVIDER", "LABEL", "FROM"]));
    }
    let skipped = after as i64 - new.len() as i64;
    if skipped > 0 {
        io.p(&format!("\nSkipped {skipped} already-registered account(s); their stored credentials were left untouched."));
    }
    EXIT_OK
}

fn net_note(err: &str) -> String {
    match err {
        "offline" => "The request never reached the provider. On this kind of connection that usually means one of: egress blocked, a dropped tunnel, DNS failure, or a regional block applied before the provider answered. It says nothing about whether the credential is still valid.".into(),
        "token rejected" => "The provider answered and refused the access token (HTTP 401). Try 'aiacct show' to see whether the credential is merely stale and can be refreshed, or unrecoverable and needs a fresh browser login.".into(),
        "rate limited" => "The provider answered with HTTP 429. Wait and retry; this is not a credential problem.".into(),
        e if e.starts_with("http 403") || e.starts_with("http 451") => format!("The provider answered but refused the request outright (HTTP {}). Both live providers return this to clients in regions they do not serve, so a working credential can still produce this result. It is a location refusal, not an expired login.", e.split_whitespace().last().unwrap_or("")),
        e if e.starts_with("http ") => format!("The provider answered with an unexpected status ({e}). That is a provider-side or gateway response, not a statement about your credential."),
        e if e.starts_with("adapter error") => "The adapter itself failed before or while parsing the response. The exception type is shown; no request details are printed because they carry the credential.".into(),
        _ => String::new(),
    }
}

/// aiacct.py:364 `_print_kv`.
fn print_kv(io: &mut Io, data: &Map<String, Value>, now: f64) {
    let mut keys: Vec<&String> = data.keys().collect();
    keys.sort();
    for k in keys {
        let value = if crate::util::is_secretish(k) {
            "<redacted>".to_string()
        } else {
            let v = sanitize(&data[k], 0);
            let lk = k.to_lowercase();
            let timey = ["reset", "expire", "_at", "until"]
                .iter()
                .any(|h| lk.contains(h));
            match &v {
                Value::Number(n)
                    if timey && n.as_f64().is_some_and(|x| x > 1e9) && !v.is_boolean() =>
                {
                    fmt_time(n.as_f64(), now)
                }
                Value::Object(_) | Value::Array(_) => dumps(&v, None),
                _ => py_str(&v),
            }
        };
        io.p(&format!("  {:<16} {}", format!("{k}:"), value));
    }
}

/// aiacct.py:639 `cmd_usage`. Geo gate + HTTP are injected.
pub fn usage(io: &mut Io, c: &Ctx, net: &Net, id: &str) -> i32 {
    if !net.allowed {
        io.p("usage is not available from the CLI: it reads cached usage only and makes no network requests. Open the Net Watch widget to see live usage.");
        return EXIT_FAIL;
    }
    let a = match resolve(io, c, id) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let pid = a.provider().unwrap_or("").to_string();
    let meta = provider(&pid);
    if meta.is_none_or(|m| m.status != "live") {
        io.p(&format!(
            "{pid} is registered as '{}': there is no verified usage endpoint for it yet, so no quota can be read.",
            meta.map_or("unregistered", |m| m.status)
        ));
        return EXIT_FAIL;
    }
    let label = or_q(s(&a, "label"), &pid);
    io.p(&format!("Querying {pid} for '{label}' over the network..."));
    let data = nw_providers::fetch_usage(&pid, &cred_of(&a), net.http);
    if let Some(err) = data
        .get("error")
        .filter(|e| !e.is_null() && *e != &Value::String(String::new()))
    {
        let e = sanitize(err, 0);
        let es = py_str(&e);
        io.p(&format!("Could not read usage: {es}"));
        let note = net_note(&es);
        if !note.is_empty() {
            io.p("");
            io.p(&note);
        }
        return EXIT_FAIL;
    }
    io.p(&format!("Usage for '{label}' ({pid}):"));
    let filtered: Map<String, Value> = data.into_iter().filter(|(_, v)| !v.is_null()).collect();
    print_kv(io, &filtered, now_epoch());
    EXIT_OK
}

/// aiacct.py:677 `cmd_providers`.
pub fn providers(io: &mut Io, hints: bool) -> i32 {
    let rows: Vec<Vec<String>> = PROVIDERS
        .iter()
        .map(|p| {
            vec![
                p.id.to_string(),
                p.name.to_string(),
                p.status.to_string(),
                if p.status == "live" { "yes" } else { "no" }.to_string(),
                p.auth.to_string(),
            ]
        })
        .collect();
    io.p(&table(&rows, &["ID", "NAME", "STATUS", "POLLABLE", "AUTH"]));
    let live: Vec<&str> = PROVIDERS
        .iter()
        .filter(|p| p.status == "live")
        .map(|p| p.id)
        .collect();
    io.p(&format!(
        "\n{} provider(s) registered; only {} can be polled today.",
        PROVIDERS.len(),
        if live.is_empty() {
            "none".to_string()
        } else {
            live.join(" and ")
        }
    ));
    io.p("The rest are storable and listable, but 'usage' answers 'not supported yet' rather than guessing at an endpoint.");
    if hints {
        io.p("");
        for p in PROVIDERS.iter() {
            io.p(&format!("{:<12} {}", p.id, p.hint));
        }
    }
    EXIT_OK
}
