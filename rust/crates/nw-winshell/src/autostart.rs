//! HKCU Run autostart. Port of core.py:2207-2259.
//!
//! Rule (core.py:2245-2252): [`RunEntry::repoint`] only fixes an EXISTING
//! value; it never creates one. Enabling autostart is the installer's or the
//! user's decision, never a side effect of launching the binary.

use std::path::Path;

/// core.py:2207.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// core.py:2208.
pub const RUN_VALUE: &str = "IPBar";

/// The command autostart should run: the quoted executable path.
/// ponytail: Python launched `pythonw.exe script.py`; the Rust build is one
/// exe, so no arguments. Add flags here if a `--autostart` mode appears.
pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// What [`RunEntry::repoint`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repoint {
    /// No value: autostart is off; nothing written.
    Off,
    /// Value already points at us.
    Current,
    /// Value rewritten to the wanted command.
    Repointed,
    /// Value existed but the write failed.
    Failed,
}

/// Pure decision: `Some(wanted)` must be written, `None` leave it alone.
pub fn needs_repoint<'a>(current: Option<&str>, wanted: &'a str) -> Option<&'a str> {
    match current {
        Some(c) if c != wanted => Some(wanted),
        _ => None,
    }
}

/// One `REG_SZ` value under an HKCU key. [`RunEntry::run`] is the real Run
/// entry; tests point it at a scratch subkey.
#[derive(Clone, Debug)]
pub struct RunEntry {
    key: String,
    value: String,
}

impl Default for RunEntry {
    fn default() -> Self {
        Self::run()
    }
}

impl RunEntry {
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\IPBar`.
    pub fn run() -> Self {
        Self::at(RUN_KEY, RUN_VALUE)
    }
    pub fn at(key: &str, value: &str) -> Self {
        Self {
            key: key.to_string(),
            value: value.to_string(),
        }
    }

    /// core.py:2220 `reg_current`: the command run today, `None` = off.
    pub fn current(&self) -> Option<String> {
        sys::get(&self.key, &self.value)
    }
    /// core.py:2229 `reg_set` (enable / overwrite). Opens the key, never creates it.
    pub fn set(&self, cmd: &str) -> bool {
        sys::set(&self.key, &self.value, cmd)
    }
    /// core.py:2237 `reg_remove` (disable).
    pub fn remove(&self) -> bool {
        sys::remove(&self.key, &self.value)
    }
    /// core.py:2245 `reg_repoint`: keep an existing entry pointing at `wanted`.
    pub fn repoint(&self, wanted: &str) -> Repoint {
        let cur = self.current();
        match (cur.as_deref(), needs_repoint(cur.as_deref(), wanted)) {
            (None, _) => Repoint::Off,
            (Some(_), None) => Repoint::Current,
            (Some(_), Some(w)) if self.set(w) => Repoint::Repointed,
            _ => Repoint::Failed,
        }
    }
    /// [`RunEntry::repoint`] with this process's own exe.
    pub fn repoint_self(&self) -> Repoint {
        match std::env::current_exe() {
            Ok(exe) => self.repoint(&autostart_command(&exe)),
            Err(_) => Repoint::Failed,
        }
    }
}

#[cfg(windows)]
mod sys {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};

    pub fn get(key: &str, value: &str) -> Option<String> {
        let k = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(key, KEY_QUERY_VALUE)
            .ok()?;
        k.get_value::<String, _>(value).ok()
    }
    pub fn set(key: &str, value: &str, cmd: &str) -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(key, KEY_SET_VALUE)
            .and_then(|k| k.set_value(value, &cmd.to_string()))
            .is_ok()
    }
    pub fn remove(key: &str, value: &str) -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(key, KEY_SET_VALUE)
            .and_then(|k| k.delete_value(value))
            .is_ok()
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn get(_: &str, _: &str) -> Option<String> {
        None
    }
    pub fn set(_: &str, _: &str, _: &str) -> bool {
        false
    }
    pub fn remove(_: &str, _: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn constants_match_core_py() {
        assert_eq!(RUN_KEY, "Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        assert_eq!(RUN_VALUE, "IPBar");
    }

    #[test]
    fn command_is_quoted_exe() {
        let exe = PathBuf::from(r"C:\Program Files\Net Watch\net-watch.exe");
        assert_eq!(
            autostart_command(&exe),
            r#""C:\Program Files\Net Watch\net-watch.exe""#
        );
    }

    #[test]
    fn repoint_decision_never_creates() {
        assert_eq!(needs_repoint(None, "\"a.exe\""), None, "off stays off");
        assert_eq!(needs_repoint(Some("\"a.exe\""), "\"a.exe\""), None);
        assert_eq!(
            needs_repoint(Some("\"old.exe\""), "\"a.exe\""),
            Some("\"a.exe\"")
        );
        assert_eq!(needs_repoint(Some(""), "\"a.exe\""), Some("\"a.exe\""));
    }

    /// Real registry, but only under a scratch HKCU subkey this test creates
    /// and deletes. The Run key itself is only ever read.
    #[cfg(windows)]
    #[test]
    fn registry_roundtrip_in_scratch_key() {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let scratch = format!(r"Software\NetWatchWidget_RS_test_{}", std::process::id());
        struct Cleanup<'a>(&'a RegKey, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete_subkey_all(self.1);
            }
        }

        // Key absent: everything is "off", nothing gets created.
        let e = RunEntry::at(&scratch, RUN_VALUE);
        assert_eq!(e.current(), None);
        assert_eq!(e.repoint("\"x.exe\""), Repoint::Off);
        assert!(!e.set("\"x.exe\""), "set opens, never creates the key");
        assert!(hkcu.open_subkey(&scratch).is_err());

        hkcu.create_subkey(&scratch).unwrap();
        let _guard = Cleanup(&hkcu, &scratch);
        assert_eq!(
            e.repoint("\"x.exe\""),
            Repoint::Off,
            "no value: repoint never creates it"
        );
        assert_eq!(e.current(), None);

        assert!(e.set("\"old.exe\""));
        assert_eq!(e.current().as_deref(), Some("\"old.exe\""));
        assert_eq!(e.repoint("\"new.exe\""), Repoint::Repointed);
        assert_eq!(e.current().as_deref(), Some("\"new.exe\""));
        assert_eq!(e.repoint("\"new.exe\""), Repoint::Current);
        assert!(e.remove());
        assert_eq!(e.current(), None);
        assert!(!e.remove(), "removing a missing value reports failure");

        // Read-only peek at the real entry: must not panic.
        let _ = RunEntry::run().current();
    }
}
