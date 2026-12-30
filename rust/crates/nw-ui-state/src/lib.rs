//! nw-ui-state: the ONE state object every GPUI screen reads, plus the action
//! surface every screen calls. CONTROLLER-OWNED, import-only for screen owners.
//!
//! This replaces React's `Widget` state + hooks (F5-ui.md §0, §9) with plain
//! Rust: no GPUI types, so it is unit-tested without a window. Screens take
//! `&UiState` to render and call methods on `Actions` (via the `UiHost` trait
//! the app shell implements) to change it.
//!
//! Ownership: screens never mutate `UiState` fields directly except through
//! the methods here, so the shell can keep invariants (scale clamp, picker
//! persistence, change alerts).

use std::collections::BTreeMap;

use nw_uilogic::commands::Commands;
use nw_uilogic::sidecar::{SidecarState, reduce_in_place};
use nw_uilogic::usage::Pick;
use serde_json::Value;

pub use nw_shelllogic::geometry::{Along, AlongF, Edge};

/// Saved dock position: new `along_f` (number) wins; old `along` strings
/// start/center/end map to 0/0.5/1; anything else = default (end).
pub fn along_from_saved(saved: &Value) -> AlongF {
    if let Some(f) = saved.get("along_f").and_then(Value::as_f64) {
        return AlongF::new(f);
    }
    saved
        .get("along")
        .and_then(Value::as_str)
        .and_then(Along::parse)
        .map(AlongF::from_along)
        .unwrap_or_default()
}

// ---------------------------------------------------------------- constants

/// App.jsx:31,82-83,105-107,124,133 (F5 §0 "Constants").
pub mod k {
    pub const SCALE_MIN: f64 = 0.35;
    pub const SCALE_MAX: f64 = 12.0;
    pub const SCALE_MAX_UNFITTED: f64 = 2.0;
    pub const SCALE_DEFAULT: f64 = 1.08;
    pub const FIT_MARGIN: f64 = 48.0;
    /// `(ceil(39/43*100)+1)/100` — frost off below this (App.jsx:105-107).
    pub const FROST_MIN_SCALE: f64 = 0.92;
    pub const INTRO_MS: u64 = 900;
    pub const SWAP_MS: u64 = 260;
    pub const ALERT_MS: u64 = 60_000;
    pub const DRAG_SLOP: f64 = 4.0;
    /// Expanded shell width in design px (App.jsx:652-658 `w-[372px]`).
    pub const SHELL_W: f64 = 372.0;
    /// Refresh icon spin after a manual refresh (App.jsx:629-633).
    pub const SPIN_MS: u64 = 900;
    /// Tab IP "Copied" flash (App.jsx:1795-1800).
    pub const COPY_FLASH_MS: u64 = 900;
}

/// `NOT_AN_ADDRESS` (App.jsx:376): values that are never a change and never copied.
pub fn not_an_address(v: &str) -> bool {
    matches!(v, "" | "?" | "Error" | "\u{2026}")
}

/// `clampScale` + `scaleCeiling` (App.jsx:166-186).
pub fn clamp_scale(v: f64, fit_max: Option<f64>) -> f64 {
    nw_uilogic::format::clamp_scale(Some(v), fit_max)
}

// ---------------------------------------------------------------- change alert

/// `useChanged` (App.jsx:383-406): first real value is not a change; a different
/// real value raises a 60 s alert that remembers what it changed from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changed {
    prev: Option<String>,
    pub from: Option<String>,
    pub until_ms: f64,
    /// Bumps on every new alert so the card replays its pulse (Card::alert_epoch).
    pub epoch: u64,
}

impl Changed {
    pub fn observe(&mut self, value: Option<&str>, now_ms: f64) {
        let Some(v) = value else { return };
        if not_an_address(v) {
            return;
        }
        if let Some(before) = self.prev.replace(v.to_string())
            && before != v
        {
            self.from = Some(before);
            self.until_ms = now_ms + k::ALERT_MS as f64;
            self.epoch += 1;
        }
    }
    pub fn on(&self, now_ms: f64) -> bool {
        self.from.is_some() && now_ms < self.until_ms
    }
    /// `alertProps` tooltip: `<what> changed — was <from>` (App.jsx:409-411).
    pub fn title(&self, what: &str, now_ms: f64) -> Option<String> {
        self.on(now_ms).then(|| {
            format!(
                "{what} changed \u{2014} was {}",
                self.from.as_deref().unwrap_or("")
            )
        })
    }
}

// ---------------------------------------------------------------- view mode

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// Docked tab (MiniBar).
    Mini,
    Compact,
    #[default]
    Full,
}

/// Which overlay/sheet is open (only one at a time, Escape closes it).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Sheet {
    #[default]
    None,
    /// Tab / compact AI picker (`+`), App.jsx:1400-1715.
    Picker,
    /// AiAccounts provider sheet (add account).
    AddProvider,
    /// AiAccounts sign-in warning before an isolated login.
    SignInWarning {
        provider: String,
        account_id: Option<String>,
    },
    /// Rename draft for an account.
    Rename { id: String, draft: String },
    /// Remove confirm for an account.
    RemoveConfirm { id: String },
    /// Pets settings panel open.
    Pets,
    /// Update prompt (U12).
    Update,
    /// DNS tools.
    Dns,
}

// ---------------------------------------------------------------- state

/// Everything the screens read. Cheap to clone (Values are shared by clone).
#[derive(Clone, Debug)]
pub struct UiState {
    /// Reduced engine messages (`useSidecar` EMPTY + reduce).
    pub sc: SidecarState,
    /// Last `dns` message (nw-engine-dns), `Null` until the first one.
    pub dns: Value,
    /// AI command/notice state machine (`useAiCommands`).
    pub cmds: Commands,
    pub mode: Mode,
    /// Last expanded mode, restored when leaving Mini (compact vs full).
    pub compact: bool,
    pub edge: Edge,
    /// Continuous mini-bar position along `edge` (0 start .. 1 end).
    pub along: AlongF,
    pub locked: bool,
    pub scale: f64,
    /// Fitted max scale for the current monitor (None until measured).
    pub fit_max: Option<f64>,
    pub resize_mode: bool,
    pub resizing: bool,
    pub moving: bool,
    pub animating: bool,
    /// ms epoch until which the refresh icon spins.
    pub spin_until_ms: f64,
    /// ms epoch until which the tab IP shows "Copied".
    pub copy_flash_until_ms: f64,
    pub ip_changed: Changed,
    pub rf_changed: Changed,
    /// `nw.miniAi.v1` picks (tab + compact AI meters).
    pub picks: Vec<Pick>,
    /// Picker draft while the `+` sheet is open.
    pub picks_draft: Option<Vec<Pick>>,
    pub sheet: Sheet,
    /// AiAccounts: selected account id + search query.
    pub selected_account: Option<String>,
    pub account_query: String,
    /// Boot time (ms epoch) for the 900 ms intro rise.
    pub boot_ms: f64,
    /// Updater view (None = nothing to show).
    pub update: Option<nw_updater::View>,
    /// Free-form per-screen flags (expand/collapse etc.), keyed by screen.
    pub flags: BTreeMap<String, bool>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            sc: SidecarState::default(),
            dns: Value::Null,
            cmds: Commands::default(),
            mode: Mode::Full,
            compact: false,
            edge: Edge::Top,
            along: AlongF::default(),
            locked: false,
            scale: k::SCALE_DEFAULT,
            fit_max: None,
            resize_mode: false,
            resizing: false,
            moving: false,
            animating: false,
            spin_until_ms: 0.0,
            copy_flash_until_ms: 0.0,
            ip_changed: Changed::default(),
            rf_changed: Changed::default(),
            picks: Vec::new(),
            picks_draft: None,
            sheet: Sheet::None,
            selected_account: None,
            account_query: String::new(),
            boot_ms: 0.0,
            update: None,
            flags: BTreeMap::new(),
        }
    }
}

impl UiState {
    /// Feed one engine message: reducer + command state + change alerts.
    pub fn apply(&mut self, msg: &Value, now_ms: f64) {
        if msg.get("t").and_then(Value::as_str) == Some("fast") {
            self.merge_fast(msg);
            return;
        }
        if msg.get("t").and_then(Value::as_str) == Some("dns") {
            self.dns = msg.clone();
            return;
        }
        reduce_in_place(&mut self.sc, msg);
        self.cmds.on_message(msg, now_ms);
        if msg.get("t").and_then(Value::as_str) == Some("net") {
            let s = |k: &str| {
                self.sc
                    .net
                    .get(k)
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            let (ip, ip2) = (s("ip"), s("ip2"));
            self.ip_changed.observe(ip.as_deref(), now_ms);
            self.rf_changed.observe(ip2.as_deref(), now_ms);
        }
    }

    /// C-FAST: the 500 ms `fast` message overwrites ONLY the ping/local/gw
    /// fields of `sc.net`. ip/country/changed stay owned by the 3 s `net`
    /// message, and no change alert is raised.
    fn merge_fast(&mut self, msg: &Value) {
        const KEYS: [&str; 6] = ["ping1", "ping1_ms", "ping2", "ping2_ms", "local", "gw"];
        if !self.sc.net.is_object() {
            self.sc.net = Value::Object(Default::default());
        }
        if let Some(net) = self.sc.net.as_object_mut() {
            for k in KEYS {
                if let Some(v) = msg.get(k) {
                    net.insert(k.to_string(), v.clone());
                }
            }
        }
    }

    /// Per-frame housekeeping (notice fades, pending timeouts). Returns true
    /// when something changed and a redraw is needed.
    pub fn tick(&mut self, now_ms: f64) -> bool {
        self.cmds.tick(now_ms)
    }

    pub fn expanded_mode(&self) -> Mode {
        if self.compact {
            Mode::Compact
        } else {
            Mode::Full
        }
    }

    /// Frost off below 92 % (App.jsx:471).
    pub fn frost(&self) -> bool {
        self.scale >= k::FROST_MIN_SCALE
    }
    /// `data-flat` (App.jsx:656): solid cards while moving/animating/resizing.
    pub fn flat(&self) -> bool {
        self.moving || self.animating || self.resizing
    }
    pub fn spinning(&self, now_ms: f64) -> bool {
        now_ms < self.spin_until_ms
    }
    pub fn intro(&self, now_ms: f64) -> bool {
        now_ms - self.boot_ms < k::INTRO_MS as f64
    }
    pub fn net_str(&self, key: &str) -> Option<&str> {
        self.sc.net.get(key).and_then(Value::as_str)
    }
}

// ---------------------------------------------------------------- actions

/// Everything a screen can ask for. Screens are pure `fn(&UiState, ..) ->
/// element`; every click handler builds one `Action` and hands it to the
/// `dispatch` callback the shell passes in (a `Rc<dyn Fn(Action, &mut Window,
/// &mut App)>`, see the app crate). Screens never touch windows, the engine
/// bus or disk directly.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Raw engine command (`window.nw.send`). The shell validates it with
    /// `nw_shelllogic::cmd::dispatch`; refused verbs are dropped + traced.
    Send(Value),
    /// `copy(text)` (App.jsx:635-639). Not-an-address values are ignored.
    Copy(String),
    /// Tab IP click: copy + 900 ms "Copied" flash (App.jsx:1795-1800).
    CopyTabIp(String),
    /// Lookup pill (`cmd open`, host allow-list in the shell).
    OpenUrl(String),
    /// Mini <-> expanded / Compact <-> Full.
    SetMode(Mode),
    /// Right-click on the shell (App.jsx:657): mini -> expand, else toggle.
    SwapMode,
    SetLocked(bool),
    /// Live scale while dragging (not persisted).
    PreviewScale(f64),
    /// Final scale (persisted to position.json).
    CommitScale(f64),
    /// Double-click a resize grip: back to 108 % (clamped).
    ResetScale,
    SetResizeMode(bool),
    /// Mouse down on the title card / tab: the shell starts a window move.
    StartDrag,
    OpenSheet(Sheet),
    CloseSheet,
    /// Picker draft edits and Save (`nw.miniAi.v1`).
    SetPicksDraft(Option<Vec<Pick>>),
    SavePicks(Vec<Pick>),
    SelectAccount(Option<String>),
    SetAccountQuery(String),
    /// Free-form UI flags (expanders etc).
    SetFlag(String, bool),
    UpdateAccept,
    UpdateLater,
    UpdateCheckNow,
    /// Manual refresh (`cmd refresh` + 900 ms spin).
    Refresh,
    Quit,
    /// Pets: open settings / change roster or options. Payload is the
    /// `nw_pets_engine::store` action as JSON (`{"op": "...", ...}`), applied
    /// by the shell to its `PetsStore` and persisted (`netwatch.pets.v1`).
    Pets(Value),
}

impl Action {
    pub fn cmd(name: &str, fields: Value) -> Self {
        Action::Send(nw_bus::cmd(name, fields))
    }
}

impl UiState {
    /// The state half of an action (everything that is not a side effect).
    /// The shell calls this, then performs the side effect (send, window,
    /// disk). Returns the engine command to send, if any.
    pub fn reduce_action(&mut self, a: &Action, now_ms: f64) -> Option<Value> {
        match a {
            Action::Send(v) => return Some(v.clone()),
            Action::Copy(t) => {
                if !not_an_address(t) {
                    return Some(nw_bus::cmd("copy", serde_json::json!({ "text": t })));
                }
            }
            Action::CopyTabIp(t) => {
                if !not_an_address(t) {
                    self.copy_flash_until_ms = now_ms + k::COPY_FLASH_MS as f64;
                    return Some(nw_bus::cmd("copy", serde_json::json!({ "text": t })));
                }
            }
            Action::OpenUrl(u) => {
                return Some(nw_bus::cmd("open", serde_json::json!({ "url": u })));
            }
            Action::SetMode(m) => self.set_mode(*m),
            Action::SwapMode => {
                let m = match self.mode {
                    Mode::Mini => self.expanded_mode(),
                    Mode::Compact => Mode::Full,
                    Mode::Full => Mode::Compact,
                };
                self.set_mode(m);
            }
            Action::SetLocked(on) => self.locked = *on,
            Action::PreviewScale(v) => {
                self.resizing = true;
                self.scale = clamp_scale(*v, self.fit_max);
            }
            Action::CommitScale(v) => {
                self.resizing = false;
                self.scale = clamp_scale(*v, self.fit_max);
            }
            Action::ResetScale => self.scale = clamp_scale(k::SCALE_DEFAULT, self.fit_max),
            Action::SetResizeMode(on) => self.resize_mode = *on,
            Action::StartDrag => {}
            Action::OpenSheet(s) => {
                if *s == Sheet::Picker && self.picks_draft.is_none() {
                    self.picks_draft = Some(self.picks.clone());
                }
                self.sheet = s.clone();
            }
            Action::CloseSheet => {
                self.sheet = Sheet::None;
                self.picks_draft = None;
            }
            Action::SetPicksDraft(d) => self.picks_draft = d.clone(),
            Action::SavePicks(p) => {
                self.picks = p.clone();
                self.picks_draft = None;
                if self.sheet == Sheet::Picker {
                    self.sheet = Sheet::None;
                }
            }
            Action::SelectAccount(id) => self.selected_account = id.clone(),
            Action::SetAccountQuery(q) => self.account_query = q.clone(),
            Action::SetFlag(k, on) => {
                self.flags.insert(k.clone(), *on);
            }
            Action::UpdateAccept | Action::UpdateLater | Action::UpdateCheckNow => {}
            Action::Refresh => {
                self.spin_until_ms = now_ms + k::SPIN_MS as f64;
                return Some(nw_bus::cmd("refresh", Value::Null));
            }
            Action::Quit => return Some(nw_bus::cmd("quit", Value::Null)),
            Action::Pets(_) => {}
        }
        None
    }

    fn set_mode(&mut self, m: Mode) {
        match m {
            Mode::Compact => self.compact = true,
            Mode::Full => self.compact = false,
            Mode::Mini => {}
        }
        self.mode = m;
        self.sheet = Sheet::None;
        self.picks_draft = None;
    }

    pub fn flag(&self, key: &str) -> bool {
        self.flags.get(key).copied().unwrap_or(false)
    }
}

pub mod fixtures;

/// The screen context every screen crate receives.
pub type Cx = nw_ui_kit::ScreenCx<Action>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changed_alert_rules() {
        let mut c = Changed::default();
        c.observe(Some("?"), 0.0);
        c.observe(Some("1.1.1.1"), 0.0);
        assert!(!c.on(1.0), "first real value is not a change");
        c.observe(Some("1.1.1.1"), 10.0);
        assert!(!c.on(11.0));
        c.observe(Some("2.2.2.2"), 100.0);
        assert!(c.on(101.0));
        assert_eq!(c.epoch, 1);
        assert_eq!(
            c.title("IP address", 101.0).as_deref(),
            Some("IP address changed \u{2014} was 1.1.1.1")
        );
        assert!(!c.on(100.0 + 60_000.0));
        c.observe(Some("Error"), 200.0);
        assert_eq!(c.epoch, 1);
    }

    #[test]
    fn apply_reduces_and_alerts() {
        let mut s = UiState::default();
        s.apply(&json!({"t": "net", "ip": "1.1.1.1", "ip2": "3.3.3.3"}), 0.0);
        s.apply(&json!({"t": "net", "ip": "2.2.2.2", "ip2": "3.3.3.3"}), 5.0);
        assert_eq!(s.net_str("ip"), Some("2.2.2.2"));
        assert!(s.ip_changed.on(6.0));
        assert!(!s.rf_changed.on(6.0));
        s.apply(&json!({"t": "ready"}), 7.0);
        assert!(s.sc.ready);
    }

    #[test]
    fn fast_merges_without_touching_ip_or_alerts() {
        let mut s = UiState::default();
        s.apply(&json!({"t": "net", "ip": "1.1.1.1", "country": "DE", "changed": false, "ping1": "5 ms", "local": "10.0.0.2"}), 0.0);
        s.apply(&json!({"t": "fast", "ping1": "?", "ping1_ms": null, "ping2": "9 ms", "ping2_ms": 9, "local": "10.0.0.9", "gw": "10.0.0.1", "ip": "9.9.9.9", "country": "IR"}), 5.0);
        assert_eq!(s.net_str("ping1"), Some("?"));
        assert_eq!(s.net_str("ping2"), Some("9 ms"));
        assert_eq!(s.net_str("local"), Some("10.0.0.9"));
        assert_eq!(s.net_str("gw"), Some("10.0.0.1"));
        assert_eq!(s.net_str("ip"), Some("1.1.1.1"));
        assert_eq!(s.net_str("country"), Some("DE"));
        assert!(!s.ip_changed.on(6.0));
        // fast before any net message creates the object
        let mut t = UiState::default();
        t.apply(&json!({"t": "fast", "ping1": "3 ms"}), 0.0);
        assert_eq!(t.net_str("ping1"), Some("3 ms"));
    }

    #[test]
    fn along_loads_old_and_new() {
        assert_eq!(along_from_saved(&json!({"along": "start"})).get(), 0.0);
        assert_eq!(along_from_saved(&json!({"along": "center"})).get(), 0.5);
        assert_eq!(along_from_saved(&json!({"along": "end"})).get(), 1.0);
        assert_eq!(along_from_saved(&json!({"along": "x"})).get(), 1.0);
        assert_eq!(
            along_from_saved(&json!({"along": "start", "along_f": 0.3})).get(),
            0.3
        );
        assert_eq!(along_from_saved(&json!({"along_f": 7.0})).get(), 1.0);
        assert_eq!(UiState::default().along, AlongF::END);
    }

    #[test]
    fn actions_reduce() {
        let mut s = UiState::default();
        assert_eq!(s.reduce_action(&Action::Copy("?".into()), 0.0), None);
        assert_eq!(
            s.reduce_action(&Action::CopyTabIp("1.2.3.4".into()), 10.0),
            Some(json!({"text": "1.2.3.4", "cmd": "copy"}))
        );
        assert_eq!(s.copy_flash_until_ms, 910.0);
        s.reduce_action(&Action::SwapMode, 0.0);
        assert_eq!(s.mode, Mode::Compact);
        s.reduce_action(&Action::SetMode(Mode::Mini), 0.0);
        s.reduce_action(&Action::SwapMode, 0.0);
        assert_eq!(
            s.mode,
            Mode::Compact,
            "mini expands to the last expanded mode"
        );
        s.reduce_action(&Action::OpenSheet(Sheet::Picker), 0.0);
        assert_eq!(s.picks_draft, Some(vec![]));
        s.reduce_action(&Action::CloseSheet, 0.0);
        assert_eq!(s.picks_draft, None);
        assert_eq!(
            s.reduce_action(&Action::Refresh, 5.0),
            Some(json!({"cmd": "refresh"}))
        );
        assert!(s.spinning(800.0));
        s.reduce_action(&Action::PreviewScale(0.1), 0.0);
        assert!(s.resizing);
        assert_eq!(s.scale, k::SCALE_MIN);
        s.reduce_action(&Action::CommitScale(1.5), 0.0);
        assert!(!s.resizing);
    }

    #[test]
    fn fixtures_reduce_cleanly() {
        for (name, st) in fixtures::all(1_000_000.0) {
            assert!(st.sc.ready, "{name}");
        }
    }

    #[test]
    fn frost_flat_and_scale() {
        let mut s = UiState::default();
        assert!(s.frost());
        s.scale = 0.91;
        assert!(!s.frost());
        s.moving = true;
        assert!(s.flat());
        assert_eq!(clamp_scale(f64::NAN, None), k::SCALE_DEFAULT);
        assert_eq!(clamp_scale(0.1, None), k::SCALE_MIN);
        assert_eq!(clamp_scale(50.0, Some(3.0)), 3.0);
        assert!(not_an_address("\u{2026}"));
    }
}
