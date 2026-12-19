//! nw-winshell: Windows OS integration for the Net Watch Rust build.
//!
//! Ports the Win32 glue that the Python sidecar / `chrome.py` / `core.py`
//! and the Electron main process provided:
//! - [`fg`]: foreground full-screen probe (sidecar.py:2502-2632).
//! - [`shell`]: DWM rounded corners (chrome.py), clipboard (core.py:2593),
//!   open URL / log file (core.py:2627, sidecar.py:2475), toast
//!   (core.py:2605-2625) and the IP-change log (core.py:2599-2603).
//! - [`autostart`]: HKCU Run value, repoint-only (core.py:2207-2259).
//! - [`instance`]: single-instance named mutex + "show" signal
//!   (replaces Electron `requestSingleInstanceLock`, main.js:1856-1859).
//! - [`proctree`]: kill a process and everything it started
//!   (sidecar.py:1991-2023).
//!
//! Every Win32 call is `#[cfg(windows)]`; other targets get inert stubs so
//! the pure logic tests run anywhere.

pub mod autostart;
pub mod fg;
#[cfg(target_os = "linux")]
mod fg_x11;
pub mod instance;
pub mod proctree;
pub mod shell;

pub use autostart::{RUN_KEY, RUN_VALUE, Repoint, RunEntry, autostart_command, needs_repoint};
pub use fg::{
    FgProbe, FgReport, FgSource, HEARTBEAT, POLL_INTERVAL, QUNS_FULLSCREEN, Rect, SHELL_CLASSES,
    TRANSIENT_CLASSES, Win32Fg, fullscreen_covers, is_shell_class, is_transient_class, probe,
};
pub use instance::{
    Instance, InstanceGuard, MUTEX_NAME, ShowWaiter, acquire, show_event_name, signal_show,
};
pub use proctree::{
    ProcEntry, descendants, kill_child_tree, kill_order, kill_pid, kill_tree, process_table,
};
pub use shell::{
    CORNER_ROUND, CORNER_ROUND_SMALL, DWMWA_WINDOW_CORNER_PREFERENCE, TOAST_APP_ID, TOAST_MSG_MAX,
    TOAST_TITLE_MAX, append_ip_change, clip_text, copy_text, corner_pref, ip_log_line, ip_log_path,
    is_web_url, open_path, open_url, parse_hwnd, round_corners, toast, toast_texts,
};
