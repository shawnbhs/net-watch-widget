//! Verbs doctor/repair (aiacct.py:700-1248).

use crate::cmds::{Ctx, expiry_of, short, status_word};
use crate::util::{EXIT_FAIL, EXIT_OK, Io, fmt_time, sanitize};
use nw_core::now_epoch;
use nw_providers::{cred_expiry, is_unrecoverable, provider_ids};
use nw_vault::{Account, CliSource};
use serde_json::Value;
use std::path::{Path, PathBuf};

type Copy = (String, Option<f64>);

const IMPORTED_NOTE: &str = "first-run import marker, written by the sidecar. It records that the CLI logins on this machine have already been offered to the vault, so an account you deleted on purpose is not re-imported behind your back on the next launch. It holds no credential material. Do not delete it: doing so would resurrect the accounts you removed.";

/// aiacct.py:731 `_neighbour_files` -> (expected(path, reason), debris).
pub fn neighbour_files(path: &Path) -> (Vec<(PathBuf, &'static str)>, Vec<PathBuf>) {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let (mut exp, mut deb) = (Vec::new(), Vec::new());
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (exp, deb);
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name == base || !name.starts_with(&base) {
            continue;
        }
        let suffix = &name[base.len()..];
        if suffix == ".imported" {
            exp.push((dir.join(&name), IMPORTED_NOTE));
        } else if [".tmp", ".bak", ".old", "~", ".swp"]
            .iter()
            .any(|x| name.ends_with(x))
            || name.starts_with(&format!("{base}."))
        {
            deb.push(dir.join(&name));
        }
    }
    exp.sort();
    deb.sort();
    (exp, deb)
}

fn blob_note(kind: &str) -> &'static str {
    match kind {
        "dpapi-user" => {
            "the bytes on disk are sealed with DPAPI under this user account. Another user on this machine, or a copy of the file carried elsewhere, cannot read the tokens."
        }
        "plaintext-fallback" => {
            "the bytes on disk are wrapped in the encryption envelope but NOT encrypted. Anything that can open the file can read the tokens."
        }
        "legacy-unwrapped" => {
            "the bytes on disk are a bare JSON vault written before encryption existed. The tokens are readable by anything that can open the file; the next write by the widget upgrades it in place."
        }
        "unknown" => {
            "the bytes on disk match no format this build recognises. That is worth investigating before trusting the vault."
        }
        _ => "unrecognised classification.",
    }
}

/// aiacct.py:798 `_safe_note`: prose only, never a token-shaped run.
fn safe_note(v: &str) -> Option<String> {
    let t = v.trim();
    if t.is_empty() || !t.contains(' ') || t.split_whitespace().any(|w| w.chars().count() > 40) {
        return None;
    }
    Some(t.chars().take(400).collect())
}

fn report_encryption(io: &mut Io, c: &Ctx, path: &Path, exists: bool) -> i32 {
    let sec = nw_secrets::Secrets::from_config(c.cfg);
    let d = sec.describe();
    let mut problems = 0;
    let backend = sanitize(&Value::String(d.backend.to_string()), 0);
    io.p(&format!("backend: {}", crate::util::py_str(&backend)));
    if d.encrypted {
        io.p("active:  yes -- new writes are encrypted.");
    } else {
        problems += 1;
        io.p("active:  NO");
        io.p("WARNING: encryption is NOT active on this machine, so credentials are stored in plaintext. Anything running as this user, and anyone who can read the file, can read the refresh tokens in it.");
    }
    if let Some(n) = safe_note(d.note) {
        io.p(&format!("note:    {n}"));
    }
    if !exists {
        io.p("on disk: no vault file yet, so there is nothing to classify.");
        return problems;
    }
    use std::io::Read;
    let mut head = Vec::new();
    match std::fs::File::open(path).and_then(|f| f.take(4096).read_to_end(&mut head)) {
        Ok(_) => {}
        Err(e) => {
            io.p(&format!(
                "on disk: cannot read the vault to classify it ({})",
                crate::os_reason(&e)
            ));
            return problems + 1;
        }
    }
    let kind = nw_secrets::blob_kind(&head);
    io.p(&format!("on disk: {kind} -- {}", blob_note(kind)));
    if !nw_secrets::is_protected(&head) {
        problems += 1;
        io.p("WARNING: the vault file as it exists right now is NOT encrypted. Whatever the backend above reports it is capable of, the tokens on disk are readable.");
    }
    problems
}

fn fp_of(c: &Ctx, a: &Account) -> Option<String> {
    c.vault.cred_fingerprint(
        a.provider().unwrap_or(""),
        &a.cred().cloned().unwrap_or(Value::Null),
        None,
    )
}

fn read_json(p: &str) -> Option<Value> {
    serde_json::from_str(
        std::fs::read_to_string(p)
            .ok()?
            .trim_start_matches('\u{feff}'),
    )
    .ok()
}

/// aiacct.py:882 `cmd_doctor`.
pub fn doctor(io: &mut Io, c: &Ctx, src: &dyn CliSource) -> i32 {
    let mut problems = 0;
    let path = nw_vault::accounts_file(c.cfg);
    let now = now_epoch();
    io.p("== vault ==");
    io.p(&format!("path:   {}", path.display()));
    let exists = path.is_file();
    io.p(&format!("exists: {}", if exists { "yes" } else { "no" }));
    if exists {
        match std::fs::metadata(&path) {
            Ok(m) => {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64());
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    m.permissions().mode() & 0o7777
                };
                #[cfg(not(unix))]
                let mode = if m.permissions().readonly() {
                    0o444
                } else {
                    0o666
                };
                io.p(&format!(
                    "mode:   {mode:04o}  size: {} bytes  modified: {}",
                    m.len(),
                    fmt_time(mtime, now)
                ));
                #[cfg(unix)]
                if mode & 0o077 != 0 {
                    problems += 1;
                    io.p("WARNING: the vault is readable by other users on this system. It holds live refresh tokens; it should be 0600.");
                }
                #[cfg(windows)]
                io.p("note:   Windows honours only the read-only bit here, so the mode above is advisory; NTFS ACLs are what actually govern access.");
            }
            Err(e) => {
                problems += 1;
                io.p(&format!(
                    "ERROR: cannot stat the vault ({})",
                    crate::os_reason(&e)
                ));
            }
        }
        if std::fs::File::open(&path).is_err() {
            problems += 1;
            io.p("ERROR: the vault exists but is not readable by this user.");
        }
    } else {
        io.p("note:   nothing is registered yet; this is normal on a fresh install and 'aiacct import' will create it.");
    }
    let (expected, debris) = neighbour_files(&path);
    if !expected.is_empty() {
        io.p("\nExpected file(s) beside the vault -- these are fine, leave them alone:");
        for (p, r) in &expected {
            io.p(&format!("  OK  {}", p.display()));
            io.p(&format!("      {r}"));
        }
    }
    if !debris.is_empty() {
        problems += 1;
        io.p(&format!(
            "\nWARNING: {} leftover file(s) beside the vault:",
            debris.len()
        ));
        for d in &debris {
            io.p(&format!("  {}", d.display()));
        }
        io.p("A surviving .tmp means an atomic write was interrupted. These are extra copies of live credentials at rest and should be deleted once the vault itself reads correctly; 'aiacct repair' will do it. This does not refer to the expected file(s) listed above, which contain no credentials.");
    }
    io.p("\n== encryption at rest ==");
    problems += report_encryption(io, c, &path, exists);
    let accounts = c.vault.list_accounts();
    io.p(&format!("\n== accounts ({} registered) ==", accounts.len()));
    if accounts.is_empty() {
        io.p("none");
    }
    for a in &accounts {
        let word = status_word(a);
        if word == "unrecoverable" || word == "unknown-provider" {
            problems += 1;
        }
        let label: String = a.label().unwrap_or("").chars().take(18).collect();
        io.p(&format!(
            "{:<8}  {:<10} {:<18} {:<14} {}",
            short(a.id()),
            a.provider().filter(|p| !p.is_empty()).unwrap_or("?"),
            label,
            word,
            fmt_time(expiry_of(a), now)
        ));
    }
    io.p("\n== CLI credential locations ==");
    let known: std::collections::HashSet<String> =
        accounts.iter().filter_map(|a| fp_of(c, a)).collect();
    let mut seen: Vec<(String, Vec<Copy>)> = Vec::new();
    let (mut unregistered, mut checked) = (0, 0);
    for pid in provider_ids() {
        for cand in src.cred_paths(pid) {
            checked += 1;
            if !Path::new(&cand).is_file() {
                continue;
            }
            let Some(cred) = read_json(&cand) else {
                io.p(&format!(
                    "{pid:<7} {cand} -- present but unreadable or not JSON"
                ));
                continue;
            };
            let fp = c.vault.cred_fingerprint(pid, &cred, None);
            let exp = cred_expiry(pid, &cred);
            let reg = fp.as_ref().is_some_and(|f| known.contains(f));
            if fp.is_some() && !reg {
                unregistered += 1;
            }
            io.p(&format!(
                "{pid:<7} {cand}\n        expires {} -- {}",
                fmt_time(exp, now),
                if reg { "registered" } else { "NOT REGISTERED" }
            ));
            if let Some(f) = fp {
                match seen.iter_mut().find(|(k, _)| *k == f) {
                    Some((_, v)) => v.push((cand, exp)),
                    None => seen.push((f, vec![(cand, exp)])),
                }
            }
        }
    }
    if checked == 0 {
        io.p("no candidate locations to check");
    }
    let dupes: Vec<_> = seen.iter().filter(|(_, v)| v.len() > 1).collect();
    if !dupes.is_empty() {
        io.p("\nNOTE: the same login was found in more than one location:");
        for (_, copies) in dupes {
            for (cand, exp) in copies {
                io.p(&format!("  {cand} (expires {})", fmt_time(*exp, now)));
            }
        }
        io.p("Two copies of one login is normal when a CLI is installed both on Windows and inside WSL. They drift: whichever copy was used last has the newer token, and the vault holds only one of them. If usage fails for this account, the registered copy is probably the stale one -- remove it and re-import.");
    }
    if unregistered > 0 {
        problems += 1;
        io.p(&format!(
            "\nWARNING: {unregistered} CLI login(s) on disk are NOT in the vault."
        ));
        io.p("This is the failure that masks a working subscription: a stale credential registered in the vault reports 'expired' while a live one sits unregistered on disk. Run 'aiacct import' to register them, then remove whichever duplicate is stale.");
    }
    io.p("\n== summary ==");
    if problems > 0 {
        io.p(&format!("{problems} problem(s) found."));
        return EXIT_FAIL;
    }
    io.p("No problems found.");
    EXIT_OK
}

/// aiacct.py:1118 `_confirm`. Closed stdin = no.
fn confirm(io: &mut Io, q: &str, yes: bool) -> bool {
    if yes {
        io.p(&format!("{q} [y/N] y (--yes)"));
        return true;
    }
    io.raw(&format!("{q} [y/N] "));
    let mut line = String::new();
    if io.input.read_line(&mut line).unwrap_or(0) == 0 {
        io.p("no terminal to confirm on; skipped. Pass --yes to act non-interactively.");
        return false;
    }
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

/// aiacct.py:1142 `cmd_repair`.
pub fn repair(io: &mut Io, c: &Ctx, src: &dyn CliSource, yes: bool) -> i32 {
    let path = nw_vault::accounts_file(c.cfg);
    io.p(&format!("Vault: {}", path.display()));
    let (mut actions, mut failures) = (0, 0);
    let (expected, debris) = neighbour_files(&path);
    for (p, r) in &expected {
        io.p(&format!("\nLeaving {} alone.", p.display()));
        io.p(&format!("  {r}"));
    }
    for d in &debris {
        actions += 1;
        io.p("\nFound a leftover file beside the vault:");
        io.p(&format!("  {}", d.display()));
        io.p("The vault is written atomically through a temp file, so this one survived an interrupted write. It is a second copy of live credentials sitting at rest, which is why removing it is an improvement rather than a loss -- the vault itself is unaffected.");
        if confirm(io, "Delete this leftover file?", yes) {
            match std::fs::remove_file(d) {
                Ok(()) => io.p("Deleted."),
                Err(e) => {
                    failures += 1;
                    io.p(&format!(
                        "Could not delete it ({}). Remove it by hand.",
                        crate::os_reason(&e)
                    ));
                }
            }
        } else {
            io.p("Left in place.");
        }
    }
    let dead: Vec<Account> = c
        .vault
        .list_accounts()
        .into_iter()
        .filter(|a| {
            is_unrecoverable(
                a.provider().unwrap_or(""),
                &a.cred().cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    for a in &dead {
        actions += 1;
        let label = a
            .label()
            .filter(|l| !l.is_empty())
            .or(a.provider())
            .unwrap_or("None");
        io.p(&format!(
            "\nAccount '{label}' ({}, {}) is unrecoverable: its refresh token is absent or has itself lapsed, so no poll will ever revive it. Restoring it needs a fresh browser login with the vendor's CLI followed by 'aiacct import' -- removing the dead row here loses nothing you still have.",
            a.provider().unwrap_or("None"),
            short(a.id())
        ));
        if confirm(io, "Remove this account from the vault?", yes) {
            if matches!(c.vault.remove_account(a.id().unwrap_or("")), Ok(true)) {
                io.p("Removed.");
            } else {
                failures += 1;
                io.p("Removal failed; the account is no longer in the vault.");
            }
        } else {
            io.p("Kept.");
        }
    }
    let known: std::collections::HashSet<String> = c
        .vault
        .list_accounts()
        .iter()
        .filter_map(|a| fp_of(c, a))
        .collect();
    let mut unreg: Vec<(&str, String)> = Vec::new();
    for pid in provider_ids() {
        for cand in src.cred_paths(pid) {
            if !Path::new(&cand).is_file() {
                continue;
            }
            let Some(cred) = read_json(&cand) else {
                continue;
            };
            if c.vault
                .cred_fingerprint(pid, &cred, None)
                .is_some_and(|f| !known.contains(&f))
            {
                unreg.push((pid, cand));
            }
        }
    }
    if !unreg.is_empty() {
        actions += 1;
        io.p(&format!(
            "\n{} CLI login(s) on disk are not registered in the vault:",
            unreg.len()
        ));
        for (pid, cand) in &unreg {
            io.p(&format!("  {pid:<7} {cand}"));
        }
        io.p("An unregistered live login next to a stale registered one is what makes a working subscription report 'expired'. Importing adds them; it never overwrites or removes what is already there.");
        if confirm(io, "Import these logins into the vault?", yes) {
            let new = match c.vault.import_from_cli(src) {
                Ok(o) => o.new,
                Err(e) => {
                    failures += 1;
                    io.p(&format!("Import failed ({}).", e.type_name()));
                    Vec::new()
                }
            };
            for a in &new {
                io.p(&format!(
                    "Imported {} as '{}' ({}).",
                    a.provider().unwrap_or("None"),
                    a.label().unwrap_or("None"),
                    short(a.id())
                ));
            }
            if new.is_empty() && failures == 0 {
                io.p("Nothing was imported; the marker file beside the vault records that these logins were already offered once and declined by deletion. Use 'aiacct add PROVIDER LABEL --from-file PATH' to register one deliberately.");
            }
        } else {
            io.p("Not imported.");
        }
    }
    io.p("");
    if actions == 0 {
        io.p("Nothing to repair: no leftover temp file, no unrecoverable account, and every CLI login on disk is registered.");
        io.p("The .imported marker beside the vault is left untouched by design. It is not debris: deleting it would let the sidecar re-import accounts you deliberately removed.");
        return EXIT_OK;
    }
    if failures > 0 {
        io.p(&format!(
            "{actions} repair action(s) attempted, {failures} could not be completed."
        ));
        return EXIT_FAIL;
    }
    io.p(&format!(
        "{actions} repair action(s) handled. Run 'aiacct doctor' to confirm."
    ));
    EXIT_OK
}
