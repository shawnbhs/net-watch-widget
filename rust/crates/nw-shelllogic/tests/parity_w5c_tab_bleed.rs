//! Parity: tests/tab_bleed_regression.mjs (all 18 checks) via the public API.
use nw_shelllogic::geometry::{
    Along, Display, Edge, Point, Rect, Size, TAB_BLEED, bleed_for, tab_bounds,
};

const B: i32 = TAB_BLEED;

fn mk(id: &str, primary: bool, x: i32, y: i32, w: i32, h: i32, tb: i32) -> Display {
    Display {
        id: id.into(),
        label: id.into(),
        primary,
        bounds: Rect::new(x, y, w, h),
        work_area: Rect::new(x, y, w, h - tb),
    }
}
fn primary() -> Display {
    mk("1", true, 0, 0, 2560, 1600, 48)
}
fn left() -> Display {
    mk("5", false, -1920, 0, 1920, 1080, 48)
}
fn right() -> Display {
    mk("6", false, 2560, 0, 1920, 1080, 48)
}
fn left_low() -> Display {
    mk("7", false, -1920, 1600, 1920, 1080, 48)
}
fn above() -> Display {
    mk("8", false, 0, -1080, 1920, 1080, 48)
}
const ON_PRIMARY: Point = Point {
    x: 1280.0,
    y: 800.0,
};
const ON_LEFT: Point = Point {
    x: -960.0,
    y: 500.0,
};

fn dock(ds: &[Display], edge: Edge, along: Along, at: Point) -> Rect {
    let size = if edge.horizontal() {
        Size {
            width: 330,
            height: 62,
        }
    } else {
        Size {
            width: 66,
            height: 300,
        }
    };
    tab_bounds(ds, edge, along, size, Some(at))
}

#[test]
fn left_edge() {
    let r = dock(&[primary(), left()], Edge::Left, Along::Start, ON_PRIMARY);
    assert_eq!(r.x, 0);
    let r = dock(&[primary()], Edge::Left, Along::Start, ON_PRIMARY);
    assert_eq!(r.x, -B);
    let r = dock(&[primary(), left()], Edge::Left, Along::Start, ON_LEFT);
    assert_eq!(r.x, -1920 - B);
    let r = dock(&[primary(), left()], Edge::Left, Along::End, ON_PRIMARY);
    assert_eq!(r.x, -B);
    let r = dock(
        &[primary(), left_low()],
        Edge::Left,
        Along::Start,
        ON_PRIMARY,
    );
    assert_eq!(r.x, -B);
}

#[test]
fn right_edge() {
    let r = dock(&[primary(), left()], Edge::Right, Along::Start, ON_LEFT);
    assert_eq!(r.right(), 0);
    let r = dock(&[primary(), right()], Edge::Right, Along::Start, ON_PRIMARY);
    assert_eq!(r.right(), 2560);
    let r = dock(&[primary(), left()], Edge::Right, Along::Start, ON_PRIMARY);
    assert_eq!(r.right(), 2560 + B);
}

#[test]
fn bottom_edge_bleeds_behind_taskbar() {
    let r = dock(&[primary()], Edge::Bottom, Along::End, ON_PRIMARY);
    assert_eq!(r.bottom(), 1552 + B);
    let r = dock(&[primary(), left()], Edge::Bottom, Along::Start, ON_PRIMARY);
    assert_eq!(r.bottom(), 1552 + B);
    let r = dock(&[primary(), left()], Edge::Bottom, Along::Start, ON_LEFT);
    assert_eq!(r.bottom(), 1032 + B);
}

#[test]
fn top_edge() {
    let r = dock(&[primary(), left()], Edge::Top, Along::End, ON_PRIMARY);
    assert_eq!(r.y, -B);
    let r = dock(&[primary(), above()], Edge::Top, Along::Start, ON_PRIMARY);
    assert_eq!(r.y, 0);
    let r = dock(&[primary(), above()], Edge::Top, Along::End, ON_PRIMARY);
    assert_eq!(r.y, -B);
}

#[test]
fn bleed_for_pure() {
    let all = [primary().bounds, left().bounds];
    assert_eq!(bleed_for(Edge::Left, Rect::new(0, 16, 66, 300), &all), 0);
    assert_eq!(bleed_for(Edge::Left, Rect::new(0, 1236, 66, 300), &all), B);
    assert_eq!(
        bleed_for(Edge::Bottom, Rect::new(16, 1490, 330, 62), &all),
        B
    );
}
