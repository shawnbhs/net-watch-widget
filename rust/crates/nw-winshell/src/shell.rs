//! Small shell integrations: DWM corners, clipboard, open, toast, IP log.

use std::path::{Path, PathBuf};

use nw_core::Config;

// ---------------------------------------------------------------- DWM corners

/// chrome.py:23-25.
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const CORNER_ROUND: i32 = 2;
pub const CORNER_ROUND_SMALL: i32 = 3;

/// chrome.py:47.
pub fn corner_pref(small: bool) -> i32 {
    if small {
        CORNER_ROUND_SMALL
    } else {
        CORNER_ROUND
    }
}

/// chrome.py:28-38 `hwnd_of`: `"0x.."` is hex, otherwise decimal; anything
/// unparsable is 0.
pub fn parse_hwnd(s: &str) -> isize {
    let s = s.trim();
    let parsed = match s.strip_prefix("0x") {
        Some(hex) => isize::from_str_radix(hex, 16).ok(),
        None => s.parse::<isize>().ok(),
    };
    parsed.unwrap_or(0)
}

/// chrome.py:41-56 `rounded`: round a window's corners with Windows' own
/// radius (~8 px). `false` for hwnd 0 or on any failure — a no-op before
/// Windows 11 (the attribute is unknown there).
pub fn round_corners(hwnd: isize, small: bool) -> bool {
    if hwnd == 0 {
        return false;
    }
    sys::round_corners(hwnd, corner_pref(small))
}

// ---------------------------------------------------------------- clipboard

/// core.py:2595 strips the text before writing it.
pub fn clip_text(text: &str) -> &str {
    text.trim()
}

/// core.py:2593-2597 `clip`. Unicode-safe (Python piped through `clip.exe`
/// with the ANSI codepage). Errors are swallowed → `false`.
pub fn copy_text(text: &str) -> bool {
    match arboard::Clipboard::new().and_then(|mut c| c.set_text(clip_text(text).to_string())) {
        Ok(()) => true,
        Err(e) => {
            log::debug!("clipboard write failed: {e}");
            false
        }
    }
}

// ---------------------------------------------------------------- open

/// Only `http://` / `https://` URLs are handed to the shell by [`open_url`]:
/// ShellExecute would otherwise run any path or protocol handler. Host
/// allow-listing (main.js:1292 `OPEN_HOSTS`) stays with the command layer.
pub fn is_web_url(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty()) && !url.chars().any(char::is_control)
}

/// core.py:2627-2628 `ourl` (webbrowser.open → ShellExecute "open").
pub fn open_url(url: &str) -> bool {
    if !is_web_url(url) {
        log::debug!("open_url refused a non-web URL");
        return false;
    }
    sys::shell_open(url)
}

/// sidecar.py:2475-2476 `open_log`: open a local file with its default app.
/// Refuses anything but an existing `.log`/`.txt` regular file that is under
/// the app data dir or is the configured IP log itself (B13 #15: ShellExecute
/// would otherwise run an .exe/.bat/.lnk).
pub fn open_path(path: &Path) -> bool {
    let cfg = nw_core::config();
    let log = ip_log_path(cfg);
    if !openable(path, &nw_core::app_data_dir(cfg), &log) {
        log::debug!("open_path refused a path outside the allow-list");
        return false;
    }
    sys::shell_open(&path.to_string_lossy())
}

/// Pure allow-list check behind [`open_path`].
fn openable(path: &Path, data_dir: &Path, log: &Path) -> bool {
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("log") || e.eq_ignore_ascii_case("txt"));
    if !ext_ok || !path.is_file() {
        return false;
    }
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    if log.canonicalize().is_ok_and(|l| l == real) {
        return true;
    }
    data_dir.canonicalize().is_ok_and(|d| real.starts_with(d))
}

// ---------------------------------------------------------------- toast

/// core.py:2619 notifier AppId.
pub const TOAST_APP_ID: &str = "IPBar";
/// core.py:2621-2622 truncation (code points, like Python slicing).
pub const TOAST_TITLE_MAX: usize = 120;
pub const TOAST_MSG_MAX: usize = 200;

/// The two strings the toast shows, truncated like core.py:2621-2622.
pub fn toast_texts(title: &str, msg: &str) -> (String, String) {
    (
        title.chars().take(TOAST_TITLE_MAX).collect(),
        msg.chars().take(TOAST_MSG_MAX).collect(),
    )
}

/// core.py:2605-2625 `toast`: ToastText02 via WinRT, AppId `IPBar`.
/// Fire-and-forget on its own thread (Python used a detached PowerShell);
/// errors are swallowed. The text goes in as XML text nodes, never markup.
pub fn toast(title: &str, msg: &str) {
    let (t, m) = toast_texts(title, msg);
    let spawned = std::thread::Builder::new()
        .name("nw-toast".into())
        .spawn(move || {
            if let Err(e) = sys::show_toast(&t, &m) {
                log::debug!("toast failed: {e}");
            }
        });
    if let Err(e) = spawned {
        log::debug!("toast thread failed: {e}");
    }
}

// ---------------------------------------------------------------- IP-change log

/// core.py:172-173: `LOG_FILE` (expanded), default `~/ip_bar_log.txt`.
pub fn ip_log_path(cfg: &Config) -> PathBuf {
    let default = cfg.home().join("ip_bar_log.txt");
    PathBuf::from(cfg.expand(&cfg.str("LOG_FILE", &default.to_string_lossy())))
}

/// core.py:2602 line format: `[YYYY-MM-DD HH:MM:SS] old -> new\n`.
pub fn ip_log_line(stamp: &str, old: &str, new: &str) -> String {
    format!("[{stamp}] {old} -> {new}\n")
}

fn local_stamp() -> String {
    let fmt = time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]:[second]");
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    now.format(&fmt).unwrap_or_default()
}

/// core.py:2599-2603 `log`: append one line (local time), UTF-8; errors
/// swallowed → `false`. Growth is unbounded, as in Python.
pub fn append_ip_change(path: &Path, old: &str, new: &str) -> bool {
    use std::io::Write;
    let line = ip_log_line(&local_stamp(), old, new);
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .is_ok()
}

// ---------------------------------------------------------------- Win32

#[cfg(windows)]
mod sys {
    use super::{DWMWA_WINDOW_CORNER_PREFERENCE, TOAST_APP_ID};
    use core::ffi::c_void;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{
        ToastNotification, ToastNotificationManager, ToastTemplateType,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, Interface, PCWSTR, w};

    pub fn round_corners(hwnd: isize, pref: i32) -> bool {
        // SAFETY: `pref` lives across the call and the size matches; an invalid
        // hwnd or an unknown attribute returns an error HRESULT, never UB.
        unsafe {
            DwmSetWindowAttribute(
                HWND(hwnd as *mut c_void),
                DWMWINDOWATTRIBUTE(DWMWA_WINDOW_CORNER_PREFERENCE as i32),
                (&pref as *const i32).cast(),
                size_of::<i32>() as u32,
            )
        }
        .is_ok()
    }

    pub fn shell_open(target: &str) -> bool {
        let file = HSTRING::from(target);
        // SAFETY: all strings are NUL-terminated HSTRINGs alive across the call.
        let r = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &file,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecute: values > 32 mean success.
        r.0 as isize > 32
    }

    /// The AUMID Velopack set for this process (matches the Start-menu
    /// shortcut, so Windows attributes and shows the toast); else the legacy id.
    fn app_id() -> String {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID;
        // SAFETY: on success the PWSTR is a CoTaskMem string we free once.
        unsafe {
            match GetCurrentProcessExplicitAppUserModelID() {
                Ok(p) if !p.is_null() => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    if s.is_empty() {
                        TOAST_APP_ID.to_string()
                    } else {
                        s
                    }
                }
                _ => TOAST_APP_ID.to_string(),
            }
        }
    }

    pub fn show_toast(title: &str, msg: &str) -> windows::core::Result<()> {
        // SAFETY: per-thread COM init on our own short-lived thread, paired
        // with CoUninitialize below when it succeeded.
        let co = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let r = (|| {
            let doc: XmlDocument =
                ToastNotificationManager::GetTemplateContent(ToastTemplateType::ToastText02)?;
            let nodes = doc.GetElementsByTagName(&HSTRING::from("text"))?;
            for (i, text) in [title, msg].into_iter().enumerate() {
                let node = nodes.Item(i as u32)?;
                let tn = doc.CreateTextNode(&HSTRING::from(text))?;
                node.AppendChild(&tn.cast::<windows::Data::Xml::Dom::IXmlNode>()?)?;
            }
            let n = ToastNotification::CreateToastNotification(&doc)?;
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id()))?.Show(&n)
        })();
        if co.is_ok() {
            // SAFETY: balances the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
        r
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn round_corners(_: isize, _: i32) -> bool {
        false
    }
    /// Linux `xdg-open`, macOS `open`; other unix: no-op `false`.
    /// Spawned detached (a reaper thread waits) so a slow handler never blocks.
    pub fn shell_open(target: &str) -> bool {
        let prog = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(target_os = "linux") {
            "xdg-open"
        } else {
            return false;
        };
        // A path starting with '-' must not be read as an option.
        let arg = if target.starts_with('-') {
            format!("./{target}")
        } else {
            target.to_string()
        };
        let child = std::process::Command::new(prog)
            .arg(arg)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match child {
            Ok(mut c) => {
                std::thread::spawn(move || {
                    let _ = c.wait();
                });
                true
            }
            Err(e) => {
                log::debug!("{prog} failed to start: {e}");
                false
            }
        }
    }
    pub fn show_toast(_: &str, _: &str) -> Result<(), String> {
        Err("toast: not Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn corner_constants_match_chrome_py() {
        assert_eq!(DWMWA_WINDOW_CORNER_PREFERENCE, 33);
        assert_eq!(corner_pref(false), 2);
        assert_eq!(corner_pref(true), 3);
    }

    #[test]
    fn parse_hwnd_like_hwnd_of() {
        assert_eq!(parse_hwnd("0x1A2b"), 0x1a2b);
        assert_eq!(parse_hwnd("12345"), 12345);
        assert_eq!(parse_hwnd(" 77 "), 77);
        assert_eq!(parse_hwnd(""), 0);
        assert_eq!(parse_hwnd("0xzz"), 0);
        assert_eq!(parse_hwnd("hwnd"), 0);
    }

    #[test]
    fn round_corners_refuses_zero() {
        assert!(!round_corners(0, false));
    }

    #[cfg(windows)]
    #[test]
    fn round_corners_bad_handle_is_false_not_panic() {
        // A handle value that is not a window: DWM refuses, nothing changes.
        assert!(!round_corners(0x7fff_fff0, true));
    }

    #[test]
    fn clip_strips_like_python() {
        assert_eq!(clip_text("  1.2.3.4\n"), "1.2.3.4");
        assert_eq!(clip_text("\t۱۲ ms "), "۱۲ ms");
        assert_eq!(clip_text("   "), "");
    }

    #[test]
    fn web_url_guard() {
        assert!(is_web_url("https://bgpview.io/ip/1.1.1.1"));
        assert!(is_web_url("HTTP://example.com"));
        assert!(!is_web_url("https://"));
        assert!(!is_web_url("file:///C:/Windows/System32/calc.exe"));
        assert!(!is_web_url("C:\\Windows\\notepad.exe"));
        assert!(!is_web_url("javascript:alert(1)"));
        assert!(!is_web_url("https://a.com/\nx"));
        assert!(!open_url("calc.exe"), "refused before reaching the shell");
    }

    #[test]
    fn open_path_refuses_missing_and_dirs() {
        let d = tempfile::tempdir().unwrap();
        assert!(!open_path(&d.path().join("nope.txt")));
        assert!(!open_path(d.path()));
    }

    /// B13 #15. red before: an .exe/.bat under any dir was opened.
    #[test]
    fn openable_only_log_txt_under_data_dir_or_the_log() {
        let data = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let w = |d: &Path, n: &str| {
            let p = d.join(n);
            std::fs::write(&p, b"x").unwrap();
            p
        };
        let (ok_log, ok_txt) = (w(data.path(), "a.LOG"), w(data.path(), "b.txt"));
        let (exe, bat) = (w(data.path(), "c.exe"), w(data.path(), "d.bat"));
        let outside = w(other.path(), "e.txt");
        let none = other.path().join("none.txt");
        for p in [&ok_log, &ok_txt] {
            assert!(openable(p, data.path(), &none), "{p:?}");
        }
        for p in [&exe, &bat, &outside] {
            assert!(!openable(p, data.path(), &none), "{p:?}");
        }
        // The configured IP log is allowed even outside the data dir.
        assert!(openable(&outside, data.path(), &outside));
        // `..` traversal out of the data dir is canonicalised away.
        let sneaky = data
            .path()
            .join("..")
            .join(other.path().file_name().unwrap());
        assert!(!openable(&sneaky.join("e.txt"), data.path(), &none));
    }

    #[test]
    fn toast_truncation_counts_code_points() {
        let title = "ت".repeat(130);
        let msg = "x".repeat(250);
        let (t, m) = toast_texts(&title, &msg);
        assert_eq!(t.chars().count(), 120);
        assert_eq!(m.len(), 200);
        let (t, m) = toast_texts("IP Changed", "1.1.1.1 -> 2.2.2.2");
        assert_eq!(
            (t.as_str(), m.as_str()),
            ("IP Changed", "1.1.1.1 -> 2.2.2.2")
        );
        assert_eq!(TOAST_APP_ID, "IPBar");
    }

    #[test]
    fn ip_log_path_default_and_override() {
        let env: HashMap<String, String> =
            [("USERPROFILE".to_string(), "C:\\Users\\fake".to_string())]
                .into_iter()
                .collect();
        let cfg = Config::from_maps(HashMap::new(), env.clone());
        assert_eq!(
            ip_log_path(&cfg),
            PathBuf::from("C:\\Users\\fake").join("ip_bar_log.txt")
        );
        let file: HashMap<String, String> =
            [("LOG_FILE".to_string(), "~\\logs\\ip.txt".to_string())]
                .into_iter()
                .collect();
        let cfg = Config::from_maps(file, env);
        assert_eq!(
            ip_log_path(&cfg),
            PathBuf::from("C:\\Users\\fake\\logs\\ip.txt")
        );
    }

    #[test]
    fn ip_log_append_format() {
        assert_eq!(
            ip_log_line("2026-12-16 10:00:00", "a", "b"),
            "[2026-12-16 10:00:00] a -> b\n"
        );
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ip_bar_log.txt");
        assert!(append_ip_change(&p, "1.1.1.1", "2.2.2.2"));
        assert!(append_ip_change(&p, "2.2.2.2", "3.3.3.3"));
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with('[') && lines[0].ends_with("] 1.1.1.1 -> 2.2.2.2"));
        assert_eq!(lines[0].find(']'), Some(20), "stamp is YYYY-MM-DD HH:MM:SS");
        assert!(!append_ip_change(
            &d.path().join("missing").join("x.txt"),
            "a",
            "b"
        ));
    }
}
