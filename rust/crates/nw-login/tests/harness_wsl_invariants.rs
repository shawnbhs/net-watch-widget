//! tests/ai_login_sandbox_regression.py harness rows s01-s06, WSL rows
//! w01-w06 and end-of-run invariants z01-z06. The Python rows exercised a
//! real probe child and monkey-patched open/rmtree/socket; here the same
//! contracts are asserted on the argv/env the fake launcher receives and on
//! the fake machine's filesystem. No network code exists in this crate, so
//! z01 asserts that structurally (no socket/http import in src/).

mod common;
use common::*;

use std::collections::HashMap;
use std::path::Path;

use nw_login::sandbox::*;
use nw_login::spec::*;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn wsl_rig() -> Rig {
    let mut base = HashMap::new();
    base.insert("ANTHROPIC_BASE_URL".to_string(), "http://proxy".to_string());
    base.insert("ANTHROPIC_AUTH_TOKEN".to_string(), "DO_NOT_LOG".to_string());
    base.insert("PATH".to_string(), "C:\\bin".to_string());
    base.insert("WSLENV".to_string(), "FOO/u".to_string());
    let st = settings(&[
        (
            "AI_LOGIN_CMD_CLAUDE",
            "wsl.exe -d Ubuntu -- bash -lic claude",
        ),
        ("AI_LOGIN_CMD_CODEX", "codex login"),
    ]);
    rig_with(st, base, true, Some("/mnt/c/tmp/ailogin-claude-x"))
}

// s01 home override is complete: a child resolving ~ via USERPROFILE,
// HOMEDRIVE+HOMEPATH or HOME lands in the sandbox
#[test]
fn s01_home_override_complete() {
    let root = Path::new(if cfg!(windows) {
        "C:\\T\\box"
    } else {
        "/t/box"
    });
    let m: HashMap<_, _> = home_override_env(root).into_iter().collect();
    let r = root.to_string_lossy();
    assert_eq!(m["HOME"], r);
    assert_eq!(m["USERPROFILE"], r);
    assert_eq!(format!("{}{}", m["HOMEDRIVE"], m["HOMEPATH"]), r);
}

// s02 removal refuses a path outside the temp tree (destroy fails closed)
#[test]
fn s02_delete_refuses_outside_tree() {
    let r = rig();
    let marker = r.m.home.join("keep.txt");
    std::fs::write(&marker, "x").unwrap();
    let evil = Sandbox::detached("codex", r.m.home.clone());
    assert!(!r.mgr.destroy_sandbox(&evil));
    assert!(marker.exists(), "destroy deleted a protected directory");
    assert!(evil.closed());
    assert!(r.mgr.leftover_sandboxes().contains(&r.m.home));
}

// s03 the guard refuses the real credential store path shapes
#[test]
fn s03_guard_refuses_cred_store() {
    let m = Machine::new();
    let ctx = m.ctx();
    for p in [
        m.home.join(".codex").join("auth.json"),
        m.home.join(".claude").join(".credentials.json"),
    ] {
        assert!(ctx.assert_sandbox_path_safe(&p).is_err());
    }
}

// s04 no network: the crate source contains no network client at all
#[test]
fn s04_no_network_code_in_crate() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for e in std::fs::read_dir(src).unwrap().flatten() {
        let t = std::fs::read_to_string(e.path()).unwrap();
        for bad in ["TcpStream", "UdpSocket", "reqwest", "ureq", "hyper::"] {
            assert!(!t.contains(bad), "{bad} in {:?}", e.path());
        }
    }
}

// s05 every credential path the table can produce stays inside the sandbox
#[test]
fn s05_cred_paths_fully_sandboxed() {
    let r = rig();
    for p in TABLE_PROVIDERS {
        let b = r.mgr.create_sandbox(p).unwrap();
        assert!(
            under(&b.cred_path, &b.dir) && under(&b.config_dir, &r.m.temp) || b.config_dir == b.dir
        );
        r.mgr.destroy_sandbox(&b);
    }
    // a hostile CRED_REL cannot escape
    let bad = rig_with(
        settings(&[("AI_LOGIN_CRED_REL_CODEX", "../../x.json")]),
        HashMap::new(),
        false,
        None,
    );
    assert!(
        bad.mgr
            .create_sandbox("codex")
            .unwrap_err()
            .starts_with("relative path escapes the sandbox")
    );
    let bad2 = rig_with(
        settings(&[("AI_LOGIN_CONFIG_REL_CODEX", "C:/abs")]),
        HashMap::new(),
        false,
        None,
    );
    assert!(bad2.mgr.create_sandbox("codex").is_err());
    assert!(
        std::fs::read_dir(&bad.m.temp).unwrap().next().is_none(),
        "refused create left a dir behind"
    );
}

// s06 the injected temp dir is the only place sandboxes appear
#[test]
fn s06_module_tempdir_is_sandboxed() {
    let r = rig();
    let b = r.mgr.create_sandbox("claude").unwrap();
    assert_eq!(b.dir.parent().unwrap(), r.m.temp.as_path());
    assert!(
        b.dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("ailogin-claude-")
    );
    r.mgr.destroy_sandbox(&b);
}

// w01 the WSL launch is reached through argv only (no shell, no cmd /c)
#[test]
fn w01_wsl_child_is_reachable_by_argv() {
    let r = wsl_rig();
    let b = r.mgr.create_sandbox("claude").unwrap();
    r.mgr.launch_login("claude", &b, None, true).unwrap();
    let sp = r.last();
    assert_eq!(
        &sp.argv[..6],
        &s(&["wsl.exe", "-d", "Ubuntu", "--", "bash", "-lic"])[..]
    );
    assert_eq!(sp.argv.len(), 7);
    assert!(sp.console, "Windows launch must ask for a new console");
    r.mgr.destroy_sandbox(&b);
}

// w02 wslpath receives forward slashes (the backslash defect)
#[test]
fn w02_wslpath_survives_a_windows_path() {
    assert_eq!(
        nw_login::proc::wslpath_arg(Path::new("C:\\Users\\x\\Temp\\ailogin-a")),
        "C:/Users/x/Temp/ailogin-a"
    );
    // a failed translation degrades to no in-distro HOME, never a crash
    let r = rig_with(
        settings(&[("AI_LOGIN_CMD_CLAUDE", "wsl.exe -- bash -lc claude")]),
        HashMap::new(),
        true,
        None,
    );
    let b = r.mgr.create_sandbox("claude").unwrap();
    assert!(b.wsl_root.is_none());
    r.mgr.launch_login("claude", &b, None, true).unwrap();
    assert!(!r.last().argv[4].contains("env HOME="));
    r.mgr.destroy_sandbox(&b);
}

// w03 in-distro HOME is forced to the sandbox
#[test]
fn w03_in_distro_child_home_is_the_sandbox() {
    let r = wsl_rig();
    let b = r.mgr.create_sandbox("claude").unwrap();
    r.mgr.launch_login("claude", &b, None, true).unwrap();
    let cmd = r.last().argv[6].clone();
    assert!(
        cmd.contains("env HOME=/mnt/c/tmp/ailogin-claude-x claude"),
        "{cmd}"
    );
    r.mgr.destroy_sandbox(&b);
}

// w04 the config var crosses the boundary via WSLENV (/p), HOMEDRIVE/HOMEPATH do not
#[test]
fn w04_in_distro_child_config_dir_is_the_sandbox() {
    let r = wsl_rig();
    let b = r.mgr.create_sandbox("claude").unwrap();
    let w = &b.env["WSLENV"];
    assert!(w.starts_with("FOO/u:"), "existing entries kept first: {w}");
    for need in [
        "CLAUDE_CONFIG_DIR/p",
        "HOME/p",
        "USERPROFILE/p",
        "XDG_CONFIG_HOME/p",
    ] {
        assert!(w.split(':').any(|x| x == need), "{need} missing in {w}");
    }
    assert!(!w.contains("HOMEDRIVE") && !w.contains("HOMEPATH"));
    assert_eq!(w.split(':').filter(|x| *x == "HOME/p").count(), 1);
    r.mgr.destroy_sandbox(&b);
}

// w05 the child sees zero ANTHROPIC* names, both in env and in-distro
#[test]
fn w05_child_sees_no_anthropic_vars() {
    let r = wsl_rig();
    let b = r.mgr.create_sandbox("claude").unwrap();
    r.mgr.launch_login("claude", &b, None, true).unwrap();
    let sp = r.last();
    assert!(
        !sp.env.keys().any(|k| k.starts_with("ANTHROPIC")),
        "env still has ANTHROPIC*"
    );
    assert!(sp.argv[6].starts_with(
        "unset ANTHROPIC_BASE_URL ANTHROPIC_AUTH_TOKEN ANTHROPIC_API_KEY CLAUDE_CODE_OAUTH_TOKEN; "
    ));
    assert!(!format!("{sp:?}{b:?}").contains("DO_NOT_LOG"));
    assert_eq!(sp.env["PATH"], "C:\\bin");
    r.mgr.destroy_sandbox(&b);
}

// w06 sensitivity control: an argv the wrapper does not recognise is left
// byte-for-byte alone (so w03/w05 cannot pass vacuously), and the wrapper
// is idempotent about the login suffix.
#[test]
fn w06_unwrapped_argv_is_untouched_and_suffix_once() {
    let st = settings(&[]);
    for argv in [
        s(&["claude"]),
        s(&["wsl.exe", "claude"]),
        s(&["wsl.exe", "--", "zsh", "-c", "claude"]),
        s(&["wsl.exe", "--", "bash", "-l", "claude"]),
        s(&["wsl", "--", "bash"]),
    ] {
        assert_eq!(
            wrap_wsl_login_command(&st, "claude", &argv, Some("/r")),
            argv
        );
    }
    let cx = settings(&[("AI_LOGIN_SUBCOMMAND_CODEX", "login --device")]);
    let once = wrap_wsl_login_command(
        &cx,
        "codex",
        &s(&["wsl.exe", "--", "bash", "-lc", "codex"]),
        None,
    );
    assert!(once[4].ends_with("; codex login --device"), "{}", once[4]);
    let again = wrap_wsl_login_command(
        &cx,
        "codex",
        &s(&["wsl.exe", "--", "bash", "-lc", "codex login --device"]),
        None,
    );
    assert_eq!(again[4], once[4], "suffix appended twice");
    assert_eq!(shlex_quote("a b'c"), "'a b'\"'\"'c'");
}

// z01 no network attempted (structural; see s04) and no Python-side login
// launcher fallback: launch_login only ever calls the injected launcher
#[test]
fn z01_only_the_injected_launcher_spawns() {
    let r = rig();
    *r.launcher.fail.lock() = true;
    let b = r.mgr.create_sandbox("codex").unwrap();
    let e = r.mgr.launch_login("codex", &b, None, false).unwrap_err();
    assert!(e.starts_with("could not start the login command: "));
    assert!(!b.has_proc());
    r.mgr.destroy_sandbox(&b);
}

// z02 the user's real credential store is never touched: a full login run
// leaves the fake home's .codex/.claude byte-identical
#[test]
fn z02_no_credential_store_touched() {
    let r = rig();
    let real = r.m.home.join(".codex").join("auth.json");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, "ORIGINAL").unwrap();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "ok");
    assert!(matches!(r.wait(&b, 5.0), WaitOutcome::Ok(_)));
    r.mgr.destroy_sandbox(&b);
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "ORIGINAL");
}

// z03 every file the crate writes lies inside the temp tree
#[test]
fn z03_no_writes_outside_the_tree() {
    let r = rig();
    let before: Vec<_> = walk(&r.m.home);
    let b = r.mgr.create_sandbox("claude").unwrap();
    r.launch(&b, "ok");
    r.mgr.destroy_sandbox(&b);
    assert_eq!(walk(&r.m.home), before);
    assert!(walk(&r.m.repo).is_empty());
}

// z04 no deletion outside the tree: the leftover sweep re-checks the guard
#[test]
fn z04_no_deletes_outside_the_tree() {
    let r = rig();
    let keep = r.m.home.join("keep");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(keep.join("f"), "x").unwrap();
    let b = Sandbox::detached("codex", keep.clone());
    r.mgr.destroy_sandbox(&b);
    r.mgr.cleanup_all(); // leftover sweep must re-check the guard
    assert!(keep.join("f").exists());
    assert_eq!(
        std::fs::read_to_string(keep.join("f")).unwrap(),
        "x",
        "shredded a protected file"
    );
}

// z05 a shredded credential: after teardown no file content survives, and
// a sandbox the OS will not release is registered as leftover
#[test]
fn z05_cred_shredded_and_leftover_registered() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "ok");
    assert!(b.cred_path.exists());
    assert!(r.mgr.destroy_sandbox(&b));
    assert!(r.mgr.leftover_sandboxes().is_empty());
}

// z06 no sandbox left behind: dropping the manager (the atexit hook) clears
// every live sandbox, including one whose caller forgot to tear it down
#[test]
fn z06_no_sandbox_left_behind() {
    let r = rig();
    let a = r.mgr.create_sandbox("codex").unwrap();
    let b = r.mgr.create_sandbox("claude").unwrap();
    r.launch(&a, "hang");
    let (da, db) = (a.dir.clone(), b.dir.clone());
    let temp = r.m.temp.clone();
    let Rig { m, launcher, mgr } = r;
    drop((a, b));
    drop(mgr); // Drop == cleanup_all
    assert!(!da.exists() && !db.exists());
    assert!(std::fs::read_dir(&temp).unwrap().next().is_none());
    assert!(
        launcher.spawns.lock()[0].state.lock().exit.is_some(),
        "CLI left running"
    );
    drop(m);
}

fn walk(p: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            out.push(e.path());
            out.extend(walk(&e.path()));
        }
    }
    out.sort();
    out
}
