//! Route / interface change watcher (wave 6 contract C-ROUTE).
//!
//! Windows: `NotifyRouteChange2` + `NotifyIpInterfaceChange` (AF_UNSPEC).
//! Linux: netlink `RTMGRP_LINK | RTMGRP_IPV4_ROUTE` socket thread.
//! Other targets: `None`. Bursts collapse into ONE callback (150 ms quiet).

use std::sync::Arc;
#[cfg(any(windows, target_os = "linux", test))]
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(any(windows, target_os = "linux", test))]
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

/// Quiet period that must pass after the last event before `on_change` fires.
pub const ROUTE_DEBOUNCE: Duration = Duration::from_millis(150);

type Callback = Arc<dyn Fn() + Send + Sync>;

/// Collapse bursts of `()` on `rx` into one `on_change` call after `window`
/// of quiet. Ends when every sender is dropped. A panicking callback is
/// contained.
#[cfg(any(windows, target_os = "linux", test))]
fn debounce_loop(rx: Receiver<()>, window: Duration, on_change: Callback) {
    while rx.recv().is_ok() {
        loop {
            match rx.recv_timeout(window) {
                Ok(()) => continue,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let cb = on_change.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || cb()));
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn spawn_debouncer(window: Duration, on_change: Callback) -> Option<(Sender<()>, JoinHandle<()>)> {
    let (tx, rx) = crossbeam_channel::unbounded();
    let h = thread::Builder::new()
        .name("nw-route-debounce".into())
        .spawn(move || debounce_loop(rx, window, on_change))
        .ok()?;
    Some((tx, h))
}

/// Keeps the OS registrations alive; unregisters on drop.
pub struct RouteWatch {
    inner: Option<imp::Inner>,
}

impl Drop for RouteWatch {
    fn drop(&mut self) {
        if let Some(i) = self.inner.take() {
            i.stop();
        }
    }
}

/// Start watching route/interface changes. `None` when unsupported or the
/// OS refused the registration.
pub fn watch_route_changes(on_change: Arc<dyn Fn() + Send + Sync>) -> Option<RouteWatch> {
    watch_with_window(on_change, ROUTE_DEBOUNCE)
}

fn watch_with_window(on_change: Callback, window: Duration) -> Option<RouteWatch> {
    imp::start(on_change, window).map(|inner| RouteWatch { inner: Some(inner) })
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
    use windows::Win32::NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
        NotifyIpInterfaceChange, NotifyRouteChange2,
    };
    use windows::Win32::Networking::WinSock::AF_UNSPEC;

    pub(super) struct Inner {
        route: HANDLE,
        iface: HANDLE,
        /// Raw `Box<Sender<()>>`; freed in `stop` AFTER both cancels return
        /// (CancelMibChangeNotify2 waits for in-flight callbacks).
        ctx: *mut Sender<()>,
        worker: Option<JoinHandle<()>>,
    }

    // SAFETY: HANDLEs are opaque tokens usable from any thread; `ctx` is only
    // dereferenced by the OS callbacks (Sender is Sync) and freed in `stop`.
    unsafe impl Send for Inner {}

    fn fire(ctx: *const core::ffi::c_void) {
        if ctx.is_null() {
            return;
        }
        // SAFETY: ctx is the live Box<Sender> leaked in `start`; it is freed
        // only after the notifications are cancelled.
        let tx = unsafe { &*ctx.cast::<Sender<()>>() };
        let _ = tx.send(());
    }

    unsafe extern "system" fn on_route(
        ctx: *const core::ffi::c_void,
        _row: *const MIB_IPFORWARD_ROW2,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        // `send` on an unbounded channel does not panic.
        fire(ctx);
    }

    unsafe extern "system" fn on_iface(
        ctx: *const core::ffi::c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        fire(ctx);
    }

    pub(super) fn start(on_change: Callback, window: Duration) -> Option<Inner> {
        let (tx, worker) = spawn_debouncer(window, on_change)?;
        let ctx = Box::into_raw(Box::new(tx));
        let mut route = HANDLE::default();
        let mut iface = HANDLE::default();
        // SAFETY: `ctx` stays valid until `stop`; `route` is a valid out ptr.
        let rc =
            unsafe { NotifyRouteChange2(AF_UNSPEC, Some(on_route), ctx.cast(), 0, &mut route) };
        let mut ok = rc == ERROR_SUCCESS;
        let mut iface_ok = false;
        if ok {
            // SAFETY: same as above for the interface registration.
            let rc2 = unsafe {
                NotifyIpInterfaceChange(AF_UNSPEC, Some(on_iface), Some(ctx.cast()), 0, &mut iface)
            };
            iface_ok = rc2 == ERROR_SUCCESS;
            ok = iface_ok;
        }
        let inner = Inner {
            route: if rc == ERROR_SUCCESS {
                route
            } else {
                HANDLE::default()
            },
            iface: if iface_ok { iface } else { HANDLE::default() },
            ctx,
            worker: Some(worker),
        };
        if ok {
            Some(inner)
        } else {
            inner.stop();
            None
        }
    }

    impl Inner {
        pub(super) fn stop(mut self) {
            for h in [self.route, self.iface] {
                if !h.is_invalid() {
                    // SAFETY: handle came from a successful Notify* call and
                    // is cancelled exactly once; blocks until callbacks end.
                    let _ = unsafe { CancelMibChangeNotify2(h) };
                }
            }
            // SAFETY: no callback can run any more; reclaim the Box exactly
            // once. Dropping the Sender ends the debounce thread.
            drop(unsafe { Box::from_raw(self.ctx) });
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub(super) struct Inner {
        stop: Arc<AtomicBool>,
        reader: Option<JoinHandle<()>>,
        debounce: Option<JoinHandle<()>>,
    }

    struct Fd(libc::c_int);
    impl Drop for Fd {
        fn drop(&mut self) {
            // SAFETY: fd was returned by socket() and is closed once.
            unsafe { libc::close(self.0) };
        }
    }

    fn open_socket() -> Option<Fd> {
        // SAFETY: plain syscall with constant arguments.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_ROUTE,
            )
        };
        if fd < 0 {
            return None;
        }
        let fd = Fd(fd);
        // SAFETY: zeroed sockaddr_nl is a valid initial value.
        let mut sa: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        sa.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        sa.nl_groups = (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_ROUTE) as u32;
        // SAFETY: `sa` is a valid sockaddr_nl of the stated size.
        let rc = unsafe {
            libc::bind(
                fd.0,
                (&raw const sa).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return None;
        }
        let tv = libc::timeval {
            tv_sec: 0,
            tv_usec: 200_000,
        };
        // SAFETY: `tv` is a valid timeval of the stated size.
        let rc = unsafe {
            libc::setsockopt(
                fd.0,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&raw const tv).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            )
        };
        (rc == 0).then_some(fd)
    }

    pub(super) fn start(on_change: Callback, window: Duration) -> Option<Inner> {
        let fd = open_socket()?;
        let (tx, debounce) = spawn_debouncer(window, on_change)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let reader = thread::Builder::new()
            .name("nw-route-netlink".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop2.load(Ordering::Relaxed) {
                    // SAFETY: `buf` is a writable slice of the passed length.
                    let n = unsafe { libc::recv(fd.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
                    let enobufs = n < 0
                        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOBUFS);
                    if n > 0 || enobufs {
                        // ENOBUFS = overflow: changes happened, treat as event.
                        let _ = tx.send(());
                    } else if n == 0 {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Inner {
            stop,
            reader: Some(reader),
            debounce: Some(debounce),
        })
    }

    impl Inner {
        pub(super) fn stop(mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(r) = self.reader.take() {
                let _ = r.join();
            }
            if let Some(d) = self.debounce.take() {
                let _ = d.join();
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;

    pub(super) struct Inner;

    pub(super) fn start(_on_change: Callback, _window: Duration) -> Option<Inner> {
        None
    }

    impl Inner {
        pub(super) fn stop(self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn burst_fires_once() {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let cb: Callback = Arc::new(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        });
        // Burst sent back to back: a slow CI runner must not stretch the gaps
        // past the window (macOS runners fired twice with 5 ms sleeps).
        let (tx, h) = spawn_debouncer(Duration::from_millis(150), cb).unwrap();
        for _ in 0..5 {
            tx.send(()).unwrap();
        }
        thread::sleep(Duration::from_millis(600));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        tx.send(()).unwrap();
        thread::sleep(Duration::from_millis(600));
        assert_eq!(n.load(Ordering::SeqCst), 2);
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn panicking_callback_is_contained() {
        let cb: Callback = Arc::new(|| panic!("boom"));
        let (tx, h) = spawn_debouncer(Duration::from_millis(10), cb).unwrap();
        tx.send(()).unwrap();
        thread::sleep(Duration::from_millis(100));
        tx.send(()).unwrap();
        drop(tx);
        assert!(h.join().is_ok());
    }

    /// Live OS registration; needs a real network stack.
    #[test]
    #[ignore]
    fn live_register_and_drop() {
        let w = watch_route_changes(Arc::new(|| {}));
        #[cfg(any(windows, target_os = "linux"))]
        assert!(w.is_some());
        drop(w);
    }
}
