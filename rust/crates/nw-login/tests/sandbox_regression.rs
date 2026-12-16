//! tests/ai_login_sandbox_regression.py rows 01-24 (+ s/w/z harness rows
//! that still mean something without a real child), ported to fakes.

mod common;
use common::*;

use std::collections::HashMap;

use nw_login::sandbox::*;
use nw_login::spec::*;
use serde_json::json;

// 01 sandbox in temp space, not repo, not a config dir
#[test]
fn t01_sandbox_in_temp_not_repo_not_config() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    assert!(b.dir.is_dir());
    assert!(under(&b.dir, &r.m.temp));
    assert!(!is_within(&b.dir, &r.m.repo));
    assert!(!is_within(&b.dir, &r.m.home));
    r.mgr.destroy_sandbox(&b);
}

// 02 sandbox permissions are restrictive (0700 on unix; Windows: owner-readable + per-user temp)
#[test]
fn t02_sandbox_permissions_restrictive() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&b.dir).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    assert!(std::fs::read_dir(&b.dir).is_ok());
    r.mgr.destroy_sandbox(&b);
}

// 03 env overrides reach the (fake) child process; cwd in temp
#[test]
fn t03_env_overrides_reach_the_child() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "hang");
    let s = r.last();
    let carried: Vec<_> = ["HOME", "CODEX_HOME"]
        .iter()
        .filter(|k| {
            s.env.get(**k).is_some_and(|v| {
                under(std::path::Path::new(v), &b.dir) || std::path::Path::new(v) == b.dir
            })
        })
        .collect();
    assert_eq!(carried.len(), 2, "{:?}", s.env);
    assert!(is_within(&s.cwd, &r.m.temp));
    r.mgr.destroy_sandbox(&b);
}

// 03b child RESOLVES ~ inside the sandbox: USERPROFILE + HOMEDRIVE/HOMEPATH too
#[test]
fn t03b_child_resolves_home_inside_the_sandbox() {
    let r = rig();
    let b = r.mgr.create_sandbox("claude").unwrap();
    let root = b.dir.to_string_lossy().into_owned();
    assert_eq!(b.env["USERPROFILE"], root);
    assert_eq!(b.env["HOME"], root);
    let joined = format!("{}{}", b.env["HOMEDRIVE"], b.env["HOMEPATH"]);
    assert_eq!(joined, root);
    for x in [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        assert!(under(std::path::Path::new(&b.env[x]), &b.dir), "{x}");
    }
    assert_eq!(
        b.env["CLAUDE_CONFIG_DIR"],
        b.dir.join(".claude").to_string_lossy()
    );
    r.mgr.destroy_sandbox(&b);
}

// 04 expected credential path is inside the sandbox
#[test]
fn t04_expected_cred_path_inside_sandbox() {
    let r = rig();
    for p in ["claude", "codex"] {
        let b = r.mgr.create_sandbox(p).unwrap();
        assert!(under(&b.cred_path, &b.dir));
        r.mgr.destroy_sandbox(&b);
    }
}

// 05 successful capture returns the credential (identity fields intact)
#[test]
fn t05_successful_capture_returns_cred_from_sandbox() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "ok");
    match r.wait(&b, 30.0) {
        WaitOutcome::Ok(c) => assert_eq!(c.0.pointer("/tokens/account_id").unwrap(), ACCT_A),
        o => panic!("{o:?}"),
    }
    assert!(b.cred_path.is_file());
    r.mgr.destroy_sandbox(&b);
}

// 06 teardown removes the sandbox and the credential
#[test]
fn t06_teardown_removes_sandbox_and_credential() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    std::fs::write(&b.cred_path, codex_cred(ACCT_A, "rt").to_string()).unwrap();
    assert!(r.mgr.destroy_sandbox(&b));
    assert!(!b.cred_path.exists() && !b.dir.exists());
}

// 07 teardown still happens after a CLI error
#[test]
fn t07_teardown_after_cli_error() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "error");
    assert!(matches!(r.wait(&b, 20.0), WaitOutcome::Failed(_)));
    assert!(r.mgr.destroy_sandbox(&b));
    assert!(!b.dir.exists());
}

// 08 teardown still happens after the child is killed
#[test]
fn t08_teardown_after_child_killed() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "hang");
    r.mgr.kill_login(&b);
    assert!(r.last().state.lock().killed);
    assert!(r.mgr.destroy_sandbox(&b));
    assert!(!b.dir.exists());
}

// 09 teardown still happens after a timeout (and the running CLI is stopped)
#[test]
fn t09_teardown_after_timeout() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "hang");
    let o = r.wait(&b, 2.0);
    assert_eq!(o.reason(), "timeout after 2s");
    assert!(r.mgr.destroy_sandbox(&b));
    let st = r.last().state;
    assert!(st.lock().terminated);
    assert!(!b.dir.exists());
}

// 09b timeout + kill leaves nothing on disk (terminate ignored -> tree kill)
#[test]
fn t09b_teardown_after_timeout_then_kill() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.launch(&b, "stubborn");
    assert!(r.wait(&b, 1.0).reason().starts_with("timeout"));
    assert!(r.mgr.destroy_sandbox(&b));
    let st = r.last().state;
    assert!(st.lock().terminated && st.lock().killed);
    assert!(!b.dir.exists());
    assert!(r.mgr.leftover_sandboxes().is_empty());
}

// 10 cancel / cli-error / timeout stay distinct
#[test]
fn t10_three_failure_reasons_stay_distinct() {
    let r = rig();
    let mut seen = Vec::new();
    for mode in ["cancel", "error", "hang"] {
        let b = r.mgr.create_sandbox("codex").unwrap();
        r.launch(&b, mode);
        seen.push(r.wait(&b, 20.0).reason().to_string());
        r.mgr.destroy_sandbox(&b);
    }
    assert_eq!(
        seen,
        vec!["cancelled", "cli-error: exit 3", "timeout after 20s"]
    );
}

fn acct(id: &str, provider: &str, label: &str, cred: serde_json::Value) -> serde_json::Value {
    json!({"id": id, "provider": provider, "label": label, "cred": cred})
}

// 11 duplicate: same account twice -> duplicate
#[test]
fn t11_duplicate_same_account_twice() {
    let r = rig();
    let known = vec![acct("1", "codex", "work", codex_cred(ACCT_A, "rt-old"))];
    let c = r
        .mgr
        .classify_account("codex", &codex_cred(ACCT_A, "rt-old"), &known);
    assert_eq!(c.status, AccountStatus::Duplicate);
    assert_eq!(c.account_id.as_deref(), Some("1"));
    assert!(c.detail.contains("'work'"));
}

// 12 duplicate: two different accounts -> new
#[test]
fn t12_duplicate_two_different_accounts() {
    let r = rig();
    let known = vec![acct("1", "codex", "work", codex_cred(ACCT_A, "rt"))];
    assert_eq!(
        r.mgr
            .classify_account("codex", &codex_cred(ACCT_B, "rt"), &known)
            .status,
        AccountStatus::New
    );
}

// 13 duplicate: identity survives token rotation
#[test]
fn t13_duplicate_survives_token_rotation() {
    let r = rig();
    let known = vec![acct("1", "codex", "", codex_cred(ACCT_A, "rt-old"))];
    assert!(
        r.mgr
            .is_duplicate_account(&codex_cred(ACCT_A, "rt-NEW"), &known, Some("codex"))
    );
    // provider inferred from shape
    assert!(
        r.mgr
            .is_duplicate_account(&codex_cred(ACCT_A, "rt-NEW"), &known, None)
    );
}

// 14 duplicate: other providers do not match
#[test]
fn t14_duplicate_ignores_other_providers() {
    let r = rig();
    let known = vec![acct("1", "claude", "", codex_cred(ACCT_A, "rt"))];
    assert_eq!(
        r.mgr
            .classify_account("codex", &codex_cred(ACCT_A, "rt"), &known)
            .status,
        AccountStatus::New
    );
}

// 15 duplicate: unknown shape is NOT called new
#[test]
fn t15_duplicate_unrecognisable_cred_is_not_new() {
    let r = rig();
    let known = vec![acct("1", "codex", "", codex_cred(ACCT_A, "rt"))];
    let c = r
        .mgr
        .classify_account("codex", &json!({"weird": 1}), &known);
    assert_eq!(c.status, AccountStatus::Unknown);
    assert!(
        !r.mgr
            .is_duplicate_account(&json!({"weird": 1}), &known, Some("codex"))
    );
    // no vault at all -> unknown, never new
    let m = Machine::new();
    let mgr = SandboxManager::new(
        m.ctx(),
        default_settings(),
        HashMap::new(),
        std::sync::Arc::new(FakeLauncher::default()),
        std::sync::Arc::new(FakeWsl(None)),
        None,
        None,
        std::sync::Arc::new(FakeTicker::default()),
    );
    assert_eq!(
        mgr.classify_account("codex", &codex_cred(ACCT_A, "rt"), &known)
            .status,
        AccountStatus::Unknown
    );
}

// 16 refuses paths in home/config dirs and the repo (fails closed)
#[test]
fn t16_refuses_path_in_real_home_config_dir() {
    let m = Machine::new();
    let ctx = m.ctx();
    for bad in [
        m.home.join(".claude").join("x"),
        m.home.join(".codex"),
        m.home.join("x"),
        m.repo.join("sub"),
        m.home.join("AppData").join("y"),
    ] {
        let e = ctx.assert_sandbox_path_safe(&bad).unwrap_err();
        assert!(
            e.starts_with("refusing sandbox inside a protected directory: "),
            "{e}"
        );
    }
    let outside = m.temp.parent().unwrap().join("elsewhere");
    assert!(
        ctx.assert_sandbox_path_safe(&outside)
            .unwrap_err()
            .starts_with("refusing sandbox outside the temporary directory: ")
    );
    // separator-aware: tmpX is not inside tmp
    assert!(
        ctx.assert_sandbox_path_safe(&m.temp.with_file_name("tmpX"))
            .is_err()
    );
    // `..` cannot climb out
    assert!(
        ctx.assert_sandbox_path_safe(&m.temp.join("..").join("home").join("z"))
            .is_err()
    );
    assert_eq!(
        ctx.assert_sandbox_path_safe(std::path::Path::new(""))
            .unwrap_err(),
        "sandbox path is empty"
    );
}

// 17 guard still accepts a legitimate temp path (even when temp is under home)
#[test]
fn t17_guard_accepts_a_legitimate_temp_path() {
    let m = Machine::new();
    assert!(
        m.ctx()
            .assert_sandbox_path_safe(&m.temp.join("ailogin-codex-1"))
            .is_ok()
    );
    // Windows layout: %TEMP% under %USERPROFILE%\AppData\Local
    let mut ctx = m.ctx();
    ctx.temp = m.home.join("AppData").join("Local").join("Temp");
    assert!(
        ctx.assert_sandbox_path_safe(&ctx.temp.join("ailogin-x"))
            .is_ok()
    );
    assert!(
        ctx.assert_sandbox_path_safe(&m.home.join(".codex"))
            .is_err()
    );
}

// 18 capability: planned providers have no login
#[test]
fn t18_capability_false_for_planned_providers() {
    let r = rig();
    assert!(!r.mgr.isolated_login_supported("gemini"));
}

// 19 capability: unknown/junk slugs return false
#[test]
fn t19_capability_false_for_unknown_and_junk() {
    let r = rig();
    for s in ["", "   ", "nope", "../codex", "codex;rm"] {
        assert!(!r.mgr.isolated_login_supported(s), "{s}");
    }
}

// 20 capability: live providers answer with a bool; no command -> false
#[test]
fn t20_capability_is_a_real_bool() {
    let r = rig();
    assert!(r.mgr.isolated_login_supported("codex"));
    assert!(r.mgr.isolated_login_supported(" Claude "));
    let r2 = rig_with(settings(&[]), HashMap::new(), false, None);
    assert!(!r2.mgr.isolated_login_supported("codex"));
}

// 21 launch refuses an unknown provider / mismatched sandbox / no command
#[test]
fn t21_launch_refuses_unsupported_provider() {
    let r = rig();
    assert_eq!(
        r.mgr.create_sandbox("nope").unwrap_err(),
        "unknown provider: nope"
    );
    assert_eq!(
        r.mgr.create_sandbox("  ").unwrap_err(),
        "unknown provider: ?"
    );
    let b = r.mgr.create_sandbox("codex").unwrap();
    assert!(
        r.mgr
            .launch_login("claude", &b, Some(vec!["hang".into()]), false)
            .unwrap_err()
            .contains("not claude")
    );
    r.mgr.destroy_sandbox(&b);
    let r2 = rig_with(settings(&[]), HashMap::new(), false, None);
    let b2 = r2.mgr.create_sandbox("codex").unwrap();
    assert_eq!(
        r2.mgr.launch_login("codex", &b2, None, true).unwrap_err(),
        "no login command configured for codex"
    );
    r2.mgr.destroy_sandbox(&b2);
    assert!(r.launcher.spawns.lock().is_empty() && r2.launcher.spawns.lock().is_empty());
}

// 22 launch refuses a destroyed sandbox
#[test]
fn t22_launch_refuses_a_destroyed_sandbox() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    r.mgr.destroy_sandbox(&b);
    assert_eq!(
        r.mgr
            .launch_login("codex", &b, Some(vec!["ok".into()]), false)
            .unwrap_err(),
        "sandbox is not usable"
    );
    assert!(r.launcher.spawns.lock().is_empty());
}

// 23 two sandboxes are independent
#[test]
fn t23_two_sandboxes_are_independent() {
    let r = rig();
    let a = r.mgr.create_sandbox("codex").unwrap();
    let b = r.mgr.create_sandbox("codex").unwrap();
    assert_ne!(a.dir, b.dir);
    assert!(!is_within(&a.dir, &b.dir) && !is_within(&b.dir, &a.dir));
    assert_eq!(r.mgr.live_count(), 2);
    r.mgr.destroy_sandbox(&a);
    assert!(b.dir.exists());
    r.mgr.destroy_sandbox(&b);
    assert_eq!(r.mgr.live_count(), 0);
}

// 24 teardown is idempotent
#[test]
fn t24_teardown_is_idempotent() {
    let r = rig();
    let b = r.mgr.create_sandbox("codex").unwrap();
    assert!(r.mgr.destroy_sandbox(&b));
    assert!(r.mgr.destroy_sandbox(&b));
    assert!(b.closed());
}
