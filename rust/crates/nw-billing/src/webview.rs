//! The web-view seam. billing.js drove Electron `BrowserWindow`s; the Rust
//! build will drive `wry` (WebView2) here once it is a workspace dependency
//! (feature `webview`, `wry_view.rs`). Without it [`RefusingLauncher`] refuses, and the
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

/// billing.js:155-163 `DOM_SCRIPT` (JS template `\\s` == `\s` here).
pub const DOM_SCRIPT: &str = r#"(() => {
  const visible = (e) => e && e.getClientRects().length && getComputedStyle(e).visibility === 'visible'
  const t = (e) => (visible(e) && e.innerText || '').replace(/\s+/g, ' ').trim()
  const rows = []
  for (const dt of document.querySelectorAll('dt')) { const dd = dt.nextElementSibling; if (visible(dt) && visible(dd) && dd.tagName === 'DD') rows.push({ label: t(dt), value: t(dd) }) }
  for (const th of document.querySelectorAll('tr > th')) { const td = th.nextElementSibling; if (visible(th) && visible(td) && td.tagName === 'TD') rows.push({ label: t(th), value: t(td) }) }
  const ids = rows.filter((r) => /^(email|email address|signed in as)$/i.test(r.label.replace(/:$/, '')))
  return { identity: ids.length === 1 ? ids[0].value : '', rows: rows.slice(0, 200) }
})()"#;

/// billing.js:164-171 `CLAUDE_SCRIPT` (embeds [`DOM_SCRIPT`]).
pub fn claude_script() -> String {
    format!(
        r#"(async () => {{
  const get = async (p) => {{ const r = await fetch(p, {{ credentials: 'same-origin' }}); return r.ok ? r.json() : null }}
  const orgs = await get('/api/organizations')
  if (!Array.isArray(orgs) || orgs.length !== 1 || !/^[0-9a-f-]{{36}}$/i.test(orgs[0] && orgs[0].uuid)) return {{ identity: '', payload: null }}
  const payload = await get('/api/organizations/' + orgs[0].uuid + '/subscription_details')
  const dom = {DOM_SCRIPT}
  return {{ identity: dom.identity, payload }}
}})()"#
    )
}

/// billing.js:172 `SCRIPTS[kind]`: fixed collectors only, never page input.
pub fn script_for(kind: Kind) -> String {
    match kind {
        Kind::Dom => DOM_SCRIPT.to_owned(),
        Kind::ClaudeJson => claude_script(),
    }
}

/// The launcher used when the `webview` feature is off (or the OS has no web
/// view): never proves a direct transport and never creates a window.
pub struct RefusingLauncher;

impl Launcher for RefusingLauncher {
    fn prepare(&self, _spec: &LaunchSpec) -> bool {
        false
    }
    fn create(&self, _spec: &LaunchSpec) -> Option<Arc<dyn WebView>> {
        None
    }
}

#[cfg(test)]
mod script_tests {
    use super::*;
    #[test]
    fn collectors_are_the_fixed_scripts() {
        assert!(script_for(Kind::Dom).contains("querySelectorAll('dt')"));
        assert!(script_for(Kind::Dom).contains(r"replace(/\s+/g"));
        let c = script_for(Kind::ClaudeJson);
        assert!(c.contains("/api/organizations") && c.contains(DOM_SCRIPT));
        assert!(c.contains("{36}$/i"));
    }
}
