//! Per-element state for stateless (`RenderOnce`) components, via GPUI's
//! `Window::use_keyed_state`. Lets Bar / Ring / Card animate without the
//! caller owning an entity: state lives as long as the element keeps
//! rendering under the same id in consecutive frames.

use std::time::{Duration, Instant};

use gpui::{App, ElementId, Window};

use crate::motion::Tween;

/// Advance a seeded tween under `key` towards `target` and return the value
/// to draw this frame. Requests the next frame while the transition runs.
/// Honors `App::reduce_motion` (index.css:113-116: transitions effectively off).
pub fn tween<const N: usize>(
    window: &mut Window,
    cx: &mut App,
    key: ElementId,
    duration: Duration,
    target: Option<[f32; N]>,
    ease: fn(f32) -> f32,
) -> [f32; N] {
    let reduce = cx.reduce_motion();
    let state = window.use_keyed_state(key, cx, |_, _| Tween::<N>::new(duration));
    let now = Instant::now();
    let (value, running) = state.update(cx, |tw, _| {
        tw.set(target, now, !reduce);
        (tw.value_with(now, ease), tw.running(now))
    });
    if running {
        window.request_animation_frame();
    }
    value
}

/// Time since this key was first rendered (for one-shot keyframe animations
/// such as `nw-rise` and the `nw-alert` pulse train).
pub fn since_first(window: &mut Window, cx: &mut App, key: ElementId) -> Duration {
    let state = window.use_keyed_state(key, cx, |_, _| Instant::now());
    let first = *state.read(cx);
    Instant::now().saturating_duration_since(first)
}
