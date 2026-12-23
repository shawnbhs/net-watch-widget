//! Pets overlay window (app/src/pets/overlay.js + electron/pets.js overlay part).
//!
//! One transparent, always-on-top, click-through window spanning every display,
//! where screen-mode pets roam. `Overlay::sync` only OPENS it; the window's own
//! root view then runs a 33 ms loop that follows `wants_overlay()` /
//! `overlay_bounds()` (closes, moves), redraws, and toggles click-through from
//! the cursor (`overlay_hit`), so a closed or externally killed window can
//! never leave the app in a bad state.
//!
//! Units: overlay design px == physical px. The view renders at zoom
//! `1 / scale_factor` so one design px is one physical px, and the window rect
//! is forced with `nw_winctl::set_rect` (physical). The app must therefore feed
//! `PetsRuntime::set_displays` physical-px displays (`nw_winctl::displays()`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, ImageSource, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render,
    Styled, TitlebarOptions, Window, WindowBounds, WindowKind, WindowOptions, div, img, point, px,
    size,
};
use nw_screen_pets::{PackKind, PetsRuntime};
use nw_shelllogic::geometry::Rect;
use nw_shimeji::{EnvSnapshot, Pack, Sprite, World};
use nw_ui_kit::{set_zoom, sx, zoom};
use nw_ui_state::{Action, Cx};
use raw_window_handle::HasWindowHandle;
use serde_json::Value;

/// Window title (`nw_ui_kit::shot::capture` finds the window by it).
pub const OVERLAY_TITLE: &str = "net-watch-rs overlay";
/// Redraw + click-through poll period (JS overlay ran on rAF; 30 fps is enough).
const TICK_MS: u64 = 33;
/// Back-off period when no pet is shown/animating.
const IDLE_TICK_MS: u64 = 150;

// ── pure logic ──────────────────────────────────────────────────────────────

/// What `Overlay::sync` does.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Act {
    Open,
    Nothing,
}

/// Open only when pets want it and no window is alive. Closing and moving are
/// the window's own job (see [`view_step`]).
pub(crate) fn decide(wants: bool, open: bool) -> Act {
    if wants && !open {
        Act::Open
    } else {
        Act::Nothing
    }
}

/// What the live overlay view does each tick.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Step {
    Close,
    Keep,
    Move,
}

/// `actual` = the window's current physical rect (None: unknown).
pub(crate) fn view_step(wants: bool, actual: Option<Rect>, target: Rect) -> Step {
    if !wants {
        Step::Close
    } else if actual != Some(target) {
        Step::Move
    } else {
        Step::Keep
    }
}

/// `overlay_bounds()` (x, y, w, h) -> integer physical rect, at least 1x1.
pub(crate) fn rect_target(b: (f64, f64, f64, f64)) -> Rect {
    let r = |v: f64| if v.is_finite() { v.round() as i32 } else { 0 };
    Rect::new(r(b.0), r(b.1), r(b.2).max(1), r(b.3).max(1))
}

/// Cursor (virtual-desktop physical px) -> overlay-local design px.
pub(crate) fn local_point(cursor: (f64, f64), win: Rect) -> (f64, f64) {
    (cursor.0 - f64::from(win.x), cursor.1 - f64::from(win.y))
}

/// A pointer op's x/y were divided by the zoom live at EVENT time
/// (`view::design`). Rescale them to the overlay's own zoom.
pub(crate) fn rescale_pointer(op: &mut Value, zoom_event: f64, zoom_overlay: f64) {
    if op.get("op").and_then(Value::as_str) != Some("pointer")
        || !(zoom_event > 0.0 && zoom_overlay > 0.0)
    {
        return;
    }
    let k = zoom_event / zoom_overlay;
    for key in ["x", "y"] {
        let Some(v) = op.get(key).and_then(Value::as_f64) else {
            continue;
        };
        if let Some(o) = op.as_object_mut() {
            o.insert(key.into(), Value::from(v * k));
        }
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

// ── Shimeji mascots ─────────────────────────────────────────────────────────

/// Shimeji world step.
const SHIM_TICK_MS: u64 = 40;
/// Mascots across every pack (one `World` caps itself at the same number).
const SHIM_MAX: usize = 50;

struct Slot {
    world: World,
    /// (roster pet id, mascot id).
    ids: Vec<(String, u32)>,
}

/// Runs one `nw_shimeji::World` per pack for roster rows whose species is an
/// installed Shimeji pack under `<app_data_dir>/shimeji`. Coordinates are
/// virtual-desktop physical px.
#[derive(Default)]
struct ShimejiHost {
    dir: Option<PathBuf>,
    slots: HashMap<String, Slot>,
    /// Packs / pet ids that failed to load or add; retried after an install.
    failed: HashSet<String>,
    platforms: Vec<nw_shimeji::Rect>,
    areas: Vec<nw_shimeji::Rect>,
    areas_at: Option<Instant>,
    sprites: Vec<(String, Sprite)>,
    flips: HashMap<PathBuf, Arc<gpui::Image>>,
    last: Option<Instant>,
    grab: Option<String>,
}

/// RGBA8 -> PNG (stored deflate). Only used to hand a mirrored sprite to gpui
/// (`img` cannot flip); results are cached per file.
fn png_rgba(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let mut raw = Vec::with_capacity(rgba.len() + h as usize);
    for row in rgba.chunks((w as usize * 4).max(1)) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut parts = raw.chunks(65535).peekable();
    if parts.peek().is_none() {
        z.extend([1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(c) = parts.next() {
        z.push(u8::from(parts.peek().is_none()));
        z.extend((c.len() as u16).to_le_bytes());
        z.extend((!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn in_box(s: &Sprite, x: f64, y: f64) -> bool {
    x >= f64::from(s.x)
        && y >= f64::from(s.y)
        && x < f64::from(s.x) + f64::from(s.w)
        && y < f64::from(s.y) + f64::from(s.h)
}

/// Window-local logical px -> virtual-desktop physical px.
fn to_virtual(lx: f32, ly: f32, origin: (f64, f64), scale: f64) -> (f64, f64) {
    (
        f64::from(lx) * scale + origin.0,
        f64::from(ly) * scale + origin.1,
    )
}

impl ShimejiHost {
    /// (pet id, pack, character) for roster rows that are Shimeji packs.
    fn wanted(&self, pets: &PetsRuntime) -> Vec<(String, String, String)> {
        pets.store
            .state
            .pets
            .iter()
            .filter_map(|r| {
                let sp = r.species_id();
                let is_pack = pets
                    .packs
                    .iter()
                    .any(|k| k.kind == PackKind::Shimeji && k.name == sp);
                let id = r.id().filter(|_| is_pack)?;
                Some((
                    id.to_string(),
                    sp.to_string(),
                    r.color().unwrap_or("").to_string(),
                ))
            })
            .take(SHIM_MAX)
            .collect()
    }

    fn env(&mut self) -> EnvSnapshot {
        if self
            .areas_at
            .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.areas = nw_winctl::displays()
                .iter()
                .map(|d| {
                    let w = d.work_area;
                    nw_shimeji::Rect::new(
                        f64::from(w.x),
                        f64::from(w.y),
                        f64::from(w.width),
                        f64::from(w.height),
                    )
                })
                .collect();
            self.areas_at = Some(Instant::now());
        }
        EnvSnapshot {
            work_areas: self.areas.clone(),
            cursor: nw_winctl::cursor_pos().map_or((0.0, 0.0), |p| (p.x, p.y)),
            platforms: self.platforms.clone(),
        }
    }

    fn reconcile(&mut self, want: &[(String, String, String)], env: &EnvSnapshot) {
        for (pack, slot) in &mut self.slots {
            let w = &mut slot.world;
            slot.ids.retain(|(pid, mid)| {
                let keep = want.iter().any(|x| &x.0 == pid && &x.1 == pack);
                if !keep {
                    w.remove_mascot(*mid);
                }
                keep
            });
        }
        self.slots.retain(|_, s| !s.ids.is_empty());
        let origin = env.work_areas.first().map_or((0.0, 0.0), |a| (a.x, a.y));
        for (pid, pack, character) in want {
            let have = self
                .slots
                .get(pack)
                .is_some_and(|s| s.ids.iter().any(|(p, _)| p == pid));
            if have || self.failed.contains(pack) || self.failed.contains(pid) {
                continue;
            }
            if !self.slots.contains_key(pack) {
                let Some(dir) = &self.dir else { continue };
                match Pack::load(&dir.join(pack)) {
                    Ok(p) => {
                        let slot = Slot {
                            world: World::new(Arc::new(p)),
                            ids: Vec::new(),
                        };
                        self.slots.insert(pack.clone(), slot);
                    }
                    Err(e) => {
                        log::warn!("shimeji pack {pack}: {e}");
                        self.failed.insert(pack.clone());
                        continue;
                    }
                }
            }
            let Some(slot) = self.slots.get_mut(pack) else {
                continue;
            };
            let x = origin.0 + 120.0 + 40.0 * (slot.ids.len() % 20) as f64;
            let y = origin.1 + 40.0;
            let id = slot
                .world
                .add_mascot(character, x, y, env)
                .or_else(|| slot.world.add_mascot("", x, y, env));
            match id {
                Some(id) => slot.ids.push((pid.clone(), id)),
                None => {
                    log::warn!("shimeji {pack}: cannot add mascot {pid}");
                    self.failed.insert(pid.clone());
                }
            }
        }
    }

    /// One 40 ms step: sync mascots with the roster, advance every world.
    fn step(&mut self, pets: &PetsRuntime) {
        let env = self.env();
        let want = self.wanted(pets);
        self.reconcile(&want, &env);
        let dt = self
            .last
            .replace(Instant::now())
            .map_or(SHIM_TICK_MS as u32, |t| {
                t.elapsed().as_millis().min(400) as u32
            });
        let mut out = Vec::new();
        for (pack, slot) in &mut self.slots {
            out.extend(
                slot.world
                    .tick(dt, &env)
                    .into_iter()
                    .map(|s| (pack.clone(), s)),
            );
        }
        self.sprites = out;
    }

    /// Cursor (virtual px) is on a mascot, or one is being dragged.
    fn hit(&self, x: f64, y: f64) -> bool {
        self.grab.is_some() || self.sprites.iter().any(|(_, s)| in_box(s, x, y))
    }

    fn down(&mut self, x: f64, y: f64) -> bool {
        let env = self.env();
        for (pack, slot) in &mut self.slots {
            if slot.world.pointer_down(x, y, &env).is_some() {
                self.grab = Some(pack.clone());
                return true;
            }
        }
        false
    }

    fn drag(&mut self, x: f64, y: f64) {
        if let Some(slot) = self.grab.as_ref().and_then(|p| self.slots.get_mut(p)) {
            slot.world.pointer_move(x, y);
        }
    }

    fn up(&mut self) {
        let Some(pack) = self.grab.take() else { return };
        let env = self.env();
        if let Some(slot) = self.slots.get_mut(&pack) {
            slot.world.pointer_up(&env);
        }
    }

    fn source(&mut self, pack: &str, s: &Sprite) -> ImageSource {
        if !s.flip {
            return ImageSource::from(s.image.clone());
        }
        if let Some(i) = self.flips.get(&s.image) {
            return ImageSource::from(i.clone());
        }
        let Some(im) = self
            .slots
            .get(pack)
            .and_then(|sl| sl.world.pack().image(&s.image, true))
        else {
            return ImageSource::from(s.image.clone());
        };
        let png = png_rgba(im.width(), im.height(), im.as_raw());
        let i = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png));
        if self.flips.len() > 2000 {
            self.flips.clear();
        }
        self.flips.insert(s.image.clone(), i.clone());
        ImageSource::from(i)
    }

    /// One absolutely positioned `img` per mascot (design px == physical px).
    fn layer(
        &mut self,
        host: &Rc<RefCell<Self>>,
        origin: (f64, f64),
        scale: f64,
    ) -> Vec<AnyElement> {
        let sprites = self.sprites.clone();
        let mut out = Vec::new();
        for (pack, s) in &sprites {
            if s.w == 0 || s.h == 0 {
                continue;
            }
            let src = self.source(pack, s);
            let h = host.clone();
            out.push(
                div()
                    .absolute()
                    .left(sx((f64::from(s.x) - origin.0) as f32))
                    .top(sx((f64::from(s.y) - origin.1) as f32))
                    .w(sx(s.w as f32))
                    .h(sx(s.h as f32))
                    .child(img(src).size_full())
                    .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, w, _a| {
                        let (x, y) =
                            to_virtual(e.position.x.into(), e.position.y.into(), origin, scale);
                        if let Ok(mut m) = h.try_borrow_mut() {
                            m.down(x, y);
                        }
                        w.refresh();
                    })
                    .into_any_element(),
            );
        }
        out
    }
}

// ── window ──────────────────────────────────────────────────────────────────

/// Id of the live overlay window; ids stop an old window's Drop from clearing
/// a newer window's slot.
#[derive(Default)]
struct Shared {
    open: Cell<Option<u64>>,
}

impl Shared {
    fn release(&self, id: u64) {
        if self.open.get() == Some(id) {
            self.open.set(None);
        }
    }
}

struct OverlayView {
    pets: Rc<RefCell<PetsRuntime>>,
    shim: Rc<RefCell<ShimejiHost>>,
    /// Window origin in virtual-desktop physical px (last target rect).
    origin: (f64, f64),
    shared: Rc<Shared>,
    id: u64,
    hwnd: Option<isize>,
    /// Last click-through value pushed to Win32.
    click_through: Option<bool>,
    dead: bool,
}

impl Drop for OverlayView {
    fn drop(&mut self) {
        self.shared.release(self.id);
    }
}

/// Map a raw window handle to an `nw_winctl::Hwnd` (Win32 HWND, X11 window
/// id, macOS `NSWindow*`).
pub fn hwnd_from_raw(raw: raw_window_handle::RawWindowHandle) -> Option<isize> {
    use raw_window_handle::RawWindowHandle as R;
    match raw {
        R::Win32(h) => Some(h.hwnd.get()),
        R::Xlib(h) => Some(h.window as isize),
        R::Xcb(h) => Some(h.window.get() as isize),
        #[cfg(target_os = "macos")]
        R::AppKit(h) => ns_window_of_view(h.ns_view.as_ptr()),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn ns_window_of_view(view: *mut std::ffi::c_void) -> Option<isize> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    if view.is_null() {
        return None;
    }
    // SAFETY: `view` is a live NSView* from the window handle; `-[NSView
    // window]` takes no args and returns an (unretained) object pointer.
    let w: *mut AnyObject = unsafe { msg_send![&*view.cast::<AnyObject>(), window] };
    (!w.is_null()).then_some(w as isize)
}

fn hwnd_of(window: &Window) -> Option<isize> {
    hwnd_from_raw(HasWindowHandle::window_handle(window).ok()?.as_raw())
}

impl OverlayView {
    /// One 33 ms step. `false` = stop the loop.
    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<u64> {
        if self.dead {
            return None;
        }
        let (wants, bounds) = {
            let Ok(p) = self.pets.try_borrow() else {
                return Some(TICK_MS);
            };
            let sh = !self
                .shim
                .try_borrow()
                .map_or(true, |s| s.wanted(&p).is_empty());
            (p.wants_overlay() || sh, p.overlay_bounds())
        };
        let target = rect_target(bounds);
        self.origin = (f64::from(target.x), f64::from(target.y));
        if self.hwnd.is_none() {
            self.hwnd = hwnd_of(window);
            if let Some(h) = self.hwnd {
                // Topmost, no taskbar button, no activation; then let clicks fall through.
                nw_winctl::apply_widget_style(h);
                nw_winctl::set_click_through(h, true);
                self.click_through = Some(true);
            }
        }
        let actual = self.hwnd.and_then(nw_winctl::window_rect);
        match view_step(wants, actual, target) {
            Step::Close => {
                self.dead = true;
                self.shared.release(self.id);
                window.remove_window();
                return None;
            }
            Step::Move => {
                if let Some(h) = self.hwnd {
                    nw_winctl::set_rect(h, target);
                }
            }
            Step::Keep => {}
        }
        if let (Some(h), Some(win)) = (self.hwnd, actual)
            && let Some(c) = nw_winctl::cursor_pos()
        {
            let (x, y) = local_point((c.x, c.y), win);
            let hit = self
                .pets
                .try_borrow()
                .map(|p| p.overlay_hit(x, y))
                .unwrap_or(false)
                || self.shim.try_borrow().is_ok_and(|s| s.hit(c.x, c.y));
            let want = !hit;
            if self.click_through != Some(want) && nw_winctl::set_click_through(h, want) {
                self.click_through = Some(want);
            }
        }
        // Repaint only while something is shown; otherwise idle slowly.
        if wants {
            cx.notify();
            Some(TICK_MS)
        } else {
            Some(IDLE_TICK_MS)
        }
    }

    /// One Shimeji step. `None` = stop the loop, `Some(ms)` = next delay.
    fn shim_step(&mut self, cx: &mut Context<Self>) -> Option<u64> {
        if self.dead {
            return None;
        }
        let mut any = true;
        if let (Ok(p), Ok(mut s)) = (self.pets.try_borrow(), self.shim.try_borrow_mut()) {
            s.step(&p);
            // C13: no mascots -> nothing moved, skip the repaint.
            any = !s.slots.is_empty();
        }
        if any {
            cx.notify();
            Some(SHIM_TICK_MS)
        } else {
            Some(IDLE_TICK_MS)
        }
    }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let z_overlay = 1.0 / f64::from(window.scale_factor()).max(0.01);
        let prev = zoom();
        set_zoom(z_overlay as f32);
        let pets = self.pets.clone();
        let dispatch: nw_ui_kit::Dispatch<Action> = Rc::new(move |a, w, _app| {
            if let Action::Pets(mut op) = a {
                // Event handlers run synchronously; `zoom()` is whatever the
                // last render anywhere left behind.
                rescale_pointer(&mut op, f64::from(zoom()), z_overlay);
                if let Ok(mut p) = pets.try_borrow_mut() {
                    p.apply(&op);
                }
                w.refresh();
            }
        });
        let cxs = Cx {
            dispatch,
            now_ms: now_ms(),
        };
        let el = match self.pets.try_borrow() {
            Ok(p) => nw_screen_pets::overlay_view(&p, &cxs, window, cx),
            Err(_) => div().into_any_element(),
        };
        let scale = f64::from(window.scale_factor());
        let layer = match self.shim.try_borrow_mut() {
            Ok(mut s) => s.layer(&self.shim, self.origin, scale),
            Err(_) => Vec::new(),
        };
        set_zoom(prev);
        let (dm, du, origin) = (self.shim.clone(), self.shim.clone(), self.origin);
        div()
            .size_full()
            .relative()
            .child(el)
            .children(layer)
            .on_mouse_move(move |e: &MouseMoveEvent, _w, _a| {
                let (x, y) = to_virtual(e.position.x.into(), e.position.y.into(), origin, scale);
                if let Ok(mut m) = dm.try_borrow_mut() {
                    m.drag(x, y);
                }
            })
            .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, w, _a| {
                if let Ok(mut m) = du.try_borrow_mut() {
                    m.up();
                }
                w.refresh();
            })
    }
}

/// The transparent, click-through desktop window screen-mode pets roam in.
#[derive(Default)]
pub struct Overlay {
    shared: Rc<Shared>,
    next_id: u64,
    shim: Rc<RefCell<ShimejiHost>>,
}

impl Overlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// `<app_data_dir>/shimeji`; roster rows naming a pack there become mascots.
    pub fn set_shimeji_dir(&mut self, dir: PathBuf) {
        let mut s = self.shim.borrow_mut();
        s.dir = Some(dir);
        s.failed.clear();
    }

    /// Retry packs that failed to load (after an install).
    pub fn reset_shimeji_failures(&mut self) {
        self.shim.borrow_mut().failed.clear();
    }

    /// Widget card rects (virtual-desktop physical px) mascots can stand on.
    pub fn set_platforms(&mut self, rects: &[Rect]) {
        self.shim.borrow_mut().platforms = rects
            .iter()
            .map(|r| {
                nw_shimeji::Rect::new(
                    f64::from(r.x),
                    f64::from(r.y),
                    f64::from(r.width),
                    f64::from(r.height),
                )
            })
            .collect();
    }

    /// Call after every pets tick/apply and on display change: opens the
    /// overlay window when `wants_overlay()` and none is alive. The window
    /// follows `overlay_bounds()` and closes itself on its own 33 ms loop.
    /// Pointer ops in the overlay are applied straight to `pets` (shared with
    /// AppView, which must hold pets as `Rc<RefCell<PetsRuntime>>`).
    pub fn sync(&mut self, pets: &Rc<RefCell<PetsRuntime>>, cx: &mut App) {
        let (wants, b) = {
            let Ok(p) = pets.try_borrow() else { return };
            let sh = !self
                .shim
                .try_borrow()
                .map_or(true, |s| s.wanted(&p).is_empty());
            (p.wants_overlay() || sh, p.overlay_bounds())
        };
        if decide(wants, self.shared.open.get().is_some()) == Act::Nothing {
            return;
        }
        self.next_id += 1;
        let id = self.next_id;
        self.shared.open.set(Some(id));
        let t = rect_target(b);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(t.x as f32), px(t.y as f32)),
                size(px(t.width as f32), px(t.height as f32)),
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(OVERLAY_TITLE.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            kind: WindowKind::PopUp,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            show: true,
            focus: false,
            is_movable: false,
            is_resizable: false,
            ..Default::default()
        };
        let (pets2, shared2, shim2) = (pets.clone(), self.shared.clone(), self.shim.clone());
        let task = cx.open_window(opts, move |window, cx| {
            cx.new(|cx: &mut Context<OverlayView>| {
                cx.spawn_in(window, async move |this, cx| {
                    let mut ms = TICK_MS;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(ms))
                            .await;
                        match this.update_in(cx, |v, w, cx| v.step(w, cx)) {
                            Ok(Some(next)) => ms = next,
                            _ => break,
                        }
                    }
                })
                .detach();
                cx.spawn_in(window, async move |this, cx| {
                    let mut ms = SHIM_TICK_MS;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(ms))
                            .await;
                        match this.update_in(cx, |v, _w, cx| v.shim_step(cx)) {
                            Ok(Some(next)) => ms = next,
                            _ => break,
                        }
                    }
                })
                .detach();
                OverlayView {
                    pets: pets2,
                    shim: shim2,
                    origin: (f64::from(t.x), f64::from(t.y)),
                    shared: shared2,
                    id,
                    hwnd: None,
                    click_through: None,
                    dead: false,
                }
            })
        });
        let shared3 = self.shared.clone();
        cx.spawn(async move |_cx| {
            if let Err(e) = task.await {
                log::warn!("pets overlay: open_window failed: {e}");
                shared3.release(id);
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decide_opens_only_when_wanted_and_absent() {
        assert_eq!(decide(true, false), Act::Open);
        assert_eq!(decide(true, true), Act::Nothing);
        assert_eq!(decide(false, false), Act::Nothing);
        assert_eq!(decide(false, true), Act::Nothing);
    }

    #[test]
    fn view_step_close_move_keep() {
        let t = Rect::new(-1920, 0, 3840, 1080);
        assert_eq!(view_step(false, Some(t), t), Step::Close);
        assert_eq!(view_step(true, Some(t), t), Step::Keep);
        assert_eq!(
            view_step(true, Some(Rect::new(0, 0, 1555, 929)), t),
            Step::Move
        );
        assert_eq!(view_step(true, None, t), Step::Move);
    }

    #[test]
    fn rect_target_rounds_and_floors() {
        assert_eq!(
            rect_target((-1920.4, 0.6, 3840.0, 1080.0)),
            Rect::new(-1920, 1, 3840, 1080)
        );
        assert_eq!(
            rect_target((0.0, 0.0, 0.0, f64::NAN)),
            Rect::new(0, 0, 1, 1)
        );
    }

    #[test]
    fn local_point_subtracts_window_origin() {
        let w = Rect::new(-1920, 100, 3840, 1080);
        assert_eq!(local_point((-1900.0, 150.0), w), (20.0, 50.0));
        assert_eq!(
            local_point((10.0, 10.0), Rect::new(0, 0, 5, 5)),
            (10.0, 10.0)
        );
    }

    #[test]
    fn rescale_pointer_fixes_event_time_zoom() {
        let mut op = json!({"op": "pointer", "x": 100.0, "y": 40.0, "ev": "move"});
        rescale_pointer(&mut op, 1.5, 1.0);
        assert_eq!(op["x"], 150.0);
        assert_eq!(op["y"], 60.0);
        let mut same = json!({"op": "pointer", "x": 7.0, "y": 8.0});
        rescale_pointer(&mut same, 0.5, 0.5);
        assert_eq!(same["x"], 7.0);
        let mut other = json!({"op": "ui", "x": 1.0});
        rescale_pointer(&mut other, 2.0, 1.0);
        assert_eq!(other["x"], 1.0);
    }

    #[test]
    fn png_is_well_formed() {
        let png = png_rgba(2, 1, &[255, 0, 0, 255, 0, 255, 0, 128]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[png.len() - 8..], b"IEND\xAE\x42\x60\x82");
        assert!(png_rgba(0, 0, &[]).len() > 40);
    }

    #[test]
    fn sprite_box_and_virtual_mapping() {
        let s = Sprite {
            id: 1,
            image: PathBuf::new(),
            x: -100,
            y: 50,
            flip: false,
            w: 40,
            h: 30,
        };
        assert!(in_box(&s, -100.0, 50.0));
        assert!(in_box(&s, -61.0, 79.0));
        assert!(!in_box(&s, -60.0, 60.0));
        assert!(!in_box(&s, -99.0, 80.0));
        assert_eq!(to_virtual(10.0, 20.0, (-1920.0, 0.0), 2.0), (-1900.0, 40.0));
    }

    #[test]
    fn shared_release_ignores_stale_id() {
        let s = Shared::default();
        s.open.set(Some(2));
        s.release(1);
        assert_eq!(s.open.get(), Some(2));
        s.release(2);
        assert_eq!(s.open.get(), None);
    }
}
