//! nw-updater: in-app updater on Velopack (TASKS.md Q3/Q5, C15; feeds U12).
//!
//! Three layers:
//! - [`Machine::transition`]: pure, IO-free decision state machine. It is the
//!   only place that can emit [`Cmd::Download`] / [`Cmd::Apply`], and it does so
//!   only after an explicit [`Event::Accept`].
//! - [`UpdateBackend`]: the IO seam. [`VelopackBackend`] is the real one; tests
//!   use fakes.
//! - [`spawn`]: background worker thread. Checks on start and every 6 h, quiet
//!   backoff retry when offline/blocked, talks to the UI only via channels
//!   ([`UpdaterHandle`]), so the UI thread never blocks on GitHub.
//!
//! Velopack 1.2.161 API used (cargo registry copy, `src/`):
//! - `VelopackApp::build().run()` app.rs:30, app.rs:125
//! - `UpdateManager::new(source, options, locator)` manager.rs:191; fails with
//!   `Error::NotInstalled` when not installed by Setup (locator.rs:460)
//! - `check_for_updates() -> UpdateCheck` manager.rs:293, `UpdateCheck` manager.rs:157
//! - `download_updates(&info, Option<Sender<i16>>)` manager.rs:405 (delta first,
//!   falls back to the full package on delta failure: manager.rs:441-452)
//! - `apply_updates_and_restart(&info)` manager.rs:566 (calls `exit(0)`)
//! - `sources::HttpSource::new_with_options` sources/http.rs:29,
//!   `HttpOptions { TimeoutMilliseconds }` download.rs:24-29 (0 = never times out, download.rs:100)
//! - `UpdateInfo.TargetFullRelease: VelopackAsset { Version, NotesMarkdown }` manager.rs:49-70, 76-78

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

/// GitHub repo that publishes `vpk pack` output as Releases (TASKS.md Q5).
pub const REPO_URL: &str = "https://github.com/shawnbhs/net-watch-widget";
/// Check on start, then every 6 h (C15).
/// Manual fallback page (dev/portable copy, or in-app update failed).
pub const DOWNLOAD_PAGE_URL: &str = "https://github.com/shawnbhs/net-watch-widget/releases/latest";

/// Velopack channel for this OS; must equal the `vpk --channel` used in packaging.
#[cfg(target_os = "windows")]
pub const CHANNEL: &str = "win";
#[cfg(target_os = "linux")]
pub const CHANNEL: &str = "linux";
#[cfg(target_os = "macos")]
pub const CHANNEL: &str = "osx";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub const CHANNEL: &str = "linux";

pub const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Quiet time after the user pressed Later.
pub const LATER_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// First quiet retry after an offline/blocked check; doubles, capped at [`CHECK_INTERVAL`].
pub const RETRY_BASE: Duration = Duration::from_secs(2 * 60);
/// Re-test the egress gate this often while it is closed (no request is sent).
pub const GATE_RETRY: Duration = Duration::from_secs(30);
/// Feed request timeout. Generous: GitHub is slow from Iran.
pub const CHECK_TIMEOUT_MS: u64 = 90_000;
/// Per-file download timeout (velopack's timeout is global per request, download.rs:100-104).
pub const DOWNLOAD_TIMEOUT_MS: u64 = 60 * 60 * 1000;

/// Shown when the app is a dev run (not installed by the Velopack Setup).
pub const NOT_INSTALLED_NOTE: &str = "Updates are off: this copy was not installed by Setup.";
/// Shown when an accepted download is cut by the network; the offer stays.
/// Notes of a re-check made while an offer is on screen.
pub const CHECKING_NOTE: &str = "Checking for a newer version\u{2026}";
pub const NEWEST_NOTE: &str = "This is the newest version.";
pub const CHECK_FAILED_NOTE: &str = "Could not check for a newer version (no connection).";
pub const DOWNLOAD_RETRY_NOTE: &str = "Download interrupted (network). Press Accept to retry.";

// ------------------------------------------------------------ state machine

/// What the UI shows (U12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdaterState {
    Idle,
    Checking,
    UpToDate,
    Available { version: String, notes: String },
    Downloading { pct: u8 },
    ReadyToApply,
    Error { msg: String },
}

/// An update on offer: version + release notes (markdown, may be empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub notes: String,
}

/// Backend failure, already classified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Dev run / not installed via Velopack: updater stays Idle for good.
    NotInstalled(String),
    /// Offline, timeout, filtered, block page instead of JSON: retry quietly.
    Transient(String),
    /// Anything else (bad checksum, bad package): show the error line.
    Fatal(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Start, 6 h timer, backoff timer, or "check now".
    CheckDue,
    NoUpdate,
    Found(Offer),
    CheckFailed(Failure),
    /// User pressed Accept.
    Accept,
    /// User pressed Later (or dismissed the error line).
    Later,
    Progress(u8),
    Downloaded,
    DownloadFailed(Failure),
    ApplyFailed(String),
}

/// IO the worker must perform after a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Check,
    Download,
    Apply,
}

/// Transition output. `next_check: None` keeps the current deadline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub cmd: Option<Cmd>,
    pub next_check: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub state: UpdaterState,
    /// One-line message for the UI (not-installed, download retry). Not an error state.
    pub note: Option<String>,
    offer: Option<Offer>,
    fails: u32,
    installed: bool,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            state: UpdaterState::Idle,
            note: None,
            offer: None,
            fails: 0,
            installed: true,
        }
    }
}

/// Quiet retry delay after `fails` consecutive transient failures (1-based):
/// 2, 4, 8 ... min, capped at [`CHECK_INTERVAL`].
pub fn backoff(fails: u32) -> Duration {
    let mult = 1u32
        .checked_shl(fails.saturating_sub(1))
        .unwrap_or(u32::MAX);
    RETRY_BASE.saturating_mul(mult).min(CHECK_INTERVAL)
}

impl Machine {
    /// Pure transition. Unlisted (state, event) pairs are stale/no-op: state
    /// unchanged, no command. Download/Apply are only reachable through Accept.
    pub fn transition(&self, ev: &Event) -> (Machine, Step) {
        use UpdaterState as S;
        let mut m = self.clone();
        let mut step = Step::default();
        if let Event::CheckFailed(Failure::NotInstalled(msg))
        | Event::DownloadFailed(Failure::NotInstalled(msg)) = ev
        {
            m.installed = false;
            m.state = S::Idle;
            m.offer = None;
            m.note = Some(if msg.is_empty() {
                NOT_INSTALLED_NOTE.into()
            } else {
                format!("{NOT_INSTALLED_NOTE} ({msg})")
            });
            return (m, step);
        }
        match (&self.state, ev) {
            (S::Idle | S::UpToDate | S::Error { .. }, Event::CheckDue) if self.installed => {
                m.state = S::Checking;
                step.cmd = Some(Cmd::Check);
            }
            // Re-check with the offer still on screen: the card stays, so a
            // newer release replaces the old one without pressing Later.
            (S::Available { .. }, Event::CheckDue) if self.installed => {
                m.note = Some(CHECKING_NOTE.into());
                step.cmd = Some(Cmd::Check);
            }
            (S::Available { version, .. }, Event::Found(o)) => {
                m.note = (*version == o.version).then(|| NEWEST_NOTE.into());
                m.state = S::Available {
                    version: o.version.clone(),
                    notes: o.notes.clone(),
                };
                m.offer = Some(o.clone());
                m.fails = 0;
                step.next_check = Some(CHECK_INTERVAL);
            }
            (S::Available { .. }, Event::CheckFailed(_)) => {
                m.note = Some(CHECK_FAILED_NOTE.into());
                m.fails = self.fails.saturating_add(1);
                step.next_check = Some(backoff(m.fails));
            }
            // The offered release was withdrawn.
            (S::Available { .. }, Event::NoUpdate) => {
                m.state = S::UpToDate;
                m.offer = None;
                m.fails = 0;
                m.note = None;
                step.next_check = Some(CHECK_INTERVAL);
            }
            (S::Checking, Event::NoUpdate) => {
                m.state = S::UpToDate;
                m.fails = 0;
                m.note = None;
                step.next_check = Some(CHECK_INTERVAL);
            }
            (S::Checking, Event::Found(o)) => {
                m.state = S::Available {
                    version: o.version.clone(),
                    notes: o.notes.clone(),
                };
                m.offer = Some(o.clone());
                m.fails = 0;
                m.note = None;
                step.next_check = Some(CHECK_INTERVAL);
            }
            (S::Checking, Event::CheckFailed(Failure::Transient(_))) => {
                // Quiet: no error line, just retry later.
                m.state = S::Idle;
                m.fails = self.fails.saturating_add(1);
                step.next_check = Some(backoff(m.fails));
            }
            (S::Checking, Event::CheckFailed(Failure::Fatal(msg))) => {
                m.state = S::Error { msg: msg.clone() };
                m.fails = 0;
                step.next_check = Some(CHECK_INTERVAL);
            }
            (S::Available { .. }, Event::Accept) => {
                m.state = S::Downloading { pct: 0 };
                m.note = None;
                step.cmd = Some(Cmd::Download);
            }
            (S::Available { .. } | S::Error { .. }, Event::Later) => {
                m.state = S::Idle;
                m.offer = None;
                m.note = None;
                step.next_check = Some(LATER_INTERVAL);
            }
            (S::Downloading { pct }, Event::Progress(p)) => {
                m.state = S::Downloading {
                    pct: (*p).min(100).max(*pct),
                };
            }
            (S::Downloading { .. }, Event::Downloaded) => {
                m.state = S::ReadyToApply;
                step.cmd = Some(Cmd::Apply);
            }
            (S::Downloading { .. }, Event::DownloadFailed(Failure::Transient(_))) => {
                match &self.offer {
                    Some(o) => {
                        m.state = S::Available {
                            version: o.version.clone(),
                            notes: o.notes.clone(),
                        };
                        m.note = Some(DOWNLOAD_RETRY_NOTE.into());
                    }
                    None => m.state = S::Idle,
                }
            }
            (S::Downloading { .. }, Event::DownloadFailed(Failure::Fatal(msg)))
            | (S::ReadyToApply, Event::ApplyFailed(msg)) => {
                m.state = S::Error { msg: msg.clone() };
                m.offer = None;
                step.next_check = Some(CHECK_INTERVAL);
            }
            _ => {}
        }
        (m, step)
    }
}

// ------------------------------------------------------------ IO seam

/// The IO the worker needs. Owned by the worker thread only.
pub trait UpdateBackend: Send + 'static {
    fn check(&mut self) -> Result<Option<Offer>, Failure>;
    /// Download the update found by the last successful `check`; report 0..=100.
    fn download(&mut self, progress: &mut dyn FnMut(u8)) -> Result<(), Failure>;
    /// Apply and restart. On success the process exits and this never returns.
    fn apply_and_restart(&mut self) -> Result<(), Failure>;
}

/// Velopack-backed backend reading `releases.<channel>.json` from the latest GitHub Release.
pub struct VelopackBackend {
    check_mgr: Result<velopack::UpdateManager, String>,
    download_mgr: Option<velopack::UpdateManager>,
    pending: Option<velopack::UpdateInfo>,
}

/// True when a feed `FileName` is a plain file name: no path separator, no
/// `..`, no scheme/drive colon, no control chars (B15 #13). `url.join` would
/// otherwise let a feed redirect a download to another host.
pub fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
}

/// Wraps the real source and rejects any feed asset with a non-plain
/// `FileName` before velopack joins it onto the feed URL (B15 #13).
/// velopack 1.3.39: `UpdateSource` sources/mod.rs:23, `HttpSource` sources/http.rs:12;
/// needs feature `public-utils` for `bundle::Manifest` in the trait signature.
struct GuardedSource<S: velopack::sources::UpdateSource>(S);

fn check_names(feed: &velopack::VelopackAssetFeed) -> Result<(), velopack::Error> {
    match feed
        .Assets
        .iter()
        .find(|a| !is_plain_file_name(&a.FileName))
    {
        Some(_) => Err(velopack::Error::InvalidPackage(
            "feed asset name is not a plain file name".into(),
        )),
        None => Ok(()),
    }
}

impl<S: velopack::sources::UpdateSource> velopack::sources::UpdateSource for GuardedSource<S> {
    fn get_release_feed(
        &self,
        channel: &str,
        app: &velopack::bundle::Manifest,
        staged_user_id: &str,
    ) -> Result<velopack::VelopackAssetFeed, velopack::Error> {
        let feed = self.0.get_release_feed(channel, app, staged_user_id)?;
        check_names(&feed)?;
        Ok(feed)
    }

    fn download_release_entry(
        &self,
        asset: &velopack::VelopackAsset,
        local_file: &std::path::Path,
        progress_sender: Option<Sender<i16>>,
    ) -> Result<(), velopack::Error> {
        if !is_plain_file_name(&asset.FileName) {
            return Err(velopack::Error::InvalidPackage(
                "feed asset name is not a plain file name".into(),
            ));
        }
        self.0
            .download_release_entry(asset, local_file, progress_sender)
    }
}

/// `https://github.com/<repo>/releases/latest/download/` - GitHub redirects each
/// file to the latest release's asset; no API call, no 60/h rate limit.
pub fn feed_url() -> String {
    format!("{REPO_URL}/releases/latest/download/")
}

impl VelopackBackend {
    pub fn new() -> Self {
        Self::with_feed(&feed_url())
    }

    // ponytail: HttpSource on `releases/latest/download` instead of GithubSource,
    // because GithubSource builds HttpOptions with no timeout (sources/github.rs:60-75,
    // download.rs:100) and a hung GitHub call would stall the updater forever.
    // Ceiling: only the latest release's feed is read, so a delta whose file sits
    // in an older release 404s and velopack falls back to the full package
    // (manager.rs:441-452). Upgrade: GithubSource once it accepts HttpOptions.
    pub fn with_feed(url: &str) -> Self {
        let mk = |ms: u64| {
            let opts = velopack::HttpOptions {
                TimeoutMilliseconds: ms,
                ..Default::default()
            };
            velopack::UpdateManager::new(
                GuardedSource(velopack::sources::HttpSource::new_with_options(url, opts)),
                Some(velopack::UpdateOptions {
                    ExplicitChannel: Some(CHANNEL.to_string()),
                    ..Default::default()
                }),
                None,
            )
        };
        let check_mgr = mk(CHECK_TIMEOUT_MS).map_err(|e| e.to_string());
        let download_mgr = mk(DOWNLOAD_TIMEOUT_MS).ok();
        Self {
            check_mgr,
            download_mgr,
            pending: None,
        }
    }
}

impl Default for VelopackBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn classify(e: velopack::Error) -> Failure {
    match e {
        velopack::Error::NotInstalled(m) => Failure::NotInstalled(m),
        // Json: a filter/captive block page instead of the feed counts as "blocked".
        velopack::Error::Network(_) | velopack::Error::Io(_) | velopack::Error::Json(_) => {
            Failure::Transient(e.to_string())
        }
        other => Failure::Fatal(other.to_string()),
    }
}

impl UpdateBackend for VelopackBackend {
    fn check(&mut self) -> Result<Option<Offer>, Failure> {
        let mgr = self
            .check_mgr
            .as_ref()
            .map_err(|m| Failure::NotInstalled(m.clone()))?;
        match mgr.check_for_updates().map_err(classify)? {
            velopack::UpdateCheck::UpdateAvailable(info) => {
                let t = &info.TargetFullRelease;
                let offer = Offer {
                    version: t.Version.clone(),
                    notes: t.NotesMarkdown.clone(),
                };
                self.pending = Some(*info);
                Ok(Some(offer))
            }
            velopack::UpdateCheck::NoUpdateAvailable | velopack::UpdateCheck::RemoteIsEmpty => {
                self.pending = None;
                Ok(None)
            }
        }
    }

    fn download(&mut self, progress: &mut dyn FnMut(u8)) -> Result<(), Failure> {
        let mgr = self
            .download_mgr
            .as_ref()
            .ok_or_else(|| Failure::NotInstalled(String::new()))?;
        let info = self
            .pending
            .as_ref()
            .ok_or_else(|| Failure::Fatal("no update to download".into()))?;
        let (tx, rx) = mpsc::channel::<i16>();
        thread::scope(|s| {
            let job = s.spawn(move || mgr.download_updates(info, Some(tx)));
            // Ends when download_updates returns and drops every Sender clone.
            for p in rx {
                progress(p.clamp(0, 100) as u8);
            }
            match job.join() {
                Ok(r) => r.map_err(classify),
                Err(_) => Err(Failure::Fatal("download thread panicked".into())),
            }
        })
    }

    fn apply_and_restart(&mut self) -> Result<(), Failure> {
        let mgr = self
            .download_mgr
            .as_ref()
            .ok_or_else(|| Failure::NotInstalled(String::new()))?;
        let info = self
            .pending
            .as_ref()
            .ok_or_else(|| Failure::Fatal("no update to apply".into()))?;
        mgr.apply_updates_and_restart(info).map_err(classify)
    }
}

/// Velopack startup hook. Call FIRST in `main`, before any window or thread:
/// it handles install/update/uninstall hooks and may exit or restart the process
/// (app.rs:125-136, app.rs:226-236). A newer local package only exists after the
/// user accepted, so velopack's default auto-apply on startup (app.rs:38,
/// app.rs:182) does not bypass consent.
/// `on_uninstall` runs on Windows only (velopack has no uninstall hook on
/// Linux/macOS; there the user removes the app bundle and its login item).
pub fn run_startup_hook(on_uninstall: impl FnOnce()) {
    #[cfg(windows)]
    velopack::VelopackApp::build()
        .on_before_uninstall_fast_callback(|_| on_uninstall())
        .run();
    #[cfg(not(windows))]
    {
        let _ = on_uninstall;
        velopack::VelopackApp::build().run();
    }
}

/// True when this exe runs from a Velopack install (not a dev / portable run).
pub fn is_installed() -> bool {
    velopack::locator::auto_locate_app_manifest(velopack::locator::LocationContext::FromCurrentExe)
        .is_ok()
}

// ------------------------------------------------------------ worker

/// Snapshot published to the UI after every transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub state: UpdaterState,
    pub note: Option<String>,
}

enum UiCmd {
    Accept,
    Later,
    CheckNow,
}

/// UI side. Every call is non-blocking.
pub struct UpdaterHandle {
    cmds: Sender<UiCmd>,
    views: Receiver<View>,
}

impl View {
    /// GitHub releases page for the manual "Download from GitHub" fallback.
    // ponytail: method, not a field: nw-screen-chrome builds `View { state, note }` literals.
    pub fn download_page_url(&self) -> &'static str {
        DOWNLOAD_PAGE_URL
    }
}

impl UpdaterHandle {
    pub fn accept(&self) {
        let _ = self.cmds.send(UiCmd::Accept);
    }
    pub fn later(&self) {
        let _ = self.cmds.send(UiCmd::Later);
    }
    pub fn check_now(&self) {
        let _ = self.cmds.send(UiCmd::CheckNow);
    }
    /// Latest view since the last poll, if any (drains the channel).
    pub fn poll(&self) -> Option<View> {
        self.views.try_iter().last()
    }
}

/// Start the updater thread; the first check runs immediately. The thread
/// exits when the handle is dropped. `before_restart` runs on the updater
/// thread right before apply (velopack exits the process, manager.rs:566-573):
/// flush state there.
pub fn spawn<B: UpdateBackend>(
    backend: B,
    egress_open: impl Fn() -> bool + Send + 'static,
    before_restart: impl FnMut() + Send + 'static,
) -> std::io::Result<UpdaterHandle> {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (view_tx, view_rx) = mpsc::channel();
    thread::Builder::new()
        .name("nw-updater".into())
        .spawn(move || worker(backend, egress_open, before_restart, cmd_rx, view_tx))?;
    Ok(UpdaterHandle {
        cmds: cmd_tx,
        views: view_rx,
    })
}

fn worker<B: UpdateBackend>(
    mut backend: B,
    egress_open: impl Fn() -> bool,
    mut before_restart: impl FnMut(),
    cmds: Receiver<UiCmd>,
    views: Sender<View>,
) {
    let mut m = Machine::default();
    let mut due = Instant::now();
    loop {
        let ev = match cmds.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(UiCmd::Accept) => Event::Accept,
            Ok(UiCmd::Later) => Event::Later,
            Ok(UiCmd::CheckNow) => Event::CheckDue,
            Err(RecvTimeoutError::Timeout) => {
                due = Instant::now() + CHECK_INTERVAL;
                Event::CheckDue
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Egress closed (Iranian / unverified IP): send nothing, retry later.
        if ev == Event::CheckDue && !egress_open() {
            due = Instant::now() + GATE_RETRY;
            // An open offer must not leave a Refresh click unanswered.
            if matches!(m.state, UpdaterState::Available { .. }) {
                m.note = Some(CHECK_FAILED_NOTE.into());
                let _ = views.send(View {
                    state: m.state.clone(),
                    note: m.note.clone(),
                });
            }
            continue;
        }
        let mut next = Some(ev);
        while let Some(ev) = next.take() {
            let (nm, step) = m.transition(&ev);
            m = nm;
            if let Some(d) = step.next_check {
                due = Instant::now() + d;
            }
            let _ = views.send(View {
                state: m.state.clone(),
                note: m.note.clone(),
            });
            next = match step.cmd {
                None => None,
                Some(Cmd::Check) => Some(match backend.check() {
                    Ok(Some(o)) => Event::Found(o),
                    Ok(None) => Event::NoUpdate,
                    Err(f) => Event::CheckFailed(f),
                }),
                Some(Cmd::Download) if !egress_open() => Some(Event::DownloadFailed(
                    Failure::Transient("egress closed".into()),
                )),
                Some(Cmd::Download) => {
                    // Install the newest release, not the one offered hours
                    // ago. A failed check keeps the offer already accepted.
                    if let Ok(Some(o)) = backend.check() {
                        m.offer = Some(o);
                    }
                    let r = backend.download(&mut |p| {
                        let (nm, _) = m.transition(&Event::Progress(p));
                        if nm != m {
                            m = nm;
                            let _ = views.send(View {
                                state: m.state.clone(),
                                note: m.note.clone(),
                            });
                        }
                    });
                    Some(match r {
                        Ok(()) => Event::Downloaded,
                        Err(f) => Event::DownloadFailed(f),
                    })
                }
                Some(Cmd::Apply) => {
                    before_restart();
                    match backend.apply_and_restart() {
                        Ok(()) => None, // real backend never returns Ok (exit(0))
                        Err(
                            Failure::NotInstalled(msg)
                            | Failure::Transient(msg)
                            | Failure::Fatal(msg),
                        ) => Some(Event::ApplyFailed(msg)),
                    }
                }
            };
        }
    }
}

#[cfg(test)]
mod tests;
