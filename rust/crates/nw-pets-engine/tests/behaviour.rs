//! Own edge tests for the parts the JS oracle never drives: gestures, decide(), hops, meetings,
//! render list, seeded determinism.

use nw_pets_engine::*;
use std::collections::HashMap;

fn variant() -> Variant {
    let kinds = ["idle", "walk", "run", "air", "land", "held", "swipe", "lie"];
    let bx = [32.0, 32.0, 0.0, 0.0, 32.0, 32.0];
    Variant {
        key: "t".into(),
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

fn spec(id: &str, plat: &str, x: f64) -> PetSpec {
    PetSpec {
        id: id.into(),
        species_scale: 1.0,
        variant: variant(),
        mode: Mode::Platform,
        platform_id: Some(plat.into()),
        x: Some(x),
        dir: Some(1.0),
        ..Default::default()
    }
}

fn plat(id: &str, x1: f64, x2: f64, y: f64) -> Platform {
    Platform {
        id: id.into(),
        x1,
        x2,
        y,
    }
}

fn world(seed: u64) -> World {
    let mut w = World::new(WorldInit {
        seed,
        ..Default::default()
    });
    w.set_size(400.0, 300.0);
    w.set_platforms(vec![
        plat("a", 20.0, 380.0, 200.0),
        plat("b", 20.0, 380.0, 100.0),
    ]);
    w
}

#[test]
fn seeded_runs_are_identical_and_seeds_differ() {
    let run = |seed| {
        let mut w = world(seed);
        w.add(spec("p", "a", 200.0));
        w.start();
        let mut out = vec![];
        for i in 1..=600 {
            out = w.frame(i as f64 * 16.0).unwrap();
        }
        w.stop();
        out
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8));
}

#[test]
fn render_list_has_feet_anchored_canvas_and_flip() {
    let mut w = world(1);
    w.add(spec("p", "a", 200.0));
    let r = w.render();
    assert_eq!(r.len(), 1);
    let it = &r[0];
    assert_eq!(
        it.clip.as_deref(),
        Some("idle.png"),
        "a new pet starts idle"
    );
    assert_eq!((it.w, it.h), (26.0, 26.0));
    // feet at (x, y): canvas top-left = (x - 13, y - 26)
    assert_eq!((it.x, it.y), (187.0, 174.0));
    assert!(!it.flip);
    assert_eq!(it.shadow.opacity, 0.5);
    w.ctx.opts.shadows = false;
    assert_eq!(w.render()[0].shadow.opacity, 0.0);
}

#[test]
fn press_without_moving_pokes_and_drag_throws() {
    let mut w = world(2);
    w.add(spec("p", "a", 200.0));
    let mut b = PointerBinding::new();
    let r = b.handle(
        &mut w,
        PointerEvent::Down {
            x: 200.0,
            y: 190.0,
            button: 0,
        },
    );
    assert!(r.handled);
    let r = b.handle(&mut w, PointerEvent::Up { x: 200.0, y: 190.0 });
    assert_eq!(r.gesture, Some(Gesture::Poke("p".into())));
    assert_eq!(w.pets[0].state, State::Swipe);

    // misses and non-primary buttons are ignored
    assert!(
        !b.handle(
            &mut w,
            PointerEvent::Down {
                x: 5.0,
                y: 5.0,
                button: 0
            }
        )
        .handled
    );
    assert!(
        !b.handle(
            &mut w,
            PointerEvent::Down {
                x: 200.0,
                y: 190.0,
                button: 2
            }
        )
        .handled
    );

    w.set_now(1000.0);
    b.handle(
        &mut w,
        PointerEvent::Down {
            x: 200.0,
            y: 190.0,
            button: 0,
        },
    );
    b.handle(&mut w, PointerEvent::Move { x: 203.0, y: 190.0 }); // within slop
    assert_eq!(b.dragging(), None);
    b.handle(&mut w, PointerEvent::Move { x: 220.0, y: 150.0 });
    assert_eq!(b.dragging(), Some("p"));
    assert_eq!(w.pets[0].state, State::Held);
    w.set_now(1016.0);
    b.handle(&mut w, PointerEvent::Move { x: 260.0, y: 150.0 });
    assert_eq!(w.pets[0].x, 260.0);
    let r = b.handle(&mut w, PointerEvent::Up { x: 260.0, y: 150.0 });
    assert_eq!(r.gesture, Some(Gesture::Drop("p".into())));
    assert_eq!(w.pets[0].state, State::Air);
    assert!(
        w.pets[0].vx > 0.0,
        "a rightward fling keeps rightward momentum"
    );
}

#[test]
fn context_menu_hops_up_or_toggles_chase_and_wheel_steps() {
    let mut w = world(3);
    w.add(spec("p", "a", 200.0));
    let mut b = PointerBinding::new();
    let r = b.handle(&mut w, PointerEvent::ContextMenu { x: 200.0, y: 190.0 });
    assert_eq!(r.gesture, Some(Gesture::Hop("p".into())));
    assert_eq!(w.pets[0].state, State::Hop);
    assert_eq!(w.pets[0].hop_to_id.as_deref(), Some("b"));

    let mut w = world(3);
    w.add(PetSpec {
        mode: Mode::Free,
        platform_id: None,
        y: Some(290.0),
        ..spec("f", "a", 200.0)
    });
    let y = w.pets[0].y;
    let r = b.handle(
        &mut w,
        PointerEvent::ContextMenu {
            x: 200.0,
            y: y - 5.0,
        },
    );
    assert_eq!(r.gesture, Some(Gesture::Chase("f".into())));
    assert!(w.pets[0].chasing);
    let r = b.handle(
        &mut w,
        PointerEvent::Wheel {
            x: 200.0,
            y: y - 5.0,
            delta_y: 1.0,
        },
    );
    assert!(!r.handled, "free pets ignore the wheel");

    let mut w = world(3);
    w.add(spec("p", "b", 200.0));
    let r = b.handle(
        &mut w,
        PointerEvent::Wheel {
            x: 200.0,
            y: 95.0,
            delta_y: 1.0,
        },
    );
    assert!(r.handled);
    assert_eq!(
        w.pets[0].hop_to_id.as_deref(),
        Some("a"),
        "wheel down steps a level down"
    );
    let (px, py) = (w.pets[0].x, w.pets[0].y - 5.0);
    let r = b.handle(&mut w, PointerEvent::DoubleClick { x: px, y: py });
    assert_eq!(r.gesture, Some(Gesture::Swap("p".into())));
}

#[test]
fn decide_with_no_platforms_idles_and_calm_never_wanders() {
    let mut w = World::new(WorldInit::default());
    w.set_size(400.0, 300.0);
    w.add(PetSpec {
        platform_id: None,
        ..spec("p", "a", 200.0)
    });
    let ctx = &mut w.ctx;
    w.pets[0].decide(ctx);
    assert_eq!(w.pets[0].state, State::Idle);

    let mut w = world(4);
    w.set_opts(&OptsPatch {
        calm: Some(true),
        ..Default::default()
    });
    w.add(spec("p", "a", 200.0));
    w.start();
    for i in 1..=2000 {
        w.frame(i as f64 * 16.0);
        assert!(
            matches!(w.pets[0].state, State::Idle | State::Land),
            "{:?}",
            w.pets[0].state
        );
    }
    w.stop();
}

#[test]
fn liveliness_drives_more_hops_than_rest() {
    let hops = |live: f64| {
        let mut w = world(9);
        w.set_opts(&OptsPatch {
            liveliness: Some(live),
            ..Default::default()
        });
        w.add(spec("p", "a", 200.0));
        w.start();
        let (mut n, mut last) = (0, State::Idle);
        for i in 1..=20_000 {
            w.frame(i as f64 * 16.0);
            let s = w.pets[0].state;
            if s == State::Hop && last != State::Hop {
                n += 1;
            }
            last = s;
        }
        w.stop();
        n
    };
    assert!(hops(100.0) > hops(0.0));
}

#[test]
fn two_walkers_meeting_one_vaults_the_other_yields() {
    let mut w = world(5);
    w.add(spec("a", "a", 190.0));
    w.add(spec("b", "a", 214.0));
    w.pets[0].state = State::Walk;
    w.pets[0].vx_now = 30.0;
    w.pets[1].state = State::Walk;
    w.pets[1].vx_now = -10.0;
    w.resolve_meetings();
    assert_eq!(w.pets[0].state, State::Hop, "the faster one jumps");
    assert_eq!(w.pets[1].state, State::Idle, "the other holds still");
    assert!(w.pets[0].hop_x1 > w.pets[1].x);
}

#[test]
fn removing_a_card_drops_pet_which_lands_on_the_one_below() {
    let mut w = world(6);
    w.add(spec("p", "b", 200.0));
    w.set_platforms(vec![plat("a", 20.0, 380.0, 200.0)]);
    assert_eq!(w.pets[0].state, State::Air);
    w.start();
    for i in 1..=200 {
        w.frame(i as f64 * 16.0);
        if w.pets[0].platform_id.is_some() {
            break;
        }
    }
    w.stop();
    assert_eq!(w.pets[0].platform_id.as_deref(), Some("a"));
    assert_eq!(w.pets[0].y, 200.0);
}

#[test]
fn clip_chain_falls_back_and_metrics_backfill_on_load() {
    let mut v = variant();
    v.clips.retain(|(a, _)| a != "lie" && a != "run");
    v.m.remove("idle");
    let mut w = world(1);
    w.add(PetSpec {
        variant: v,
        ..spec("p", "a", 200.0)
    });
    assert_eq!(w.pets[0].clip_for("run").as_deref(), Some("walk"));
    assert_eq!(w.pets[0].clip_for("lie").as_deref(), Some("idle"));
    w.pets[0].set_clip("idle");
    let canvas_before = w.pets[0].canvas_w;
    w.clip_loaded("p", 64.0, 64.0);
    assert!(w.pets[0].variant.m.contains_key("idle"));
    assert_ne!(w.pets[0].canvas_w, 0.0);
    let _ = canvas_before;
}

#[test]
fn pane_rects_drop_the_header_level_and_inset_cards() {
    let r = |id: &str, x, y, w| PaneRect {
        id: id.into(),
        x,
        y,
        w,
    };
    let rects = [
        r("hdr", 0.0, 10.0, 300.0),
        r("hdr2", 0.0, 11.5, 100.0),
        r("c1", 10.0, 60.0, 120.0),
    ];
    let p = platforms_from_pane_rects(&rects);
    assert_eq!(
        p,
        vec![Platform {
            id: "c1".into(),
            x1: 12.0,
            x2: 128.0,
            y: 60.0
        }]
    );
    assert!(platforms_from_pane_rects(&[]).is_empty());
}
