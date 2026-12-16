//! Port of `app/src/pets/engine.js` (`Pet`, `World`): pure state + math.
//!
//! The DOM side of the JS (`<img>`, shadow `<div>`, inline styles) becomes plain fields on
//! [`Pet`] that [`World::render`] turns into a [`RenderItem`] list. `Math.random` becomes the
//! world's seeded [`fastrand::Rng`]; `performance.now()` becomes [`World::now_ms`], which the host
//! advances (every [`World::frame`] and pointer call sets it). Draw order of random numbers is
//! kept identical to the JS so a seeded run is reproducible.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// `engine.js:29` — asset URL prefix (Electron page-relative); kept for the host.
pub const ASSET_BASE: &str = "../assets/pets/";
/// `engine.js:38` — card tops within this many px are the same shelf.
pub const LEVEL_EPS: f64 = 2.0;
/// `engine.js:40` px/s² while airborne.
pub const GRAVITY: f64 = 2600.0;
/// `engine.js:41` horizontal damping per second in the air.
pub const AIR_DRAG: f64 = 0.86;
/// `engine.js:42` px/s for a 56px pet at speed 1.0.
pub const BASE_SPEED: f64 = 26.0;
/// `engine.js:43` cursor notice radius.
pub const NOTICE_R: f64 = 170.0;
/// `engine.js:74` desktop pet vs card pet size.
pub const OVERLAY_SIZE_FACTOR: f64 = 1.7;
/// `engine.js:86-87` finished sprite height band (CSS px).
pub const PET_MIN_H: f64 = 16.0;
/// `engine.js:87` (`PET_MAX_H`).
pub const PET_MAX_H: f64 = 512.0;
/// `engine.js:98-99` sanity band for `M`.
pub const DISPLAY_SCALE_MIN: f64 = 0.25;
/// `engine.js:99` (`DISPLAY_SCALE_MAX`).
pub const DISPLAY_SCALE_MAX: f64 = 4.0;
/// `engine.js:102-103` band for `K`.
pub const DISPLAY_TASTE_MIN: f64 = 0.5;
/// `engine.js:103` (`DISPLAY_TASTE_MAX`).
pub const DISPLAY_TASTE_MAX: f64 = 2.0;
/// `engine.js:132` first z-index handed out by `lift()` is `Z_START + 1`.
pub const Z_START: u64 = 10;
/// `engine.js:1925` per-frame step cap (s).
pub const DT_CAP: f64 = 0.05;

/// `engine.js:49-59` — each state degrades to whatever clip the sprite set has.
pub fn clip_chain(kind: &str) -> &'static [&'static str] {
    match kind {
        "walk" => &["walk", "walk_fast", "run", "idle"],
        "run" => &["run", "walk_fast", "walk", "idle"],
        "lie" => &["lie", "idle", "stand"],
        "swipe" => &["swipe", "idle", "stand"],
        "ball" => &["with_ball", "lie", "idle"],
        "air" => &["fall_from_grab", "jump", "run", "swipe", "idle"],
        "held" => &["swipe", "jump", "idle"],
        "land" => &["land", "idle"],
        // `CLIP_CHAIN[kind] || CLIP_CHAIN.idle`
        _ => &["idle", "stand", "lie", "walk"],
    }
}

/// `engine.js:115` — returns the MIDPOINT when `lo > hi`, deliberately (load-bearing).
pub fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if lo > hi {
        (lo + hi) / 2.0
    } else if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// `engine.js:125-128` — a pet's own size multiplier, sanitised (missing → 1).
pub fn pet_factor(v: Option<f64>) -> f64 {
    match v {
        Some(n) if n.is_finite() && n > 0.0 => clamp(n, 0.1, 8.0),
        _ => 1.0,
    }
}

/// JS `Math.round` (half rounds toward +∞).
///
/// Source: JS `Math.round` as used at `engine.js:1406-1407`.
pub fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|n| n.is_finite())
}

/// Pet state (`this.state` strings in `engine.js`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
/// `engine.js:155` (`this.state`), states keyed by `CLIP_CHAIN` `engine.js:49-59`.
pub enum State {
    Idle,
    Walk,
    Run,
    Lie,
    Swipe,
    Air,
    Held,
    Hop,
    Land,
    Roam,
    Dance,
    Chase,
}

impl State {
    /// State name as the JS string (`engine.js:155`).
    pub fn as_str(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Walk => "walk",
            State::Run => "run",
            State::Lie => "lie",
            State::Swipe => "swipe",
            State::Air => "air",
            State::Held => "held",
            State::Hop => "hop",
            State::Land => "land",
            State::Roam => "roam",
            State::Dance => "dance",
            State::Chase => "chase",
        }
    }
    /// `engine.js:62` — states that neither start nor answer a meeting.
    pub fn busy(self) -> bool {
        matches!(self, State::Held | State::Air | State::Hop | State::Land)
    }
}

/// `'platform'` (bound to a card top) or `'free'` (roaming the desktop).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
/// `engine.js:146` (`spec.mode === 'free' ? 'free' : 'platform'`).
pub enum Mode {
    #[default]
    Platform,
    Free,
}

/// One sprite set (`manifest.species[].variants[]`, F6 §1.2): action → file, and the
/// `metrics.json` opaque box per action `[cw, ch, bx, by, bw, bh]`.
#[derive(Clone, Debug, Default, PartialEq)]
/// `engine.js:404-409` (`clipFor` reads `variant.clips`).
pub struct Variant {
    /// Shared-object identity in JS; pets with the same key share load-time measurements.
    pub key: String,
    /// Insertion-ordered (`Object.keys(clips)[0]` is the last-resort clip).
    pub clips: Vec<(String, String)>,
    pub m: HashMap<String, [f64; 6]>,
    /// Reference-clip height (`baseH`); 0 = unknown.
    pub base_h: f64,
}

impl Variant {
    /// `engine.js:406` (`this.variant.clips[action]`).
    pub fn clip(&self, action: &str) -> Option<&str> {
        self.clips
            .iter()
            .find(|(a, _)| a == action)
            .map(|(_, s)| s.as_str())
            .filter(|s| !s.is_empty())
    }
}

/// Constructor spec, `engine.js:137` `{ id, species, variant, mode, x, y, platformId, dir, size }`.
#[derive(Clone, Debug, Default)]
pub struct PetSpec {
    pub id: String,
    /// `species.scale` (`SPECIES_SCALE`).
    pub species_scale: f64,
    pub variant: Variant,
    pub mode: Mode,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub platform_id: Option<String>,
    pub dir: Option<f64>,
    pub size: Option<f64>,
}

/// `PetLayer.jsx:109-121` (`onRects`): card-pane rects (sorted by y) to platforms. The topmost
/// level (within [`LEVEL_EPS`]) is the window header and is dropped; each card is inset 2px.
pub fn platforms_from_pane_rects(rects: &[PaneRect]) -> Vec<Platform> {
    let Some(top) = rects.first().map(|r| r.y) else {
        return Vec::new();
    };
    rects
        .iter()
        .filter(|r| r.y > top + LEVEL_EPS)
        .map(|r| Platform {
            id: r.id.clone(),
            x1: r.x + 2.0,
            x2: r.x + r.w - 2.0,
            y: r.y,
        })
        .collect()
}

/// One measured card pane in stage px (`usePaneRects` item).
#[derive(Clone, Debug, PartialEq)]
/// `PetLayer.jsx:109-121` (`onRects` input from `usePaneRects`, `PetLayer.jsx:122`).
pub struct PaneRect {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
}

/// A card top the pet can stand on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
/// `engine.js:1725` (`setPlatforms`), `engine.js:1747` (`platformById`).
pub struct Platform {
    pub id: String,
    pub x1: f64,
    pub x2: f64,
    pub y: f64,
}

/// One screen in world coordinates (`setDisplays`, `engine.js:1672`).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Display {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Resting floor (work-area bottom − margin).
    pub floor: f64,
    /// Display scaleFactor; `None` on old payloads.
    pub sf: Option<f64>,
    /// Real PPI (EDID); `None`/0 = unknown.
    pub ppi: Option<f64>,
    /// Per-display taste `K`.
    pub k: Option<f64>,
}

/// World options, defaults `engine.js:1465-1468`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Opts {
    pub speed: f64,
    pub size: f64,
    pub liveliness: f64,
    pub follow: bool,
    pub dance: bool,
    pub shadows: bool,
    pub calm: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            speed: 1.0,
            size: 26.0,
            liveliness: 50.0,
            follow: true,
            dance: true,
            shadows: true,
            calm: false,
        }
    }
}

/// `Object.assign(this.opts, opts)` partial update (`engine.js:1706`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OptsPatch {
    pub speed: Option<f64>,
    pub size: Option<f64>,
    pub liveliness: Option<f64>,
    pub follow: Option<bool>,
    pub dance: Option<bool>,
    pub shadows: Option<bool>,
    pub calm: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// `engine.js:1505` (`this.cursor = { x, y, inside }`).
pub struct Cursor {
    pub x: f64,
    pub y: f64,
    pub inside: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// `engine.js:900` (`this.target = { x, y }`).
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// `engine.js:1445-1449` (`bounds()`).
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// `engine.js:850-857` (`roamBounds()`).
pub struct Bounds {
    pub x1: f64,
    pub x2: f64,
    pub y1: f64,
    pub y2: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LastCursor {
    x: f64,
    y: f64,
    t: f64,
}

/// The world's source of `Math.random()`: a seeded [`fastrand::Rng`] by default, or any
/// `[0,1)` function (tests install the JS harness's LCG to replay its exact sequence).
///
/// Source: `engine.js:129-130` (`rand`/`pick` over `Math.random()`).
pub struct Rng(Box<dyn FnMut() -> f64 + Send>);

impl Rng {
    /// Seeded stand-in for `Math.random()` (`engine.js:129`).
    pub fn seeded(seed: u64) -> Rng {
        let mut r = fastrand::Rng::with_seed(seed);
        Rng(Box::new(move || r.f64()))
    }
    /// Any `[0,1)` source in place of `Math.random()` (`engine.js:129`).
    pub fn from_fn(f: impl FnMut() -> f64 + Send + 'static) -> Rng {
        Rng(Box::new(f))
    }
    /// One `Math.random()` draw (`engine.js:129`).
    pub fn f64(&mut self) -> f64 {
        (self.0)()
    }
}

impl std::fmt::Debug for Rng {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Rng")
    }
}

/// Everything a pet reads or writes on its world, split from `pets` so a pet method can
/// borrow the world mutably while the pet itself is borrowed.
#[derive(Debug)]
/// World state shared with pets, `engine.js:1462-1512` (constructor fields).
pub struct Ctx {
    pub opts: Opts,
    /// Hand-scaled widget multiplier (`engine.js:1470`).
    pub scale: f64,
    /// Loose-pet floor as a fraction of height when `displays` is empty.
    pub ground: f64,
    pub displays: Vec<Display>,
    /// `S`; 0 = not told.
    pub window_scale: f64,
    pub w: f64,
    pub h: f64,
    pub platforms: Vec<Platform>,
    pub cursor: Cursor,
    /// Injected clock (ms, like `performance.now()`).
    pub now_ms: f64,
    pub rng: Rng,
    /// z-index counter (module-global `Z` in JS; per world here).
    pub z: u64,
}

impl Ctx {
    fn rand(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.rng.f64() * (hi - lo)
    }
    fn random(&mut self) -> f64 {
        self.rng.f64()
    }
    fn pick<T: Clone>(&mut self, arr: &[T]) -> T {
        let i = (self.rng.f64() * arr.len() as f64) as usize;
        arr[i.min(arr.len() - 1)].clone()
    }

    /// `engine.js:1514` (`petHeight()`).
    pub fn pet_height(&self) -> f64 {
        self.opts.size * self.scale
    }

    /// `engine.js:1535` — `S`, told or inferred (largest `sf`, else 1).
    pub fn window_scale_of(&self) -> f64 {
        if self.window_scale > 0.0 {
            return self.window_scale;
        }
        let mut max = 0.0_f64;
        for d in &self.displays {
            if let Some(sf) = finite(d.sf)
                && sf > max
            {
                max = sf;
            }
        }
        if max > 0.0 { max } else { 1.0 }
    }

    /// `engine.js:1559` — `M`: PPI first, scaleFactor fallback, else 1; clamped.
    pub fn display_scale(&self, d: Option<&Display>) -> f64 {
        let Some(d) = d else { return 1.0 };
        let s = self.window_scale_of();
        if s.is_nan() || s <= 0.0 {
            return 1.0;
        }
        let m = match (finite(d.ppi), finite(d.sf)) {
            (Some(ppi), _) if ppi > 0.0 => ppi / (96.0 * s),
            (_, Some(sf)) if sf > 0.0 => sf / s,
            _ => return 1.0,
        };
        if !m.is_finite() || m <= 0.0 {
            return 1.0;
        }
        clamp(m, DISPLAY_SCALE_MIN, DISPLAY_SCALE_MAX)
    }

    /// `engine.js:1581` — `K`.
    pub fn display_taste(&self, d: Option<&Display>) -> f64 {
        let Some(d) = d else { return 1.0 };
        match finite(d.k) {
            Some(k) if k > 0.0 => clamp(k, DISPLAY_TASTE_MIN, DISPLAY_TASTE_MAX),
            _ => 1.0,
        }
    }

    /// `engine.js:1605` — screen under a point; column (x) wins over nearest rect.
    pub fn display_at(&self, x: f64, y: f64) -> Option<&Display> {
        if self.displays.is_empty() {
            return None;
        }
        let mut column: Option<&Display> = None;
        let mut column_dy = f64::INFINITY;
        let mut nearest: Option<&Display> = None;
        let mut nearest_dist = f64::INFINITY;
        for d in &self.displays {
            let dx = if x < d.x {
                d.x - x
            } else if x > d.x + d.width {
                x - (d.x + d.width)
            } else {
                0.0
            };
            let dy = if y < d.y {
                d.y - y
            } else if y > d.y + d.height {
                y - (d.y + d.height)
            } else {
                0.0
            };
            if dx == 0.0 && dy == 0.0 {
                return Some(d);
            }
            let spans = x >= d.x && x < d.x + d.width;
            if spans && dy < column_dy {
                column_dy = dy;
                column = Some(d);
            }
            let dist = dx * dx + dy * dy;
            if dist < nearest_dist {
                nearest_dist = dist;
                nearest = Some(d);
            }
        }
        column.or(nearest)
    }

    /// `engine.js:1626` — `(top, floor)` of the screen under a point.
    pub fn screen_span(&self, x: f64, y: f64) -> (f64, f64) {
        match self.display_at(x, y) {
            Some(d) => (d.y, d.floor),
            None => (0.0, self.h * self.ground),
        }
    }

    /// `engine.js:1747` (`platformById`).
    pub fn platform_by_id(&self, id: Option<&str>) -> Option<&Platform> {
        let id = id?;
        self.platforms.iter().find(|p| p.id == id)
    }

    /// `engine.js:1767` — nearest platform at/below `y` whose span (± `max(24,pad)`) holds `x`.
    pub fn landing_below(&self, x: f64, y: f64, pad: f64) -> Option<&Platform> {
        let tol = pad.max(24.0);
        let mut best = None;
        let mut best_y = f64::INFINITY;
        for p in &self.platforms {
            if p.y < y - 1.0 {
                continue;
            }
            if x < p.x1 - tol || x > p.x2 + tol {
                continue;
            }
            if p.y < best_y {
                best_y = p.y;
                best = Some(p);
            }
        }
        best
    }

    /// `engine.js:1779`.
    pub fn lowest(&self) -> Option<&Platform> {
        let mut best: Option<&Platform> = None;
        for p in &self.platforms {
            if best.is_none_or(|b| p.y > b.y) {
                best = Some(p);
            }
        }
        best
    }

    /// `engine.js:1785`.
    pub fn nearest(&self, x: f64, y: f64) -> Option<&Platform> {
        let mut best = None;
        let mut best_d = f64::INFINITY;
        for p in &self.platforms {
            let cx = clamp(x, p.x1, p.x2);
            let d = (x - cx).hypot(y - p.y);
            if d < best_d {
                best_d = d;
                best = Some(p);
            }
        }
        best
    }

    fn lift(&mut self) -> u64 {
        self.z += 1;
        self.z
    }
}

/// One pet. Fields mirror `engine.js:139-199`.
#[derive(Clone, Debug)]
pub struct Pet {
    pub id: String,
    pub species_scale: f64,
    pub variant: Variant,
    pub mode: Mode,
    pub platform_id: Option<String>,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
    /// −1 or 1.
    pub dir: f64,
    pub state: State,
    pub timer: f64,
    pub tilt: f64,
    pub bob: f64,
    pub tempo: f64,
    pub size_factor: f64,
    pub k: f64,
    pub display: Option<Display>,
    pub disp_m: f64,
    pub disp_k: f64,
    pub action: String,
    pub w: f64,
    pub h: f64,
    pub anchor_x: f64,
    pub anchor_y: f64,
    /// Current clip file (`this.clip`).
    pub clip: Option<String>,
    pub chasing: bool,
    pub target: Option<Point>,
    pub hop_cooldown: f64,
    pub came_from: Option<String>,
    pub hop_rest: f64,
    pub dance_t: f64,
    pub vx_now: f64,
    pub hop_t: f64,
    pub hop_dur: f64,
    pub hop_x0: f64,
    pub hop_y0: f64,
    pub hop_x1: f64,
    pub hop_y1: f64,
    pub hop_peak: f64,
    pub hop_to_id: Option<String>,
    pub grab_dx: f64,
    pub grab_dy: f64,
    pub throw_vx: f64,
    last_cursor: Option<LastCursor>,
    /// Sprite canvas size (`el.style.width/height`), 0 until a clip with metrics is laid out.
    pub canvas_w: f64,
    pub canvas_h: f64,
    /// `el.style.zIndex`; 0 = never lifted (stylesheet default).
    pub z: u64,
    /// Shadow `<div>` inline style: size from `layoutClip`, opacity/position from `render`.
    pub shadow_w: f64,
    pub shadow_h: f64,
    pub shadow_opacity: f64,
    pub shadow_x: f64,
    pub shadow_y: f64,
    pub shadow_scale: f64,
}

/// One drawable per pet, the replacement for the `<img>` + shadow `<div>` inline styles.
#[derive(Clone, Debug, PartialEq)]
/// `engine.js:1391-1442` (`Pet.render` inline styles).
pub struct RenderItem {
    pub id: String,
    /// Clip file relative to the asset base; `None` = nothing to draw yet.
    pub clip: Option<String>,
    pub action: String,
    /// Canvas top-left (`translate3d(px, py)`), already `Math.round`ed.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Transform origin (character feet) inside the canvas.
    pub origin_x: f64,
    pub origin_y: f64,
    /// Degrees.
    pub tilt: f64,
    /// `scaleX(dir)`: true when facing left (−1).
    pub flip: bool,
    pub z: u64,
    pub held: bool,
    pub shadow: ShadowItem,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// `engine.js:1412-1442` (shadow element styles).
pub struct ShadowItem {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub opacity: f64,
    pub scale: f64,
}

/// Snapshot of the pet being vaulted (avoids a double mutable borrow in `resolveMeetings`).
#[derive(Clone, Copy, Debug)]
struct Other {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Pet {
    /// `engine.js:139-199`. RNG draw order: x?, dir?, timer, bob, tempo.
    pub fn new(ctx: &mut Ctx, spec: PetSpec) -> Pet {
        let x = match spec.x {
            Some(x) => x,
            None => ctx.rand(0.2, 0.8) * ctx.w,
        };
        let dir = match spec.dir {
            Some(d) => d,
            None => {
                if ctx.random() < 0.5 {
                    -1.0
                } else {
                    1.0
                }
            }
        };
        let timer = ctx.rand(0.2, 1.6);
        // JS literal `6.28`, not TAU: kept so the phase matches bit for bit.
        #[allow(clippy::approx_constant)]
        let bob = ctx.random() * 6.28;
        let tempo = ctx.rand(0.82, 1.22);
        let mut pet = Pet {
            id: spec.id,
            species_scale: spec.species_scale,
            variant: spec.variant,
            mode: spec.mode,
            platform_id: spec.platform_id,
            x,
            y: spec.y.unwrap_or(0.0),
            vx: 0.0,
            vy: 0.0,
            dir,
            state: State::Idle,
            timer,
            tilt: 0.0,
            bob,
            tempo,
            size_factor: pet_factor(spec.size),
            k: 1.0,
            display: None,
            disp_m: 1.0,
            disp_k: 1.0,
            action: "idle".into(),
            w: 24.0,
            h: 24.0,
            anchor_x: 0.0,
            anchor_y: 0.0,
            clip: None,
            chasing: false,
            target: None,
            hop_cooldown: 0.0,
            came_from: None,
            hop_rest: 0.0,
            dance_t: 0.0,
            vx_now: 0.0,
            hop_t: 0.0,
            hop_dur: 0.0,
            hop_x0: 0.0,
            hop_y0: 0.0,
            hop_x1: 0.0,
            hop_y1: 0.0,
            hop_peak: 0.0,
            hop_to_id: None,
            grab_dx: 0.0,
            grab_dy: 0.0,
            throw_vx: 0.0,
            last_cursor: None,
            canvas_w: 0.0,
            canvas_h: 0.0,
            z: 0,
            shadow_w: 0.0,
            shadow_h: 0.0,
            shadow_opacity: 0.0,
            shadow_x: 0.0,
            shadow_y: 0.0,
            shadow_scale: 1.0,
        };
        pet.set_clip("idle");
        pet.apply_size(ctx);
        if pet.mode == Mode::Platform {
            pet.snap(ctx);
        }
        pet
    }

    fn platform<'a>(&self, ctx: &'a Ctx) -> Option<&'a Platform> {
        ctx.platform_by_id(self.platform_id.as_deref())
    }

    // ── sizing ──────────────────────────────────────────────────────────────

    /// `engine.js:233` — one scale factor for the whole pet from its reference clip.
    pub fn apply_size(&mut self, ctx: &mut Ctx) {
        let d = self.governing_display(ctx);
        let m = ctx.display_scale(d.as_ref());
        let k = ctx.display_taste(d.as_ref());
        let target = clamp(
            ctx.pet_height() * self.species_scale * self.size_factor * m * k,
            PET_MIN_H,
            PET_MAX_H,
        );
        self.disp_m = m;
        self.disp_k = k;
        let base = if self.variant.base_h != 0.0 && !self.variant.base_h.is_nan() {
            self.variant.base_h
        } else {
            target
        };
        self.k = target / base;
        let (w_old, h_old) = (self.w, self.h);
        self.layout_clip();
        if self.state == State::Held {
            self.regrab(ctx, w_old, h_old);
        }
    }

    /// `engine.js:279` — governing screen with a seam deadband.
    pub fn governing_display(&mut self, ctx: &Ctx) -> Option<Display> {
        let Some(d) = ctx.display_at(self.x, self.y) else {
            return self.display.clone();
        };
        if self.display.as_ref().is_none_or(|cur| cur.id == d.id) {
            self.display = Some(d.clone());
            return self.display.clone();
        }
        let pad = (self.w * 0.5).max(8.0);
        let inside = d.width <= pad * 2.0 || (self.x >= d.x + pad && self.x <= d.x + d.width - pad);
        if !inside {
            return self.display.clone();
        }
        self.display = Some(d.clone());
        self.display.clone()
    }

    /// `engine.js:323` — the only place location changes a live pet's size.
    pub fn apply_display_size(&mut self, ctx: &mut Ctx) {
        if matches!(self.state, State::Held | State::Air | State::Hop) {
            return;
        }
        let Some(d) = self.governing_display(ctx) else {
            return;
        };
        let m = ctx.display_scale(Some(&d));
        let k = ctx.display_taste(Some(&d));
        let same = |a: f64, b: f64| (a - b).abs() <= b.abs() * 0.005;
        if same(m, self.disp_m) && same(k, self.disp_k) {
            return;
        }
        self.apply_size(ctx);
        self.target = None;
        if self.mode == Mode::Platform {
            self.snap(ctx);
        } else {
            self.settle_to_floor(ctx);
        }
        self.clamp_to_world(ctx);
    }

    /// `engine.js:354`.
    pub fn set_size_factor(&mut self, ctx: &mut Ctx, size: Option<f64>) {
        let f = pet_factor(size);
        if f == self.size_factor {
            return;
        }
        self.size_factor = f;
        self.apply_size(ctx);
        if self.mode == Mode::Platform {
            self.snap(ctx);
        }
    }

    /// `engine.js:370` — size/anchor the sprite for the current clip.
    pub fn layout_clip(&mut self) {
        let Some(&[cw, ch, bx, by, bw, bh]) = self.variant.m.get(&self.action) else {
            return;
        };
        let k = self.k;
        self.w = (bw * k).max(6.0);
        self.h = (bh * k).max(6.0);
        self.anchor_x = (bx + bw / 2.0) * k;
        self.anchor_y = (by + bh) * k;
        self.canvas_w = (cw * k).max(1.0);
        self.canvas_h = (ch * k).max(1.0);
        self.shadow_w = js_round(self.w * 0.82);
        self.shadow_h = js_round(self.h * 0.18).max(3.0);
    }

    // ── clips ───────────────────────────────────────────────────────────────

    /// `engine.js:404`.
    pub fn clip_for(&self, kind: &str) -> Option<String> {
        for action in clip_chain(kind) {
            if self.variant.clip(action).is_some() {
                return Some((*action).to_string());
            }
        }
        self.variant.clips.first().map(|(a, _)| a.clone())
    }

    /// `engine.js:411`.
    pub fn set_clip(&mut self, kind: &str) {
        let Some(action) = self.clip_for(kind) else {
            return;
        };
        let Some(src) = self.variant.clip(&action).map(str::to_string) else {
            return;
        };
        if self.clip.as_deref() == Some(src.as_str()) {
            return;
        }
        self.clip = Some(src);
        self.action = action;
        self.layout_clip();
    }

    fn lift(&mut self, ctx: &mut Ctx) {
        self.z = ctx.lift();
    }

    // ── platforms ───────────────────────────────────────────────────────────

    /// `engine.js:435` — keep the drawn character inside the world and above the floor.
    pub fn clamp_to_world(&mut self, ctx: &Ctx) {
        let half_w = self.w * 0.5;
        let (w, h) = (ctx.w, ctx.h);
        if w > 0.0 {
            self.x = clamp(self.x, half_w, w - half_w);
        }
        if h > 0.0 {
            let (top, floor) = ctx.screen_span(self.x, self.y);
            let bottom = if floor.is_finite() { h.min(floor) } else { h };
            let head = if top.is_finite() && top > 0.0 {
                top + self.h
            } else {
                self.h
            };
            self.y = clamp(self.y, if head <= bottom { head } else { self.h }, bottom);
        }
    }

    /// `engine.js:479`.
    pub fn snap(&mut self, ctx: &Ctx) {
        if self.mode == Mode::Free {
            return;
        }
        let Some(p) = self.platform(ctx) else { return };
        self.x = clamp(self.x, p.x1 + self.w * 0.4, p.x2 - self.w * 0.4);
        self.y = p.y;
        self.clamp_to_world(ctx);
    }

    /// `engine.js:489`.
    pub fn move_to(&mut self, ctx: &mut Ctx, platform: &Platform, keep_x: bool) {
        self.platform_id = Some(platform.id.clone());
        self.came_from = None;
        if !keep_x {
            let lo = platform.x1 + self.w;
            let hi = platform.x2 - self.w;
            self.x = if lo > hi {
                (platform.x1 + platform.x2) / 2.0
            } else {
                ctx.rand(lo, hi)
            };
        }
        self.snap(ctx);
        self.state = State::Land;
        self.timer = 0.35;
        self.set_clip("land");
    }

    /// `engine.js:540`.
    fn roomy_of(&self, cards: Vec<Platform>) -> Vec<Platform> {
        let fits = |k: f64| -> Vec<Platform> {
            cards
                .iter()
                .filter(|p| p.x2 - p.x1 > self.w * k)
                .cloned()
                .collect()
        };
        let easy = fits(1.5);
        if easy.is_empty() { fits(1.1) } else { easy }
    }

    fn off(&self, p: &Platform) -> f64 {
        (p.x1 + p.x2 - 2.0 * self.x).abs()
    }

    /// `engine.js:546` — cards on the nearest level up (−1) / down (+1), nearest in x first.
    pub fn level_cards(&self, ctx: &Ctx, delta: i32) -> Vec<Platform> {
        let Some(here) = self.platform(ctx) else {
            return vec![];
        };
        let cand: Vec<Platform> = ctx
            .platforms
            .iter()
            .filter(|p| {
                if delta < 0 {
                    p.y < here.y - LEVEL_EPS
                } else {
                    p.y > here.y + LEVEL_EPS
                }
            })
            .cloned()
            .collect();
        let side = self.roomy_of(cand);
        let Some(first) = side.first() else {
            return vec![];
        };
        let mut best = first;
        for p in &side[1..] {
            if (p.y - here.y).abs() < (best.y - here.y).abs() {
                best = p;
            }
        }
        let level = best.y;
        let mut out: Vec<Platform> = side
            .iter()
            .filter(|p| (p.y - level).abs() <= LEVEL_EPS)
            .cloned()
            .collect();
        // Array#sort is stable; so is sort_by.
        out.sort_by(|a, b| self.off(a).total_cmp(&self.off(b)));
        out
    }

    /// `engine.js:564`.
    pub fn level_step(&self, ctx: &Ctx, delta: i32) -> Option<Platform> {
        self.level_cards(ctx, delta).into_iter().next()
    }

    /// `engine.js:581` — other cards on the pet's own level, nearest in x first.
    pub fn row_cards(&self, ctx: &Ctx) -> Vec<Platform> {
        let Some(here) = self.platform(ctx) else {
            return vec![];
        };
        let cand: Vec<Platform> = ctx
            .platforms
            .iter()
            .filter(|p| p.id != here.id && (p.y - here.y).abs() <= LEVEL_EPS)
            .cloned()
            .collect();
        let mut out = self.roomy_of(cand);
        out.sort_by(|a, b| self.off(a).total_cmp(&self.off(b)));
        out
    }

    /// `engine.js:591` — move one platform up (−1) / down (+1).
    pub fn step(&mut self, ctx: &mut Ctx, delta: i32) -> bool {
        if self.mode == Mode::Free {
            return false;
        }
        let Some(next) = self.level_step(ctx, delta) else {
            return false;
        };
        if Some(next.id.as_str()) == self.platform_id.as_deref() {
            return false;
        }
        self.hop_to_platform(ctx, &next);
        true
    }

    // ── interaction ─────────────────────────────────────────────────────────

    /// `engine.js:601`.
    pub fn grab(&mut self, ctx: &mut Ctx, cx: f64, cy: f64) {
        self.state = State::Held;
        self.chasing = false;
        self.grab_dx = self.x - cx;
        self.grab_dy = self.y - cy;
        self.last_cursor = Some(LastCursor {
            x: cx,
            y: cy,
            t: ctx.now_ms,
        });
        self.vx = 0.0;
        self.vy = 0.0;
        self.lift(ctx);
        self.set_clip("held");
    }

    /// `engine.js:634` — legal position for a dragged pet (floor of the proposed screen).
    pub fn drag_clamp(&self, ctx: &Ctx, px: f64, py: f64) -> Point {
        let x = clamp(px, self.w * 0.5, ctx.w - self.w * 0.5);
        let (_, floor) = ctx.screen_span(x, py);
        let bottom = if floor.is_finite() {
            ctx.h.min(floor)
        } else {
            ctx.h
        };
        let y = if self.h > bottom {
            bottom
        } else {
            clamp(py, self.h, bottom)
        };
        Point { x, y }
    }

    /// `engine.js:659`.
    fn regrab(&mut self, ctx: &Ctx, w_old: f64, h_old: f64) {
        if w_old > 0.0 {
            self.grab_dx *= self.w / w_old;
        }
        if h_old > 0.0 {
            self.grab_dy *= self.h / h_old;
        }
        let Some(c) = self.last_cursor else { return };
        let p = self.drag_clamp(ctx, c.x + self.grab_dx, c.y + self.grab_dy);
        self.x = p.x;
        self.y = p.y;
    }

    /// `engine.js:669`.
    pub fn drag_to(&mut self, ctx: &Ctx, cx: f64, cy: f64) {
        let now = ctx.now_ms;
        let last = self.last_cursor.unwrap_or(LastCursor {
            x: cx,
            y: cy,
            t: now,
        });
        let dt = (now - last.t).max(8.0) / 1000.0;
        let dx = cx - last.x;
        let at = self.drag_clamp(ctx, cx + self.grab_dx, cy + self.grab_dy);
        self.x = at.x;
        self.y = at.y;
        let vx = dx / dt;
        self.tilt = clamp(-vx * 0.02, -18.0, 18.0);
        if vx.abs() > 40.0 {
            self.dir = if vx > 0.0 { 1.0 } else { -1.0 };
        }
        self.throw_vx = vx;
        self.last_cursor = Some(LastCursor {
            x: cx,
            y: cy,
            t: now,
        });
    }

    /// `engine.js:692`.
    pub fn release(&mut self, ctx: &mut Ctx) {
        if self.mode == Mode::Free {
            let b = self.roam_bounds(ctx);
            self.x = clamp(self.x, b.x1, b.x2);
            self.y = clamp(self.y, b.y1, b.y2);
            self.clamp_to_world(ctx);
            self.state = State::Roam;
            self.target = None;
            self.set_clip("idle");
            return;
        }
        self.state = State::Air;
        self.vx = clamp(self.throw_vx * 0.45, -900.0, 900.0);
        self.vy = 0.0;
        self.set_clip("air");
    }

    /// `engine.js:716`.
    pub fn poke(&mut self, ctx: &Ctx) {
        if self.state == State::Held {
            return;
        }
        self.state = State::Swipe;
        self.timer = 0.55;
        self.set_clip("swipe");
        self.face_cursor(ctx);
    }

    /// `engine.js:724`.
    pub fn face_cursor(&mut self, ctx: &Ctx) {
        if !ctx.cursor.inside {
            return;
        }
        self.dir = if ctx.cursor.x >= self.x { 1.0 } else { -1.0 };
    }

    /// `engine.js:729`.
    pub fn toggle_chase(&mut self) -> bool {
        self.chasing = !self.chasing;
        if self.chasing {
            self.state = State::Chase;
            self.set_clip("run");
        } else {
            self.state = State::Idle;
            self.timer = 0.6;
            self.set_clip("idle");
        }
        self.chasing
    }

    // ── leaps ───────────────────────────────────────────────────────────────

    /// `engine.js:748` — parabolic arc.
    pub fn hop_to(&mut self, ctx: &mut Ctx, x1: f64, y1: f64, peak: f64) {
        self.state = State::Hop;
        self.hop_t = 0.0;
        self.hop_dur = clamp((x1 - self.x).hypot(y1 - self.y) / 420.0, 0.34, 0.95);
        self.hop_x0 = self.x;
        self.hop_y0 = self.y;
        self.hop_x1 = x1;
        self.hop_y1 = y1;
        self.hop_peak = peak;
        if (x1 - self.x).abs() > 4.0 {
            self.dir = if x1 > self.x { 1.0 } else { -1.0 };
        }
        self.hop_cooldown = 1.1;
        self.lift(ctx);
        self.set_clip("air");
    }

    /// `engine.js:771`.
    pub fn hop_to_platform(&mut self, ctx: &mut Ctx, p: &Platform) {
        let landing = clamp(self.x, p.x1 + self.w * 0.5, p.x2 - self.w * 0.5);
        let dy = (p.y - self.y).abs();
        self.came_from = self.platform_id.clone();
        self.hop_rest = ctx.rand(2.4, 4.2);
        self.hop_to_id = Some(p.id.clone());
        self.hop_to(ctx, landing, p.y, (dy * 0.5 + self.h * 0.7).min(90.0));
    }

    /// `engine.js:784`.
    fn hop_over(&mut self, ctx: &mut Ctx, other: Other) -> bool {
        let clearance = (self.w + other.w) / 2.0 + 12.0;
        let mut landing = other.x + self.dir * clearance;
        if self.mode == Mode::Platform {
            let Some(p) = self.platform(ctx) else {
                return false;
            };
            let lo = p.x1 + self.w * 0.4;
            let hi = p.x2 - self.w * 0.4;
            if landing < lo || landing > hi {
                return false;
            }
            self.hop_to_id = Some(p.id.clone());
        } else {
            let b = self.roam_bounds(ctx);
            landing = clamp(landing, b.x1, b.x2);
            self.hop_to_id = None;
        }
        self.hop_to(ctx, landing, other.y, self.h.max(other.h) * 0.8 + 10.0);
        true
    }

    /// `engine.js:807`.
    fn yield_to(&mut self, ctx: &mut Ctx) {
        if self.state.busy() || self.state == State::Dance {
            return;
        }
        self.state = State::Idle;
        self.timer = ctx.rand(0.45, 0.8);
        self.hop_cooldown = 0.9;
        self.set_clip("idle");
    }

    /// `engine.js:817`.
    pub fn set_mode(&mut self, ctx: &Ctx, mode: Mode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.target = None;
        self.chasing = false;
        if mode == Mode::Free {
            self.state = State::Roam;
            self.set_clip("walk");
            return;
        }
        let p = ctx
            .landing_below(self.x, self.y, self.w * 0.5)
            .or_else(|| ctx.nearest(self.x, self.y));
        if let Some(p) = p {
            self.platform_id = Some(p.id.clone());
        }
        self.state = State::Air;
        self.vx = 0.0;
        self.vy = 0.0;
        self.set_clip("air");
    }

    // ── free roaming ────────────────────────────────────────────────────────

    /// `engine.js:850`.
    pub fn roam_bounds(&self, ctx: &Ctx) -> Bounds {
        let (top, floor) = ctx.screen_span(self.x, self.y);
        Bounds {
            x1: self.w * 0.6,
            x2: ctx.w - self.w * 0.6,
            y1: top + self.h + 24.0,
            y2: floor - 6.0,
        }
    }

    /// `engine.js:873` — hop (never snap) onto the floor of the screen under the pet.
    pub fn settle_to_floor(&mut self, ctx: &mut Ctx) {
        let b = self.roam_bounds(ctx);
        let y = if b.y1 > b.y2 {
            b.y2
        } else {
            clamp(self.y, b.y1, b.y2)
        };
        if (self.y - y).abs() <= 1.0 {
            return;
        }
        self.hop_to_id = None;
        let peak = ((y - self.y).abs() * 0.45 + self.h * 0.6).min(120.0);
        self.hop_to(ctx, self.x, y, peak);
        self.target = None;
    }

    /// `engine.js:892`.
    pub fn pick_roam_target(&mut self, ctx: &mut Ctx) {
        let b = self.roam_bounds(ctx);
        let reach = if ctx.random() < 0.25 {
            ctx.w * 0.6
        } else {
            ctx.w * 0.22
        };
        let tx = clamp(self.x + ctx.rand(-reach, reach), b.x1, b.x2);
        let ty = if ctx.random() < 0.55 {
            self.y
        } else {
            let span = ctx.h * 0.3;
            clamp(self.y + ctx.rand(-span, span), b.y1, b.y2)
        };
        self.target = Some(Point { x: tx, y: ty });
    }

    // ── behaviour ───────────────────────────────────────────────────────────

    /// `engine.js:921` — walking pace (CSS px/s); `K` divided back out.
    pub fn speed_px(&self, ctx: &Ctx) -> f64 {
        let taste = if self.disp_k > 0.0 { self.disp_k } else { 1.0 };
        BASE_SPEED * (self.h / taste / 56.0) * ctx.opts.speed * self.tempo
    }

    /// `engine.js:930`.
    pub fn start_dance(&mut self, ctx: &mut Ctx) {
        self.state = State::Dance;
        self.dance_t = 0.0;
        self.timer = ctx.rand(2.6, 6.5);
        self.set_clip("walk");
    }

    /// `engine.js:937-939` (`wantsDance`).
    pub fn wants_dance(ctx: &Ctx) -> bool {
        ctx.opts.dance && !ctx.opts.calm
    }

    /// `engine.js:960`.
    pub fn pick_hop_target(&mut self, ctx: &mut Ctx) -> Option<Platform> {
        let up = self.level_cards(ctx, -1);
        let down = self.level_cards(ctx, 1);
        if up.is_empty() && down.is_empty() {
            return None;
        }
        let came = self.came_from.clone();
        let not_back = |p: &Platform| Some(p.id.as_str()) != came.as_deref();
        let straight: Vec<Platform> = up
            .first()
            .into_iter()
            .chain(down.first())
            .cloned()
            .collect();
        let fresh: Vec<Platform> = straight.iter().filter(|p| not_back(p)).cloned().collect();
        let diagonal: Vec<Platform> = up
            .iter()
            .skip(1)
            .chain(down.iter().skip(1))
            .filter(|p| not_back(p))
            .cloned()
            .collect();
        let beside: Vec<Platform> = self
            .row_cards(ctx)
            .into_iter()
            .filter(|p| not_back(p))
            .collect();

        if !beside.is_empty() && ctx.random() < 0.22 {
            return Some(ctx.pick(&beside));
        }
        if !fresh.is_empty() {
            if !diagonal.is_empty() && ctx.random() < 0.3 {
                return Some(ctx.pick(&diagonal));
            }
            return Some(ctx.pick(&fresh));
        }
        if !diagonal.is_empty() {
            return Some(ctx.pick(&diagonal));
        }
        if !beside.is_empty() {
            return Some(ctx.pick(&beside));
        }
        if straight.is_empty() {
            None
        } else {
            Some(ctx.pick(&straight))
        }
    }

    /// `engine.js:987` — weighted next activity.
    pub fn decide(&mut self, ctx: &mut Ctx) {
        if self.mode == Mode::Free {
            self.state = State::Roam;
            self.target = None;
            return;
        }
        if ctx.platforms.is_empty() {
            self.state = State::Idle;
            self.timer = ctx.rand(0.5, 1.5);
            self.set_clip("idle");
            return;
        }
        let live = ctx.opts.liveliness / 100.0;
        let roll = ctx.random();
        let rest_w = 0.40 - live * 0.28;
        let run_w = 0.08 + live * 0.20;
        let dance_w = if Self::wants_dance(ctx) {
            0.06 + live * 0.12
        } else {
            0.0
        };
        let hop_w = if ctx.platforms.len() > 1 && self.hop_rest <= 0.0 {
            0.10 + live * 0.16
        } else {
            0.0
        };

        let mut cut = rest_w;
        if roll < cut {
            let lazy = ctx.random() < 0.45 && self.variant.clip("lie").is_some();
            self.state = if lazy { State::Lie } else { State::Idle };
            self.timer = ctx.rand(1.8, 6.0) * (1.4 - live);
            self.set_clip(if lazy { "lie" } else { "idle" });
            return;
        }
        cut += hop_w;
        if roll < cut
            && let Some(target) = self.pick_hop_target(ctx)
        {
            self.hop_to_platform(ctx, &target);
            return;
        }
        cut += dance_w;
        if roll < cut {
            self.start_dance(ctx);
            return;
        }
        cut += run_w;
        if roll < cut {
            self.state = State::Run;
            self.timer = ctx.rand(1.2, 3.2);
            self.set_clip("run");
            return;
        }
        self.state = State::Walk;
        self.timer = ctx.rand(2.5, 8.0);
        self.set_clip("walk");
        if ctx.random() < 0.35 {
            self.dir *= -1.0;
        }
    }

    /// `engine.js:1041` — look at / occasionally chase a nearby cursor.
    pub fn curiosity(&mut self, ctx: &mut Ctx, dt: f64) {
        let o = &ctx.opts;
        if !o.follow || !ctx.cursor.inside || o.calm {
            return;
        }
        let dx = ctx.cursor.x - self.x;
        let dy = ctx.cursor.y - self.y;
        let d = dx.hypot(dy);
        if d > NOTICE_R {
            return;
        }
        if matches!(self.state, State::Idle | State::Lie) {
            self.dir = if dx >= 0.0 { 1.0 } else { -1.0 };
            if d < 110.0 && ctx.random() < dt * 0.9 {
                self.state = State::Chase;
                self.set_clip("run");
            }
        } else if self.state == State::Walk && d < 120.0 && ctx.random() < dt * 0.5 {
            self.state = State::Chase;
            self.set_clip("run");
        }
    }

    fn enter_roam(&mut self) {
        self.state = State::Roam;
        self.target = None;
    }

    /// `engine.js:1062` — one simulation step.
    pub fn update(&mut self, ctx: &mut Ctx, dt: f64) {
        self.vx_now = 0.0;
        if self.hop_cooldown > 0.0 {
            self.hop_cooldown -= dt;
        }
        if self.hop_rest > 0.0 {
            self.hop_rest -= dt;
        }

        match self.state {
            State::Held => {}
            State::Air => self.update_air(ctx, dt),
            State::Hop => self.update_hop(ctx, dt),
            State::Roam => self.update_roam(ctx, dt),
            State::Dance => {
                self.dance_t += dt;
                self.timer -= dt;
                self.dir = if ((self.dance_t / 0.5).floor() as i64) % 2 == 0 {
                    1.0
                } else {
                    -1.0
                };
                if self.timer <= 0.0 || !Self::wants_dance(ctx) {
                    if self.mode == Mode::Free {
                        self.enter_roam();
                    } else {
                        self.decide(ctx);
                    }
                }
            }
            State::Land => {
                self.timer -= dt;
                if self.timer <= 0.0 {
                    if self.mode == Mode::Free {
                        self.enter_roam();
                    } else {
                        self.decide(ctx);
                    }
                }
            }
            State::Chase => self.update_chase(ctx, dt),
            State::Swipe | State::Idle | State::Lie => {
                self.timer -= dt;
                self.curiosity(ctx, dt);
                if self.timer <= 0.0 {
                    if self.chasing {
                        self.state = State::Chase;
                        self.set_clip("run");
                    } else if ctx.opts.calm {
                        self.timer = 3.0;
                        self.set_clip("idle");
                    } else {
                        self.decide(ctx);
                    }
                }
            }
            State::Walk | State::Run => self.update_walk(ctx, dt),
        }

        self.apply_display_size(ctx);
        if self.state != State::Held {
            self.tilt += (0.0 - self.tilt) * (dt * 9.0).min(1.0);
        }
        let moving = self.vx_now.abs();
        let sp = self.speed_px(ctx);
        self.bob += dt
            * if moving > sp * 1.6 {
                15.0
            } else if moving > 0.5 {
                9.0
            } else {
                2.5
            };
    }

    /// `engine.js:1071-1155`.
    fn update_air(&mut self, ctx: &mut Ctx, dt: f64) {
        if self.mode == Mode::Free {
            self.enter_roam();
            return;
        }
        let prev_y = self.y;
        self.vy += GRAVITY * dt;
        self.vx *= AIR_DRAG.powf(dt);
        self.y += self.vy * dt;
        self.x += self.vx * dt;
        if self.x < self.w * 0.5 {
            self.x = self.w * 0.5;
            self.vx = self.vx.abs() * 0.55;
        }
        if self.x > ctx.w - self.w * 0.5 {
            self.x = ctx.w - self.w * 0.5;
            self.vx = -self.vx.abs() * 0.55;
        }
        if let Some(p) = ctx.landing_below(self.x, prev_y, self.w * 0.5).cloned()
            && self.y >= p.y
        {
            self.platform_id = Some(p.id);
            self.came_from = None;
            self.y = p.y;
            self.vy = 0.0;
            self.vx = 0.0;
            self.state = State::Land;
            self.timer = 0.3;
            self.set_clip("land");
            self.snap(ctx);
            return;
        }
        if self.y > ctx.h + (self.h + 24.0).max(120.0) {
            if let Some(ground) = ctx.lowest().cloned() {
                self.move_to(ctx, &ground, false);
                return;
            }
            let half_w = self.w * 0.5;
            let (lo, hi) = (half_w, ctx.w - half_w);
            self.x = if lo > hi {
                ctx.w / 2.0
            } else {
                clamp(self.x, lo, hi)
            };
            self.y = ctx.h - 8.0;
            self.vy = 0.0;
            self.vx = 0.0;
            self.clamp_to_world(ctx);
            self.platform_id = None;
            self.state = State::Idle;
            self.timer = ctx.rand(0.6, 1.4);
            self.set_clip("idle");
        }
    }

    /// `engine.js:1157-1195`.
    fn update_hop(&mut self, ctx: &mut Ctx, dt: f64) {
        self.hop_t += dt;
        let t = (self.hop_t / self.hop_dur).min(1.0);
        self.x = self.hop_x0 + (self.hop_x1 - self.hop_x0) * t;
        self.y = (self.hop_y0 + (self.hop_y1 - self.hop_y0) * t)
            - (std::f64::consts::PI * t).sin() * self.hop_peak;
        self.clamp_to_world(ctx);
        self.tilt = (std::f64::consts::PI * t).cos() * 9.0 * self.dir;
        if t >= 1.0 {
            self.x = self.hop_x1;
            self.y = self.hop_y1;
            self.tilt = 0.0;
            self.clamp_to_world(ctx);
            let target_ok = ctx.platform_by_id(self.hop_to_id.as_deref()).is_some();
            if target_ok {
                self.platform_id = self.hop_to_id.clone();
                self.state = State::Land;
                self.timer = 0.22;
                self.set_clip("land");
                self.snap(ctx);
            } else if self.mode == Mode::Platform {
                self.state = State::Air;
                self.vy = 0.0;
                self.set_clip("air");
            } else {
                self.state = State::Land;
                self.timer = 0.22;
                self.set_clip("land");
            }
            self.hop_to_id = None;
        }
    }

    /// `engine.js:1197-1234`.
    fn update_roam(&mut self, ctx: &mut Ctx, dt: f64) {
        if self.target.is_none() {
            self.pick_roam_target(ctx);
        }
        let b = self.roam_bounds(ctx);
        let Some(target) = self.target else { return };
        let dx = target.x - self.x;
        let dy = target.y - self.y;

        if dy.abs() > 10.0 {
            self.hop_to_id = None;
            let x1 = clamp(self.x + clamp(dx, -240.0, 240.0), b.x1, b.x2);
            let y1 = clamp(target.y, b.y1, b.y2);
            let peak = (dy.abs() * 0.45 + self.h * 0.6).min(120.0);
            self.hop_to(ctx, x1, y1, peak);
            self.target = None;
            return;
        }
        if dx.abs() < 5.0 {
            self.target = None;
            if Self::wants_dance(ctx) && ctx.random() < 0.28 {
                self.start_dance(ctx);
                return;
            }
            let lie = ctx.random() < 0.3 && self.variant.clip("lie").is_some();
            self.state = if lie { State::Lie } else { State::Idle };
            self.timer = ctx.rand(0.8, 3.5) * (1.4 - ctx.opts.liveliness / 100.0);
            self.set_clip(self.state.as_str());
            return;
        }
        let dash = dx.abs() > ctx.w * 0.25;
        self.set_clip(if dash { "run" } else { "walk" });
        self.dir = if dx > 0.0 { 1.0 } else { -1.0 };
        self.vx_now = self.dir * self.speed_px(ctx) * if dash { 2.4 } else { 1.0 };
        self.x = clamp(self.x + self.vx_now * dt, b.x1, b.x2);
        self.settle_to_floor(ctx);
        self.curiosity(ctx, dt);
    }

    /// `engine.js:1254-1297`.
    fn update_chase(&mut self, ctx: &mut Ctx, dt: f64) {
        let cursor = ctx.cursor;
        let target_x;
        let mut lock_y = None;
        if self.mode == Mode::Free {
            let b = self.roam_bounds(ctx);
            target_x = clamp(cursor.x, b.x1, b.x2);
            let ty = clamp(cursor.y, b.y1, b.y2);
            let dy = ty - self.y;
            if dy.abs() > 26.0 && self.hop_cooldown <= 0.0 {
                self.hop_to_id = None;
                let x1 = clamp(self.x + clamp(target_x - self.x, -200.0, 200.0), b.x1, b.x2);
                let peak = (dy.abs() * 0.4 + self.h * 0.5).min(110.0);
                self.hop_to(ctx, x1, ty, peak);
                return;
            }
        } else {
            let Some(p) = self.platform(ctx) else {
                self.state = State::Idle;
                return;
            };
            target_x = clamp(cursor.x, p.x1 + self.w * 0.4, p.x2 - self.w * 0.4);
            lock_y = Some(p.y);
        }
        let dx = target_x - self.x;
        if !cursor.inside || dx.abs() < 6.0 {
            self.state = State::Swipe;
            self.timer = 0.6;
            self.set_clip("swipe");
            self.face_cursor(ctx);
            return;
        }
        self.dir = if dx > 0.0 { 1.0 } else { -1.0 };
        self.vx_now = self.dir * self.speed_px(ctx) * 3.1;
        self.x += self.vx_now * dt;
        if let Some(y) = lock_y {
            self.y = y;
        }
        self.clamp_to_world(ctx);
    }

    /// `engine.js:1312-1368`.
    fn update_walk(&mut self, ctx: &mut Ctx, dt: f64) {
        if self.mode == Mode::Free {
            self.enter_roam();
            return;
        }
        let Some(p) = self.platform(ctx).cloned() else {
            if ctx.platforms.is_empty() {
                self.state = State::Idle;
                self.timer = ctx.rand(0.6, 1.4);
                self.set_clip("idle");
            } else {
                self.state = State::Air;
                self.vy = 0.0;
                self.set_clip("air");
            }
            return;
        };
        let pace = self.speed_px(ctx) * if self.state == State::Run { 2.6 } else { 1.0 };
        self.vx_now = self.dir * pace;
        self.x += self.vx_now * dt;
        self.y = p.y;
        self.timer -= dt;
        self.curiosity(ctx, dt);

        let lo = p.x1 + self.w * 0.4;
        let hi = p.x2 - self.w * 0.4;
        if lo > hi {
            self.x = (p.x1 + p.x2) / 2.0;
            self.state = State::Idle;
            self.timer = ctx.rand(0.4, 1.4);
            self.set_clip("idle");
        } else if self.x <= lo || self.x >= hi {
            self.x = clamp(self.x, lo, hi);
            self.dir *= -1.0;
            self.state = State::Idle;
            self.timer = ctx.rand(0.4, 1.4);
            self.set_clip("idle");
        } else if self.timer <= 0.0 {
            if ctx.opts.calm {
                self.state = State::Idle;
                self.timer = 4.0;
                self.set_clip("idle");
            } else {
                self.decide(ctx);
            }
        }
        self.clamp_to_world(ctx);
    }

    /// `engine.js:1391` — presentation (sway/bob/tilt) + shadow; never moves `x`/`y`.
    pub fn render(&mut self, ctx: &Ctx) -> RenderItem {
        let calm = ctx.opts.calm;
        let mut bob_y = if self.vx_now.abs() > 0.5 && !calm {
            self.bob.sin() * 0.9
        } else {
            0.0
        };
        let mut tilt = self.tilt;
        let mut sway_x = 0.0;
        if self.state == State::Dance && !calm {
            let beat = self.dance_t * 7.4;
            sway_x = beat.sin() * 2.6;
            bob_y -= (beat * 2.0).sin().abs() * 3.2;
            tilt += beat.sin() * 9.0;
        }
        let px = js_round(self.x + sway_x - self.anchor_x);
        let py = js_round(self.y - self.anchor_y + bob_y);

        if !ctx.opts.shadows {
            self.shadow_opacity = 0.0;
        } else {
            let mut ground_y = self.y;
            let mut spread = 1.0;
            if self.mode == Mode::Free {
                let lift = if self.state == State::Hop {
                    clamp((self.hop_y1 - self.y) / 160.0, 0.0, 1.0)
                } else {
                    0.0
                };
                self.shadow_opacity = 0.42 * (1.0 - lift * 0.7);
                ground_y = if self.state == State::Hop {
                    self.hop_y1
                } else {
                    self.y
                };
                spread = 1.0 + lift * 0.4;
            } else if matches!(self.state, State::Air | State::Held | State::Hop) {
                let p = ctx
                    .landing_below(self.x, self.y, self.w * 0.5)
                    .or_else(|| ctx.lowest());
                if let Some(p) = p {
                    ground_y = p.y;
                    let gap = clamp((ground_y - self.y) / 320.0, 0.0, 1.0);
                    spread = 1.0 + gap * 0.5;
                    self.shadow_opacity = 0.55 * (1.0 - gap * 0.75);
                }
            } else {
                self.shadow_opacity = 0.5;
            }
            self.shadow_x = js_round(self.x - self.shadow_w / 2.0);
            self.shadow_y = js_round(ground_y - self.shadow_h / 2.0);
            // `spread.toFixed(2)`
            self.shadow_scale = (spread * 100.0).round() / 100.0;
        }

        RenderItem {
            id: self.id.clone(),
            clip: self.clip.clone(),
            action: self.action.clone(),
            x: px,
            y: py,
            w: self.canvas_w,
            h: self.canvas_h,
            origin_x: self.anchor_x,
            origin_y: self.anchor_y,
            tilt: (tilt * 10.0).round() / 10.0,
            flip: self.dir < 0.0,
            z: self.z,
            held: self.state == State::Held,
            shadow: ShadowItem {
                x: self.shadow_x,
                y: self.shadow_y,
                w: self.shadow_w,
                h: self.shadow_h,
                opacity: self.shadow_opacity,
                scale: self.shadow_scale,
            },
        }
    }

    /// `engine.js:1445`.
    pub fn bounds(&self) -> Rect {
        let left = self.x - self.w / 2.0;
        let top = self.y - self.h;
        Rect {
            left,
            top,
            right: left + self.w,
            bottom: top + self.h,
        }
    }

    /// `engine.js:1451`.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        let b = self.bounds();
        x >= b.left && x <= b.right && y >= b.top && y <= b.bottom
    }
}

/// Construction options, `engine.js:1462` `{ opts, scale = 1, ground = 1 }` + RNG seed.
#[derive(Clone, Debug)]
pub struct WorldInit {
    pub opts: OptsPatch,
    pub scale: f64,
    pub ground: f64,
    pub seed: u64,
}

impl Default for WorldInit {
    fn default() -> Self {
        WorldInit {
            opts: OptsPatch::default(),
            scale: 1.0,
            ground: 1.0,
            seed: 0,
        }
    }
}

fn apply_patch(o: &mut Opts, p: &OptsPatch) {
    if let Some(v) = p.speed {
        o.speed = v;
    }
    if let Some(v) = p.size {
        o.size = v;
    }
    if let Some(v) = p.liveliness {
        o.liveliness = v;
    }
    if let Some(v) = p.follow {
        o.follow = v;
    }
    if let Some(v) = p.dance {
        o.dance = v;
    }
    if let Some(v) = p.shadows {
        o.shadows = v;
    }
    if let Some(v) = p.calm {
        o.calm = v;
    }
}

/// The stage: size, platforms, settings, pets and the frame loop (`engine.js:1461`).
#[derive(Debug)]
pub struct World {
    pub ctx: Ctx,
    pub pets: Vec<Pet>,
    /// "this world should animate" (`running`).
    pub running: bool,
    /// A frame is pending (`raf !== 0`). The host schedules one `frame()` call while true.
    pub scheduled: bool,
    pub last: f64,
}

impl World {
    /// `engine.js:1462` (`new World({ ... })`).
    pub fn new(init: WorldInit) -> World {
        let mut opts = Opts::default();
        apply_patch(&mut opts, &init.opts);
        World {
            ctx: Ctx {
                opts,
                scale: init.scale,
                ground: init.ground,
                displays: vec![],
                window_scale: 0.0,
                w: 0.0,
                h: 0.0,
                platforms: vec![],
                cursor: Cursor {
                    x: -9999.0,
                    y: -9999.0,
                    inside: false,
                },
                now_ms: 0.0,
                rng: Rng::seeded(init.seed),
                z: Z_START,
            },
            pets: vec![],
            running: false,
            scheduled: false,
            last: 0.0,
        }
    }

    /// Advance the injected clock (`performance.now()`).
    ///
    /// Source: `engine.js:1922-1925` (`frame(now)` clock).
    pub fn set_now(&mut self, now_ms: f64) {
        self.ctx.now_ms = now_ms;
    }

    /// `engine.js:1514` (`petHeight()`).
    pub fn pet_height(&self) -> f64 {
        self.ctx.pet_height()
    }

    /// `engine.js:1517`.
    pub fn set_window_scale(&mut self, s: f64) {
        let next = if s.is_finite() && s > 0.0 { s } else { 0.0 };
        if next == self.ctx.window_scale {
            return;
        }
        self.ctx.window_scale = next;
        for p in &mut self.pets {
            p.apply_size(&mut self.ctx);
        }
    }

    /// `engine.js:1633` — keep each pet at the same fraction of the world.
    pub fn set_size(&mut self, w: f64, h: f64) {
        if w == self.ctx.w && h == self.ctx.h {
            return;
        }
        let (ow, oh) = (self.ctx.w, self.ctx.h);
        let before: Vec<(f64, f64)> = self
            .pets
            .iter()
            .map(|p| {
                (
                    if ow != 0.0 { p.x / ow } else { 0.5 },
                    if oh != 0.0 { p.y / oh } else { 0.5 },
                )
            })
            .collect();
        self.ctx.w = w;
        self.ctx.h = h;
        for (p, (xf, yf)) in self.pets.iter_mut().zip(before) {
            p.x = xf * w;
            if p.mode == Mode::Free {
                let b = p.roam_bounds(&self.ctx);
                p.y = clamp(yf * h, b.y1, b.y2);
            } else {
                p.snap(&self.ctx);
            }
            p.clamp_to_world(&self.ctx);
            p.apply_display_size(&mut self.ctx);
        }
    }

    /// `engine.js:1672` — replace the screens (old payloads without `sf`/`ppi` still install).
    pub fn set_displays(&mut self, list: Vec<Display>, window_scale: Option<f64>) {
        self.ctx.displays = list
            .into_iter()
            .filter(|d| {
                d.x.is_finite()
                    && d.y.is_finite()
                    && d.width > 0.0
                    && d.height > 0.0
                    && d.floor.is_finite()
            })
            .collect();
        if let Some(s) = window_scale
            && s.is_finite()
            && s > 0.0
        {
            self.ctx.window_scale = s;
        }
        for p in &mut self.pets {
            p.display = None;
            if p.mode == Mode::Free {
                let b = p.roam_bounds(&self.ctx);
                p.x = clamp(p.x, b.x1, b.x2);
                p.y = clamp(p.y, b.y1, b.y2);
            }
            p.apply_display_size(&mut self.ctx);
        }
    }

    /// `engine.js:1700`.
    pub fn set_scale(&mut self, scale: f64) {
        if scale == self.ctx.scale {
            return;
        }
        self.ctx.scale = scale;
        for p in &mut self.pets {
            p.apply_size(&mut self.ctx);
        }
    }

    /// `engine.js:1706`.
    pub fn set_opts(&mut self, patch: &OptsPatch) {
        let size_changed = patch.size.is_some_and(|s| s != self.ctx.opts.size);
        apply_patch(&mut self.ctx.opts, patch);
        if size_changed {
            for p in &mut self.pets {
                p.apply_size(&mut self.ctx);
            }
        }
    }

    /// `engine.js:1725` — replace the ground; pets whose card vanished fall.
    pub fn set_platforms(&mut self, list: Vec<Platform>) {
        self.ctx.platforms = list;
        for pet in &mut self.pets {
            if pet.mode != Mode::Platform {
                continue;
            }
            let free_state = !matches!(pet.state, State::Held | State::Air | State::Hop);
            let alive = self
                .ctx
                .platform_by_id(pet.platform_id.as_deref())
                .is_some();
            if alive {
                if free_state {
                    pet.snap(&self.ctx);
                }
            } else if free_state {
                pet.platform_id = None;
                pet.state = State::Air;
                pet.vy = 0.0;
                pet.vx = 0.0;
                pet.set_clip("air");
            }
        }
    }

    /// `engine.js:1796` — the only place `pets` grows; wakes a parked loop.
    pub fn add(&mut self, spec: PetSpec) -> &mut Pet {
        let pet = Pet::new(&mut self.ctx, spec);
        self.pets.push(pet);
        self.wake();
        let i = self.pets.len() - 1;
        &mut self.pets[i]
    }

    /// `engine.js:1805-1810` (`remove`).
    pub fn remove(&mut self, id: &str) {
        if let Some(i) = self.pets.iter().position(|p| p.id == id) {
            self.pets.remove(i);
        }
    }

    /// `engine.js:1812` (`byId`).
    pub fn by_id(&self, id: &str) -> Option<&Pet> {
        self.pets.iter().find(|p| p.id == id)
    }

    /// `engine.js:1812` (`byId`), mutable.
    pub fn by_id_mut(&mut self, id: &str) -> Option<&mut Pet> {
        self.pets.iter_mut().find(|p| p.id == id)
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.pets.iter().position(|p| p.id == id)
    }

    /// `engine.js:1814-1817` (`clear`).
    pub fn clear(&mut self) {
        self.pets.clear();
    }

    /// `engine.js:1819` — topmost (last) first.
    pub fn pet_at(&self, x: f64, y: f64) -> Option<&Pet> {
        self.pets.iter().rev().find(|p| p.contains(x, y))
    }

    /// `engine.js:1827-1838` (`setCursor`).
    pub fn set_cursor(&mut self, x: f64, y: f64, inside: bool) {
        self.ctx.cursor = Cursor { x, y, inside };
    }

    /// Image-load fallback (`engine.js:217-224`): a clip with no `metrics.json` entry measures
    /// itself from the decoded frame. Shared with every pet of the same variant, as in JS.
    pub fn clip_loaded(&mut self, pet_id: &str, natural_w: f64, natural_h: f64) {
        let Some(i) = self.index_of(pet_id) else {
            return;
        };
        let (key, action) = {
            let p = &self.pets[i];
            (p.variant.key.clone(), p.action.clone())
        };
        if self.pets[i].variant.m.contains_key(&action) || natural_h.is_nan() || natural_h <= 0.0 {
            return;
        }
        let m = [natural_w, natural_h, 0.0, 0.0, natural_w, natural_h];
        for p in &mut self.pets {
            if p.variant.key == key || p.id == pet_id {
                p.variant.m.entry(action.clone()).or_insert(m);
                if p.variant.base_h == 0.0 {
                    p.variant.base_h = natural_h;
                }
            }
        }
        self.pets[i].apply_size(&mut self.ctx);
    }

    // per-pet helpers the host/pointer layer calls

    /// `engine.js:817` (`Pet.setMode`).
    pub fn set_mode(&mut self, id: &str, mode: Mode) {
        if let Some(i) = self.index_of(id) {
            self.pets[i].set_mode(&self.ctx, mode);
        }
    }

    /// `engine.js:354` (`Pet.setSizeFactor`).
    pub fn set_size_factor(&mut self, id: &str, size: Option<f64>) {
        if let Some(i) = self.index_of(id) {
            self.pets[i].set_size_factor(&mut self.ctx, size);
        }
    }

    /// `engine.js:591` (`Pet.step`).
    pub fn step(&mut self, id: &str, delta: i32) -> bool {
        match self.index_of(id) {
            Some(i) => self.pets[i].step(&mut self.ctx, delta),
            None => false,
        }
    }

    /// `engine.js:601` (`Pet.grab`).
    pub fn grab(&mut self, id: &str, x: f64, y: f64) {
        if let Some(i) = self.index_of(id) {
            self.pets[i].grab(&mut self.ctx, x, y);
        }
    }

    /// `engine.js:669` (`Pet.dragTo`).
    pub fn drag_to(&mut self, id: &str, x: f64, y: f64) {
        if let Some(i) = self.index_of(id) {
            self.pets[i].drag_to(&self.ctx, x, y);
        }
    }

    /// `engine.js:692` (`Pet.release`).
    pub fn release(&mut self, id: &str) {
        if let Some(i) = self.index_of(id) {
            self.pets[i].release(&mut self.ctx);
        }
    }

    /// `engine.js:716` (`Pet.poke`).
    pub fn poke(&mut self, id: &str) {
        if let Some(i) = self.index_of(id) {
            self.pets[i].poke(&self.ctx);
        }
    }

    /// `engine.js:729` (`Pet.toggleChase`).
    pub fn toggle_chase(&mut self, id: &str) -> bool {
        match self.index_of(id) {
            Some(i) => self.pets[i].toggle_chase(),
            None => false,
        }
    }

    /// `engine.js:1840` — one vaults, the other holds still.
    pub fn resolve_meetings(&mut self) {
        let n = self.pets.len();
        for i in 0..n {
            {
                let a = &self.pets[i];
                if a.hop_cooldown > 0.0 || a.state.busy() {
                    continue;
                }
            }
            for j in (i + 1)..n {
                let (a, b) = (&self.pets[i], &self.pets[j]);
                if b.hop_cooldown > 0.0 || b.state.busy() {
                    continue;
                }
                if (a.y - b.y).abs() > 14.0 {
                    continue;
                }
                if a.mode == Mode::Platform
                    && b.mode == Mode::Platform
                    && a.platform_id != b.platform_id
                {
                    continue;
                }
                if a.vx_now.abs() < 1.0 && b.vx_now.abs() < 1.0 {
                    continue;
                }
                let dx = b.x - a.x;
                let gap = dx.abs() - (a.w + b.w) / 2.0;
                if gap > 10.0 {
                    continue;
                }
                let sign = if dx == 0.0 { 1.0 } else { dx.signum() };
                let closing = (a.vx_now - b.vx_now) * sign;
                if closing <= 1.0 && gap > -2.0 {
                    continue;
                }
                let (ji, si) = if a.vx_now.abs() >= b.vx_now.abs() {
                    (i, j)
                } else {
                    (j, i)
                };
                let s = &self.pets[si];
                let other = Other {
                    x: s.x,
                    y: s.y,
                    w: s.w,
                    h: s.h,
                };
                let jx = self.pets[ji].x;
                self.pets[ji].dir = if other.x >= jx { 1.0 } else { -1.0 };
                if self.pets[ji].hop_over(&mut self.ctx, other) {
                    self.pets[si].yield_to(&mut self.ctx);
                } else {
                    self.pets[ji].dir *= -1.0;
                    self.pets[ji].hop_cooldown = 0.8;
                    self.pets[si].hop_cooldown = 0.8;
                }
                break;
            }
        }
    }

    /// `engine.js:1892` — schedule a frame if wanted and none is pending; fresh clock.
    pub fn wake(&mut self) {
        if !self.running || self.scheduled || self.pets.is_empty() {
            return;
        }
        self.last = self.ctx.now_ms;
        self.scheduled = true;
    }

    /// `engine.js:1900` — idempotent.
    pub fn start(&mut self) {
        if self.running {
            return;
        }
        self.running = true;
        self.last = self.ctx.now_ms;
        self.scheduled = true;
    }

    /// `engine.js:1916` — really stop; no frame left queued.
    pub fn stop(&mut self) {
        self.running = false;
        self.scheduled = false;
    }

    /// `engine.js:1922` — update all → resolve meetings → render. Returns `None` when not
    /// running. Afterwards `scheduled` says whether the host should call again (parks when empty).
    pub fn frame(&mut self, now_ms: f64) -> Option<Vec<RenderItem>> {
        self.scheduled = false;
        self.ctx.now_ms = now_ms;
        if !self.running {
            return None;
        }
        let dt = ((now_ms - self.last) / 1000.0).min(DT_CAP);
        self.last = now_ms;
        self.step_dt(dt);
        let out = self.render();
        if !self.pets.is_empty() {
            self.scheduled = true;
        }
        Some(out)
    }

    /// Update every pet by `dt` then resolve meetings (no clock, no scheduling).
    ///
    /// Source: `engine.js:1927-1928` (update loop + `resolveMeetings` in `frame`).
    pub fn step_dt(&mut self, dt: f64) {
        for p in &mut self.pets {
            p.update(&mut self.ctx, dt);
        }
        self.resolve_meetings();
    }

    /// Render list in draw order (later pets over earlier; `z` overrides).
    ///
    /// Source: `engine.js:1929` (`pet.render()` per frame), `engine.js:1391`.
    pub fn render(&mut self) -> Vec<RenderItem> {
        let ctx = &self.ctx;
        self.pets.iter_mut().map(|p| p.render(ctx)).collect()
    }
}
