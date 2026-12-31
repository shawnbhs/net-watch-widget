//! The GPUI half of the shell: `AppView` owns the `UiState`, pumps engine
//! messages in, turns `Action`s into host commands / window effects and
//! renders the screen for the current mode. Decisions live in `plan.rs`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, ElementId, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Render, TitlebarOptions, Window,
    WindowBounds, WindowKind, WindowOptions, div, point, prelude::*, px, size,
};
use nw_host::{Host, HostOptions};
use nw_pets_engine::PaneRect;
use nw_screen_accounts::AccountsUi;
use nw_screen_dns::{DnsUi, dns_screen, dns_summary};
use nw_screen_pets::PetsRuntime;
use nw_shelllogic::fsgate::{FgReport, Gate, GateAction, step_gate};
use nw_shelllogic::geometry::{Display, Pos, Rect};
use nw_shelllogic::position::{POS_FILE_NAME, SavedPosition, read_saved};
use nw_shelllogic::shell::{Effect, ShellState, resize_mismatch};
use nw_shelllogic::timing;
use nw_ui_kit::widgets::card_rects;
use nw_ui_kit::{Theme, set_zoom};
use nw_ui_state::{Action, Cx, Mode, Sheet, UiState, fixtures};
use nw_winctl::{DisplayWatch, Hwnd, PanePool};
use raw_window_handle::HasWindowHandle;
use serde_json::{Value, json};

use crate::cli::Run;
use crate::overlay::Overlay;
use crate::plan::{self, Follow, ShellIo, Side};

const TITLE: &str = "Net Watch";
/// Unique shot-mode title so the capture never grabs another Net Watch window.
const SHOT_TITLE: &str = "net-watch-rs shot";

pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// One pets request, blocking (install/build of a big zip) - background only.
fn run_pets_request(cfg: &nw_core::Config, r: nw_screen_pets::PetsRequest) -> Result<(), String> {
    use nw_petmaker as pm;
    use nw_screen_pets::{PackKind, PetsRequest};
    match r {
        PetsRequest::InstallPack(paths) => {
            for p in paths {
                pm::install_pack(cfg, &p, None, true)
                    .map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
        PetsRequest::RemovePack { name, kind } => {
            let k = if kind == PackKind::Shimeji {
                pm::Kind::Shimeji
            } else {
                pm::Kind::Pet
            };
            pm::remove_installed(cfg, k, &name).map_err(|e| format!("remove {name}: {e}"))?;
        }
        PetsRequest::CreatePet(d) => {
            let read = |p: &std::path::PathBuf| {
                std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
            };
            let is_gif = |p: &std::path::PathBuf| {
                p.extension().is_some_and(|x| x.eq_ignore_ascii_case("gif"))
            };
            let frames = match d.frames.as_slice() {
                [g] if is_gif(g) => pm::frames_from_gif(&read(g)?),
                f => pm::frames_from_pngs(&f.iter().map(read).collect::<Result<Vec<_>, _>>()?),
            }
            .map_err(|e| format!("frames: {e}"))?;
            let spec = pm::BuildSpec {
                display_name: d.name.clone(),
                name: d.name,
                author: String::new(),
                variant: "default".into(),
                fps: d.fps,
                size: d.size,
                actions: d
                    .mapping
                    .into_iter()
                    .map(|m| pm::ActionMap {
                        action: m.action,
                        start: m.start,
                        end: m.end,
                    })
                    .collect(),
            };
            pm::build_species(&pm::pets_dir(cfg), &frames, &spec)
                .map_err(|e| format!("build: {e}"))?;
        }
    }
    Ok(())
}

pub struct AppView {
    st: UiState,
    host: Option<Host>,
    pets: Rc<RefCell<PetsRuntime>>,
    overlay: Overlay,
    tip: crate::tip::TipWindow,
    accounts: Option<AccountsUi>,
    dns: Option<DnsUi>,
    updater: Option<nw_updater::UpdaterHandle>,
    /// Last version announced with an OS notification (once per version).
    announced: Option<String>,
    data_dir: PathBuf,
    /// Measured content size (logical px), written by the prepaint hook.
    measured: Rc<Cell<(f32, f32)>>,
    last_size: (f32, f32),
    /// Shot mode: window is opaque (PrintWindow), so paint a dark backdrop.
    backdrop: bool,
    focus: FocusHandle,
    sh: Option<Shell>,
    ppi: nw_ppi::Ppi,
    /// Physical-size zoom for the monitor under the window (W10); effective
    /// zoom = `st.scale * ppi_zoom`.
    ppi_zoom: f64,
}

/// Win32 shell state; `None` in shot mode (no HWND games while capturing).
struct Shell {
    hwnd: Hwnd,
    state: ShellState,
    panes: PanePool,
    watch: DisplayWatch,
    gate: Gate,
    gate_due: Option<Instant>,
    fs_enabled: bool,
    fs_hidden: bool,
    drag: Option<plan::Drag>,
    swallow: plan::Swallow,
    moved_at: Instant,
    relocate_at: Option<Instant>,
    resize_check: Option<(Instant, i32, i32, bool)>,
    pending_resize: Option<Value>,
    raw_cards: Vec<(ElementId, Bounds<Pixels>)>,
    screen_cards: Vec<Rect>,
    cards_dirty: bool,
    thru: bool,
    topmost_at: Instant,
    show_rx: Option<Receiver<()>>,
}

struct WinIo {
    hwnd: Hwnd,
    path: PathBuf,
    /// Rect writes queued for after the gpui update: a synchronous
    /// SetWindowPos re-enters gpui's wndproc mid-update and the WM_SIZE is
    /// lost (viewport stays stale). gpui's own `resize` defers the same way.
    queued: Vec<Rect>,
}

impl ShellIo for WinIo {
    fn window_rect(&self) -> Rect {
        self.queued
            .last()
            .copied()
            .unwrap_or_else(|| nw_winctl::window_rect(self.hwnd).unwrap_or_default())
    }
    fn displays(&self) -> Vec<Display> {
        nw_winctl::displays()
    }
    fn set_bounds(&mut self, r: Rect) {
        self.queued.push(r);
    }
    fn set_position(&mut self, p: Pos) {
        let r = self.window_rect();
        self.queued.push(Rect::at(p, r.size()));
    }
    fn save(&mut self, p: &SavedPosition) {
        nw_shelllogic::position::write_saved(&self.path, p);
    }
    fn log(&mut self, line: &str) {
        log::info!("{line}");
    }
}

/// Apply window rects on the next executor turn, outside the gpui update.
fn set_rects_later(hwnd: Hwnd, rects: Vec<Rect>, cx: &mut Context<AppView>) {
    if rects.is_empty() {
        return;
    }
    // Worker-thread Win32 call: never re-enters gpui's wndproc inside an App borrow.
    let _ = cx;
    for r in rects {
        nw_winctl::post_rect(hwnd, r);
    }
}

fn hwnd_of(window: &Window) -> Option<Hwnd> {
    crate::overlay::hwnd_from_raw(HasWindowHandle::window_handle(window).ok()?.as_raw())
}

impl AppView {
    fn new(st: UiState, host: Option<Host>, data_dir: PathBuf, focus: FocusHandle) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_default();
        let assets = plan::pets_assets(std::env::var("NW_PETS_ASSETS").ok(), &exe_dir, |p| {
            p.exists()
        });
        let mut pets = PetsRuntime::load(&data_dir, &assets);
        let mut overlay = Overlay::new();
        {
            // ponytail: dirs come from the user config (same root petmaker
            // installs into), not `data_dir`, which differs only in --fake.
            let cfg = nw_core::Config::load_default();
            let (pd, sd) = (nw_petmaker::pets_dir(&cfg), nw_petmaker::shimeji_dir(&cfg));
            pets.set_user_dirs(&pd, &sd);
            overlay.set_shimeji_dir(sd);
        }
        Self {
            pets: Rc::new(RefCell::new(pets)),
            overlay,
            tip: Default::default(),
            st,
            host,
            accounts: None,
            dns: None,
            updater: None,
            announced: None,
            data_dir,
            measured: Rc::new(Cell::new((0.0, 0.0))),
            last_size: (0.0, 0.0),
            backdrop: false,
            focus,
            sh: None,
            ppi: {
                let p = nw_ppi::Ppi::native();
                p.start();
                p
            },
            ppi_zoom: 1.0,
        }
    }

    fn eff_zoom(&self) -> f32 {
        (self.st.scale * self.ppi_zoom) as f32
    }

    /// Same physical widget size on every monitor; cheap cache lookup, safe
    /// to call each frame so dragging across monitors / a late probe rescales.
    fn recompute_ppi_zoom(&mut self) -> bool {
        let Some(sh) = &self.sh else { return false };
        let wr = nw_winctl::window_rect(sh.hwnd).unwrap_or_default();
        let rect = nw_ppi::DeviceRect {
            x: wr.x,
            y: wr.y,
            w: wr.width,
            h: wr.height,
        };
        let ppi = self.ppi.ppi_for(rect);
        let dpi = nw_winctl::scale_for(sh.hwnd);
        let origin = nw_winctl::displays()
            .iter()
            .find(|d| d.primary)
            .map_or((0, 0), |d| (d.bounds.x, d.bounds.y));
        let bias = nw_ppi::bias_for(
            nw_ppi::is_primary(rect, origin),
            std::env::var("WIDGET_SCALE_PRIMARY").ok().as_deref(),
            std::env::var("WIDGET_SCALE_SECONDARY").ok().as_deref(),
        );
        let z = nw_ppi::target_scale(ppi, dpi, bias);
        if (z - self.ppi_zoom).abs() > 1e-6 {
            self.ppi_zoom = z;
            set_zoom(self.eff_zoom());
            return true;
        }
        false
    }

    /// Keep the UI's continuous mini-bar position in step with the shell.
    fn sync_along(&mut self) {
        if let Some(sh) = &self.sh {
            self.st.along = sh.state.along_f;
        }
    }

    /// Attach the Win32 shell (main.js createWindow + startup, 66-95).
    fn init_shell(
        &mut self,
        hwnd: Hwnd,
        state: ShellState,
        bounds: Rect,
        fs_enabled: bool,
        show_rx: Option<Receiver<()>>,
    ) {
        if let Some(h) = &self.host {
            h.set_widget_hwnd(hwnd);
        }
        // Style before rect: the queue keeps call order.
        nw_winctl::post_widget_style(hwnd);
        nw_winctl::post_rect(hwnd, bounds);
        let now = Instant::now();
        self.sh = Some(Shell {
            hwnd,
            state,
            panes: PanePool::new(hwnd),
            watch: DisplayWatch::new(),
            gate: Gate::default(),
            gate_due: None,
            fs_enabled,
            fs_hidden: false,
            drag: None,
            swallow: plan::Swallow::default(),
            moved_at: now,
            relocate_at: None,
            resize_check: None,
            pending_resize: None,
            raw_cards: Vec::new(),
            screen_cards: Vec::new(),
            cards_dirty: true,
            thru: false,
            topmost_at: now + Duration::from_secs(5),
            show_rx,
        });
        self.sync_pets_displays();
    }

    fn sync_pets_displays(&mut self) {
        let Some(sh) = &self.sh else { return };
        let d = plan::pets_displays(
            &nw_winctl::displays(),
            nw_winctl::scale_for(sh.hwnd),
            |_| None,
        );
        self.pets.borrow_mut().set_displays(d);
    }

    /// Run queued install / create / remove requests on the background
    /// executor, then rescan packs. Failures go to the log (the pets screen has
    /// no toast). True = something was queued.
    fn pets_jobs(&mut self, cx: &mut Context<Self>) -> bool {
        let reqs = self.pets.borrow_mut().take_requests();
        if reqs.is_empty() {
            return false;
        }
        let task = cx.background_spawn(async move {
            let cfg = nw_core::Config::load_default();
            for r in reqs {
                if let Err(e) = run_pets_request(&cfg, r) {
                    log::warn!("pets: {e}");
                }
            }
        });
        cx.spawn(async move |this, cx| {
            task.await;
            let _ = this.update(cx, |v, cx| {
                v.pets.borrow_mut().refresh_packs();
                v.overlay.reset_shimeji_failures();
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Drain the bus, tick, poll the updater. True = redraw.
    fn pump(&mut self, cx: &mut Context<Self>) -> bool {
        let now = now_ms();
        let mut dirty = false;
        let mut fg = None;
        if let Some(h) = &self.host {
            for m in h.ui.drain() {
                if m.get("t").and_then(Value::as_str) == Some("fg") {
                    fg = Some(FgReport::from_json(&m));
                }
                self.st.apply(&m, now);
                dirty = true;
            }
        }
        if let Some(v) = self.updater.as_ref().and_then(|u| u.poll()) {
            if let Some(ver) = plan::announce(&v.state, self.announced.as_deref()) {
                nw_winshell::toast(
                    &format!("Net Watch {ver} is available"),
                    "Open the widget and press Update to install it.",
                );
                self.announced = Some(ver);
            }
            self.st.update = Some(v);
            dirty = true;
        }
        crate::logger::check();
        // The OS move loop swallows the mouse-up; end the drag on release,
        // and keep the frost hidden while the window is still being carried.
        if let Some(sh) = self.sh.as_mut()
            && sh.drag.is_some_and(|d| d.os)
        {
            if nw_winctl::left_button_down() == Some(false) {
                self.drag_end(cx);
                dirty = true;
            } else {
                sh.moved_at = Instant::now();
            }
        }
        dirty |= self.st.tick(now);
        dirty |= self.pets.borrow_mut().tick(now);
        dirty |= self.pets_jobs(cx);
        self.overlay.sync(&self.pets, cx);
        let busy = self
            .sh
            .as_ref()
            .is_some_and(|s| s.fs_hidden || s.drag.is_some());
        self.tip.tick(busy, cx);
        if self.sh.is_some() {
            dirty |= self.shell_tick(fg, cx);
            dirty |= self.recompute_ppi_zoom();
            self.sync_along();
        }
        dirty
    }

    fn set_fs_hidden(&mut self, hidden: bool) {
        if let Some(sh) = &mut self.sh {
            sh.fs_hidden = hidden;
            sh.panes.set_suspended(hidden);
            if hidden {
                sh.panes.hide_all();
            } else {
                sh.cards_dirty = true;
            }
        }
    }

    /// 50 ms shell poll: show requests, fullscreen gate, move idle, frost
    /// panes, click-through, topmost, display watch, resize.
    fn shell_tick(&mut self, fg: Option<FgReport>, cx: &mut Context<Self>) -> bool {
        let Some(sh) = self.sh.as_mut() else {
            return false;
        };
        let hwnd = sh.hwnd;
        let inst = Instant::now();
        let now_i = now_ms() as i64;
        let wr = nw_winctl::window_rect(hwnd).unwrap_or_default();
        let mut dirty = false;

        // ShowWaiter: a second launch asks us to show (main.js second-instance).
        let mut unhide = false;
        if sh.show_rx.as_ref().is_some_and(|r| r.try_recv().is_ok()) {
            sh.gate = sh.gate.forced_show();
            nw_winctl::post_show_no_activate(hwnd);
            nw_winctl::post_topmost(hwnd);
            unhide = true;
        }

        // Full-screen gate (fsgate.js / main.js:1767-1860).
        let mut hide = None;
        if fg.is_some() || sh.gate_due.is_some_and(|t| inst >= t) {
            sh.gate_due = None;
            let step = step_gate(sh.gate, fg.as_ref(), now_i, sh.fs_enabled);
            sh.gate = step.gate;
            if step.wait_ms > 0 {
                sh.gate_due = Some(inst + Duration::from_millis(step.wait_ms as u64));
            }
            match step.action {
                Some(GateAction::Hide) => {
                    nw_winctl::post_hide(hwnd);
                    hide = Some(true);
                }
                Some(GateAction::Show) => {
                    nw_winctl::post_show_no_activate(hwnd);
                    hide = Some(false);
                }
                Some(GateAction::Raise) => {
                    nw_winctl::post_topmost(hwnd);
                }
                None => {}
            }
        }
        if unhide {
            hide = Some(false);
        }
        if let Some(h) = hide {
            self.set_fs_hidden(h);
        }

        let Some(sh) = self.sh.as_mut() else {
            return dirty;
        };
        // Frost returns once a hand-drag has been still (main.js:713-719).
        if sh.state.moving
            && inst.duration_since(sh.moved_at) >= Duration::from_millis(timing::MOVE_IDLE_MS)
        {
            sh.state.on_move_idle();
            sh.cards_dirty = true;
        }

        // Card rects (window-space logical px) -> screen px for panes / pets.
        let taken = card_rects::take(cx);
        if self.st.mode == Mode::Mini {
            sh.raw_cards.clear();
        } else if !taken.is_empty() {
            sh.raw_cards = taken;
        }
        let (origin, sf) = (wr.pos(), nw_winctl::scale_for(hwnd));
        let f = |v: Pixels| f64::from(f32::from(v));
        let screen: Vec<Rect> = sh
            .raw_cards
            .iter()
            .map(|(_, b)| {
                plan::to_screen(
                    origin,
                    sf,
                    (
                        f(b.origin.x),
                        f(b.origin.y),
                        f(b.size.width),
                        f(b.size.height),
                    ),
                )
            })
            .collect();
        let settled = !sh.state.dragging && !sh.state.moving && !sh.fs_hidden;
        if settled && (sh.cards_dirty || screen != sh.screen_cards) {
            sh.cards_dirty = false;
            sh.screen_cards = screen;
            sh.panes.sync(&sh.screen_cards);
            self.overlay.set_platforms(&sh.screen_cards);
            let z = (self.st.scale * self.ppi_zoom).max(0.01);
            let rects: Vec<PaneRect> = sh
                .raw_cards
                .iter()
                .map(|(id, b)| PaneRect {
                    id: id.to_string(),
                    x: f(b.origin.x) / z,
                    y: f(b.origin.y) / z,
                    w: f(b.size.width) / z,
                })
                .collect();
            let mut p = self.pets.borrow_mut();
            p.set_cards(&rects);
            if self.last_size.0 > 1.0 {
                p.set_card_size(
                    f64::from(self.last_size.0) / z,
                    f64::from(self.last_size.1) / z,
                );
            }
        }

        // Click-through between cards (passthrough.rs).
        if let Some(c) = nw_winctl::cursor_pos() {
            let on = !sh.state.dragging
                && self.st.mode != Mode::Mini
                && !sh.screen_cards.is_empty()
                && plan::pass_through(c, wr, &sh.screen_cards);
            if on != sh.thru {
                sh.thru = on;
                nw_winctl::post_click_through(hwnd, on);
            }
        }

        // Raising the widget would put it over its own tooltip.
        if inst >= sh.topmost_at && !sh.fs_hidden && !self.tip.is_open() {
            sh.topmost_at = inst + Duration::from_secs(5);
            nw_winctl::post_topmost(hwnd);
        }

        // Display change: debounced relocate (main.js:1739).
        let changed = sh.watch.poll();
        if changed {
            sh.relocate_at = Some(inst + Duration::from_millis(timing::RELOCATE_DEBOUNCE_MS));
        }
        let relocate = sh.relocate_at.is_some_and(|t| inst >= t);
        let mut fx = Vec::new();
        if relocate {
            sh.relocate_at = None;
            fx = sh.state.relocate(
                "display",
                wr,
                nw_winctl::is_minimized(hwnd),
                &nw_winctl::displays(),
            );
            dirty = true;
        }
        if let Some((t, w, h, tab)) = sh.resize_check
            && inst >= t
        {
            sh.resize_check = None;
            if let Some(l) = resize_mismatch(wr, w, h, tab) {
                log::warn!("{l}");
            }
        }
        if let Some(msg) = sh.pending_resize.take() {
            fx.extend(sh.state.resize(&msg, wr, &nw_winctl::displays()));
        }
        if changed {
            self.sync_pets_displays();
            self.overlay.sync(&self.pets, cx);
        }
        if !fx.is_empty() {
            self.run_fx(fx, cx);
        }
        dirty
    }

    /// Execute shell effects against the real window, then the follow-ups.
    fn run_fx(&mut self, fx: Vec<Effect>, cx: &mut Context<Self>) {
        let Some(sh) = self.sh.as_mut() else { return };
        let hwnd = sh.hwnd;
        let mut io = WinIo {
            hwnd,
            path: self.data_dir.join(POS_FILE_NAME),
            queued: Vec::new(),
        };
        let follows = plan::run_effects(&mut sh.state, fx, &mut io);
        set_rects_later(hwnd, std::mem::take(&mut io.queued), cx);
        for f in follows {
            match f {
                Follow::Dock(e) => {
                    self.st.edge = e;
                    self.st.mode = Mode::Mini;
                    // Re-send the tab size so shell.resize consumes drop_point.
                    self.last_size = (0.0, 0.0);
                    cx.notify();
                }
                Follow::Restore => nw_winctl::post_show_no_activate(hwnd),
                Follow::CheckDisplay => {
                    let wr = io.window_rect();
                    if sh.state.check_display(wr, &io.displays()).is_some() {
                        sh.cards_dirty = true;
                    }
                }
                Follow::RepositionPanes => sh.cards_dirty = true,
                Follow::ResizeCheck { width, height, tab } => {
                    sh.resize_check = Some((
                        Instant::now() + Duration::from_millis(timing::RESIZE_CHECK_MS),
                        width,
                        height,
                        tab,
                    ));
                }
            }
        }
    }

    fn drag_move(&mut self, pressed: bool, cx: &mut Context<Self>) {
        if !pressed {
            return self.drag_end(cx);
        }
        let Some(sh) = self.sh.as_mut() else { return };
        let Some(d) = sh.drag.as_mut() else { return };
        if d.os {
            return;
        }
        let Some(cur) = nw_winctl::cursor_pos() else {
            return;
        };
        let Some(mut msg) = d.step(cur) else { return };
        let wr = nw_winctl::window_rect(sh.hwnd).unwrap_or_default();
        // Past the slop: let the OS move loop drag the window. It tracks the
        // cursor at the compositor rate and handles the DPI hop between
        // monitors itself; hand-posted SetWindowPos stuttered behind it.
        if nw_winctl::begin_os_move(sh.hwnd) {
            d.os = true;
            msg["dx"] = json!(0);
            msg["dy"] = json!(0);
            sh.state.drag(&msg, wr.pos());
            if sh.state.on_window_move() {
                sh.panes.hide_all();
            }
            sh.moved_at = Instant::now();
            return;
        }
        // Absolute placement under the grip (relative deltas got lost while
        // the deferred SetWindowPos lagged, and broke on a DPI resize).
        let to = d.target(cur, wr.size());
        msg["dx"] = json!(to.x - wr.x);
        msg["dy"] = json!(to.y - wr.y);
        if let Some(p) = sh.state.drag(&msg, wr.pos()) {
            set_rects_later(sh.hwnd, vec![Rect::at(p, wr.size())], cx);
            if sh.state.on_window_move() {
                sh.panes.hide_all();
            }
            sh.moved_at = Instant::now();
        }
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        let Some(sh) = self.sh.as_mut() else { return };
        let Some(d) = sh.drag.take() else { return };
        sh.cards_dirty = true;
        if !d.moved {
            return;
        }
        // The click that ends a drag must not toggle anything (App.jsx).
        sh.swallow.arm(now_ms() as i64);
        let wr = nw_winctl::window_rect(sh.hwnd).unwrap_or_default();
        if d.os {
            // The OS loop ate the moves: record the drop point for tab snap.
            sh.moved_at = Instant::now();
            if let Some(c) = nw_winctl::cursor_pos() {
                let at = json!({"dx": 0, "dy": 0, "x": c.x.round(), "y": c.y.round()});
                sh.state.drag(&at, wr.pos());
            }
        }
        let fx = sh.state.drag_end(wr, &nw_winctl::displays());
        self.run_fx(fx, cx);
    }

    fn act(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        let now = now_ms();
        if let Some(sh) = self.sh.as_mut()
            && sh.swallow.swallows(&a, now as i64)
        {
            return;
        }
        let cmd = self.st.reduce_action(&a, now);
        if let (Some(c), Some(h)) = (cmd, &self.host) {
            h.ui.send(c);
        }
        match plan::side_effect(&a, &self.st) {
            Side::None | Side::Relayout => {}
            Side::StartDrag => match (self.sh.as_mut(), nw_winctl::cursor_pos()) {
                (Some(sh), Some(c)) => {
                    sh.swallow.disarm();
                    let wr = nw_winctl::window_rect(sh.hwnd).unwrap_or_default();
                    sh.drag = Some(plan::Drag::new(c, self.st.mode, wr));
                }
                _ => window.start_window_move(),
            },
            Side::Scale(save) => {
                set_zoom(self.eff_zoom());
                if let Some(v) = save {
                    if let Some(h) = &self.host {
                        h.ui.send(json!({"cmd": "scale", "value": v}));
                    }
                    if let Some(sh) = self.sh.as_mut() {
                        let fx = sh.state.set_scale(&json!(v));
                        self.run_fx(fx, cx);
                    }
                }
            }
            Side::SavePicks(p) => {
                plan::save_picks(&plan::picks_path(&self.data_dir), &p);
            }
            Side::Pets(op) => {
                self.pets.borrow_mut().apply(&op);
                self.overlay.sync(&self.pets, cx);
            }
            Side::UpdateAccept => {
                if let Some(u) = &self.updater {
                    u.accept();
                }
            }
            Side::UpdateLater => {
                if let Some(u) = &self.updater {
                    u.later();
                }
            }
            Side::UpdateCheckNow => {
                if let Some(u) = &self.updater {
                    u.check_now();
                }
            }
            Side::Quit => cx.quit(),
        }
        cx.notify();
    }

    fn body(&mut self, cxs: &Cx, window: &mut Window, app: &mut App) -> Vec<AnyElement> {
        let s = self.st.clone();
        if s.sheet == Sheet::Dns && s.mode != Mode::Mini {
            let ui = self
                .dns
                .get_or_insert_with(|| DnsUi::new(window, app, cxs.dispatch.clone()));
            return vec![
                nw_screen_compact::title_card(&s, cxs, window, app),
                dns_screen(&s, ui, cxs, window, app),
                nw_screen_chrome::footer(&s, cxs, window, app),
            ];
        }
        let picker =
            (s.sheet == Sheet::Picker).then(|| nw_screen_ai::picker_sheet(&s, cxs, window, app));
        match s.mode {
            Mode::Mini => vec![nw_screen_mini::mini_bar_with(&s, picker, cxs, window, app)],
            Mode::Compact => {
                let mut v = vec![
                    nw_screen_compact::title_card(&s, cxs, window, app),
                    nw_screen_compact::compact_with(&s, picker, cxs, window, app),
                    dns_summary(&s, cxs, window, app),
                ];
                // The update card shows in compact too, so nobody misses it.
                if nw_screen_chrome::update_card(&s).is_some() {
                    v.push(nw_screen_chrome::update_prompt(&s, cxs, window, app));
                }
                v.push(nw_screen_chrome::footer(&s, cxs, window, app));
                v
            }
            Mode::Full => {
                let accounts = if s.sc.ai.get("accounts").is_some_and(Value::is_array) {
                    let ui = self
                        .accounts
                        .get_or_insert_with(|| AccountsUi::new(window, app, cxs.dispatch.clone()));
                    Some(nw_screen_accounts::accounts(&s, ui, cxs, window, app))
                } else {
                    None
                };
                let mut v = vec![
                    nw_screen_compact::title_card(&s, cxs, window, app),
                    nw_screen_full::net_cards(&s, cxs, window, app),
                    dns_summary(&s, cxs, window, app),
                    nw_screen_full::checks_card(&s, cxs, window, app),
                    nw_screen_ai::ai_card(&s, accounts, cxs, window, app),
                    nw_screen_pets::pets_card(&s, &self.pets.borrow(), cxs, window, app),
                ];
                if s.update.is_some() {
                    v.push(nw_screen_chrome::update_prompt(&s, cxs, window, app));
                }
                v.push(nw_screen_chrome::footer(&s, cxs, window, app));
                v
            }
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_ms();
        if self.recompute_ppi_zoom() {
            cx.notify();
        }
        set_zoom(self.eff_zoom());
        self.tip.set_strip(self.st.mode == Mode::Mini);
        let t = Theme::of(cx);
        let me = cx.entity().downgrade();
        let me2 = me.clone();
        let dispatch: nw_ui_kit::Dispatch<Action> = Rc::new(move |a, w, app| {
            if let Some(e) = me.upgrade() {
                e.update(app, |v, cx| v.act(a, w, cx));
            }
        });
        let cxs = Cx {
            dispatch,
            now_ms: now,
        };
        let children = self.body(&cxs, window, cx);
        let shell = nw_screen_chrome::shell(&self.st, children, &cxs, window, cx);
        let measured = self.measured.clone();
        // Window follows content (React's ResizeObserver, App.jsx:307).
        let want = measured.get();
        // fitScale (App.jsx:221-232): the ceiling keeps the widget on screen.
        if want.0 > 1.0
            && let Some(d) = window.display(cx)
        {
            let a = d.visible_bounds().size;
            let fit = plan::fit_scale(
                (f64::from(want.0), f64::from(want.1)),
                f64::from(self.eff_zoom()),
                (
                    f64::from(f32::from(a.width)),
                    f64::from(f32::from(a.height)),
                ),
            );
            let fit = fit / self.ppi_zoom;
            if self.st.fit_max != Some(fit) {
                self.st.fit_max = Some(fit);
                let c = nw_ui_state::clamp_scale(self.st.scale, Some(fit));
                if c != self.st.scale {
                    self.st.scale = c;
                    cx.notify();
                }
            }
        }
        if want.0 > 1.0 && want.1 > 1.0 && want != self.last_size {
            self.last_size = want;
            log::debug!(
                "resize want {}x{} logical = {:.0} phys-w",
                want.0,
                want.1,
                plan::to_physical(f64::from(want.0), f64::from(window.scale_factor()))
            );
            match self.sh.as_mut() {
                Some(sh) => {
                    sh.pending_resize = Some(plan::resize_msg(
                        f64::from(want.0),
                        f64::from(want.1),
                        nw_winctl::scale_for(sh.hwnd),
                        self.st.mode == Mode::Mini,
                    ));
                }
                None => window.resize(size(px(want.0), px(want.1))),
            }
        }
        // Content-sized child: no stretch, no shrink, so `measured` is the
        // content and not the (possibly too small) window.
        let backdrop = self.backdrop;
        div()
            .flex()
            .items_start()
            .justify_start()
            .when(backdrop, |d| d.bg(gpui::rgb(0x0b0f16)))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key == "escape"
                    && let Some(a) = plan::escape_action(&this.st)
                {
                    this.act(a, w, cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.sh.as_ref().is_some_and(|s| s.drag.is_some()) {
                    this.drag_move(ev.pressed_button == Some(MouseButton::Left), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.drag_end(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| this.drag_end(cx)),
            )
            .font(t.font())
            .text_color(t.ink)
            .on_children_prepainted(move |b: Vec<Bounds<gpui::Pixels>>, _, app| {
                if let Some(b) = b.first() {
                    let m = (f32::from(b.size.width), f32::from(b.size.height));
                    if measured.get() != m {
                        measured.set(m);
                        if let Some(e) = me2.upgrade() {
                            e.update(app, |_, cx| cx.notify());
                        }
                    }
                }
            })
            .child(div().flex_none().child(shell))
    }
}

fn initial_size(mode: Mode, scale: f64) -> gpui::Size<gpui::Pixels> {
    let s = scale as f32;
    match mode {
        Mode::Mini => size(px(120.0 * s), px(40.0 * s)),
        Mode::Compact => size(px(372.0 * s), px(300.0 * s)),
        Mode::Full => size(px(372.0 * s), px(760.0 * s)),
    }
}

/// Entry from `main` for every widget run mode.
pub fn run(run: Run, waiter: Option<nw_winshell::instance::ShowWaiter>) {
    let fake = run.fake();
    let (shot, scenario) = match &run {
        Run::Shot { png, scenario } => (Some(png.clone()), Some(scenario.clone())),
        _ => (None, None),
    };
    let smoke = matches!(run, Run::Smoke);
    let hidden = matches!(run, Run::Normal { hidden: true, .. });

    let cfg = nw_core::Config::load_default();
    let fs_enabled = nw_shelllogic::fullscreen_hide_enabled(&cfg);
    let data_dir = if fake {
        std::env::temp_dir().join("net-watch-fake")
    } else {
        nw_core::app_data_dir(&cfg)
    };
    let _ = std::fs::create_dir_all(&data_dir);

    // Restore the saved spot (main.js:853-1000); shot runs keep fixed geometry.
    let shell0 = shot.is_none().then(|| {
        let saved = read_saved(&data_dir.join(POS_FILE_NAME));
        ShellState::startup(saved.as_ref(), &nw_winctl::displays())
    });
    let (show_tx, show_rx) = std::sync::mpsc::channel::<()>();
    if let Some(w) = waiter {
        std::thread::spawn(move || {
            while w.wait(None) {
                if show_tx.send(()).is_err() {
                    break;
                }
            }
        });
    }
    let mut show_rx = Some(show_rx);

    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
    let wake_rx = std::sync::Arc::new(parking_lot::Mutex::new(wake_rx));
    let (mut st, host) = match &scenario {
        Some(name) => {
            let mut st = fixtures::by_name(name, now_ms()).unwrap_or_else(|| {
                eprintln!("unknown scenario {name}");
                std::process::exit(2)
            });
            st.boot_ms = now_ms() - 10_000.0;
            (st, None)
        }
        None => {
            let st = UiState {
                boot_ms: now_ms(),
                picks: plan::load_picks(&plan::picks_path(&data_dir)),
                ..Default::default()
            };
            let wake_tx = parking_lot::Mutex::new(wake_tx);
            let wake: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
                let _ = wake_tx.lock().send(());
            });
            (
                st,
                Some(nw_host::start_with_wake(HostOptions { cfg, fake }, wake)),
            )
        }
    };

    if let Some((_, start)) = &shell0 {
        st.edge = start.edge;
        st.scale = start.scale;
        st.along = shell0.as_ref().map_or(st.along, |(s, _)| s.along_f);
        if start.tab {
            st.mode = Mode::Mini;
        }
    }

    gpui_platform::application().run(move |app: &mut App| {
        app.set_global(Theme::NET_WATCH);
        let mode = st.mode;
        let scale = st.scale;
        let frameless = shot.is_none();
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(60.0), px(40.0)),
                initial_size(mode, scale),
            ))),
            // Title kept (frameless PopUp) so shot mode can FindWindow it.
            titlebar: Some(TitlebarOptions {
                title: Some(if frameless { TITLE } else { SHOT_TITLE }.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            kind: WindowKind::PopUp,
            window_background: if frameless {
                gpui::WindowBackgroundAppearance::Transparent
            } else {
                gpui::WindowBackgroundAppearance::Opaque
            },
            show: !hidden,
            focus: false,
            // Size is owned by the app (mode, zoom grip, content height). With
            // gpui's default `true` a frameless window answers HTTOP on its top
            // band, so Windows resized it against our layout (clipped cards).
            is_resizable: false,
            ..Default::default()
        };
        let data_dir2 = data_dir.clone();
        let handle = app.open_window(opts, move |window, cx| {
            let hwnd = hwnd_of(window);
            cx.new(move |cx: &mut Context<AppView>| {
                let mut v = AppView::new(st, host, data_dir2, cx.focus_handle());
                if let (Some((state, start)), Some(hwnd)) = (shell0, hwnd) {
                    v.init_shell(hwnd, state, start.bounds, fs_enabled, show_rx.take());
                    v.tip.install(cx);
                }
                v.backdrop = !frameless;
                if !fake
                    && plan::is_velopack_install(
                        &std::env::current_exe().unwrap_or_default(),
                        |p| p.exists(),
                    )
                {
                    v.updater = v.host.as_ref().and_then(|h| {
                        nw_updater::spawn(
                            nw_updater::VelopackBackend::new(),
                            h.egress_gate(),
                            kill_own_children,
                        )
                        .ok()
                    });
                }
                // 50 ms pump: bus -> state -> redraw.
                cx.spawn(async move |this, cx| {
                    // C13: 50 ms while something changed in the last ~1 s, else 150 ms
                    // (idle CPU, B17); the first change snaps back to 50 ms.
                    let mut quiet = 0u32;
                    loop {
                        let ms = if quiet < 4 {
                            33
                        } else if quiet >= 20 {
                            250
                        } else {
                            50
                        };
                        // Block off-thread until the host wakes us or the tick expires.
                        let rx = wake_rx.clone();
                        cx.background_executor()
                            .spawn(async move {
                                let rx = rx.lock();
                                let _ = rx.recv_timeout(Duration::from_millis(ms));
                                while rx.try_recv().is_ok() {}
                            })
                            .await;
                        let ok = this.update(cx, |v, cx| {
                            if v.host.as_ref().is_some_and(|h| h.quit_requested()) {
                                cx.quit();
                            }
                            let changed = v.pump(cx) || v.measured.get() != v.last_size;
                            if changed {
                                cx.notify();
                            }
                            changed
                        });
                        if let Ok(changed) = &ok {
                            quiet = if *changed { 0 } else { quiet.saturating_add(1) };
                        }
                        if ok.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                v
            })
        });
        app.spawn(async move |cx| {
            if handle.await.is_err() {
                eprintln!("open_window failed");
                cx.update(|cx| cx.quit());
                return;
            }
            if let Some(png) = shot {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                // nw_ui_kit maps shot_linux.rs to `shot` on Linux.
                #[cfg(any(windows, target_os = "linux"))]
                let res = nw_ui_kit::shot::capture(SHOT_TITLE, &png);
                #[cfg(not(any(windows, target_os = "linux")))]
                let res: Result<(u32, u32), String> = Err("windows only".into());
                let line = match res {
                    Ok((w, h)) => format!(
                        "ok {w}x{h}
"
                    ),
                    Err(e) => format!(
                        "shot-failed {e}
"
                    ),
                };
                let _ = std::fs::write(png.with_extension("ok"), line);
                cx.update(|cx| cx.quit());
            } else if smoke {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let f = plan::smoke_file(&std::env::temp_dir());
                let _ = std::fs::write(
                    f, "ok
",
                );
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

/// Right before velopack exits us to apply an update: end every process we
/// started (nvidia-smi, probes, login terminals), so none of them holds a
/// file or the cwd inside `current\` while Update.exe swaps it.
fn kill_own_children() {
    let me = std::process::id();
    let table = nw_winshell::process_table();
    for pid in nw_winshell::descendants(&table, me) {
        let _ = nw_winshell::kill_pid(pid);
    }
}
