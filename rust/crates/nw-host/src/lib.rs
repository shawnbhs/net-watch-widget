//! nw-host: the headless engine host = sidecar `main()` + `handle()` +
//! Electron main's command gate, in-process.
//! Owner: W4-HOST (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! * `start` emits `hello` (pid, refresh=3), starts nw-engine-ai (which emits
//!   the cached `ai` reading), nw-engine-net, nw-billing, then emits `ready`
//!   (sidecar.py:2635-2645).
//! * Every UI command goes through `nw_shelllogic::cmd::dispatch` (Electron
//!   main validation, F4 §3.3) then the sidecar `handle` rules (non-object ->
//!   error, unknown verb -> `error where=stdin err="unknown command: X"`,
//!   `quit` -> stop). Every engine message is mirrored to billing `observe`
//!   and errors are written to the day log (F4 §7).
//! * `HostOptions::fake = true`: no real engines; a fake engine emits the
//!   nw-ui-state fixture messages on a timer (for app smoke runs and
//!   screenshots) and answers commands with plausible fake replies.

use nw_bus::UiSide;

pub struct HostOptions {
    pub cfg: nw_core::Config,
    pub fake: bool,
}

pub struct Host {
    pub ui: UiSide,
    quit: std::sync::atomic::AtomicBool,
}

impl Host {
    /// Stop engines (sets `shared.stop`), join with a bounded wait.
    pub fn shutdown(self) {}
    /// True once a `quit` command was processed (the app then exits).
    pub fn quit_requested(&self) -> bool {
        self.quit.load(std::sync::atomic::Ordering::Relaxed)
    }
}

pub fn start(opts: HostOptions) -> Host {
    let _ = opts;
    let (_e, ui) = nw_bus::pair(None);
    Host {
        ui,
        quit: std::sync::atomic::AtomicBool::new(false),
    }
}

/// Same as `start` but with a waker run after every engine message (the app
/// uses it to schedule a GPUI refresh).
pub fn start_with_wake(opts: HostOptions, wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> Host {
    let _ = wake;
    start(opts)
}
