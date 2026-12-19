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

#[cfg(unix)]
mod sys {
    //! Lock file + `flock(LOCK_EX|LOCK_NB)` in `XDG_RUNTIME_DIR` (else the
    //! temp dir); a unix socket next to it carries the "show" signal. The
    //! guard's `mutex` is the lock fd and `event` the listener fd, so the
    //! shared `InstanceGuard`/`ShowWaiter` code is unchanged. The kernel
    //! drops the flock when the process dies, so a crash never wedges it.
    use std::io::Write;
    use std::os::fd::IntoRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::time::Duration;

    #[cfg(test)]
    thread_local! {
        pub static DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    fn dir() -> PathBuf {
        #[cfg(test)]
        if let Some(d) = DIR.with(|d| d.borrow().clone()) {
            return d;
        }
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir())
            .unwrap_or_else(std::env::temp_dir)
    }

    fn stem(name: &str) -> String {
        let s: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        format!("net-watch-{}", s.trim_matches('_'))
    }

    fn sock_path(name: &str) -> PathBuf {
        dir().join(format!("{}.sock", stem(name)))
    }

    /// `(fd, already_held_elsewhere)`; `None` = could not lock (fail open).
    pub fn create_mutex(name: &str) -> Option<(isize, bool)> {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir().join(format!("{}.lock", stem(name))))
            .ok()?;
        let fd = f.into_raw_fd();
        // SAFETY: `fd` is a live descriptor we own.
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Some((fd as isize, false));
        }
        let busy = std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK);
        close(fd as isize);
        busy.then_some((-1, true))
    }

    /// Bind the show socket (we hold the lock, so a leftover file is stale).
    pub fn create_event(name: &str) -> isize {
        let p = sock_path(name);
        let _ = std::fs::remove_file(&p);
        match UnixListener::bind(&p).and_then(|l| l.set_nonblocking(true).map(|()| l)) {
            Ok(l) => l.into_raw_fd() as isize,
            Err(e) => {
                log::debug!("show socket unavailable: {e}");
                0
            }
        }
    }

    pub fn signal(name: &str) -> bool {
        UnixStream::connect(sock_path(name))
            .and_then(|mut s| s.write_all(b"show\n"))
            .is_ok()
    }

    pub fn dup(v: isize) -> Option<isize> {
        if v <= 0 {
            return None;
        }
        // SAFETY: duplicating a descriptor this process owns.
        let n = unsafe { libc::fcntl(v as i32, libc::F_DUPFD_CLOEXEC, 0) };
        (n >= 0).then_some(n as isize)
    }

    pub fn wait(v: isize, timeout: Option<Duration>) -> bool {
        if v <= 0 {
            if let Some(t) = timeout {
                std::thread::sleep(t);
            }
            return false;
        }
        let ms = timeout.map_or(-1, |t| i32::try_from(t.as_millis()).unwrap_or(i32::MAX));
        let mut p = libc::pollfd {
            fd: v as i32,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd that lives across the call.
        let rc = unsafe { libc::poll(&mut p, 1, ms) };
        if rc <= 0 || p.revents & libc::POLLIN == 0 {
            return false;
        }
        // Drain every pending connection (non-blocking listener).
        let mut got = false;
        loop {
            // SAFETY: accept on our listener fd; null addr out-params are allowed.
            let c = unsafe { libc::accept(v as i32, std::ptr::null_mut(), std::ptr::null_mut()) };
            if c < 0 {
                break;
            }
            got = true;
            close(c as isize);
        }
        got
    }

    pub fn close(v: isize) {
        if v > 0 {
            // SAFETY: each descriptor is closed exactly once, by its owner.
            unsafe { libc::close(v as i32) };
        }
    }
}

#[cfg(not(any(windows, unix)))]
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

    #[cfg(unix)]
    #[test]
    fn unix_second_instance_signals_first() {
        let d = tempfile::tempdir().unwrap();
        sys::DIR.with(|c| *c.borrow_mut() = Some(d.path().to_path_buf()));
        let name = "Local\\NetWatchWidget_RS_test";
        assert!(!signal_show(name), "no listener yet");
        let Instance::First(guard) = acquire(name) else {
            panic!("first acquire must win")
        };
        assert!(matches!(acquire(name), Instance::Second));
        let w = guard.waiter().expect("waiter");
        assert!(!w.wait(Some(Duration::from_millis(10))));
        assert!(signal_show(name));
        assert!(w.wait(Some(Duration::from_secs(5))), "first woke up");
        drop(w);
        drop(guard);
        assert!(!signal_show(name), "stale socket refuses");
        assert!(matches!(acquire(name), Instance::First(_)));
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
