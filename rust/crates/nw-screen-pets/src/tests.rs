//! Runtime tests: manifest from generated GIFs, ops, persistence, frame timing,
//! overlay hit-test. No GPUI window needed.

use std::path::Path;

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, Rgba, RgbaImage};
use nw_pets_engine::Display;
use serde_json::json;

use crate::sprite::{decode, frame_at};
use crate::{PetsRuntime, STORE_FILE, build_manifest, edit_text, step_value};

fn gif(path: &Path, delays: &[u32]) {
    let mut enc = GifEncoder::new(std::fs::File::create(path).unwrap());
    enc.set_repeat(Repeat::Infinite).unwrap();
    for (i, d) in delays.iter().enumerate() {
        let img = RgbaImage::from_pixel(16, 12, Rgba([200, (i as u8) * 60, 40, 255]));
        enc.encode_frame(Frame::from_parts(
            img,
            0,
            0,
            Delay::from_numer_denom_ms(*d, 1),
        ))
        .unwrap();
    }
}

/// `<root>/cat/{red,blue}_{idle,walk}_8fps.gif` + a species without clips.
fn assets() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let cat = d.path().join("cat");
    std::fs::create_dir(&cat).unwrap();
    for c in ["red", "blue"] {
        for a in ["idle", "walk"] {
            gif(&cat.join(format!("{c}_{a}_8fps.gif")), &[100, 200]);
        }
    }
    std::fs::create_dir(d.path().join("empty")).unwrap();
    d
}

fn display() -> Display {
    Display {
        id: "d0".into(),
        x: 0.0,
        y: 0.0,
        width: 800.0,
        height: 500.0,
        floor: 470.0,
        sf: Some(1.0),
        ppi: Some(96.0),
        k: None,
    }
}

#[test]
fn manifest_from_generated_gifs() {
    let a = assets();
    let m = build_manifest(a.path());
    assert_eq!(m.len(), 1, "species without clips is skipped");
    assert_eq!(m[0].id, "cat");
    let colours: Vec<_> = m[0].variants.iter().map(|v| v.color.as_str()).collect();
    assert_eq!(colours, ["blue", "red"]);
    assert!(
        m[0].variants[0]
            .variant
            .clips
            .iter()
            .any(|(a, _)| a == "walk")
    );
}

#[test]
fn decode_and_frame_timing() {
    let a = assets();
    let s = decode(&a.path().join("cat/red_idle_8fps.gif")).unwrap();
    assert_eq!((s.frames.len(), s.flipped.len(), s.w, s.h), (2, 2, 16, 12));
    assert_eq!(frame_at(&s.delays, 0.0), 0);
    assert_eq!(frame_at(&s.delays, 150.0), 1);
    assert_eq!(frame_at(&s.delays, 310.0), 0);
    assert!(decode(&a.path().join("nope.gif")).is_none());
}

#[test]
fn ops_roster_and_persistence() {
    let a = assets();
    let data = tempfile::tempdir().unwrap();
    let mut rt = PetsRuntime::load(data.path(), a.path());
    assert!(rt.apply(&json!({"op": "add", "species": "cat", "color": "red", "name": "Tom"})));
    assert!(rt.apply(&json!({"op": "add", "species": "cat", "color": "blue", "mode": "screen"})));
    assert_eq!(rt.store.state.pets.len(), 2);
    assert!(rt.wants_overlay());
    let id = rt.store.state.pets[0].id().unwrap().to_string();
    assert!(rt.apply(&json!({"op": "size", "id": id, "size": 1.5})));
    assert!(rt.apply(&json!({"op": "rename", "id": id, "name": "Tim"})));
    assert!(rt.apply(&json!({"op": "set_opts", "opts": {"speed": 1.7}})));
    assert!(!rt.apply(&json!({"op": "bogus"})));
    assert!(!rt.apply(&json!({"op": "mode", "id": id, "mode": "sideways"})));
    // round trip through pets.json
    assert!(data.path().join(STORE_FILE).exists());
    let rt2 = PetsRuntime::load(data.path(), a.path());
    assert_eq!(rt2.store.state.pets.len(), 2);
    assert_eq!(rt2.store.state.pets[0].name(), "Tim");
    assert_eq!(rt2.store.state.pets[0].size(), 1.5);
    // remove / clear
    assert!(rt.apply(&json!({"op": "remove", "id": id})));
    assert_eq!(rt.store.state.pets.len(), 1);
    assert!(rt.apply(&json!({"op": "clear"})));
    assert!(!rt.wants_overlay());
}

#[test]
fn picker_drafts_and_keys() {
    let a = assets();
    let data = tempfile::tempdir().unwrap();
    let mut rt = PetsRuntime::load(data.path(), a.path());
    rt.apply(&json!({"op": "ui", "picking": true, "chosen": "cat"}));
    assert!(
        rt.pending_add().is_none(),
        "multi-colour waits for a colour"
    );
    rt.apply(&json!({"op": "ui", "colour": "red"}));
    for ch in ["M", "o", "g"] {
        rt.apply(&json!({"op": "key", "target": "naming", "key": ch, "ch": ch}));
    }
    assert_eq!(rt.ui.naming, "Mog");
    rt.apply(&json!({"op": "key", "target": "naming", "key": "backspace"}));
    assert_eq!(rt.ui.naming, "Mo");
    assert!(rt.apply(&json!({"op": "key", "target": "naming", "key": "enter"})));
    assert_eq!(rt.store.state.pets[0].name(), "Mo");
    assert!(!rt.ui.picking, "add resets the picker");
    assert_eq!(edit_text("ab", "escape", None, 8).as_deref(), Some(""));
    assert_eq!(edit_text("abc", "x", Some("x"), 3), None, "max length");
    assert_eq!(step_value(1.0, 0.1, 0.5, 2.0, 1.0), 1.1);
    assert_eq!(step_value(2.0, 0.1, 0.5, 2.0, 1.0), 2.0);
}

#[test]
fn display_taste_ops() {
    let a = assets();
    let data = tempfile::tempdir().unwrap();
    let mut rt = PetsRuntime::load(data.path(), a.path());
    rt.set_displays(vec![display()]);
    assert!(rt.apply(&json!({"op": "taste", "display": "d0", "value": 1.3})));
    let dv = crate::display_value(&rt.displays()[0]);
    assert!(rt.store.has_display_taste(&dv));
    assert!(rt.apply(&json!({"op": "taste_reset", "display": "d0"})));
    assert!(!rt.store.has_display_taste(&dv));
    assert!(!rt.apply(&json!({"op": "taste", "display": "nope", "value": 1.3})));
}

#[test]
fn overlay_hit_and_bounds() {
    let a = assets();
    let data = tempfile::tempdir().unwrap();
    let mut rt = PetsRuntime::load(data.path(), a.path());
    rt.set_displays(vec![display()]);
    assert_eq!(rt.overlay_bounds(), (0.0, 0.0, 800.0, 500.0));
    rt.apply(&json!({"op": "add", "species": "cat", "color": "red", "mode": "screen"}));
    let mut t = 0.0;
    for _ in 0..120 {
        t += 16.0;
        rt.tick(t);
    }
    let drawn = rt.drawn(true);
    assert_eq!(drawn.len(), 1);
    assert!(drawn[0].1.is_some(), "sprite decoded for the drawn pet");
    let it = drawn[0].0;
    let (cx, cy) = (it.x + it.w / 2.0, it.y + it.h / 2.0);
    assert!(rt.overlay_hit(cx, cy), "on the pet");
    assert!(
        !rt.overlay_hit(-500.0, -500.0),
        "empty space is click-through"
    );
    assert!(rt.drawn(false).is_empty(), "no widget pets");
}

#[test]
fn pointer_drag_marks_pressed() {
    let a = assets();
    let data = tempfile::tempdir().unwrap();
    let mut rt = PetsRuntime::load(data.path(), a.path());
    rt.set_displays(vec![display()]);
    rt.apply(&json!({"op": "add", "species": "cat", "color": "red", "mode": "screen"}));
    let mut t = 0.0;
    for _ in 0..60 {
        t += 16.0;
        rt.tick(t);
    }
    let it = rt.drawn(true)[0].0.clone();
    let (x, y) = (it.x + it.w / 2.0, it.y + it.h / 2.0);
    let p = |ev: &str, x: f64, y: f64| json!({"op": "pointer", "world": "overlay", "ev": ev, "x": x, "y": y, "button": 0});
    rt.apply(&p("down", x, y));
    assert!(
        rt.overlay_hit(-500.0, -500.0),
        "live drag keeps the window interactive"
    );
    rt.apply(&p("up", x, y));
    assert!(!rt.overlay_hit(-500.0, -500.0));
}
