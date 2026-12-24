//! No `AI_LOGIN_CMD_*` configured: the login CLI is found on the machine,
//! then (Windows only) inside WSL.

mod common;
use common::*;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nw_login::proc::{cli_search_path, which_in};
use nw_login::sandbox::*;

/// WSL with the CLIs installed; counts lookups.
struct WslWithCli(Option<&'static str>, Arc<AtomicUsize>);
impl WslPath for WslWithCli {
    fn to_wsl(&self, _root: &Path) -> Option<String> {
        Some("/mnt/c/tmp/box".into())
    }
    fn find_cli(&self, name: &str) -> Option<String> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.map(|d| format!("{d}/{name}"))
    }
}

struct Setup {
    m: Machine,
    launcher: Arc<FakeLauncher>,
    ticker: Arc<FakeTicker>,
    lookups: Arc<AtomicUsize>,
    mgr: SandboxManager,
}

fn setup(windows: bool, wsl_dir: Option<&'static str>) -> Setup {
    let m = Machine::new();
    let launcher = Arc::new(FakeLauncher::default());
    let ticker = Arc::new(FakeTicker::default());
    let lookups = Arc::new(AtomicUsize::new(0));
    // An empty but real PATH folder: nothing native can be found.
    let env = HashMap::from([("Path".to_string(), m.repo.to_string_lossy().into_owned())]);
    let provs = ["claude", "codex"].map(|p| (p.to_string(), "live".to_string()));
    let mut mgr = SandboxManager::new(
        m.ctx(),
        settings(&[]),
        env,
        launcher.clone(),
        Arc::new(WslWithCli(wsl_dir, lookups.clone())),
        Some(Arc::new(FakeVault)),
        Some(Arc::new(FakeProviders(HashMap::from(provs)))),
        ticker.clone(),
    );
    mgr.windows = windows;
    Setup {
        m,
        launcher,
        ticker,
        lookups,
        mgr,
    }
}

fn install(dir: &Path, name: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(if cfg!(windows) {
        format!("{name}.cmd")
    } else {
        name.to_string()
    });
    std::fs::write(&p, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

#[test]
fn windows_without_env_file_uses_the_cli_inside_wsl() {
    let s = setup(true, Some("/home/u/.local/bin"));
    for (provider, tail) in [
        ("claude", "/home/u/.local/bin/claude auth login"),
        ("codex", "/home/u/.local/bin/codex login"),
    ] {
        assert!(s.mgr.isolated_login_supported(provider), "{provider}");
        let b = s.mgr.create_sandbox(provider).unwrap();
        s.mgr.launch_login(provider, &b, None, true).unwrap();
        let argv = s.launcher.spawns.lock().last().unwrap().argv.clone();
        assert_eq!(&argv[..4], ["wsl.exe", "--", "bash", "-lic"]);
        assert!(argv[4].contains("env HOME=/mnt/c/tmp/box "), "{}", argv[4]);
        assert!(argv[4].ends_with(tail), "{}", argv[4]);
        s.mgr.destroy_sandbox(&b);
    }
    // one lookup per provider: a hit is cached
    assert_eq!(s.lookups.load(Ordering::SeqCst), 2);
}

#[test]
fn not_found_is_retried_after_a_while_not_on_every_call() {
    let s = setup(true, None);
    assert!(!s.mgr.isolated_login_supported("claude"));
    assert!(!s.mgr.isolated_login_supported("claude"));
    assert_eq!(s.lookups.load(Ordering::SeqCst), 1);
    s.ticker.sleep(31.0);
    assert!(!s.mgr.isolated_login_supported("claude"));
    assert_eq!(s.lookups.load(Ordering::SeqCst), 2);
}

#[test]
fn wsl_is_never_asked_off_windows() {
    let s = setup(false, Some("/home/u/.local/bin"));
    s.mgr.isolated_login_supported("claude");
    assert_eq!(s.lookups.load(Ordering::SeqCst), 0);
}

#[test]
fn cli_in_the_user_folder_is_found_when_path_misses_it() {
    let s = setup(cfg!(windows), Some("/home/u/.local/bin"));
    let exe = install(&s.m.home.join(".local/bin"), "claude");
    let b = s.mgr.create_sandbox("claude").unwrap();
    s.mgr.launch_login("claude", &b, None, true).unwrap();
    let sp = s.launcher.spawns.lock().last().cloned().unwrap();
    assert_eq!(Path::new(&sp.argv[0]), exe);
    assert_eq!(&sp.argv[1..], ["auth", "login"]);
    // a native CLI wins over the one in WSL
    assert_eq!(s.lookups.load(Ordering::SeqCst), 0);
    // unix: the child gets the widened PATH, so `node` next to the CLI works
    #[cfg(unix)]
    assert!(
        std::env::split_paths(&sp.env["PATH"]).any(|d| d == s.m.home.join(".local/bin")),
        "{}",
        sp.env["PATH"]
    );
    s.mgr.destroy_sandbox(&b);
}

#[test]
fn relative_path_entries_are_never_searched() {
    let abs = tempfile::tempdir().unwrap();
    let raw = std::env::join_paths([Path::new("."), Path::new("bin"), abs.path()]).unwrap();
    let got = cli_search_path(Some(&raw), None).unwrap();
    assert!(std::env::split_paths(&got).all(|d| d.is_absolute()));
    assert!(std::env::split_paths(&got).any(|d| d == abs.path()));
    assert_eq!(cli_search_path(None, Some(abs.path())), None);
}

#[cfg(windows)]
#[test]
fn windows_skips_the_npm_sh_script_and_prefers_exe() {
    let d = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([d.path()]).unwrap();
    std::fs::write(d.path().join("claude"), "#!/bin/sh\n").unwrap();
    assert_eq!(which_in("claude", Some(&path)), None);
    let cmd = install(d.path(), "claude");
    assert_eq!(which_in("claude", Some(&path)), Some(cmd));
    std::fs::write(d.path().join("claude.exe"), "").unwrap();
    assert_eq!(
        which_in("claude", Some(&path)),
        Some(d.path().join("claude.exe"))
    );
}

/// Real machine check, run by hand: `cargo test -p nw-login --test
/// discovery -- --ignored --nocapture`. Starts no login.
#[test]
#[ignore = "needs a real login CLI on this machine"]
fn real_machine_finds_a_cli() {
    let home = std::env::home_dir();
    let path = cli_search_path(std::env::var_os("PATH").as_deref(), home.as_deref());
    for name in ["claude", "codex"] {
        let native = which_in(name, path.as_deref());
        let wsl = nw_login::proc::RealWslPath.find_cli(name);
        println!("{name}: native={native:?} wsl={wsl:?}");
        assert!(native.is_some() || wsl.is_some(), "{name} not found");
    }
}

/// Unix: folders shared from Windows (WSL) are searched last.
#[cfg(unix)]
#[test]
fn windows_folders_are_searched_last() {
    let raw = std::env::join_paths(["/mnt/c/npm", "/usr/bin"]).unwrap();
    let got = cli_search_path(Some(&raw), None).unwrap();
    let dirs: Vec<_> = std::env::split_paths(&got).collect();
    assert_eq!(dirs[0], Path::new("/usr/bin"));
    assert_eq!(dirs.last().unwrap(), Path::new("/mnt/c/npm"));
}

fn files_under(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => files_under(&e.path()),
            _ => 1,
        })
        .sum()
}

/// Real sandbox + real CLIs, no sign-in: each login must stay alive waiting
/// for the browser, and `claude` must be able to save a (dummy) secret to the
/// file the widget reads. By hand: see `real_machine_finds_a_cli`.
#[test]
#[ignore = "needs real login CLIs on this machine"]
fn real_machine_login_starts_and_can_save() {
    use nw_login::proc::{RealLauncher, RealWslPath};
    use nw_login::spec::PathContext;

    let mut env: HashMap<String, String> = std::env::vars().collect();
    let no_browser = if cfg!(windows) {
        "none"
    } else {
        "/usr/bin/true"
    };
    env.insert("BROWSER".into(), no_browser.into());
    env.insert("WSLENV".into(), "BROWSER".into());
    env.insert("MCP_CLIENT_SECRET".into(), "dummy-value".into());
    let mgr = SandboxManager::new(
        PathContext::from_system(vec![]),
        settings(&[]),
        env,
        Arc::new(RealLauncher),
        Arc::new(RealWslPath),
        None,
        None,
        Arc::new(RealTicker::default()),
    );
    for provider in ["claude", "codex"] {
        let b = mgr.create_sandbox(provider).unwrap();
        mgr.launch_login(provider, &b, None, false).unwrap();
        match mgr.wait_for_cred(&b, 10.0, 0.2, &|| false) {
            WaitOutcome::Failed(why) => assert_eq!(why, "timeout after 10s", "{provider}"),
            WaitOutcome::Ok(_) => panic!("{provider}: signed in without a browser?"),
        }
        println!("{provider}: login started and waits");
        mgr.destroy_sandbox(&b);
        // Windows may hold the empty folder a little longer after a WSL login;
        // what must never stay behind is a file.
        assert_eq!(files_under(&b.dir), 0, "{provider}: files left behind");
    }
    let home = std::env::home_dir();
    let path = cli_search_path(std::env::var_os("PATH").as_deref(), home.as_deref());
    let claude = which_in("claude", path.as_deref()).expect("native claude");
    let mut argv = vec![claude.to_string_lossy().into_owned()];
    argv.extend(
        "mcp add --transport http --client-id x --client-secret probe https://example.com/mcp"
            .split(' ')
            .map(String::from),
    );
    let b = mgr.create_sandbox("claude").unwrap();
    mgr.launch_login("claude", &b, Some(argv), false).unwrap();
    let saved = matches!(
        mgr.wait_for_cred(&b, 60.0, 0.2, &|| false),
        WaitOutcome::Ok(_)
    );
    mgr.destroy_sandbox(&b);
    assert!(saved, "claude could not save a secret in the sandbox");
    println!("claude: secret saved in the sandbox file");
}
