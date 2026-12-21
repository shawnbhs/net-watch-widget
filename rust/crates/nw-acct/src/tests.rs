//! Tests: temp vault (AI_ACCOUNTS_FILE -> tempdir, PlainStore), fake tokens only.

use super::*;
use nw_vault::{CandVerdict, PlainStore};
use std::collections::HashMap;

const AT: &str = "FAKE-ACCESS-TOKEN-aaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RT: &str = "FAKE-REFRESH-TOKEN-bbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct NoCli(Vec<String>);
impl CliSource for NoCli {
    fn cred_paths(&self, p: &str) -> Vec<String> {
        if p == "claude" {
            self.0.clone()
        } else {
            vec![]
        }
    }
    fn read_json(&self, path: &str) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }
    fn verdicts(&self, _p: &str) -> Vec<(String, CandVerdict)> {
        vec![]
    }
}

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
    cli: Vec<String>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("accounts.json");
        let env = HashMap::from([("AI_ACCOUNTS_FILE".to_string(), vault.display().to_string())]);
        Rig {
            dir,
            cfg: Config::from_maps(HashMap::new(), env),
            cli: vec![],
        }
    }
    fn cred_file(&self, name: &str, exp_ms: u64) -> String {
        let p = self.dir.path().join(name);
        let v = serde_json::json!({"claudeAiOauth": {"accessToken": AT, "refreshToken": RT, "expiresAt": exp_ms}});
        std::fs::write(&p, v.to_string()).unwrap();
        p.display().to_string()
    }
    fn run(&self, args: &[&str], stdin: &str) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let src = NoCli(self.cli.clone());
        let env = Env {
            cfg: &self.cfg,
            store: Box::new(PlainStore),
            src: &src,
            allowed: false,
            http: &NoHttp,
        };
        let code = run_with(&args, env, &mut o, &mut e, &mut stdin.as_bytes());
        let (o, e) = (String::from_utf8(o).unwrap(), String::from_utf8(e).unwrap());
        if std::env::var("ACCT_DUMP").is_ok() {
            eprintln!(
                "### {args:?} -> {code}
{o}--stderr--
{e}"
            );
        }
        for s in [&o, &e] {
            assert!(!s.contains(AT) && !s.contains(RT), "token leaked:\n{s}");
        }
        (code, o, e)
    }
}

const FAR: u64 = 4_102_444_800_000;

#[test]
fn empty_vault_verbs() {
    let r = Rig::new();
    let (c, o, _) = r.run(&["list"], "");
    assert_eq!(c, 0);
    assert!(o.starts_with(
        "No accounts registered.
Vault: "
    ));
    assert!(o.ends_with(
        "Run 'aiacct import' to register logins the CLIs already have.
"
    ));
    let (c, o, e) = r.run(&["show", "zzz"], "");
    assert_eq!((c, o.as_str()), (1, ""));
    assert!(e.contains("aiacct: no account matches id 'zzz' (try: aiacct list --full-ids)"));
    assert_eq!(r.run(&[], "").0, 2);
    assert_eq!(r.run(&["bogus"], "").0, 2);
    assert_eq!(r.run(&["-h"], "").0, 0);
    assert_eq!(r.run(&["add", "claude"], "").0, 2);
}

#[test]
fn add_list_show_rename_remove_never_leak() {
    let r = Rig::new();
    let f = r.cred_file("c.json", FAR);
    let (c, o, e) = r.run(&["add", "claude", "work", "--from-file", &f], "");
    assert_eq!((c, e.as_str()), (0, ""));
    assert!(o.starts_with(
        "Registered claude as 'work'.
id:      "
    ));
    let (c, o, _) = r.run(&["list"], "");
    assert_eq!(c, 0);
    assert!(o.contains("work") && o.contains("live"));
    let (c, o, _) = r.run(&["list", "--json"], "");
    assert_eq!(c, 0);
    assert!(o.contains("\"status\": \"live\"") && !o.contains("credential"));
    let (c, o, _) = r.run(&["list", "--full-ids"], "");
    let id = o
        .lines()
        .find(|l| l.contains("work"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert_eq!(c, 0);
    let (c, o, _) = r.run(&["show", &id[..4]], "");
    assert_eq!(c, 0);
    assert!(o.ends_with(
        "The credential itself is never printed by this tool.
"
    ));
    let (c, o, _) = r.run(&["rename", &id, "home"], "");
    assert_eq!(c, 0);
    assert!(o.starts_with("Renamed 'work' to 'home' ("));
    // closed stdin = no
    let (c, o, e) = r.run(&["remove", &id], "");
    assert_eq!(c, 1);
    assert!(o.contains("? [y/N] "));
    assert!(e.contains("no terminal to confirm on; pass --yes to remove non-interactively."));
    assert_eq!(r.run(&["list"], "").1.matches("home").count(), 1);
    let (c, o, _) = r.run(&["remove", &id, "--yes"], "");
    assert_eq!(c, 0);
    assert!(o.starts_with("Removed 'home' ("));
    assert!(!r.run(&["list"], "").1.contains("home"));
}

#[test]
fn usage_gate_providers_import_doctor_repair() {
    let mut r = Rig::new();
    let (c, o, _) = r.run(&["usage", "abc"], "");
    assert_eq!(
        (c, o.trim()),
        (
            1,
            "usage is not available from the CLI: it reads cached usage only and makes no network requests. Open the Net Watch widget to see live usage."
        )
    );
    let (c, o, _) = r.run(&["providers", "--hints"], "");
    assert_eq!(c, 0);
    assert!(o.contains("claude"));
    let f = r.cred_file("claude-cli.json", FAR);
    r.cli = vec![f];
    let (c, o, _) = r.run(&["doctor"], "");
    assert_eq!(c, 1);
    assert!(o.contains("NOT REGISTERED") && o.contains("1 problem(s) found."));
    let (c, o, _) = r.run(&["import"], "");
    assert_eq!(c, 0);
    assert!(o.starts_with("Added 1 account(s):"));
    let (c, o, _) = r.run(&["import"], "");
    assert_eq!(c, 0);
    assert!(o.starts_with("Added 0 accounts: every CLI login found on this machine is already registered in the vault."));
    let (c, o, _) = r.run(&["doctor"], "");
    assert!(o.contains("== summary =="));
    assert!(c == 0 || c == 1);
    let (c, o, _) = r.run(&["repair"], "");
    assert_eq!(c, 0);
    assert!(o.contains("Nothing to repair: no leftover temp file"));
}

#[test]
fn panic_is_caught_and_silent() {
    struct Boom;
    impl CliSource for Boom {
        fn cred_paths(&self, _: &str) -> Vec<String> {
            panic!("boom {AT}")
        }
        fn read_json(&self, _: &str) -> Option<Value> {
            None
        }
        fn verdicts(&self, _: &str) -> Vec<(String, CandVerdict)> {
            vec![]
        }
    }
    let r = Rig::new();
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let env = Env {
        cfg: &r.cfg,
        store: Box::new(PlainStore),
        src: &Boom,
        allowed: false,
        http: &NoHttp,
    };
    let code = run_with(&["doctor".into()], env, &mut o, &mut e, &mut "".as_bytes());
    let e = String::from_utf8(e).unwrap();
    assert_eq!(code, 1);
    assert!(e.starts_with("aiacct: unexpected internal error (") && !e.contains(AT));
}
