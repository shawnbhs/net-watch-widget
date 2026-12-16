//! nw-login — isolated per-account CLI sign-in (port of `ailogin.py`) plus
//! the sidecar's login orchestration (`sidecar.py` isolated-login block).
//!
//! Design rules carried over verbatim from ailogin.py:1-60:
//! - The sandbox is temporary, 0700, and asserted to be OUTSIDE the real
//!   home and outside the app directory before anything is written to it;
//!   the check fails closed.
//! - The launcher takes an argument list and never uses a shell.
//! - Tear-down is registered the moment the sandbox exists and also runs on
//!   `SandboxManager` drop (the `atexit` hook).
//! - Nothing here logs, prints or returns a token value.
//! - The user's existing working login is never read, written or touched.

pub mod orchestrator;
pub mod proc;
pub mod sandbox;
pub mod spec;

pub(crate) use spec::{EXIT_GRACE, REMOVE_DELAY, REMOVE_TRIES, STOP_GRACE};
pub use spec::{LOGIN_POLL, LOGIN_WAIT};
