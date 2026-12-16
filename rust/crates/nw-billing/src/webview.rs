//! The web-view seam. billing.js drove Electron `BrowserWindow`s; the Rust
//! build will drive `wry` (WebView2) here once it is a workspace dependency
//! (TASKS.md Decisions Q1). Until then [`RefusingLauncher`] refuses, and the
//! gate in front of it is closed anyway.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::providers::{Kind, Provider};

/// What a launcher needs for one account (billing.js:188-228).
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    pub provider: &'static Provider,
    /// `persist:nw-billing-<provider>-<hash24>`.
    pub partition: String,
    /// Per-account isolated WebView2 user-data folder.
    pub data_dir: PathBuf,
    /// billing.js:222 window title.
    pub title: String,
}

/// One open sign-in window (billing.js `BrowserWindow`).
///
/// A real implementation MUST, per billing.js:188-211: deny every permission,
/// download, popup and `<webview>`; stop any navigation/redirect/frame
/// navigation for which `providers::navigation_allowed` is false; no preload,
/// no devtools, no page-provided scripts; run collectors only from
/// `collect(kind)` in an isolated world (`ISOLATED_WORLD`).
pub trait WebView: Send + Sync {
    /// `webContents.getURL()`.
    fn url(&self) -> String;
    fn is_destroyed(&self) -> bool;
    fn destroy(&self);
    /// `loadURL`; false = load failed.
    fn load(&self, url: &str) -> bool;
    /// Run the fixed collector for `kind` with a `COLLECT_TIMEOUT_MS` race;
    /// `None` = failed or timed out.
    fn collect(&self, kind: Kind) -> Option<Value>;
}

/// Creates hardened web views.
pub trait Launcher: Send + Sync {
    /// `harden` + `setProxy({mode:'direct'})` (billing.js:218-219);
    /// false = direct transport unavailable.
    fn prepare(&self, spec: &LaunchSpec) -> bool;
    /// `new BrowserWindow(...)` + `guardContents`; `None` = failed.
    fn create(&self, spec: &LaunchSpec) -> Option<Arc<dyn WebView>>;
}

/// The only launcher this build ships: `wry` is not a dependency yet, so it
/// can never prove a direct transport and never creates a window.
pub struct RefusingLauncher;

impl Launcher for RefusingLauncher {
    fn prepare(&self, _spec: &LaunchSpec) -> bool {
        false
    }
    fn create(&self, _spec: &LaunchSpec) -> Option<Arc<dyn WebView>> {
        None
    }
}
