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
/// `None` = the OS refused that object (fail open); never a 0 sentinel.
#[derive(Debug)]
pub struct InstanceGuard {
    _mutex: Option<sys::Owned>,
    event: Option<sys::Owned>,
    show: String,
}

impl Drop for InstanceGuard {
    /// Remove our show endpoint so a later `signal_show` is refused at once
    /// (on unix a closed listener alone is not reliable: a forked child can
    /// briefly inherit it).
    fn drop(&mut self) {
        if self.event.is_some() {
            sys::remove_event(&self.show);
        }
    }
}

impl InstanceGuard {
    /// A waiter for show requests, for a background thread. It holds its own
    /// handle to the event, so it outlives nothing it must not.
    pub fn waiter(&self) -> Option<ShowWaiter> {
        self.event
            .as_ref()
            .and_then(sys::Owned::dup)
            .map(|event| ShowWaiter { event })
    }
}

/// Blocks until a second instance asks us to show.
#[derive(Debug)]
pub struct ShowWaiter {
    event: sys::Owned,
}

impl ShowWaiter {
    /// `true` when signalled within `timeout` (`None` = wait forever).
    pub fn wait(&self, timeout: Option<std::time::Duration>) -> bool {
        self.event.wait(timeout)
    }
}

/// Outcome of taking the OS lock.
pub(crate) enum Lock {
    Held(sys::Owned),
    /// Another process holds it.
    Busy,
    /// The OS refused; run anyway.
    Failed,
}

/// Take the single-instance lock `name` (normally [`MUTEX_NAME`]).
/// Fails open: if the OS refuses the mutex we run as `First` with no
/// guard handles, so a broken lock never stops the widget starting.
pub fn acquire(name: &str) -> Instance {
    match sys::create_mutex(name) {
        Lock::Busy => Instance::Second,
        Lock::Held(m) => Instance::First(guard(Some(m), name)),
        Lock::Failed => Instance::First(guard(None, name)),
    }
}

fn guard(mutex: Option<sys::Owned>, name: &str) -> InstanceGuard {
    let show = show_event_name(name);
    InstanceGuard {
        _mutex: mutex,
        event: sys::create_event(&show),
        show,
    }
}

/// From the second instance: ask the first to show. `false` if no first
/// instance is listening.
pub fn signal_show(name: &str) -> bool {
    sys::signal(&show_event_name(name))
}

#[cfg(windows)]
mod sys {
    use super::Lock;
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

    /// A live, non-null kernel handle, closed exactly once on drop.
    /// Stored as `isize` so it is `Send`.
    #[derive(Debug)]
    pub struct Owned(isize);

    impl Owned {
        fn new(h: HANDLE) -> Option<Self> {
            (!h.0.is_null()).then_some(Self(h.0 as isize))
        }
        fn raw(&self) -> HANDLE {
            HANDLE(self.0 as *mut c_void)
        }
        pub fn dup(&self) -> Option<Owned> {
            let mut out = HANDLE::default();
            // SAFETY: duplicating our own live handle within our own process.
            unsafe {
                let me = GetCurrentProcess();
                DuplicateHandle(
                    me,
                    self.raw(),
                    me,
                    &mut out,
                    0,
                    false,
                    DUPLICATE_SAME_ACCESS,
                )
                .ok()?;
            }
            Owned::new(out)
        }
        pub fn wait(&self, timeout: Option<Duration>) -> bool {
            let ms = timeout.map_or(INFINITE, |t| {
                u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1)
            });
            // SAFETY: waiting on a handle this value owns.
            unsafe { WaitForSingleObject(self.raw(), ms) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle is closed exactly once, here.
            let _ = unsafe { CloseHandle(self.raw()) };
        }
    }

    pub fn create_mutex(name: &str) -> Lock {
        let wname = HSTRING::from(name);
        // SAFETY: `wname` is a live local; GetLastError is read immediately
        // after the call, before anything else can overwrite it.
        let (r, last) = unsafe {
            let r = CreateMutexW(None, false, &wname);
            (r, GetLastError())
        };
        match r.ok().and_then(Owned::new) {
            Some(_) if last == ERROR_ALREADY_EXISTS => Lock::Busy,
            Some(m) => Lock::Held(m),
            None => Lock::Failed,
        }
    }
    pub fn create_event(name: &str) -> Option<Owned> {
        let wname = HSTRING::from(name);
        // SAFETY: auto-reset, initially unsignalled.
        unsafe { CreateEventW(None, false, false, &wname) }
            .ok()
            .and_then(Owned::new)
    }
    /// Kernel events vanish with their last handle; nothing to unlink.
    pub fn remove_event(_: &str) {}
    pub fn signal(name: &str) -> bool {
        let wname = HSTRING::from(name);
        // SAFETY: open → set on a handle we own; closed by `Owned::drop`.
        unsafe {
            let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, &wname) else {
                return false;
            };
            let Some(e) = Owned::new(e) else {
                return false;
            };
            SetEvent(e.raw()).is_ok()
        }
    }
}

#[cfg(unix)]
mod sys {
    //! Lock file + `flock(LOCK_EX|LOCK_NB)` in `XDG_RUNTIME_DIR`, else a
    //! per-user 0700 dir under the temp dir; a unix socket next to it carries
    //! the "show" signal. The kernel drops the flock when the process dies,
    //! so a crash never wedges it.
    use super::Lock;
    use std::io::Write;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// Owned descriptor; closed on drop (fd 0 is a legal value).
    #[derive(Debug)]
    pub struct Owned(OwnedFd);

    impl Owned {
        pub fn dup(&self) -> Option<Owned> {
            self.0.try_clone().ok().map(Owned)
        }

        pub fn wait(&self, timeout: Option<Duration>) -> bool {
            let ms = timeout.map_or(-1, |t| i32::try_from(t.as_millis()).unwrap_or(i32::MAX));
            let fd = self.0.as_raw_fd();
            let mut p = libc::pollfd {
                fd,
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
                let c = unsafe { libc::accept(fd, std::ptr::null_mut(), std::ptr::null_mut()) };
                if c < 0 {
                    break;
                }
                got = true;
                // SAFETY: `c` is a fresh descriptor we own; closed once.
                unsafe { libc::close(c) };
            }
            got
        }
    }

    #[cfg(test)]
    thread_local! {
        pub static DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    /// A directory only `uid` can use: create it 0700, or accept an existing
    /// one only if it is a real dir (not a symlink), owned by `uid`, with no
    /// group/other permission bits. `None` = unusable (fail open upstream).
    pub fn private_dir(base: &Path, uid: u32) -> Option<PathBuf> {
        let d = base.join(format!("net-watch-{uid}"));
        let _ = std::fs::DirBuilder::new().mode(0o700).create(&d);
        let m = std::fs::symlink_metadata(&d).ok()?;
        (m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0).then_some(d)
    }

    fn dir() -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(d) = DIR.with(|d| d.borrow().clone()) {
            return Some(d);
        }
        if let Some(p) = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir())
        {
            return Some(p);
        }
        // SAFETY: geteuid takes no arguments and cannot fail.
        let uid = unsafe { libc::geteuid() };
        private_dir(&std::env::temp_dir(), uid)
    }

    fn stem(name: &str) -> String {
        let s: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        format!("net-watch-{}", s.trim_matches('_'))
    }

    /// Short, stable socket file name. macOS caps `sun_path` at 104 bytes and
    /// its temp dir alone is ~50, so the readable stem would overflow `bind`.
    pub fn sock_name(name: &str) -> String {
        // FNV-1a 32-bit: deterministic across processes (unlike std's hasher).
        let h = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
        format!("nw-{h:08x}.sock")
    }

    fn sock_path(name: &str) -> Option<PathBuf> {
        Some(dir()?.join(sock_name(name)))
    }

    pub fn create_mutex(name: &str) -> Lock {
        let Some(d) = dir() else {
            return Lock::Failed;
        };
        let Ok(f) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(d.join(format!("{}.lock", stem(name))))
        else {
            return Lock::Failed;
        };
        // SAFETY: the fd is live for the call (owned by `f`).
        let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Lock::Held(Owned(f.into()));
        }
        if std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK) {
            Lock::Busy
        } else {
            Lock::Failed
        }
    }

    /// Bind the show socket (we hold the lock, so a leftover file is stale).
    pub fn create_event(name: &str) -> Option<Owned> {
        let p = sock_path(name)?;
        let _ = std::fs::remove_file(&p);
        match UnixListener::bind(&p).and_then(|l| l.set_nonblocking(true).map(|()| l)) {
            Ok(l) => Some(Owned(l.into())),
            Err(e) => {
                log::debug!("show socket unavailable: {e}");
                None
            }
        }
    }

    /// Unlink our socket file (we own it: we bound it under the lock).
    pub fn remove_event(name: &str) {
        if let Some(p) = sock_path(name) {
            let _ = std::fs::remove_file(p);
        }
    }

    pub fn signal(name: &str) -> bool {
        sock_path(name).is_some_and(|p| {
            UnixStream::connect(p)
                .and_then(|mut s| s.write_all(b"show\n"))
                .is_ok()
        })
    }
}

#[cfg(not(any(windows, unix)))]
mod sys {
    use super::Lock;
    use std::time::Duration;
    #[derive(Debug)]
    pub struct Owned;
    impl Owned {
        pub fn dup(&self) -> Option<Owned> {
            None
        }
        pub fn wait(&self, t: Option<Duration>) -> bool {
            if let Some(t) = t {
                std::thread::sleep(t);
            }
            false
        }
    }
    pub fn create_mutex(_: &str) -> Lock {
        Lock::Failed
    }
    pub fn create_event(_: &str) -> Option<Owned> {
        None
    }
    pub fn remove_event(_: &str) {}
    pub fn signal(_: &str) -> bool {
        false
    }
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
        // A child forked by a parallel test holds the flock until it execs.
        let again = (0..200).any(|_| {
            matches!(acquire(name), Instance::First(_))
                || (std::thread::sleep(Duration::from_millis(10)), false).1
        });
        assert!(again, "lock released after drop");
    }

    /// macOS `sun_path` is 104 bytes: the socket name must stay short and stable.
    #[cfg(unix)]
    #[test]
    fn unix_sock_name_is_short_and_stable() {
        let a = sys::sock_name(&show_event_name(MUTEX_NAME));
        assert_eq!(a, sys::sock_name(&show_event_name(MUTEX_NAME)));
        assert_ne!(a, sys::sock_name("other"));
        assert_eq!(a.len(), "nw-00000000.sock".len());
    }

    /// #14: without XDG_RUNTIME_DIR the fallback is a per-user 0700 dir.
    #[cfg(unix)]
    #[test]
    fn unix_private_dir_is_0700_and_rejects_loose_or_foreign() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = tempfile::tempdir().unwrap();
        // SAFETY: geteuid takes no arguments and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let d = sys::private_dir(base.path(), uid).expect("created");
        assert_eq!(std::fs::metadata(&d).unwrap().mode() & 0o777, 0o700);
        // Pre-existing world-accessible dir (attacker pre-created): refused.
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(sys::private_dir(base.path(), uid).is_none());
        // A dir named for another uid is not owned by us: refused.
        if uid != 0 {
            assert!(sys::private_dir(base.path(), uid.wrapping_add(1)).is_none());
        }
    }

    /// #13: a guard with no OS objects (fail-open) is still valid, and the
    /// fields are `Option<owned>` — there is no 0 sentinel left to mis-handle.
    #[test]
    fn guard_without_objects_has_no_waiter() {
        let g = InstanceGuard {
            _mutex: None,
            event: None,
            show: String::new(),
        };
        assert!(g.waiter().is_none());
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
