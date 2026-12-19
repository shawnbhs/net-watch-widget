use image::{Rgba, RgbaImage};
use nw_shimeji::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Fake evaluator: literals are handled by the engine; only floor.isOn needs a verdict.
struct Fake;
impl Evaluator for Fake {
    fn eval(&self, expr: &str, ctx: &EvalCtx, _r: &mut dyn FnMut() -> f64) -> Option<Value> {
        if expr.contains("floor.isOn") {
            return Some(Value::Bool(ctx.on_floor()));
        }
        None
    }
}

fn png(p: &Path, w: u32, h: u32, left_red: bool) {
    let mut im = RgbaImage::from_pixel(w, h, Rgba([0, 0, 255, 255]));
    if left_red {
        im.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
    }
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    im.save(p).unwrap();
}

fn fixture(layout_multi: bool) -> (tempfile::TempDir, PathBuf) {
    let td = tempfile::tempdir().unwrap();
    let root = td.path().join("pack");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pack/conf");
    let conf = root.join("conf");
    std::fs::create_dir_all(&conf).unwrap();
    for f in ["actions.xml", "behaviors.xml"] {
        std::fs::copy(src.join(f), conf.join(f)).unwrap();
    }
    let img = if layout_multi {
        std::fs::write(
            conf.join("settings.properties"),
            "# x\nActiveShimeji=Tiny\n",
        )
        .unwrap();
        root.join("img/Tiny")
    } else {
        root.join("img")
    };
    for n in ["stand", "walk1", "fall"] {
        png(&img.join(format!("{n}.png")), 4, 8, true);
    }
    (td, root)
}

fn env() -> EnvSnapshot {
    EnvSnapshot {
        work_areas: vec![Rect::new(0.0, 0.0, 200.0, 100.0)],
        cursor: (0.0, 0.0),
        platforms: vec![],
    }
}

fn world(root: &Path) -> World {
    let pack = Arc::new(Pack::load(root).unwrap());
    World::with_evaluator(pack, Box::new(Fake), 7)
}

#[test]
fn parses_flat_and_multi() {
    for multi in [false, true] {
        let (_t, root) = fixture(multi);
        let p = Pack::load(&root).unwrap();
        assert_eq!(p.characters.len(), 1);
        let c = &p.characters[0];
        assert_eq!(c.actions["Walk"].kind, Kind::Move);
        assert_eq!(c.actions["Walk"].border, Border::Floor);
        assert_eq!(
            c.actions["Walk"].animations[0].poses[0].velocity,
            (-2.0, 0.0)
        );
        assert_eq!(c.actions["Fall"].class, Some(Embedded::Fall));
        assert_eq!(c.actions["StandWalk"].children.len(), 2);
        let b = &c.behaviors[c.behavior_index("StandUp").unwrap()];
        assert!(!b.next_add);
        assert_eq!(b.next[0].name, "WalkAround");
        assert_eq!(b.conditions.len(), 1);
        assert!(c.behaviors[0].hidden);
        assert_eq!(multi, c.name == "Tiny");
    }
}

#[test]
fn japanese_aliases_parse() {
    let (_t, root) = fixture(false);
    std::fs::write(
        root.join("conf/actions.xml"),
        r#"<Mascot><動作リスト><動作 名前="立つ" 種類="静止"><アニメーション><ポーズ 画像="/stand.png" 基準座標="2,4" 速度="0,0" 長さ="3"/></アニメーション></動作></動作リスト></Mascot>"#,
    )
    .unwrap();
    std::fs::write(
        root.join("conf/behaviors.xml"),
        r#"<Mascot><行動リスト><行動 名前="立つ" 頻度="5"/></行動リスト></Mascot>"#,
    )
    .unwrap();
    let p = Pack::load(&root).unwrap();
    assert_eq!(p.characters[0].actions["立つ"].kind, Kind::Stay);
    assert_eq!(p.characters[0].behaviors[0].frequency, "5");
}

#[test]
fn bad_xml_is_error() {
    let (_t, root) = fixture(false);
    std::fs::write(root.join("conf/actions.xml"), "<Mascot>").unwrap();
    assert!(Pack::load(&root).is_err());
}

#[test]
fn falls_then_lands_then_walks() {
    let (_t, root) = fixture(false);
    let mut w = world(&root);
    let e = env();
    let id = w.add_mascot("", 100.0, 10.0, &e).unwrap();
    let s = w.tick(40, &e);
    assert_eq!(s[0].id, id);
    assert!(s[0].image.ends_with("fall.png"));
    let mut last = s[0].clone();
    for _ in 0..40 {
        last = w.tick(40, &e).remove(0);
    }
    // anchor y = 100 (floor); image anchor (2,4) => top-left y = 96
    assert_eq!(last.y, 96);
    assert!(last.image.ends_with("stand.png") || last.image.ends_with("walk1.png"));
    // walked left over time (StandUp -> WalkAround, velocity -2, facing left)
    let x0 = last.x;
    let mut minx = x0;
    for _ in 0..200 {
        last = w.tick(40, &e).remove(0);
        minx = minx.min(last.x);
    }
    assert!(minx < x0, "{minx} < {x0}");
    assert!(!last.flip);
    assert_eq!(last.y, 96);
}

#[test]
fn drag_and_throw() {
    let (_t, root) = fixture(false);
    let mut w = world(&root);
    let e = env();
    w.add_mascot("", 100.0, 100.0, &e).unwrap();
    let s = w.tick(40, &e).remove(0);
    // hit test: pixel (0,0) is red-opaque (all opaque) -> grab inside sprite
    let (gx, gy) = (f64::from(s.x) + 1.0, f64::from(s.y) + 1.0);
    assert!(w.pointer_down(500.0, 500.0, &e).is_none());
    assert!(w.pointer_down(gx, gy, &e).is_some());
    w.pointer_move(gx + 20.0, gy - 30.0);
    let d = w.tick(40, &e).remove(0);
    assert!(d.y < s.y);
    w.pointer_up(&e);
    let f = w.tick(40, &e).remove(0);
    assert!(f.image.ends_with("fall.png"));
    for _ in 0..60 {
        w.tick(40, &e);
    }
    let end = w.tick(40, &e).remove(0);
    assert_eq!(end.y, 96);
}

#[test]
fn wall_and_platform_landing() {
    let (_t, root) = fixture(false);
    let mut w = world(&root);
    let mut e = env();
    e.platforms.push(Rect::new(50.0, 40.0, 100.0, 10.0));
    w.add_mascot("", 100.0, 0.0, &e).unwrap();
    let mut y = 0;
    for _ in 0..30 {
        y = w.tick(40, &e).remove(0).y;
    }
    assert_eq!(y, 36); // landed on platform top (40) - anchor 4
}

#[test]
fn flip_uses_mirrored_anchor_and_image() {
    let (_t, root) = fixture(false);
    let mut w = world(&root);
    let e = env();
    w.add_mascot("", 100.0, 100.0, &e).unwrap();
    let p = Arc::clone(w.pack());
    let s = w.tick(40, &e).remove(0);
    let a = p.image(&s.image, false).unwrap();
    let b = p.image(&s.image, true).unwrap();
    assert_eq!(a.get_pixel(0, 0).0[0], 255);
    assert_eq!(b.get_pixel(3, 0).0[0], 255);
}

#[test]
fn cap_and_remove() {
    let (_t, root) = fixture(false);
    let mut w = world(&root);
    let e = env();
    let mut ids = vec![];
    for i in 0..MAX_MASCOTS {
        ids.push(w.add_mascot("", f64::from(i as u32), 100.0, &e).unwrap());
    }
    assert!(w.add_mascot("", 0.0, 0.0, &e).is_none());
    assert!(w.remove_mascot(ids[0]));
    assert!(!w.remove_mascot(ids[0]));
    assert!(w.add_mascot("", 0.0, 0.0, &e).is_some());
    assert!(w.add_mascot("nope", 0.0, 0.0, &e).is_none());
}

#[test]
fn big_dt_is_bounded_and_default_evaluator_does_not_panic() {
    let (_t, root) = fixture(false);
    let pack = Arc::new(Pack::load(&root).unwrap());
    let mut w = World::new(pack);
    let e = env();
    w.add_mascot("", 100.0, 100.0, &e).unwrap();
    for _ in 0..5 {
        let _ = w.tick(10_000, &e);
    }
    assert_eq!(w.len(), 1);
}
