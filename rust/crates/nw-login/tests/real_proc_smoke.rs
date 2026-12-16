//! Optional real-process smoke (not run by default): RealLauncher spawns a
//! child that spawns a grandchild, kill_tree takes both via the job object.
//! `cargo test -p nw-login --test real_proc_smoke -- --ignored`

#[cfg(windows)]
#[test]
#[ignore]
fn real_job_object_kills_the_tree() {
    use nw_login::sandbox::Launcher;
    use std::collections::BTreeMap;
    let mut env = BTreeMap::new();
    for k in ["SystemRoot", "PATH", "COMSPEC"] {
        if let Ok(v) = std::env::var(k) {
            env.insert(k.to_string(), v);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    // cmd -> ping (grandchild), ~60 s if not killed.
    let argv: Vec<String> = ["cmd.exe", "/d", "/c", "ping", "-n", "60", "127.0.0.1"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut c = nw_login::proc::RealLauncher
        .spawn(&argv, &env, dir.path(), false)
        .unwrap();
    assert_eq!(c.poll().unwrap(), None);
    c.kill_tree().unwrap();
    assert!(c.wait(5.0), "child survived kill_tree");
    // TerminateJobObject is asynchronous: poll up to 5 s.
    let alive = || {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq PING.EXE", "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .to_lowercase()
            .contains("ping.exe")
    };
    let mut gone = false;
    for _ in 0..50 {
        if !alive() {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // Best-effort: another ping on the box would false-fail; acceptable for a manual smoke.
    assert!(gone, "grandchild survived");
}
