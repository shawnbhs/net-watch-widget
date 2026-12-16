//! Single instance. Replaces Electron `requestSingleInstanceLock` +
//! `second-instance → win.show()` (main.js:1856-1859).
//!
//! A named mutex `Local\NetWatchWidget_RS` (a different name from Electron's
//! lock, so the Rust build can run beside the Electron one). A second
//! instance sets the auto-reset event `<mutex>_show` and exits; the first
//! waits on it via [`ShowWaiter`] and shows its window.

/// F4-shell §5/§9.
pub const MUTEX_NAME: &str = r"Local\NetWatchWidget_RS";

/// Name of the "show yourself" event paired with a mutex name.
pub fn show_event_name(mutex: &str) -> String {
    format!("{mutex}_show")
}

/// Result of [`acquire`].
#[derive(Debug)]
pub enum Instance {
    /// We are the first instance; keep the guard alive for the process lifetime.
    First(InstanceGuard),
    /// Another instance holds the mutex.
    Second,
}

/// Owns the mutex and the show event; both are closed on drop.
/// Handles are stored as `isize` so the guard is `Send`.
#[derive(Debug)]
pub struct InstanceGuard {
    mutex: isize,
    event: isize,
}

impl InstanceGuard {
    /// A waiter for show requests, for a background thread. It holds its own
    /// handle to the event, so it outlives nothing it must not.
    pub fn waiter(&self) -> Option<ShowWaiter> {
        sys::dup(self.event).map(|h| ShowWaiter { event: h })
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        sys::close(self.event);
        sys::close(self.mutex);
    }
}

/// Blocks until a second instance asks us to show.
#[derive(Debug)]
pub struct ShowWaiter {
    event: isize,
}

impl ShowWaiter {
    /// `true` when signalled within `timeout` (`None` = wait forever).
    pub fn wait(&self, timeout: Option<std::time::Duration>) -> bool {
        sys::wait(self.event, timeout)
    }
}

impl Drop for ShowWaiter {
    fn drop(&mut self) {
        sys::close(self.event);
    }
}

/// Take the single-instance lock `name` (normally [`MUTEX_NAME`]).
/// Fails open: if the OS refuses the mutex we run as `First` with no
/// guard handles, so a broken lock never stops the widget starting.
pub fn acquire(name: &str) -> Instance {
    match sys::create_mutex(name) {
        Some((m, true)) => {
            sys::close(m);
            Instance::Second
        }
        Some((m, false)) => Instance::First(InstanceGuard {
            mutex: m,
            event: sys::create_event(&show_event_name(name)),
        }),
        None => Instance::First(InstanceGuard {
            mutex: 0,
            event: sys::create_event(&show_event_name(name)),
        }),
    }
}

/// From the second instance: ask the first to show. `false` if no first
/// instance is listening.
pub fn signal_show(name: &str) -> bool {
    sys::signal(&show_event_name(name))
}

#[cfg(windows)]
mod sys {
    use core::ffi::c_void;
    use std::time::Duration;
    use windows::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ALREADY_EXISTS, GetLastError,
        HANDLE, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW,
        SetEvent, WaitForSingleObject,
    };
    use windows::core::HSTRING;

    fn h(v: isize) -> HANDLE {
        HANDLE(v as *mut c_void)
    }

    /// `(handle, already_existed)`.
    pub fn create_mutex(name: &str) -> Option<(isize, bool)> {
        // SAFETY: name is a live HSTRING; GetLastError read immediately after.
        unsafe {
            let m = CreateMutexW(None, false, &HSTRING::from(name)).ok()?;
            Some((m.0 as isize, GetLastError() == ERROR_ALREADY_EXISTS))
        }
    }
    pub fn create_event(name: &str) -> isize {
        // SAFETY: auto-reset, initially unsignalled; failure yields 0.
        unsafe { CreateEventW(None, false, false, &HSTRING::from(name)) }
            .map_or(0, |e| e.0 as isize)
    }
    pub fn signal(name: &str) -> bool {
        // SAFETY: open → set → close on a handle we own.
        unsafe {
            let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)) else {
                return false;
            };
            let ok = SetEvent(e).is_ok();
            let _ = CloseHandle(e);
            ok
        }
    }
    pub fn dup(v: isize) -> Option<isize> {
        if v == 0 {
            return None;
        }
        let mut out = HANDLE::default();
        // SAFETY: duplicating our own live handle within our own process.
        unsafe {
            let me = GetCurrentProcess();
            DuplicateHandle(me, h(v), me, &mut out, 0, false, DUPLICATE_SAME_ACCESS).ok()?;
        }
        Some(out.0 as isize)
    }
    pub fn wait(v: isize, timeout: Option<Duration>) -> bool {
        if v == 0 {
            if let Some(t) = timeout {
                std::thread::sleep(t);
            }
            return false;
        }
        let ms = timeout.map_or(INFINITE, |t| {
            u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1)
        });
        // SAFETY: waiting on a handle owned by the caller.
        unsafe { WaitForSingleObject(h(v), ms) == WAIT_OBJECT_0 }
    }
    pub fn close(v: isize) {
        if v != 0 {
            // SAFETY: each handle is closed exactly once, by its owner's Drop.
            let _ = unsafe { CloseHandle(h(v)) };
        }
    }
}

#[cfg(not(windows))]
mod sys {
    use std::time::Duration;
    pub fn create_mutex(_: &str) -> Option<(isize, bool)> {
        None
    }
    pub fn create_event(_: &str) -> isize {
        0
    }
    pub fn signal(_: &str) -> bool {
        false
    }
    pub fn dup(_: isize) -> Option<isize> {
        None
    }
    pub fn wait(_: isize, t: Option<Duration>) -> bool {
        if let Some(t) = t {
            std::thread::sleep(t);
        }
        false
    }
    pub fn close(_: isize) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn names() {
        assert_eq!(MUTEX_NAME, "Local\\NetWatchWidget_RS");
        assert_eq!(show_event_name(MUTEX_NAME), "Local\\NetWatchWidget_RS_show");
    }

    /// Uses a per-test unique name, never the real lock.
    #[cfg(windows)]
    #[test]
    fn second_instance_signals_first() {
        let name = format!("Local\\NetWatchWidget_RS_test_{}", std::process::id());
        let Instance::First(guard) = acquire(&name) else {
            panic!("first acquire must win")
        };
        assert!(matches!(acquire(&name), Instance::Second));
        let w = guard.waiter().expect("waiter");
        assert!(
            !w.wait(Some(Duration::from_millis(10))),
            "nothing signalled yet"
        );
        let t = std::thread::spawn(move || w.wait(Some(Duration::from_secs(5))));
        assert!(signal_show(&name));
        assert!(t.join().unwrap(), "first instance woke up");
        drop(guard);
        // Released: the next acquire wins again, and nobody is listening.
        assert!(!signal_show(&name));
        assert!(matches!(acquire(&name), Instance::First(_)));
    }
}
