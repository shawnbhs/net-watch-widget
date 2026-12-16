//! Port of `tests/pets_engine_regression.mjs` (fake clock / RAF / RNG), row for row.
//! The JS harness's `Math.random` LCG is replayed bit for bit through `Rng::from_fn`; the
//! fake RAF queue is `World::scheduled` (one pending frame at most), `tick(ms)` advances the
//! clock and runs the pending frame. Each JS `test(...)` is one `#[test]` here, same order.

use nw_pets_engine::*;
use std::collections::HashMap;

const SEED: u32 = 0x2f6e2b1;

/// `Math.random = () => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; ... }` in doubles:
/// the product overflows 2^53, so it is computed in f64 and ToInt32'd exactly as JS does.
fn lcg() -> Rng {
    let mut seed = SEED as f64;
    Rng::from_fn(move || {
        let prod = seed * 1103515245.0 + 12345.0; // f64 rounding as JS
        let int = (prod as i128).rem_euclid(1i128 << 32) as u32; // ToInt32 (sign irrelevant after mask)
        seed = (int & 0x7fff_ffff) as f64;
        seed / 2147483648.0
    })
}

/// The test harness world: clock at 0, LCG installed.
struct Env {
    world: World,
    clock: f64,
    /// JS `{ leaks: true }`: a live loop is the end state under test.
    leaks: bool,
}

impl Env {
    fn new(opts: OptsPatch, scale: f64) -> Env {
        let mut world = World::new(WorldInit {
            opts,
            scale,
            ground: 1.0,
            seed: 0,
        });
        world.ctx.rng = lcg();
        Env {
            world,
            clock: 0.0,
            leaks: false,
        }
    }
    /// `tick(ms)`: advance the clock, run the frame that was pending (if any); returns how many ran.
    fn tick(&mut self, ms: f64) -> usize {
        self.clock += ms;
        self.world.set_now(self.clock);
        if self.world.scheduled {
            self.world.frame(self.clock);
            1
        } else {
            0
        }
    }
    fn pending(&self) -> usize {
        usize::from(self.world.scheduled)
    }
    fn now(&mut self, ms: f64) {
        self.clock = ms;
        self.world.set_now(ms);
    }
}

impl Drop for Env {
    /// The JS harness fails a test that ends with a frame still scheduled (unless `leaks`).
    fn drop(&mut self) {
        if !std::thread::panicking() && !self.leaks {
            assert_eq!(
                self.pending(),
                0,
                "test finished with a frame still scheduled"
            );
        }
    }
}

fn size26() -> OptsPatch {
    OptsPatch {
        size: Some(26.0),
        ..Default::default()
    }
}

fn variant() -> Variant {
    let kinds = ["idle", "walk", "run", "air", "land", "held", "swipe"];
    let bx = [32.0, 32.0, 0.0, 0.0, 32.0, 32.0];
    Variant {
        key: "test".into(),
        base_h: 32.0,
        clips: kinds
            .iter()
            .map(|k| (k.to_string(), format!("{k}.png")))
            .collect(),
        m: kinds
            .iter()
            .map(|k| (k.to_string(), bx))
            .collect::<HashMap<_, _>>(),
    }
}

fn spec(id: &str) -> PetSpec {
    PetSpec {
        id: id.into(),
        species_scale: 1.0,
        variant: variant(),
        mode: Mode::Platform,
        platform_id: Some("card1".into()),
        dir: Some(1.0),
        ..Default::default()
    }
}

fn free(id: &str) -> PetSpec {
    PetSpec {
        mode: Mode::Free,
        platform_id: None,
        ..spec(id)
    }
}

fn card() -> Platform {
    Platform {
        id: "card1".into(),
        x1: 20.0,
        x2: 380.0,
        y: 200.0,
    }
}

fn disp(id: &str, x: f64, y: f64, w: f64, h: f64, floor: f64) -> Display {
    Display {
        id: id.into(),
        x,
        y,
        width: w,
        height: h,
        floor,
        ..Default::default()
    }
}

/// `scene({ x, y })`: 400x300 world, one card, pet p1 placed at (x, y).
fn scene_at(x: f64, y: f64) -> Env {
    let mut env = Env::new(size26(), 1.0);
    env.world.set_size(400.0, 300.0);
    env.world.set_platforms(vec![card()]);
    env.world.add(spec("p1"));
    let p = env.world.by_id_mut("p1").unwrap();
    p.x = x;
    p.y = y;
    env
}

fn scene() -> Env {
    scene_at(370.0, 200.0)
}

fn pet(env: &mut Env) -> &mut Pet {
    env.world.pets.first_mut().unwrap()
}

#[test]
fn lcg_matches_js_first_draws() {
    // Expected values computed with IEEE doubles exactly as the JS expression evaluates.
    let mut r = lcg();
    let got = [r.f64(), r.f64(), r.f64()];
    assert_eq!(
        got,
        [0.5163158886134624, 0.32068347930908203, 0.23721981048583984]
    );
}

// ── taskbar / floor clamp ─────────────────────────────────────────────────

#[test]
fn a_pet_driven_past_the_bottom_rests_on_the_taskbar_edge_not_behind_it() {
    let mut env = Env::new(size26(), 1.0);
    env.world.set_size(400.0, 400.0);
    env.world
        .set_displays(vec![disp("1", 0.0, 0.0, 400.0, 400.0, 360.0)], None);
    env.world.add(free("p1"));
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.x = 200.0;
    p.y = 395.0;
    p.clamp_to_world(ctx);
    assert_eq!(p.y, 360.0, "the pet must stop at the work-area floor");
}

#[test]
fn the_floor_clamp_never_pushes_a_pet_below_the_world_when_no_display_is_known() {
    let mut env = Env::new(size26(), 1.0);
    env.world.set_size(400.0, 400.0);
    env.world.set_displays(vec![], None);
    env.world.add(free("p1"));
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.x = 200.0;
    p.y = 900.0;
    p.clamp_to_world(ctx);
    assert!(
        p.y > 0.0 && p.y <= 400.0,
        "fallback to world box, got y={}",
        p.y
    );
}

#[test]
fn a_pet_at_y200_in_a_world_shrunk_to_h110_lands_on_110_not_90px_below_it() {
    let mut env = scene();
    assert_eq!(pet(&mut env).h, 26.0);
    assert_eq!(pet(&mut env).y, 200.0);
    env.world.set_size(140.0, 110.0);
    assert_eq!(pet(&mut env).y, 110.0);
}

#[test]
fn world_set_size_shrink_clamps_the_pet_on_both_axes() {
    let mut env = scene();
    env.world.set_size(140.0, 110.0);
    let (w, h) = (env.world.ctx.w, env.world.ctx.h);
    let p = pet(&mut env);
    let half_w = p.w * 0.5;
    assert!(
        p.x >= half_w - 1e-9 && p.x <= w - half_w + 1e-9,
        "x={}",
        p.x
    );
    assert!(p.y >= p.h - 1e-9 && p.y <= h + 1e-9, "y={}", p.y);
    assert_eq!(p.x, 127.0, "the right edge, not 129.5 out past it");
}

#[test]
fn a_series_of_shrinks_never_leaves_the_pet_outside_the_world() {
    let mut env = scene();
    for zoom in [1.0, 0.85, 0.7, 0.55, 0.45, 0.35] {
        env.world
            .set_size(js_round(400.0 * zoom), js_round(300.0 * zoom));
        let (w, h) = (env.world.ctx.w, env.world.ctx.h);
        let p = pet(&mut env);
        let half_w = p.w * 0.5;
        let lo = half_w.min(w - half_w);
        let hi = half_w.max(w - half_w);
        assert!(
            p.x >= lo - 1e-9 && p.x <= hi + 1e-9,
            "zoom {zoom}: x={}",
            p.x
        );
        assert!(p.y <= p.h.max(h) + 1e-9, "zoom {zoom}: y={}", p.y);
    }
}

#[test]
fn a_pet_wider_than_the_world_is_centred_not_pinned_to_an_edge() {
    let mut env = scene();
    env.world.set_size(20.0, 20.0);
    let w = env.world.ctx.w;
    let h = env.world.ctx.h;
    let p = pet(&mut env);
    assert_eq!(p.x, 10.0);
    assert_eq!(p.x, w / 2.0);
    assert_eq!(p.y, (p.h + h) / 2.0);
}

#[test]
fn drag_to_clamps_a_cursor_dragged_off_the_edge_of_the_world() {
    let mut env = scene();
    let (x, y) = (pet(&mut env).x, pet(&mut env).y);
    env.world.grab("p1", x, y);
    env.tick(0.0);
    env.world.drag_to("p1", 9999.0, 9999.0);
    let (w, h) = (env.world.ctx.w, env.world.ctx.h);
    let p = pet(&mut env);
    assert_eq!(p.x, w - p.w * 0.5);
    assert_eq!(p.y, h);
    env.world.drag_to("p1", -9999.0, -9999.0);
    let p = pet(&mut env);
    assert_eq!(p.x, p.w * 0.5);
    assert_eq!(p.y, p.h);
}

// ── frame loop lifecycle ──────────────────────────────────────────────────

#[test]
fn start_schedules_exactly_one_frame_and_is_idempotent() {
    let mut env = scene();
    env.leaks = true;
    env.world.start();
    assert_eq!(env.pending(), 1);
    env.world.start();
    env.world.start();
    assert_eq!(env.pending(), 1);
    env.tick(16.0);
    assert_eq!(env.pending(), 1, "the loop re-arms while pets exist");
}

#[test]
fn stop_really_cancels_the_queued_frame() {
    let mut env = scene();
    env.world.start();
    assert_eq!(env.pending(), 1);
    env.world.stop();
    assert!(!env.world.running);
    assert_eq!(env.pending(), 0);
    assert_eq!(env.tick(16.0), 0, "nothing runs after stop()");
}

#[test]
fn the_loop_parks_when_the_last_pet_is_removed_and_wakes_on_add() {
    let mut env = scene();
    env.leaks = true;
    env.world.start();
    env.tick(16.0);
    assert_eq!(env.pending(), 1);
    env.world.remove("p1");
    assert_eq!(env.world.pets.len(), 0);
    env.tick(16.0);
    assert_eq!(
        env.pending(),
        0,
        "the frame after the world empties must park"
    );
    assert!(env.world.running, "parked is not stopped");
    env.tick(16.0);
    env.tick(16.0);
    assert_eq!(env.pending(), 0);
    env.world.add(spec("p2"));
    assert_eq!(env.pending(), 1, "add() must wake the parked loop");
    env.tick(16.0);
    assert_eq!(env.pending(), 1);
    env.world.add(spec("p3"));
    assert_eq!(
        env.pending(),
        1,
        "add() while armed does not double-schedule"
    );
}

#[test]
fn an_empty_world_that_starts_parks_after_a_single_frame() {
    let mut env = Env::new(size26(), 1.0);
    env.leaks = true;
    env.world.set_size(400.0, 300.0);
    env.world.start();
    assert_eq!(env.pending(), 1);
    env.tick(16.0);
    assert_eq!(env.pending(), 0);
    env.world.add(free("p1"));
    assert_eq!(env.pending(), 1);
}

#[test]
fn add_while_stopped_does_not_start_a_loop_the_host_never_asked_for() {
    let mut env = scene();
    env.world.start();
    env.world.stop();
    assert_eq!(env.pending(), 0);
    env.world.add(spec("p2"));
    assert_eq!(env.pending(), 0);
}

#[test]
fn set_platforms_empty_drops_an_orphaned_pet_into_air_instead_of_stranding_it() {
    let mut env = scene();
    assert_eq!(pet(&mut env).platform_id.as_deref(), Some("card1"));
    env.world.set_platforms(vec![]);
    assert_eq!(pet(&mut env).state, State::Air);
    assert_eq!(pet(&mut env).platform_id, None);
}

#[test]
fn a_very_small_pet_still_has_a_non_zero_canvas() {
    let mut env = Env::new(
        OptsPatch {
            size: Some(1.0),
            ..Default::default()
        },
        0.35,
    );
    env.world.set_size(140.0, 110.0);
    env.world.set_platforms(vec![card()]);
    let p = env.world.add(PetSpec {
        size: Some(0.1),
        ..spec("tiny")
    });
    assert!(
        p.canvas_w >= 1.0 && p.canvas_h >= 1.0,
        "{}x{}",
        p.canvas_w,
        p.canvas_h
    );
}

// ── mixed-DPI fixture (F7 §8) ────────────────────────────────────────────

const WINDOW_SF: f64 = 1.65;
fn css(v: f64) -> f64 {
    v / WINDOW_SF
}
const PPI_SECONDARY: f64 = 102.30;
const PPI_PRIMARY: f64 = 167.76;
const SEC_ID: &str = "2121993299";
const PRI_ID: &str = "3828506604";

fn world_w() -> f64 {
    css(4481.0)
}
fn world_h() -> f64 {
    css(1601.0)
}
fn seam_x() -> f64 {
    css(1920.0)
}
fn overlap_css() -> f64 {
    css(1921.0) - css(1920.0)
}
fn mid_secondary() -> f64 {
    css(1921.0) / 2.0
}
fn mid_primary() -> f64 {
    css(1920.0) + css(2561.0) / 2.0
}

fn mixed_displays() -> Vec<Display> {
    vec![
        Display {
            id: SEC_ID.into(),
            x: css(0.0),
            y: css(255.0),
            width: css(1921.0),
            height: css(1082.0),
            floor: css(1337.0),
            sf: Some(1.10),
            ppi: Some(0.0),
            k: None,
        },
        Display {
            id: PRI_ID.into(),
            x: css(1920.0),
            y: css(0.0),
            width: css(2561.0),
            height: css(1601.0),
            floor: css(1530.0),
            sf: Some(1.65),
            ppi: Some(0.0),
            k: None,
        },
    ]
}

fn mixed_edid() -> Vec<Display> {
    let mut d = mixed_displays();
    d[0].ppi = Some(PPI_SECONDARY);
    d[1].ppi = Some(PPI_PRIMARY);
    d
}

fn mixed_legacy() -> Vec<Display> {
    let mut d = mixed_displays();
    for x in &mut d {
        x.sf = None;
        x.ppi = None;
    }
    d
}

struct Mixed {
    x: f64,
    y: f64,
    size: f64,
    scale: f64,
    displays: Vec<Display>,
    window_scale: Option<f64>,
}

impl Default for Mixed {
    fn default() -> Self {
        Mixed {
            x: mid_primary(),
            y: 700.0,
            size: 26.0,
            scale: 1.0,
            displays: mixed_displays(),
            window_scale: Some(WINDOW_SF),
        }
    }
}

fn mixed_scene(m: Mixed) -> Env {
    let mut env = Env::new(
        OptsPatch {
            size: Some(m.size),
            ..Default::default()
        },
        m.scale,
    );
    env.world.set_size(world_w(), world_h());
    env.world.set_displays(m.displays, m.window_scale);
    env.world.set_platforms(vec![]);
    env.world.add(PetSpec {
        x: Some(m.x),
        y: Some(m.y),
        ..free("p1")
    });
    env
}

fn gated(s: State) -> bool {
    matches!(s, State::Held | State::Air | State::Hop)
}

/// `sizeAt(pet, x)`: move the pet and let the display gate run.
fn size_at(env: &mut Env, x: f64) -> f64 {
    let ctx = &mut env.world.ctx;
    let p = &mut env.world.pets[0];
    assert!(!gated(p.state), "size_at on a pet in state {:?}", p.state);
    p.x = x;
    p.apply_display_size(ctx);
    p.h
}

fn apply_display_size(env: &mut Env) {
    let ctx = &mut env.world.ctx;
    env.world.pets[0].apply_display_size(ctx);
}

/// `settle(world, pet)`: run frames until the pet leaves held/air/hop.
fn settle(env: &mut Env, frames: usize) {
    let was = env.world.running;
    if !was {
        env.world.start();
    }
    let mut i = 0;
    while i < frames && gated(env.world.pets[0].state) {
        env.tick(16.0);
        i += 1;
    }
    if !was {
        env.world.stop();
    }
    assert!(
        !gated(env.world.pets[0].state),
        "pet stuck in {:?}",
        env.world.pets[0].state
    );
}

fn display_id_at(env: &Env, x: f64, y: f64) -> String {
    env.world.ctx.display_at(x, y).unwrap().id.clone()
}

#[test]
fn mixed_dpi_fixture_both_screens_install_and_the_numbers_are_css_px_not_dips() {
    let env = mixed_scene(Mixed::default());
    let ds = &env.world.ctx.displays;
    assert_eq!(ds.len(), 2);
    let span = ds.iter().map(|d| d.x + d.width).fold(f64::MIN, f64::max);
    assert!((span - env.world.ctx.w).abs() <= 0.5);
    let (lo, hi) = (&ds[0], &ds[1]);
    assert_eq!(lo.x, 0.0);
    assert_ne!(js_round(lo.width), 1746.0);
    assert!((lo.width - 1164.2424).abs() < 0.001);
    assert!((hi.width - 1552.1212).abs() < 0.001);
    assert!((hi.x - 1163.6364).abs() < 0.001);
    assert!((lo.floor - 810.3030).abs() < 0.001);
    assert!((hi.floor - 927.2727).abs() < 0.001);
    assert_ne!(lo.floor, hi.floor);
    assert_eq!(display_id_at(&env, mid_secondary(), 400.0), SEC_ID);
    assert_eq!(display_id_at(&env, mid_primary(), 400.0), PRI_ID);
    assert!(overlap_css() > 0.6 && overlap_css() < 0.61);
    assert_eq!(display_id_at(&env, seam_x() + 0.3, 400.0), SEC_ID);
}

#[test]
fn mixed_dpi_fixture_each_screen_keeps_its_own_floor_under_clamp_to_world() {
    let mut env = mixed_scene(Mixed::default());
    let (lo_f, hi_f) = (
        env.world.ctx.displays[0].floor,
        env.world.ctx.displays[1].floor,
    );
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.x = mid_secondary();
    p.y = 9999.0;
    p.clamp_to_world(ctx);
    assert!((p.y - lo_f).abs() < 0.5, "{}", p.y);
    p.x = mid_primary();
    p.y = 9999.0;
    p.clamp_to_world(ctx);
    assert!((p.y - hi_f).abs() < 0.5, "{}", p.y);
}

#[test]
fn a_pet_is_the_same_physical_size_on_both_monitors_which_means_a_different_pixel_size() {
    let mut env = mixed_scene(Mixed::default());
    let h_hi = size_at(&mut env, mid_primary());
    let w_hi = env.world.pets[0].w;
    let h_lo = size_at(&mut env, mid_secondary());
    let w_lo = env.world.pets[0].w;
    assert_ne!(h_lo, h_hi);
    assert!(h_lo < h_hi);
    let expected = 1.10 / 1.65;
    let ratio = h_lo / h_hi;
    assert!((ratio - expected).abs() <= 0.01, "ratio {ratio}");
    let inches = |px: f64, ppi: f64| px * WINDOW_SF / ppi;
    let (in_lo, in_hi) = (inches(h_lo, PPI_SECONDARY), inches(h_hi, PPI_PRIMARY));
    assert!((in_lo - in_hi).abs() / in_hi <= 0.10);
    assert!((in_hi - 0.2569).abs() < 0.002, "{in_hi}");
    let parity = PPI_SECONDARY / PPI_PRIMARY;
    assert!((parity - 0.610).abs() < 0.002);
    assert!((ratio - parity).abs() > 0.03);
    assert!(((w_lo / w_hi) - (h_lo / h_hi)).abs() < 1e-9);
}

#[test]
fn the_edid_path_when_ppi_is_known_gives_true_physical_parity() {
    let mut env = mixed_scene(Mixed {
        displays: mixed_edid(),
        ..Default::default()
    });
    assert_eq!(env.world.ctx.displays.len(), 2);
    let h_hi = size_at(&mut env, mid_primary());
    let h_lo = size_at(&mut env, mid_secondary());
    assert_ne!(h_lo, h_hi);
    let mm = |px: f64, ppi: f64| px * WINDOW_SF / ppi * 25.4;
    assert!((mm(h_lo, PPI_SECONDARY) - mm(h_hi, PPI_PRIMARY)).abs() < 0.5);
}

#[test]
fn walking_across_the_seam_changes_size_once_monotonically_and_settles() {
    let mut env = mixed_scene(Mixed {
        x: mid_secondary(),
        ..Default::default()
    });
    let s = seam_x();
    let xs = [
        mid_secondary(),
        s - 200.0,
        s - 50.0,
        s - 1.0,
        s + 1.0,
        s + 50.0,
        s + 200.0,
        mid_primary(),
    ];
    let hs: Vec<f64> = xs.iter().map(|&x| size_at(&mut env, x)).collect();
    for i in 1..hs.len() {
        assert!(hs[i] >= hs[i - 1] - 1e-9, "{hs:?}");
    }
    assert!(hs[hs.len() - 1] > hs[0]);
    let changes = (1..hs.len())
        .filter(|&i| (hs[i] - hs[i - 1]).abs() > 1e-9)
        .count();
    assert_eq!(changes, 1, "{hs:?}");
    let settled = size_at(&mut env, mid_primary());
    assert_eq!(size_at(&mut env, mid_primary()), settled);
    assert_eq!(size_at(&mut env, mid_primary()), settled);
}

#[test]
fn the_seam_has_hysteresis_jiggling_on_the_boundary_never_oscillates() {
    let mut env = mixed_scene(Mixed::default());
    size_at(&mut env, mid_primary());
    let big = env.world.pets[0].h;
    size_at(&mut env, seam_x() + 300.0);
    assert_eq!(env.world.pets[0].h, big);
    let s = seam_x();
    let jiggle = [
        s + 20.0,
        s + 5.0,
        s + 0.3,
        s - 0.3,
        s - 3.0,
        s - 8.0,
        s - 3.0,
        s + 5.0,
        s + 20.0,
        s - 8.0,
        s + 0.3,
        s - 0.3,
    ];
    let hs: Vec<f64> = jiggle.iter().map(|&x| size_at(&mut env, x)).collect();
    let mut distinct: Vec<String> = hs.iter().map(|h| format!("{h:.6}")).collect();
    distinct.dedup();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 1, "{distinct:?}");
    assert_eq!(hs[0], big);
    let small = size_at(&mut env, mid_secondary());
    assert!(small < big);
}

#[test]
fn however_big_a_pet_gets_its_roam_bounds_stay_ordered_on_both_screens() {
    for size in [26.0, 60.0, 120.0, 260.0, 520.0, 1200.0, 4000.0] {
        let mut env = mixed_scene(Mixed {
            size,
            ..Default::default()
        });
        for x in [
            mid_secondary(),
            seam_x() - 1.0,
            seam_x() + 1.0,
            mid_primary(),
        ] {
            size_at(&mut env, x);
            let b = env.world.pets[0].roam_bounds(&env.world.ctx);
            assert!(b.y1 <= b.y2, "size {size} x={x}: y1={} > y2={}", b.y1, b.y2);
            assert!(b.x1 <= b.x2);
            assert!(env.world.pets[0].h <= env.world.ctx.h);
        }
    }
}

#[test]
fn a_pet_that_grows_onto_the_dense_screen_settles_instead_of_hopping_forever() {
    let mut env = mixed_scene(Mixed {
        x: mid_secondary(),
        size: 120.0,
        ..Default::default()
    });
    let small = env.world.pets[0].h;
    size_at(&mut env, mid_primary());
    assert!(env.world.pets[0].h > small);
    let mut hops = 0;
    let mut last = env.world.pets[0].state;
    for _ in 0..400 {
        apply_display_size(&mut env);
        let st = env.world.pets[0].state;
        if st == State::Hop && last != State::Hop {
            hops += 1;
        }
        last = st;
    }
    assert!(hops <= 1, "{hops} hop take-offs");
    assert_ne!(env.world.pets[0].state, State::Hop);
    assert!(env.world.pets[0].y.is_finite());
}

#[test]
fn frames_1200_on_a_mixed_dpi_desktop_reach_a_stable_size_with_no_loop() {
    let mut env = mixed_scene(Mixed {
        x: mid_primary(),
        size: 120.0,
        ..Default::default()
    });
    env.world.start();
    let (mut hs, mut states, mut dirs) = (vec![], vec![], vec![]);
    for _ in 0..1200 {
        env.tick(16.0);
        let p = &env.world.pets[0];
        hs.push(p.h);
        states.push(p.state);
        dirs.push(p.dir);
    }
    let p = &env.world.pets[0];
    assert!(p.x.is_finite() && p.y.is_finite() && p.h.is_finite());
    assert!(p.x >= 0.0 && p.x <= env.world.ctx.w);
    assert!(hs.iter().all(|&h| (16.0..=512.0).contains(&h)));
    let changes: Vec<usize> = (1..hs.len())
        .filter(|&i| (hs[i] - hs[i - 1]).abs() > 1e-9)
        .collect();
    for w in changes.windows(2) {
        assert!(
            w[1] - w[0] >= 3,
            "size changed on frames {} and {}",
            w[0],
            w[1]
        );
    }
    assert!(changes.len() <= 80);
    let hops = (1..states.len())
        .filter(|&i| states[i] == State::Hop && states[i - 1] != State::Hop)
        .count();
    assert!(hops <= 120, "{hops} hop take-offs");
    let flips = (1..dirs.len()).filter(|&i| dirs[i] != dirs[i - 1]).count();
    assert!(flips <= 300, "{flips} flips");
    env.world.stop();
}

#[test]
fn a_held_airborne_or_hopping_pet_refuses_to_be_resized() {
    for st in [State::Held, State::Air, State::Hop] {
        let mut env = mixed_scene(Mixed {
            x: mid_secondary(),
            ..Default::default()
        });
        let before = size_at(&mut env, mid_secondary());
        env.world.pets[0].state = st;
        env.world.pets[0].x = mid_primary();
        apply_display_size(&mut env);
        assert_eq!(env.world.pets[0].h, before, "{st:?}");
    }
}

#[test]
fn the_same_pet_back_in_a_normal_state_does_accept_the_resize() {
    let mut env = mixed_scene(Mixed {
        x: mid_secondary(),
        ..Default::default()
    });
    let before = size_at(&mut env, mid_secondary());
    env.world.pets[0].state = State::Held;
    env.world.pets[0].x = mid_primary();
    apply_display_size(&mut env);
    assert_eq!(env.world.pets[0].h, before);
    env.world.pets[0].state = State::Idle;
    apply_display_size(&mut env);
    assert!(env.world.pets[0].h > before);
}

#[test]
fn a_displays_payload_with_no_sf_and_no_ppi_still_installs_with_m_1() {
    let mut env = mixed_scene(Mixed {
        displays: mixed_legacy(),
        window_scale: Some(0.0),
        ..Default::default()
    });
    assert_eq!(env.world.ctx.displays.len(), 2);
    assert!(
        mixed_legacy()
            .iter()
            .all(|d| d.sf.is_none() && d.ppi.is_none())
    );
    assert!((env.world.ctx.displays[0].floor - 810.3030).abs() < 0.001);
    assert!((env.world.ctx.displays[1].floor - 927.2727).abs() < 0.001);
    {
        let ctx = &env.world.ctx;
        let p = &mut env.world.pets[0];
        p.x = mid_secondary();
        p.y = 9999.0;
        p.clamp_to_world(ctx);
        assert!((p.y - 810.3030).abs() < 0.5);
    }
    let h_hi = size_at(&mut env, mid_primary());
    let h_lo = size_at(&mut env, mid_secondary());
    assert_eq!(h_lo, h_hi);
    assert_eq!(h_hi, 26.0);
    assert_eq!(env.world.pets[0].disp_m, 1.0);
}

#[test]
fn a_single_legacy_display_the_shape_every_older_caller_sends_still_works() {
    let mut env = Env::new(size26(), 1.0);
    env.world.set_size(400.0, 400.0);
    env.world
        .set_displays(vec![disp("1", 0.0, 0.0, 400.0, 400.0, 360.0)], None);
    assert_eq!(env.world.ctx.displays.len(), 1);
    env.world.add(PetSpec {
        x: Some(200.0),
        y: Some(395.0),
        ..free("p1")
    });
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.clamp_to_world(ctx);
    assert_eq!(p.y, 360.0);
    assert_eq!(p.h, 26.0);
}

#[test]
fn the_per_display_factor_can_never_make_a_pet_invisible_or_screen_filling() {
    let mut tiny = mixed_scene(Mixed {
        x: mid_secondary(),
        size: 1.0,
        scale: 0.35,
        ..Default::default()
    });
    for x in [mid_secondary(), mid_primary()] {
        size_at(&mut tiny, x);
        let p = &tiny.world.pets[0];
        assert!(p.h >= 16.0, "{}", p.h);
        assert!(p.canvas_w >= 1.0 && p.canvas_h >= 1.0);
    }
    let mut huge = mixed_scene(Mixed {
        x: mid_primary(),
        size: 4000.0,
        ..Default::default()
    });
    for x in [mid_secondary(), mid_primary()] {
        size_at(&mut huge, x);
        assert!(huge.world.pets[0].h <= 512.0);
        assert!(huge.world.pets[0].h < huge.world.ctx.h);
    }
    assert_eq!(tiny.world.pets[0].h, 16.0);
    assert_eq!(huge.world.pets[0].h, 512.0);
}

/// A bare display carrying only `ppi`/`sf` (the JS tests pass object literals).
fn dpy(ppi: Option<f64>, sf: Option<f64>) -> Display {
    Display {
        ppi,
        sf,
        ..Default::default()
    }
}

#[test]
fn m_prefers_real_ppi_over_the_scale_factor_approximation_when_both_are_present() {
    let env = mixed_scene(Mixed::default());
    let c = &env.world.ctx;
    let both = dpy(Some(PPI_SECONDARY), Some(1.10));
    assert!((c.display_scale(Some(&both)) - 0.645833).abs() < 1e-5);
    assert_ne!(
        c.display_scale(Some(&both)),
        c.display_scale(Some(&dpy(None, Some(1.10))))
    );
}

#[test]
fn m_falls_back_to_scale_factor_for_every_unusable_ppi_and_to_1_when_both_are_unusable() {
    let env = mixed_scene(Mixed::default());
    let c = &env.world.ctx;
    let sf_answer = 1.10 / WINDOW_SF;
    // JS also feeds undefined/null/'nonsense'/{}: the typed host boundary turns those into
    // None (undefined, 'nonsense', {}) or Some(0.0) (null, Number(null) === 0).
    for ppi in [
        Some(0.0),
        Some(-5.0),
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(f64::NEG_INFINITY),
        None,
    ] {
        let m = c.display_scale(Some(&dpy(ppi, Some(1.10))));
        assert!((m - sf_answer).abs() < 1e-12, "ppi={ppi:?} -> {m}");
    }
    // '102.30' is coerced at the boundary (serde f64 / Number()) — same answer as the number.
    assert!((c.display_scale(Some(&dpy(Some(102.30), Some(1.10)))) - 0.645833).abs() < 1e-5);
    for d in [
        Some(dpy(None, None)),
        Some(dpy(Some(0.0), Some(0.0))),
        Some(dpy(Some(f64::NAN), Some(f64::NAN))),
        Some(dpy(None, Some(-1.0))),
        None,
    ] {
        assert_eq!(c.display_scale(d.as_ref()), 1.0, "{d:?}");
    }
}

#[test]
fn m_is_clamped_to_025_4_from_both_directions_and_both_ends_are_reachable() {
    let env = mixed_scene(Mixed::default());
    let c = &env.world.ctx;
    let m = |ppi, sf| c.display_scale(Some(&dpy(ppi, sf)));
    assert_eq!(m(None, Some(100.0)), 4.0);
    assert_eq!(m(Some(100000.0), None), 4.0);
    assert_eq!(m(None, Some(0.001)), 0.25);
    assert_eq!(m(Some(0.001), None), 0.25);
    assert!((m(None, Some(3.9 * WINDOW_SF)) - 3.9).abs() < 1e-9);
    assert!((m(None, Some(0.3 * WINDOW_SF)) - 0.3).abs() < 1e-9);
}

fn with_sf(sec: f64) -> Vec<Display> {
    let mut d = mixed_displays();
    d[0].sf = Some(sec);
    d[1].sf = Some(WINDOW_SF);
    d
}

#[test]
fn a_monitor_with_an_absurd_scale_factor_cannot_drive_a_pet_out_of_16_512() {
    let mut lo = mixed_scene(Mixed {
        displays: with_sf(0.05),
        x: mid_secondary(),
        ..Default::default()
    });
    let d0 = lo.world.ctx.displays[0].clone();
    assert_eq!(lo.world.ctx.display_scale(Some(&d0)), 0.25);
    assert_eq!(size_at(&mut lo, mid_secondary()), 16.0);
    let mut hi = mixed_scene(Mixed {
        displays: with_sf(100.0),
        x: mid_secondary(),
        size: 200.0,
        ..Default::default()
    });
    let d0 = hi.world.ctx.displays[0].clone();
    assert_eq!(hi.world.ctx.display_scale(Some(&d0)), 4.0);
    assert_eq!(size_at(&mut hi, mid_secondary()), 512.0);
}

#[test]
fn one_panel_with_edid_beside_one_without_is_the_common_case_and_both_are_honoured() {
    let mut half = mixed_displays();
    half[0].ppi = Some(PPI_SECONDARY);
    half[1].ppi = Some(0.0);
    let mut env = mixed_scene(Mixed {
        displays: half,
        ..Default::default()
    });
    let (d0, d1) = (
        env.world.ctx.displays[0].clone(),
        env.world.ctx.displays[1].clone(),
    );
    assert!((env.world.ctx.display_scale(Some(&d0)) - 0.645833).abs() < 1e-5);
    assert_eq!(env.world.ctx.display_scale(Some(&d1)), 1.0);
    let h_lo = size_at(&mut env, mid_secondary());
    let h_hi = size_at(&mut env, mid_primary());
    assert!((h_lo - 16.7917).abs() < 0.001, "{h_lo}");
    assert_eq!(h_hi, 26.0);
    assert!(h_lo < h_hi);
}

fn dk(k: Option<f64>) -> Display {
    Display {
        k,
        ..Default::default()
    }
}

#[test]
fn k_sanitises_every_hostile_input_to_a_usable_multiplier() {
    let env = mixed_scene(Mixed::default());
    let c = &env.world.ctx;
    assert_eq!(c.display_taste(Some(&dk(None))), 1.0);
    assert_eq!(c.display_taste(None), 1.0);
    // JS also feeds undefined/null/'nonsense'/{}/[]: typed boundary -> None or Some(0.0).
    for k in [
        Some(0.0),
        Some(-2.0),
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(f64::NEG_INFINITY),
        None,
    ] {
        assert_eq!(c.display_taste(Some(&dk(k))), 1.0, "{k:?}");
    }
    assert_eq!(c.display_taste(Some(&dk(Some(1.5)))), 1.5);
    assert_eq!(c.display_taste(Some(&dk(Some(99.0)))), 2.0);
    assert_eq!(c.display_taste(Some(&dk(Some(0.01)))), 0.5);
    assert_eq!(c.display_taste(Some(&dk(Some(2.0)))), 2.0);
    assert_eq!(c.display_taste(Some(&dk(Some(0.5)))), 0.5);
}

#[test]
fn k_multiplies_the_pet_without_contaminating_m_and_is_per_display() {
    let mut tasted = mixed_displays();
    tasted[0].k = Some(2.0);
    let mut env = mixed_scene(Mixed {
        displays: tasted,
        ..Default::default()
    });
    let h_hi = size_at(&mut env, mid_primary());
    assert_eq!(h_hi, 26.0);
    assert_eq!(env.world.pets[0].disp_k, 1.0);
    assert_eq!(env.world.pets[0].disp_m, 1.0);
    let h_lo = size_at(&mut env, mid_secondary());
    let p = &env.world.pets[0];
    assert!((p.disp_m - 1.10 / WINDOW_SF).abs() < 1e-12);
    assert_eq!(p.disp_k, 2.0);
    assert!(
        (h_lo - 26.0 * (1.10 / WINDOW_SF) * 2.0).abs() < 1e-9,
        "{h_lo}"
    );
    assert!(h_lo > h_hi);
}

#[test]
fn a_k_outside_the_band_cannot_make_a_pet_vanish_or_fill_the_screen() {
    let crushed: Vec<Display> = mixed_displays()
        .into_iter()
        .map(|d| Display {
            k: Some(0.0001),
            ..d
        })
        .collect();
    let mut a = mixed_scene(Mixed {
        displays: crushed,
        ..Default::default()
    });
    let d1 = a.world.ctx.displays[1].clone();
    assert_eq!(a.world.ctx.display_taste(Some(&d1)), 0.5);
    assert_eq!(size_at(&mut a, mid_primary()), 16.0);
    let bloated: Vec<Display> = mixed_displays()
        .into_iter()
        .map(|d| Display { k: Some(1e9), ..d })
        .collect();
    let mut b = mixed_scene(Mixed {
        displays: bloated,
        size: 400.0,
        ..Default::default()
    });
    let d1 = b.world.ctx.displays[1].clone();
    assert_eq!(b.world.ctx.display_taste(Some(&d1)), 2.0);
    assert_eq!(size_at(&mut b, mid_primary()), 512.0);
}

#[test]
fn s_is_inferred_from_the_densest_panel_when_the_host_never_says() {
    let mut env = mixed_scene(Mixed {
        window_scale: Some(0.0),
        ..Default::default()
    });
    assert_eq!(env.world.ctx.window_scale_of(), WINDOW_SF);
    let h_lo = size_at(&mut env, mid_secondary());
    let h_hi = size_at(&mut env, mid_primary());
    assert!((h_lo / h_hi - 1.10 / WINDOW_SF).abs() < 0.01);
}

#[test]
fn set_window_scale_re_sizes_every_live_pet_and_a_bad_value_means_not_told() {
    let mut env = mixed_scene(Mixed::default());
    let before = size_at(&mut env, mid_secondary());
    assert!((before - 17.3333).abs() < 0.001, "{before}");
    env.world.set_window_scale(1.10);
    assert_eq!(env.world.ctx.window_scale_of(), 1.10);
    assert_eq!(env.world.pets[0].h, 26.0);
    assert!((size_at(&mut env, mid_primary()) - 39.0).abs() < 1e-9);
    // JS also tries 'x', undefined, null: all non-finite/<=0 at the typed boundary.
    for bad in [-1.0, 0.0, f64::NAN] {
        env.world.set_window_scale(1.10);
        env.world.set_window_scale(bad);
        assert_eq!(env.world.ctx.window_scale_of(), WINDOW_SF, "{bad}");
    }
}

#[test]
fn set_displays_only_overwrites_s_when_it_is_given_a_usable_one() {
    let mut env = mixed_scene(Mixed::default());
    assert_eq!(env.world.ctx.window_scale_of(), WINDOW_SF);
    for bad in [Some(0.0), Some(-1.0), Some(f64::NAN), None] {
        env.world.set_displays(mixed_displays(), bad);
        assert_eq!(env.world.ctx.window_scale_of(), WINDOW_SF, "{bad:?}");
    }
    env.world.set_displays(mixed_displays(), Some(1.25));
    assert_eq!(env.world.ctx.window_scale_of(), 1.25);
}

// ── staggered monitors (dead rectangle) ──────────────────────────────────

fn staggered() -> Vec<Display> {
    vec![
        Display {
            sf: Some(1.0),
            ppi: Some(0.0),
            ..disp("10", 0.0, 0.0, 1200.0, 1000.0, 960.0)
        },
        Display {
            sf: Some(2.0),
            ppi: Some(0.0),
            ..disp("20", 1200.0, 0.0, 800.0, 260.0, 240.0)
        },
    ]
}

fn staggered_scene(size: f64, x: f64, y: f64) -> Env {
    let mut env = Env::new(
        OptsPatch {
            size: Some(size),
            ..Default::default()
        },
        1.0,
    );
    env.world.set_size(2000.0, 1000.0);
    env.world.set_displays(staggered(), Some(2.0));
    env.world.set_platforms(vec![]);
    env.world.add(PetSpec {
        x: Some(x),
        y: Some(y),
        ..free("p1")
    });
    env
}

#[test]
fn a_point_in_the_dead_rectangle_belongs_to_the_column_not_to_the_nearest_rectangle() {
    let env = staggered_scene(60.0, 600.0, 900.0);
    let (px, py) = (1260.0, 950.0);
    assert!(
        !staggered()
            .iter()
            .any(|d| px >= d.x && px < d.x + d.width && py >= d.y && py < d.y + d.height)
    );
    assert!((1260.0f64 - 1200.0).powi(2) < (950.0f64 - 260.0).powi(2));
    assert_eq!(display_id_at(&env, px, py), "20");
    assert_eq!(env.world.ctx.screen_span(px, py), (0.0, 240.0));
    assert_eq!(display_id_at(&env, 600.0, 950.0), "10");
}

fn pet_display_id(env: &Env) -> Option<String> {
    env.world.pets[0].display.as_ref().map(|d| d.id.clone())
}

#[test]
fn a_pet_stepping_off_a_tall_screen_into_the_dead_rectangle_is_not_lost_in_it() {
    let mut env = staggered_scene(60.0, 600.0, 900.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("10"));
    assert_eq!(size_at(&mut env, 600.0), 30.0);
    assert_eq!(env.world.pets[0].y, 900.0);
    env.world.pets[0].x = 1600.0;
    apply_display_size(&mut env);
    assert_eq!(pet_display_id(&env).as_deref(), Some("20"));
    assert_eq!(env.world.pets[0].h, 60.0);
    assert_eq!(env.world.pets[0].state, State::Hop);
    assert!(
        env.world.pets[0].y <= 240.0 + 1e-9,
        "{}",
        env.world.pets[0].y
    );
    settle(&mut env, 600);
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.clamp_to_world(ctx);
    let b = p.roam_bounds(ctx);
    assert!((p.y - b.y2).abs() < 1e-9, "{} vs {}", p.y, b.y2);
    assert!(p.y <= 240.0 + 1e-9);
    assert!(b.y1 <= b.y2);
    assert!(p.y >= b.y1 - 1e-9 && p.y <= b.y2 + 1e-9);
}

#[test]
fn a_pet_that_starts_life_in_the_dead_rectangle_is_pulled_out_of_it() {
    let mut env = staggered_scene(60.0, 1600.0, 900.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("20"));
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.clamp_to_world(ctx);
    assert!((p.y - 240.0).abs() < 1e-9, "{}", p.y);
}

#[test]
fn unplugging_a_monitor_drops_the_stale_cached_screen_instead_of_sizing_from_it() {
    let mut env = mixed_scene(Mixed::default());
    let h_hi = size_at(&mut env, mid_primary());
    let gone = pet_display_id(&env).unwrap();
    assert_eq!(gone, PRI_ID);
    assert_eq!(h_hi, 26.0);
    let mut only = mixed_displays().remove(0);
    only.width = world_w();
    env.world.set_displays(vec![only], Some(WINDOW_SF));
    assert_eq!(env.world.ctx.displays.len(), 1);
    assert!(!env.world.ctx.displays.iter().any(|d| d.id == gone));
    assert_eq!(pet_display_id(&env).as_deref(), Some(SEC_ID));
    assert_eq!(
        env.world.pets[0].display.as_ref(),
        env.world.ctx.displays.first()
    );
    let p = &env.world.pets[0];
    assert!((p.h - 17.3333).abs() < 0.001, "{}", p.h);
    assert_eq!(p.y, 700.0);
    let b = p.roam_bounds(&env.world.ctx);
    assert!(p.y >= b.y1 - 1e-9 && p.y <= b.y2 + 1e-9);
    assert!(p.y <= 810.3030 + 1e-9);
}

#[test]
fn with_every_monitor_gone_the_pet_keeps_its_last_size_rather_than_collapsing() {
    let mut env = mixed_scene(Mixed::default());
    let h_hi = size_at(&mut env, mid_primary());
    env.world.set_displays(vec![], Some(WINDOW_SF));
    assert_eq!(env.world.ctx.displays.len(), 0);
    assert_eq!(env.world.pets[0].display, None);
    assert_eq!(env.world.pets[0].h, h_hi);
    env.world.pets[0].x = mid_secondary();
    apply_display_size(&mut env);
    assert_eq!(env.world.pets[0].h, h_hi);
    assert!(env.world.pets[0].y.is_finite() && env.world.pets[0].x.is_finite());
}

#[test]
fn set_size_carrying_a_pet_across_a_seam_re_densities_it() {
    let mut env = mixed_scene(Mixed::default());
    assert_eq!(size_at(&mut env, mid_primary()), 26.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some(PRI_ID));
    env.world.set_size(world_w() * 0.3, world_h());
    let p = &env.world.pets[0];
    assert!((p.x - 581.909).abs() < 0.01, "{}", p.x);
    assert!(p.x < seam_x());
    assert_eq!(pet_display_id(&env).as_deref(), Some(SEC_ID));
    assert!((env.world.pets[0].h - 17.3333).abs() < 0.001);
}

#[test]
fn crossing_onto_a_screen_with_a_higher_floor_lands_the_pet_on_that_floor() {
    let mut env = mixed_scene(Mixed::default());
    let (lo_f, hi_f) = (
        env.world.ctx.displays[0].floor,
        env.world.ctx.displays[1].floor,
    );
    size_at(&mut env, mid_primary());
    env.world.pets[0].y = hi_f;
    assert!((env.world.pets[0].y - 927.2727).abs() < 0.001);
    env.world.pets[0].x = mid_secondary();
    apply_display_size(&mut env);
    assert_eq!(env.world.pets[0].state, State::Hop);
    assert!(
        env.world.pets[0].y <= lo_f + 1e-9,
        "{}",
        env.world.pets[0].y
    );
    settle(&mut env, 600);
    let ctx = &env.world.ctx;
    let p = &mut env.world.pets[0];
    p.clamp_to_world(ctx);
    assert!((p.y - (lo_f - 6.0)).abs() < 1e-9, "{}", p.y);
    assert!(p.y <= lo_f + 1e-9);
    assert!((p.h - 17.3333).abs() < 0.001);
}

#[test]
fn crossing_onto_a_screen_with_a_lower_floor_does_not_drop_the_pet_through_the_old_one() {
    let mut env = mixed_scene(Mixed {
        x: mid_secondary(),
        size: 60.0,
        ..Default::default()
    });
    let (lo_f, hi_f) = (
        env.world.ctx.displays[0].floor,
        env.world.ctx.displays[1].floor,
    );
    size_at(&mut env, mid_secondary());
    env.world.pets[0].y = lo_f;
    assert!((env.world.pets[0].y - 810.3030).abs() < 0.001);
    env.world.pets[0].x = mid_primary();
    apply_display_size(&mut env);
    settle(&mut env, 600);
    let p = &env.world.pets[0];
    assert_eq!(p.h, 60.0);
    assert!(p.y <= hi_f + 1e-9);
    let b = p.roam_bounds(&env.world.ctx);
    assert!(b.y1 <= b.y2);
    assert!(
        p.y >= b.y1 - 1e-9 && p.y <= b.y2 + 1e-9,
        "{} in [{}, {}]",
        p.y,
        b.y1,
        b.y2
    );
}

fn sliver_scene(width2: f64, world_w: f64) -> Env {
    let mut env = Env::new(
        OptsPatch {
            size: Some(60.0),
            ..Default::default()
        },
        1.0,
    );
    env.world.set_size(world_w, 800.0);
    env.world.set_displays(
        vec![
            Display {
                sf: Some(1.0),
                ppi: Some(0.0),
                ..disp("1", 0.0, 0.0, 1000.0, 800.0, 700.0)
            },
            Display {
                sf: Some(2.0),
                ppi: Some(0.0),
                ..disp("2", 1000.0, 0.0, width2, 800.0, 700.0)
            },
        ],
        Some(2.0),
    );
    env.world.set_platforms(vec![]);
    env.world.add(PetSpec {
        x: Some(500.0),
        y: Some(500.0),
        ..free("p1")
    });
    env
}

#[test]
fn a_screen_narrower_than_the_deadband_is_still_adoptable() {
    let mut env = sliver_scene(20.0, 1020.0);
    assert_eq!(size_at(&mut env, 500.0), 30.0);
    let pad = (env.world.pets[0].w * 0.5).max(8.0);
    assert_eq!(pad, 15.0);
    assert!(1000.0 + pad > 1020.0 - pad);
    assert_eq!(size_at(&mut env, 1010.0), 60.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("2"));
    let mut hs = vec![];
    for _ in 0..8 {
        env.world.pets[0].x = 1010.0;
        apply_display_size(&mut env);
        hs.push(env.world.pets[0].h);
    }
    assert!(hs.iter().all(|&h| h == hs[0]), "{hs:?}");
    assert_eq!(size_at(&mut env, 500.0), 30.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("1"));
}

#[test]
fn a_screen_wide_enough_to_enter_properly_still_demands_commitment() {
    let mut env = sliver_scene(200.0, 1200.0);
    assert_eq!(size_at(&mut env, 500.0), 30.0);
    let pad = (env.world.pets[0].w * 0.5).max(8.0);
    assert!(200.0 > pad * 2.0);
    assert_eq!(size_at(&mut env, 1005.0), 30.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("1"));
    assert_eq!(size_at(&mut env, 1014.0), 30.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("1"));
    assert_eq!(size_at(&mut env, 1016.0), 60.0);
    assert_eq!(pet_display_id(&env).as_deref(), Some("2"));
}

// ── harness hygiene ──────────────────────────────────────────────────────

#[test]
fn the_harness_hands_every_test_the_same_starting_environment() {
    // Rust gives each test its own Env; dirty one and prove a second starts clean.
    let mut dirty = scene();
    dirty.now(123456.0);
    dirty.world.start();
    for _ in 0..977 {
        dirty.world.ctx.rng.f64();
    }
    assert!(dirty.clock > 0.0 && dirty.pending() > 0);
    dirty.world.stop(); // or the leak guard would (correctly) fail this test
}

#[test]
fn and_the_environment_really_was_restored_including_the_rng_stream() {
    let mut env = Env::new(size26(), 1.0);
    assert_eq!(env.clock, 0.0);
    assert_eq!(env.pending(), 0);
    let first = [
        env.world.ctx.rng.f64(),
        env.world.ctx.rng.f64(),
        env.world.ctx.rng.f64(),
    ];
    env.world.ctx.rng = lcg();
    let again = [
        env.world.ctx.rng.f64(),
        env.world.ctx.rng.f64(),
        env.world.ctx.rng.f64(),
    ];
    assert_eq!(first, again);
}
