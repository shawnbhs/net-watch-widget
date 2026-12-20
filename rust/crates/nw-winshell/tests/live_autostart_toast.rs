//! Live Windows proofs (features #14 autostart, #39 toast). `#[ignore]`d:
//! run with `cargo test -p nw-winshell --test live_autostart_toast -- --ignored`.
#![cfg(windows)]

use nw_winshell::autostart::{RUN_KEY, Repoint, RunEntry};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

/// Deletes the test Run value even when an assertion fails.
struct Cleanup(String);
impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Ok(k) =
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
        {
            let _ = k.delete_value(&self.0);
        }
    }
}

#[test]
#[ignore = "writes a temporary HKCU Run value"]
fn live_autostart_run_value_roundtrip() {
    let name = format!("NetWatchTest-{:08x}", fastrand_u32());
    assert!(name.starts_with("NetWatchTest-"));
    let _g = Cleanup(name.clone());
    let e = RunEntry::at(RUN_KEY, &name);
    assert_eq!(e.current(), None, "fresh name must be absent");
    // repoint never creates
    assert_eq!(e.repoint("\"x.exe\""), Repoint::Off);
    assert_eq!(e.current(), None);
    // The real Run key exists, so set() (open, not create) works; value is new.
    assert!(
        e.set("\"C:\\nw-test\\old.exe\""),
        "set on real Run key failed"
    );
    assert_eq!(e.current().as_deref(), Some("\"C:\\nw-test\\old.exe\""));
    assert_eq!(e.repoint("\"C:\\nw-test\\new.exe\""), Repoint::Repointed);
    assert_eq!(e.current().as_deref(), Some("\"C:\\nw-test\\new.exe\""));
    assert!(e.remove());
    assert_eq!(e.current(), None);
}

/// `toast()` is fire-and-forget (errors only reach `log::debug!`), and the
/// WinRT `show_toast` returning `Result` is private to shell.rs, so the only
/// provable live assertion from outside is: the real path runs on a worker
/// thread without panicking or hanging the caller.
#[test]
#[ignore = "shows a real Windows toast"]
fn live_toast_fires() {
    let t0 = std::time::Instant::now();
    nw_winshell::toast("Net Watch test", "live toast proof (C10)");
    assert!(
        t0.elapsed().as_secs() < 2,
        "toast() must not block the caller"
    );
    std::thread::sleep(std::time::Duration::from_secs(3));
}

fn fastrand_u32() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(1);
    n ^ std::process::id().rotate_left(16)
}
