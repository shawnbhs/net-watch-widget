//! linux backend of `sys` for nw-winctl. Owner: W5-WINCTL-LINUX (X11 via x11rb; Wayland = documented soft-fail).
//! Contract: exactly the same items/signatures as the Windows `sys` module in lib.rs.
//! Controller stub = every call fails soft; the owner replaces the bodies.
use super::Hwnd;
use nw_shelllogic::geometry::{Display, Point, Rect};

pub type Mon = (String, Rect, Rect, u32);

pub fn apply_widget_style(_: Hwnd) -> bool {
    false
}
pub fn reassert_topmost(_: Hwnd) -> bool {
    false
}
pub fn set_click_through(_: Hwnd, _: bool) -> bool {
    false
}
pub fn show(_: Hwnd, _: bool) {}
pub fn is_visible(_: Hwnd) -> bool {
    false
}
pub fn is_minimized(_: Hwnd) -> bool {
    false
}
pub fn set_rect(_: Hwnd, _: Rect) -> bool {
    false
}
pub fn window_rect(_: Hwnd) -> Option<Rect> {
    None
}
pub fn dpi_for(_: Hwnd) -> u32 {
    0
}
pub fn dpi_at(_: Point) -> u32 {
    0
}
pub fn cursor_pos() -> Option<Point> {
    None
}
pub fn foreground() -> Option<Hwnd> {
    None
}
pub fn enable_per_monitor_dpi() -> bool {
    false
}
pub fn displays() -> Vec<Display> {
    Vec::new()
}
pub fn fingerprint() -> Vec<Mon> {
    Vec::new()
}
pub fn rounded(_: Hwnd, _: bool) -> bool {
    false
}
pub fn acrylic(_: Hwnd, _: bool) -> bool {
    false
}
pub fn create_pane() -> Option<Hwnd> {
    None
}
pub fn place_pane(_: Hwnd, _: Hwnd, _: Rect) -> bool {
    false
}
pub fn destroy(_: Hwnd) {}
