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

/// The command stored for this OS: Windows `"exe"`; Linux/macOS `exe --hidden`
/// (quoted when the path needs it) so a login start stays in the tray.
fn command_for(exe: &Path) -> String {
    #[cfg(unix)]
    {
        format!("{} --hidden", sys::quote_arg(&exe.to_string_lossy()))
    }
    #[cfg(not(unix))]
    {
        autostart_command(exe)
    }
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
    /// First run of an install: create the entry unless `marker` exists,
    /// then write `marker`. Later runs never re-create it, so turning
    /// autostart off in the OS sticks. Returns true when it was created.
    pub fn enable_once(&self, marker: &Path) -> bool {
        if marker.exists() {
            return false;
        }
        let made = self.current().is_none()
            && std::env::current_exe().is_ok_and(|exe| self.set(&command_for(&exe)));
        let _ = std::fs::write(marker, b"1");
        made
    }
    /// [`RunEntry::repoint`] with this process's own exe.
    pub fn repoint_self(&self) -> Repoint {
        match std::env::current_exe() {
            Ok(exe) => self.repoint(&command_for(&exe)),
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

#[cfg(unix)]
mod sys {
    //! Linux: `~/.config/autostart/net-watch.desktop` (`Exec=<exe> --hidden`).
    //! macOS: `~/Library/LaunchAgents/com.shawnbhs.netwatch.plist` (`RunAtLoad`).
    //! The registry key/value arguments of the Windows API are ignored here:
    //! the entry is one file. Paths come from `HOME` / `XDG_CONFIG_HOME`.
    use std::path::{Path, PathBuf};

    pub const DESKTOP_FILE: &str = "net-watch.desktop";
    pub const PLIST_FILE: &str = "com.shawnbhs.netwatch.plist";
    pub const PLIST_LABEL: &str = "com.shawnbhs.netwatch";

    fn home() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    fn entry_path() -> Option<PathBuf> {
        if cfg!(target_os = "macos") {
            return Some(home()?.join("Library/LaunchAgents").join(PLIST_FILE));
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".config")))?;
        Some(base.join("autostart").join(DESKTOP_FILE))
    }

    /// Quote one argument for an `Exec=` / command string when needed.
    pub fn quote_arg(a: &str) -> String {
        if a.is_empty() || a.contains([' ', '\t', '"', '\\', '\'']) {
            format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            a.to_string()
        }
    }

    /// Inverse of [`quote_arg`] over a whole command string.
    pub fn split_cmd(cmd: &str) -> Vec<String> {
        let (mut out, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
        let mut it = cmd.chars();
        while let Some(c) = it.next() {
            match c {
                '"' => {
                    quoted = !quoted;
                    any = true;
                }
                '\\' if quoted => {
                    if let Some(n) = it.next() {
                        cur.push(n);
                    }
                }
                c if c.is_whitespace() && !quoted => {
                    if any {
                        out.push(std::mem::take(&mut cur));
                        any = false;
                    }
                }
                c => {
                    cur.push(c);
                    any = true;
                }
            }
        }
        if any {
            out.push(cur);
        }
        out
    }

    fn xml_esc(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    fn xml_unesc(s: &str) -> String {
        s.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    }

    pub fn render_desktop(cmd: &str) -> String {
        // Exec= escapes: `%` must be doubled (field codes).
        format!(
            "[Desktop Entry]\nType=Application\nName=Net Watch\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            cmd.replace('%', "%%")
        )
    }

    pub fn parse_desktop(text: &str) -> Option<String> {
        text.lines()
            .find_map(|l| l.strip_prefix("Exec="))
            .map(|v| v.replace("%%", "%"))
    }

    pub fn render_plist(cmd: &str) -> String {
        let args: String = split_cmd(cmd)
            .iter()
            .map(|a| format!("\t\t<string>{}</string>\n", xml_esc(a)))
            .collect();
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n\t<string>{PLIST_LABEL}</string>\n\t<key>ProgramArguments</key>\n\t<array>\n{args}\t</array>\n\t<key>RunAtLoad</key>\n\t<true/>\n</dict>\n</plist>\n"
        )
    }

    pub fn parse_plist(text: &str) -> Option<String> {
        let start = text.find("<key>ProgramArguments</key>")?;
        let body = &text[start..];
        let body = &body[..body.find("</array>")?];
        let args: Vec<String> = body
            .split("<string>")
            .skip(1)
            .filter_map(|p| p.split("</string>").next())
            .map(|a| quote_arg(&xml_unesc(a)))
            .collect();
        (!args.is_empty()).then(|| args.join(" "))
    }

    pub fn get_at(path: &Path) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        if cfg!(target_os = "macos") {
            parse_plist(&text)
        } else {
            parse_desktop(&text)
        }
    }
    pub fn set_at(path: &Path, cmd: &str) -> bool {
        let text = if cfg!(target_os = "macos") {
            render_plist(cmd)
        } else {
            render_desktop(cmd)
        };
        if let Some(dir) = path.parent()
            && std::fs::create_dir_all(dir).is_err()
        {
            return false;
        }
        nw_core::atomic_write(path, text.as_bytes()).is_ok()
    }
    pub fn remove_at(path: &Path) -> bool {
        std::fs::remove_file(path).is_ok()
    }

    pub fn get(_: &str, _: &str) -> Option<String> {
        get_at(&entry_path()?)
    }
    pub fn set(_: &str, _: &str, cmd: &str) -> bool {
        entry_path().is_some_and(|p| set_at(&p, cmd))
    }
    pub fn remove(_: &str, _: &str) -> bool {
        entry_path().is_some_and(|p| remove_at(&p))
    }
}

#[cfg(not(any(windows, unix)))]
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
    #[cfg(unix)]
    #[test]
    fn unix_entry_roundtrip_in_temp_dir() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("autostart").join("x");
        let cmd = command_for(Path::new("/opt/Net Watch/net-watch"));
        assert_eq!(cmd, "\"/opt/Net Watch/net-watch\" --hidden");
        assert_eq!(sys::get_at(&p), None);
        assert!(sys::set_at(&p, &cmd));
        assert_eq!(sys::get_at(&p).as_deref(), Some(cmd.as_str()));
        assert!(sys::remove_at(&p));
        assert!(!sys::remove_at(&p));
    }

    #[cfg(unix)]
    #[test]
    fn unix_formats() {
        let cmd = "\"/a b/nw\" --hidden";
        let d = sys::render_desktop(cmd);
        assert!(d.contains("Exec=\"/a b/nw\" --hidden\n"));
        assert_eq!(sys::parse_desktop(&d).as_deref(), Some(cmd));
        let p = sys::render_plist(cmd);
        assert!(p.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(p.contains("<string>/a b/nw</string>"));
        assert!(p.contains("<string>--hidden</string>"));
        assert!(p.contains("com.shawnbhs.netwatch"));
        assert_eq!(sys::parse_plist(&p).as_deref(), Some(cmd));
        assert_eq!(sys::split_cmd(cmd), ["/a b/nw", "--hidden"]);
    }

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
