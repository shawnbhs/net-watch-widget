//! Re-entrancy-safe deferred window calls.
//!
//! Win32 `SetWindowPos`/`ShowWindow` called on the window's own thread send
//! `WM_WINDOWPOSCHANGED` etc. synchronously into gpui's wndproc, which then
//! re-borrows the App `RefCell` the caller already holds. `SWP_ASYNCWINDOWPOS`
//! does not help on the owning thread (it only affects cross-thread calls).
//! So these ops run on a worker thread: the cross-thread call blocks the worker
//! until the UI thread next pumps messages, i.e. outside any App borrow.
//! Ops are queued per call order; a newer op of the same kind for the same
//! hwnd replaces the older one (latest wins, moved to the back of the queue).

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use nw_shelllogic::geometry::Rect;

use crate::Hwnd;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Op {
    Rect(Hwnd, Rect),
    Show(Hwnd, bool),
    Topmost(Hwnd),
    ClickThrough(Hwnd, bool),
    /// Widget style + rounded corners (its `SWP_FRAMECHANGED` re-enters the wndproc).
    Style(Hwnd),
}

impl Op {
    fn same_slot(&self, o: &Op) -> bool {
        use Op::*;
        match (self, o) {
            (Rect(a, _), Rect(b, _))
            | (Show(a, _), Show(b, _))
            | (Topmost(a), Topmost(b))
            | (ClickThrough(a, _), ClickThrough(b, _))
            | (Style(a), Style(b)) => a == b,
            _ => false,
        }
    }
}

/// Where drained ops go (real Win32 in production, a recorder in tests).
pub(crate) trait Sink: Send + 'static {
    fn apply(&mut self, op: Op);
}

pub(crate) struct RealSink;

impl Sink for RealSink {
    fn apply(&mut self, op: Op) {
        match op {
            Op::Rect(h, r) => {
                crate::set_rect(h, r);
            }
            Op::Show(h, on) => crate::sys::show(h, on),
            Op::Topmost(h) => {
                crate::reassert_topmost(h);
            }
            Op::ClickThrough(h, on) => {
                crate::set_click_through(h, on);
            }
            Op::Style(h) => {
                crate::apply_widget_style(h);
                crate::rounded_corners(h, true);
            }
        }
    }
}

/// Pending-op queue with coalescing.
#[derive(Default)]
pub(crate) struct Queue {
    ops: VecDeque<Op>,
}

impl Queue {
    pub(crate) fn push(&mut self, op: Op) {
        self.ops.retain(|o| !o.same_slot(&op));
        self.ops.push_back(op);
    }
    pub(crate) fn drain(&mut self) -> Vec<Op> {
        self.ops.drain(..).collect()
    }
}

type Shared = Arc<(Mutex<(Queue, bool)>, Condvar)>;

pub(crate) struct Worker {
    shared: Shared,
}

impl Worker {
    pub(crate) fn spawn(mut sink: impl Sink) -> Option<Self> {
        let shared: Shared = Arc::new((Mutex::new((Queue::default(), false)), Condvar::new()));
        let s2 = shared.clone();
        std::thread::Builder::new()
            .name("nw-winctl-deferred".into())
            .spawn(move || {
                let (m, cv) = &*s2;
                loop {
                    let batch = {
                        let Ok(mut g) = m.lock() else { return };
                        while g.0.ops.is_empty() {
                            if g.1 {
                                return;
                            }
                            g = match cv.wait(g) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        g.0.drain()
                    };
                    for op in batch {
                        sink.apply(op);
                    }
                }
            })
            .ok()?;
        Some(Self { shared })
    }
    pub(crate) fn post(&self, op: Op) {
        let (m, cv) = &*self.shared;
        if let Ok(mut g) = m.lock() {
            g.0.push(op);
            cv.notify_one();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let (m, cv) = &*self.shared;
        if let Ok(mut g) = m.lock() {
            g.1 = true;
            cv.notify_all();
        }
    }
}

pub(crate) fn global() -> Option<&'static Worker> {
    static W: OnceLock<Option<Worker>> = OnceLock::new();
    W.get_or_init(|| Worker::spawn(RealSink)).as_ref()
}
