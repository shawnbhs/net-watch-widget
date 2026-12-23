//! Pure planning helpers for the app shell: everything that decides what to
//! do, kept free of GPUI and Win32 so it is unit-tested (the GPUI half in
//! `app.rs` only carries the decisions out).

use std::path::{Path, PathBuf};

use nw_shelllogic::geometry::{Display, Edge, Point, Pos, Rect, Size};
use nw_shelllogic::position::SavedPosition;
use nw_shelllogic::shell::{Effect, ShellState};
use nw_ui_state::{Action, Mode, Sheet, UiState, k};
use nw_uilogic::usage::Pick;
use serde_json::{Value, json};

// ---------------------------------------------------------------- actions

/// The side effect an `Action` needs after `UiState::reduce_action` ran
/// (App.jsx Widget handlers + main.js IPC, F5 §0 / F4 §3.1).
#[derive(Debug, Clone, PartialEq)]
pub enum Side {
    None,
    /// Mode changed: re-measure and resize the window (tab flag follows).
    Relayout,
    /// Title card / tab press: start the window move loop (unless locked).
    StartDrag,
    /// Scale changed: re-measure; `Some(v)` = persist to position.json
    /// (`nw.scale(v)` → main.js:1656-1661).
    Scale(Option<f64>),
    /// Persist `nw.miniAi.v1`.
    SavePicks(Vec<Pick>),
    Pets(Value),
    UpdateAccept,
    UpdateLater,
    UpdateCheckNow,
    Quit,
}

/// `s` is the state AFTER `reduce_action`.
pub fn side_effect(a: &Action, s: &UiState) -> Side {
    match a {
        Action::SetMode(_) | Action::SwapMode => Side::Relayout,
        Action::StartDrag if !s.locked => Side::StartDrag,
        Action::PreviewScale(_) => Side::Scale(None),
        Action::CommitScale(_) | Action::ResetScale => Side::Scale(Some(s.scale)),
        Action::SavePicks(p) => Side::SavePicks(p.clone()),
        Action::Pets(op) => Side::Pets(op.clone()),
        Action::UpdateAccept => Side::UpdateAccept,
        Action::UpdateLater => Side::UpdateLater,
        Action::UpdateCheckNow => Side::UpdateCheckNow,
        Action::Quit => Side::Quit,
        _ => Side::None,
    }
}

/// The version to announce with an OS notification: a new `Available` one
/// not announced yet. `None` for every other state.
pub fn announce(state: &nw_updater::UpdaterState, last: Option<&str>) -> Option<String> {
    match state {
        nw_updater::UpdaterState::Available { version, .. } if last != Some(version) => {
            Some(version.clone())
        }
        _ => None,
    }
}

/// A drag that moved leaves a click behind on mouse-up (the element moved
/// with the window). React checked `d.moved` in the tab's onClick
/// (App.jsx:1786-1790); here the shell drops that one click's actions.
pub fn suppressed_after_drag(a: &Action) -> bool {
    matches!(
        a,
        Action::SetMode(_) | Action::SwapMode | Action::CopyTabIp(_) | Action::Copy(_)
    )
}

/// One-shot swallow of the click a moved drag leaves behind (replaces the
/// bare `suppress_until` time check). Arms at drag end, swallows AT MOST one
/// suppressible action inside `SWALLOW_MS`, and is disarmed by any fresh
/// mouse-down, so a genuine click right after a drag is never dropped.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Swallow {
    until_ms: Option<i64>,
}

pub const SWALLOW_MS: i64 = 300;

impl Swallow {
    /// Call at drag end, only when the drag actually moved.
    pub fn arm(&mut self, now_ms: i64) {
        self.until_ms = Some(now_ms + SWALLOW_MS);
    }
    /// Call on every new mouse-down (StartDrag / press): a new gesture.
    pub fn disarm(&mut self) {
        self.until_ms = None;
    }
    /// True = drop `a`. Consumes the swallow when it fires.
    pub fn swallows(&mut self, a: &Action, now_ms: i64) -> bool {
        match self.until_ms {
            Some(t) if suppressed_after_drag(a) => {
                self.until_ms = None;
                now_ms < t
            }
            Some(t) if now_ms >= t => {
                self.until_ms = None;
                false
            }
            _ => false,
        }
    }
}

/// Logical -> physical px at monitor scale `sf` (bad sf = 1.0), ceiled.
pub fn to_physical(v_logical: f64, sf: f64) -> i64 {
    let sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
    (v_logical * sf).ceil() as i64
}

/// Physical -> logical px at monitor scale `sf` (bad sf = 1.0).
#[cfg(test)]
pub fn to_logical(v_physical: f64, sf: f64) -> f64 {
    let sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
    v_physical / sf
}

/// Escape layering (F5 §10.14): the open sheet closes. Child inputs that
/// consume Escape first stop propagation themselves.
pub fn escape_action(s: &UiState) -> Option<Action> {
    (s.sheet != Sheet::None).then_some(Action::CloseSheet)
}

// ---------------------------------------------------------------- drag

/// The window-move gesture (TitleCard App.jsx:797-815, MiniBar :1745-1778).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub last: Point,
    pub moved: bool,
    /// The tab has a 4 px slop before it counts as a drag; the title card none.
    pub slop: bool,
    /// Grab point as a fraction of the window size at press time. The window
    /// is placed absolutely under the cursor from it, so deferred moves never
    /// lose deltas and a DPI resize across monitors keeps the grip in place.
    pub grip: (f64, f64),
    /// The OS move loop owns the window now (Windows); the app only waits
    /// for the button release to run drag-end.
    pub os: bool,
}

impl Drag {
    pub fn new(at: Point, mode: Mode, window: Rect) -> Self {
        let frac = |c: f64, o: i32, len: i32| {
            if len > 0 {
                ((c - f64::from(o)) / f64::from(len)).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        Self {
            last: at,
            moved: false,
            slop: mode == Mode::Mini,
            os: false,
            grip: (
                frac(at.x, window.x, window.width),
                frac(at.y, window.y, window.height),
            ),
        }
    }
    /// Window top-left that keeps the grip under `cur` for a window of `size`.
    pub fn target(&self, cur: Point, size: Size) -> Pos {
        Pos {
            x: (cur.x - self.grip.0 * f64::from(size.width)).round() as i32,
            y: (cur.y - self.grip.1 * f64::from(size.height)).round() as i32,
        }
    }
    /// The `drag {dx,dy,x,y}` message for a pointer at `cur`, or None while
    /// inside the slop / without motion.
    pub fn step(&mut self, cur: Point) -> Option<Value> {
        let dx = (cur.x - self.last.x).round();
        let dy = (cur.y - self.last.y).round();
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        if self.slop && !self.moved && dx.abs() + dy.abs() < k::DRAG_SLOP {
            return None;
        }
        self.moved = true;
        self.last = Point {
            x: self.last.x + dx,
            y: self.last.y + dy,
        };
        Some(json!({"dx": dx, "dy": dy, "x": cur.x.round(), "y": cur.y.round()}))
    }
}

// ---------------------------------------------------------------- sizes

/// `resizeTo` (App.jsx:307-315) in physical px: content logical size times
/// the monitor scale, ceiled.
///
/// UNITS: inputs are LOGICAL px, `sf` is the scale of the monitor the window
/// is on (use the OS monitor DPI, not a stale gpui value), output is PHYSICAL.
pub fn resize_msg(w_logical: f64, h_logical: f64, sf: f64, tab: bool) -> Value {
    json!({
        "width": to_physical(w_logical, sf),
        "height": to_physical(h_logical, sf),
        "tab": tab,
    })
}

/// `fitScale` (App.jsx:221-232): measured (zoomed) logical size / zoom =
/// design size; avail = work area (logical) − 48; floored to 0.01, max 12;
/// bad measure → 2 (`SCALE_MAX_UNFITTED`).
pub fn fit_scale(measured: (f64, f64), zoom: f64, avail: (f64, f64)) -> f64 {
    let z = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let (w, h) = (measured.0 / z, measured.1 / z);
    if !(w > 0.0 && h > 0.0) {
        return k::SCALE_MAX_UNFITTED;
    }
    let fit = ((avail.0 - k::FIT_MARGIN) / w).min((avail.1 - k::FIT_MARGIN) / h);
    if !fit.is_finite() {
        return k::SCALE_MAX_UNFITTED;
    }
    k::SCALE_MAX.min((fit * 100.0).floor() / 100.0)
}

/// Window-relative logical bounds → screen physical rect.
pub fn to_screen(origin: Pos, sf: f64, b: (f64, f64, f64, f64)) -> Rect {
    let r = |v: f64| v.round() as i32;
    Rect::new(
        origin.x + r(b.0 * sf),
        origin.y + r(b.1 * sf),
        r(b.2 * sf).max(1),
        r(b.3 * sf).max(1),
    )
}

fn contains(r: &Rect, p: Point) -> bool {
    p.x >= f64::from(r.x)
        && p.x < f64::from(r.right())
        && p.y >= f64::from(r.y)
        && p.y < f64::from(r.bottom())
}

/// `overNothing` (passThrough.js:8-13) over measured card rects: inside the
/// window but over no card → click-through. Outside the window → false
/// (`mouseleave` sets false, App.jsx:293).
pub fn pass_through(cursor: Point, window: Rect, cards: &[Rect]) -> bool {
    contains(&window, cursor) && !cards.iter().any(|c| contains(c, cursor))
}

/// Displays for the pets overlay world, in the overlay window's logical px
/// (physical / `sf`). ponytail: one scale for every monitor; mixed-DPI
/// desktops get the overlay window's scale. Upgrade: per-display DIP once the
/// overlay is split per monitor.
pub fn pets_displays(
    displays: &[Display],
    sf: f64,
    ppi: impl Fn(&Display) -> Option<f64>,
) -> Vec<nw_pets_engine::Display> {
    let sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
    let f = |v: i32| f64::from(v) / sf;
    displays
        .iter()
        .map(|d| nw_pets_engine::Display {
            id: d.id.clone(),
            x: f(d.bounds.x),
            y: f(d.bounds.y),
            width: f(d.bounds.width),
            height: f(d.bounds.height),
            floor: f(d.work_area.bottom()),
            sf: Some(sf),
            ppi: ppi(d),
            k: None,
        })
        .collect()
}

// ---------------------------------------------------------------- effects

/// What `run_effects` needs from the real window (faked in tests).
pub trait ShellIo {
    fn window_rect(&self) -> Rect;
    fn displays(&self) -> Vec<Display>;
    fn set_bounds(&mut self, r: Rect);
    fn set_position(&mut self, p: Pos);
    fn save(&mut self, p: &SavedPosition);
    fn log(&mut self, line: &str);
}

/// Effects the GPUI side must finish itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Follow {
    Dock(Edge),
    Restore,
    CheckDisplay,
    RepositionPanes,
    ResizeCheck { width: i32, height: i32, tab: bool },
}

/// Apply `ShellState` effects IN ORDER (shell.rs contract: `Save` reads the
/// window position after the preceding `SetBounds`).
pub fn run_effects(shell: &mut ShellState, fx: Vec<Effect>, io: &mut dyn ShellIo) -> Vec<Follow> {
    let mut out = Vec::new();
    for e in fx {
        match e {
            Effect::SetBounds(r) => io.set_bounds(r),
            Effect::SetPosition(p) => io.set_position(p),
            Effect::SendDock(edge) => out.push(Follow::Dock(edge)),
            Effect::Save => {
                let pos = io.window_rect().pos();
                let displays = io.displays();
                if let Some(p) = shell.save_position(pos, false, &displays) {
                    io.save(&p);
                }
            }
            Effect::Restore => out.push(Follow::Restore),
            Effect::CheckDisplay => out.push(Follow::CheckDisplay),
            Effect::RepositionPanes => out.push(Follow::RepositionPanes),
            Effect::Log(l) => io.log(&l),
            Effect::Trace(t) => log::debug!("{t}"),
            Effect::ScheduleResizeCheck { width, height, tab } => {
                out.push(Follow::ResizeCheck { width, height, tab })
            }
        }
    }
    out
}

// ---------------------------------------------------------------- files

/// `<data_dir>/mini-ai.json` holds the `nw.miniAi.v1` list.
pub fn picks_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mini-ai.json")
}

pub fn load_picks(path: &Path) -> Vec<Pick> {
    nw_uilogic::picker::load_mini_ai(std::fs::read_to_string(path).ok().as_deref())
}

pub fn save_picks(path: &Path, picks: &[Pick]) -> bool {
    nw_core::atomic_write(path, nw_uilogic::picker::save_mini_ai(picks).as_bytes()).is_ok()
}

/// Velopack install layout: `<root>\current\net-watch.exe` with
/// `<root>\Update.exe`. A dev build (cargo target dir) is not installed, so
/// it runs no updater and never repoints autostart.
pub fn is_velopack_install(exe: &Path, exists: impl Fn(&Path) -> bool) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        mac_layout(dir, &exists)
    }
    #[cfg(target_os = "linux")]
    {
        linux_layout(exe, dir, std::env::var_os("APPIMAGE"), &exists)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        dir.file_name().is_some_and(|n| n == "current")
            && dir
                .parent()
                .is_some_and(|root| exists(&root.join("Update.exe")))
    }
}

/// velopack 1.2.161 locator.rs:582-583: `<X>.app/Contents/MacOS/<exe>` with
/// `UpdateMac` next to the exe in that same `MacOS` dir.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_layout(dir: &Path, exists: &impl Fn(&Path) -> bool) -> bool {
    dir.file_name().is_some_and(|n| n == "MacOS") && exists(&dir.join("UpdateMac"))
}

/// velopack 1.2.161 locator.rs:482-494: AppImage mount `<mount>/usr/bin/<exe>`
/// with `UpdateNix` in `usr/bin`; locator also needs `$APPIMAGE` (:504-535).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_layout(
    exe: &Path,
    dir: &Path,
    appimage: Option<std::ffi::OsString>,
    exists: &impl Fn(&Path) -> bool,
) -> bool {
    appimage.is_some_and(|v| !v.is_empty())
        && exe.to_string_lossy().contains("/usr/bin/")
        && exists(&dir.join("UpdateNix"))
}

/// Pet GIFs: `NET_WATCH_ASSETS`, then `<exe_dir>/assets/pets` (installed),
/// then the repo's `assets/pets` (dev build).
pub fn pets_assets(env: Option<String>, exe_dir: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if let Some(e) = env.filter(|e| !e.is_empty()) {
        return PathBuf::from(e);
    }
    let installed = exe_dir.join("assets").join("pets");
    if exists(&installed) {
        return installed;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/pets")
}

/// Where `--smoke` reports success.
pub fn smoke_file(temp: &Path) -> PathBuf {
    temp.join("net-watch-smoke-ok.txt")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_shelllogic::geometry::Size;

    fn disp(id: &str, x: i32, y: i32, w: i32, h: i32) -> Display {
        Display {
            id: id.into(),
            label: id.into(),
            primary: id == "1",
            bounds: Rect::new(x, y, w, h),
            work_area: Rect::new(x, y, w, h - 40),
        }
    }

    #[test]
    fn side_effects() {
        let mut s = UiState::default();
        assert_eq!(side_effect(&Action::SwapMode, &s), Side::Relayout);
        assert_eq!(side_effect(&Action::StartDrag, &s), Side::StartDrag);
        s.locked = true;
        assert_eq!(side_effect(&Action::StartDrag, &s), Side::None);
        s.scale = 1.5;
        assert_eq!(
            side_effect(&Action::CommitScale(1.5), &s),
            Side::Scale(Some(1.5))
        );
        assert_eq!(side_effect(&Action::ResetScale, &s), Side::Scale(Some(1.5)));
        assert_eq!(
            side_effect(&Action::PreviewScale(2.0), &s),
            Side::Scale(None)
        );
        assert_eq!(side_effect(&Action::Quit, &s), Side::Quit);
        assert_eq!(
            side_effect(&Action::Pets(json!({"op": "x"})), &s),
            Side::Pets(json!({"op": "x"}))
        );
        assert_eq!(side_effect(&Action::Refresh, &s), Side::None);
        assert_eq!(side_effect(&Action::UpdateLater, &s), Side::UpdateLater);
        let p = vec![Pick {
            id: "a".into(),
            week: true,
            keys: None,
        }];
        assert_eq!(
            side_effect(&Action::SavePicks(p.clone()), &s),
            Side::SavePicks(p)
        );
    }

    #[test]
    fn click_after_drag_and_escape() {
        assert!(suppressed_after_drag(&Action::SwapMode));
        assert!(suppressed_after_drag(&Action::CopyTabIp("1".into())));
        assert!(!suppressed_after_drag(&Action::Refresh));
        let mut s = UiState::default();
        assert_eq!(escape_action(&s), None);
        s.sheet = Sheet::Picker;
        assert_eq!(escape_action(&s), Some(Action::CloseSheet));
    }

    #[test]
    fn drag_slop_only_for_the_tab() {
        let p = |x, y| Point { x, y };
        let mut d = Drag::new(p(100.0, 100.0), Mode::Mini, Rect::default());
        assert_eq!(d.step(p(101.0, 101.0)), None, "2 px < 4 px slop");
        assert_eq!(
            d.step(p(103.0, 101.0)),
            Some(json!({"dx": 3.0, "dy": 1.0, "x": 103.0, "y": 101.0}))
        );
        assert!(d.moved);
        assert_eq!(
            d.step(p(104.0, 101.0)),
            Some(json!({"dx": 1.0, "dy": 0.0, "x": 104.0, "y": 101.0})),
            "no slop once moving"
        );
        assert_eq!(d.step(p(104.0, 101.0)), None);
        let mut t = Drag::new(p(0.0, 0.0), Mode::Full, Rect::default());
        assert!(t.step(p(1.0, 0.0)).is_some(), "title card: no slop");
    }

    #[test]
    fn swallow_is_one_shot_and_never_eats_a_fresh_click() {
        let mut w = Swallow::default();
        assert!(!w.swallows(&Action::SwapMode, 0), "unarmed");
        w.arm(1000);
        assert!(!w.swallows(&Action::Refresh, 1010), "not suppressible");
        assert!(w.swallows(&Action::SwapMode, 1020), "drag-end click");
        assert!(!w.swallows(&Action::SwapMode, 1030), "one-shot");
        w.arm(2000);
        w.disarm(); // new mouse-down
        assert!(!w.swallows(&Action::SwapMode, 2010), "genuine click kept");
        w.arm(3000);
        assert!(!w.swallows(&Action::SwapMode, 3400), "expired");
    }

    #[test]
    fn units_at_scale_1_and_1_5() {
        for (sf, w, h) in [(1.0, 339, 943), (1.5, 509, 1415)] {
            let m = resize_msg(339.0, 943.0, sf, false);
            assert_eq!(m, json!({"width": w, "height": h, "tab": false}));
        }
        assert_eq!(to_logical(509.0, 1.5), 509.0 / 1.5);
        assert_eq!(to_logical(10.0, 0.0), 10.0);
        assert_eq!(to_physical(10.0, f64::NAN), 10);
    }

    #[test]
    fn resize_and_fit() {
        assert_eq!(
            resize_msg(372.4, 100.0, 1.5, false),
            json!({"width": 559, "height": 150, "tab": false})
        );
        assert_eq!(
            resize_msg(10.0, 10.0, f64::NAN, true),
            json!({"width": 10, "height": 10, "tab": true})
        );
        // 372x600 design at zoom 2 measured 744x1200; area 1920x1040.
        assert_eq!(fit_scale((744.0, 1200.0), 2.0, (1920.0, 1040.0)), 1.65);
        assert_eq!(fit_scale((0.0, 10.0), 1.0, (100.0, 100.0)), 2.0);
        assert_eq!(fit_scale((1.0, 1.0), 1.0, (1e6, 1e6)), 12.0);
    }

    #[test]
    fn screen_rects_and_pass_through() {
        let win = Rect::new(100, 100, 400, 300);
        let card = to_screen(win.pos(), 1.5, (10.0, 10.0, 100.0, 20.0));
        assert_eq!(card, Rect::new(115, 115, 150, 30));
        let p = |x, y| Point { x, y };
        assert!(!pass_through(p(120.0, 120.0), win, &[card]), "on a card");
        assert!(pass_through(p(300.0, 300.0), win, &[card]), "gutter");
        assert!(!pass_through(p(50.0, 50.0), win, &[card]), "outside");
    }

    #[test]
    fn pet_displays() {
        let d = [
            disp("1", 0, 0, 1920, 1080),
            disp("2", -1280, 200, 1280, 1024),
        ];
        let pd = pets_displays(&d, 2.0, |x| (x.id == "1").then_some(96.0));
        assert_eq!(pd[1].x, -640.0);
        assert_eq!(pd[0].floor, 520.0);
        assert_eq!(pd[0].ppi, Some(96.0));
        assert_eq!(pd[1].ppi, None);
    }

    struct FakeIo {
        rect: Rect,
        displays: Vec<Display>,
        saved: Vec<SavedPosition>,
        logs: Vec<String>,
    }
    impl ShellIo for FakeIo {
        fn window_rect(&self) -> Rect {
            self.rect
        }
        fn displays(&self) -> Vec<Display> {
            self.displays.clone()
        }
        fn set_bounds(&mut self, r: Rect) {
            self.rect = r;
        }
        fn set_position(&mut self, p: Pos) {
            self.rect = Rect::at(p, self.rect.size());
        }
        fn save(&mut self, p: &SavedPosition) {
            self.saved.push(p.clone());
        }
        fn log(&mut self, line: &str) {
            self.logs.push(line.into());
        }
    }

    #[test]
    fn effects_run_in_order_and_save_reads_the_moved_window() {
        let displays = vec![disp("1", 0, 0, 1920, 1080)];
        let (mut shell, start) = ShellState::startup(None, &displays);
        let mut io = FakeIo {
            rect: start.bounds,
            displays: displays.clone(),
            saved: vec![],
            logs: vec![],
        };
        // Enter the tab: SetBounds(tab rect) then Save.
        let fx = shell.resize(
            &json!({"width": 300, "height": 60, "tab": true}),
            io.rect,
            &displays,
        );
        let follow = run_effects(&mut shell, fx, &mut io);
        assert!(shell.tabbed);
        assert_eq!(
            io.rect.size(),
            Size {
                width: 300,
                height: 60
            }
        );
        assert!(
            follow
                .iter()
                .any(|f| matches!(f, Follow::ResizeCheck { tab: true, .. }))
        );
        // Leaving the tab saves once with tab:false.
        let fx = shell.resize(
            &json!({"width": 380, "height": 500, "tab": false}),
            io.rect,
            &displays,
        );
        run_effects(&mut shell, fx, &mut io);
        let last = io.saved.last().expect("saved");
        assert!(!last.tab);
        assert_eq!((last.x, last.y), (io.rect.x, io.rect.y));
        let fx = shell.relocate("test", Rect::new(-5000, -5000, 380, 500), false, &displays);
        let follow = run_effects(&mut shell, fx, &mut io);
        assert!(io.logs[0].starts_with("[relocate] test"));
        assert!(follow.contains(&Follow::CheckDisplay));
        assert!(follow.contains(&Follow::RepositionPanes));
    }

    #[test]
    fn picks_roundtrip_in_a_temp_dir() {
        let d = tempfile::tempdir().expect("tmp");
        let p = picks_path(d.path());
        assert!(load_picks(&p).is_empty());
        let v = vec![Pick {
            id: "acc-1".into(),
            week: true,
            keys: Some(vec!["5h".into()]),
        }];
        assert!(save_picks(&p, &v));
        assert_eq!(load_picks(&p), v);
    }

    #[test]
    fn velopack_unix_layouts() {
        let ex = |p: &Path| p.ends_with("UpdateMac") || p.ends_with("UpdateNix");
        let mac = Path::new("/Applications/NetWatch.app/Contents/MacOS/net-watch");
        assert!(mac_layout(mac.parent().unwrap(), &ex));
        assert!(!mac_layout(mac.parent().unwrap(), &|_| false));
        assert!(!mac_layout(Path::new("/x/bin"), &ex));
        let img = Path::new("/tmp/.mount_NetWat1/usr/bin/net-watch");
        let ai = || Some("/h/NetWatch-linux.AppImage".into());
        assert!(linux_layout(img, img.parent().unwrap(), ai(), &ex));
        assert!(!linux_layout(img, img.parent().unwrap(), None, &ex));
        assert!(!linux_layout(img, img.parent().unwrap(), ai(), &|_| false));
        assert!(!linux_layout(
            Path::new("/opt/x/net-watch"),
            Path::new("/opt/x"),
            ai(),
            &ex
        ));
    }

    #[test]
    fn velopack_and_assets_detection() {
        let exe = Path::new(r"C:\Users\u\AppData\Local\NetWatch\current\net-watch.exe");
        #[cfg(windows)]
        assert!(is_velopack_install(exe, |p| p.ends_with("Update.exe")));
        assert!(!is_velopack_install(exe, |_| false));
        let dev = Path::new(r"E:\cargo-target\net-watch\debug\net-watch.exe");
        assert!(!is_velopack_install(dev, |_| true));
        assert_eq!(
            pets_assets(Some("X:/a".into()), Path::new("."), |_| true),
            PathBuf::from("X:/a")
        );
        assert_eq!(
            pets_assets(None, Path::new("C:/app"), |_| true),
            Path::new("C:/app").join("assets").join("pets")
        );
        assert!(pets_assets(None, Path::new("C:/app"), |_| false).ends_with("assets/pets"));
        assert_eq!(
            smoke_file(Path::new("T")),
            Path::new("T").join("net-watch-smoke-ok.txt")
        );
    }

    #[test]
    fn announce_once_per_version() {
        use nw_updater::UpdaterState as U;
        let av = |v: &str| U::Available {
            version: v.into(),
            notes: String::new(),
        };
        assert_eq!(announce(&av("0.2.1"), None).as_deref(), Some("0.2.1"));
        assert_eq!(announce(&av("0.2.1"), Some("0.2.1")), None);
        assert_eq!(
            announce(&av("0.2.2"), Some("0.2.1")).as_deref(),
            Some("0.2.2")
        );
        assert_eq!(announce(&U::UpToDate, None), None);
        assert_eq!(announce(&U::Downloading { pct: 5 }, None), None);
    }

    #[test]
    fn drag_keeps_grip_across_lost_moves_and_dpi_resize() {
        let p = |x, y| Point { x, y };
        let r = Rect {
            x: 100,
            y: 100,
            width: 200,
            height: 100,
        };
        let d = Drag::new(p(150.0, 125.0), Mode::Full, r);
        // Window rect not yet updated (deferred move): target is still absolute.
        assert_eq!(
            d.target(p(2050.0, 525.0), r.size()),
            Pos { x: 2000, y: 500 }
        );
        // 1.5x monitor: grip stays at the same quarter of the bigger window.
        let big = Size {
            width: 300,
            height: 150,
        };
        assert_eq!(d.target(p(2050.0, 525.0), big), Pos { x: 1975, y: 488 });
    }
}
