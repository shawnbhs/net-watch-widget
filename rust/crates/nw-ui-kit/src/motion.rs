//! Motion tokens and the seeded tween behind Bar / Ring / card fills.
//!
//! Ports: `nw-rise` 280ms ease-out (index.css:104-111), `nw-alert` 1.15s
//! ease-out x6 (index.css:172-191), card bg 160ms ease-out (index.css:136),
//! `nw-spin` 900ms linear (index.css:92-94, Footer.jsx:44), bar/ring 500ms
//! `cubic-bezier(0.22,1,0.36,1)` with the first value seeded without a
//! transition (`useSeededValue`, Bar.jsx:17-41; Ring.jsx:79), fade edges
//! 120ms ease-out (index.css:454-497), scrollbar thumb 120ms (index.css:370),
//! IconButton 200ms / Pill 150ms (Footer.jsx:35, Glass.jsx:108).

use std::time::{Duration, Instant};

/// `nw-rise` card entry duration.
pub const RISE: Duration = Duration::from_millis(280);
/// One `nw-alert` pulse.
pub const ALERT_PULSE: Duration = Duration::from_millis(1150);
/// Number of `nw-alert` pulses before steady amber.
pub const ALERT_PULSES: usize = 6;
/// `.nw-card` background-color transition.
pub const CARD_BG: Duration = Duration::from_millis(160);
/// `nw-spin` period.
pub const SPIN: Duration = Duration::from_millis(900);
/// Bar width / ring dashoffset transition.
pub const METER: Duration = Duration::from_millis(500);
/// Fade-edge feather transition.
pub const FADE: Duration = Duration::from_millis(120);
/// Scrollbar thumb colour transition.
pub const THUMB: Duration = Duration::from_millis(120);
/// IconButton transition (Footer.jsx:35).
pub const ICON_BUTTON: Duration = Duration::from_millis(200);
/// Pill / PrimaryButton transition (Glass.jsx:108,126).
pub const PILL: Duration = Duration::from_millis(150);
/// Tab copy flash (App.jsx:1799).
pub const COPY_FLASH: Duration = Duration::from_millis(900);
/// Stagger delays (App.jsx:1808,2030,2046,2059,2073,2081,2326), ms.
pub mod stagger {
    pub const TAB: u64 = 40;
    pub const COMPACT_IP: u64 = 40;
    pub const COMPACT_RF_LAN: u64 = 55;
    pub const COMPACT_HW: u64 = 70;
    pub const COMPACT_AI: u64 = 100;
    pub const FOOTER: u64 = 190;
}

/// CSS `cubic-bezier(x1,y1,x2,y2)` timing function. Returns y for progress x.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x == 0.0 || x == 1.0 {
        return x;
    }
    let bez = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    // Bisection on x(t): x(t) is monotonic for x1,x2 in [0,1] (CSS requires it).
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    let mut t = x;
    for _ in 0..40 {
        let xt = bez(x1, x2, t);
        if (xt - x).abs() < 1e-6 {
            break;
        }
        if xt < x {
            lo = t;
        } else {
            hi = t;
        }
        t = 0.5 * (lo + hi);
    }
    bez(y1, y2, t)
}

/// Bar / Ring easing `cubic-bezier(0.22,1,0.36,1)`.
pub fn ease_meter(x: f32) -> f32 {
    cubic_bezier(0.22, 1.0, 0.36, 1.0, x)
}

/// CSS `ease-out` = `cubic-bezier(0,0,0.58,1)`.
pub fn ease_out(x: f32) -> f32 {
    cubic_bezier(0.0, 0.0, 0.58, 1.0, x)
}

/// `nw-rise` opacity at `t` (fraction of `delay + RISE`), `backwards` fill:
/// 0 during the delay, then 280ms ease-out to 1.
pub fn rise_opacity(elapsed: Duration, delay: Duration) -> f32 {
    if elapsed <= delay {
        return 0.0;
    }
    let p = (elapsed - delay).as_secs_f32() / RISE.as_secs_f32();
    ease_out(p.min(1.0))
}

/// One `nw-alert` keyframe at eased progress `p` (0..1):
/// (inset flood alpha 0.26→0, outer ring spread 0→11px, ring alpha 0.85→0).
pub fn alert_frame(p: f32) -> (f32, f32, f32) {
    let p = p.clamp(0.0, 1.0);
    (0.26 * (1.0 - p), 11.0 * p, 0.85 * (1.0 - p))
}

/// A value easing towards a target, with the `useSeededValue` rule: the first
/// non-null value lands instantly; every later change animates.
#[derive(Clone, Debug, PartialEq)]
pub struct Tween<const N: usize> {
    from: [f32; N],
    to: [f32; N],
    start: Option<Instant>,
    duration: Duration,
    seeded: bool,
}

impl<const N: usize> Tween<N> {
    pub fn new(duration: Duration) -> Self {
        Self {
            from: [0.0; N],
            to: [0.0; N],
            start: None,
            duration,
            seeded: false,
        }
    }

    /// Feed the current target. `None` = no reading (Bar.jsx:20-36): the target
    /// is 0 (`Number(null) || 0`) but it does NOT seed; before the first real
    /// value it sits at 0, after it animates to 0 like any other change.
    /// `animate=false` (reduced motion) jumps.
    pub fn set(&mut self, target: Option<[f32; N]>, now: Instant, animate: bool) {
        let t = match target {
            Some(t) => t,
            None if !self.seeded => {
                self.from = [0.0; N];
                self.to = [0.0; N];
                return;
            }
            None => [0.0; N],
        };
        if !self.seeded && target.is_some() {
            self.seeded = true;
            self.from = t;
            self.to = t;
            self.start = None;
            return;
        }
        if t == self.to {
            return;
        }
        if animate {
            self.from = self.value(now);
            self.start = Some(now);
        } else {
            self.from = t;
            self.start = None;
        }
        self.to = t;
    }

    /// Current value at `now` with `ease`.
    pub fn value_with(&self, now: Instant, ease: impl Fn(f32) -> f32) -> [f32; N] {
        let Some(start) = self.start else {
            return self.to;
        };
        let d = self.duration.as_secs_f32();
        let p = if d <= 0.0 {
            1.0
        } else {
            (now.saturating_duration_since(start).as_secs_f32() / d).min(1.0)
        };
        let e = ease(p);
        let mut out = [0.0; N];
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.from[i] + (self.to[i] - self.from[i]) * e;
        }
        out
    }

    /// Current value with the meter easing.
    pub fn value(&self, now: Instant) -> [f32; N] {
        self.value_with(now, ease_meter)
    }

    /// True while a transition is still running at `now`.
    pub fn running(&self, now: Instant) -> bool {
        self.start
            .is_some_and(|s| now.saturating_duration_since(s) < self.duration)
    }

    pub fn target(&self) -> [f32; N] {
        self.to
    }

    pub fn seeded(&self) -> bool {
        self.seeded
    }
}

/// `useSeededValue` clamp: `Math.max(0, Math.min(100, Number(value) || 0))`.
pub fn clamp_pct(v: Option<f64>) -> f64 {
    match v {
        Some(x) if x.is_finite() => x.clamp(0.0, 100.0),
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_endpoints_and_monotonic() {
        assert_eq!(ease_meter(0.0), 0.0);
        assert_eq!(ease_meter(1.0), 1.0);
        let mut prev = 0.0;
        for i in 1..=100 {
            let v = ease_meter(i as f32 / 100.0);
            assert!(v >= prev - 1e-4, "non-monotonic at {i}");
            prev = v;
        }
        // y1=1 makes it front-loaded: past 80% at the halfway mark.
        assert!(ease_meter(0.5) > 0.8);
        // linear control points give identity
        assert!((cubic_bezier(1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0, 0.3) - 0.3).abs() < 1e-3);
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn seeded_first_value_does_not_animate() {
        let t0 = Instant::now();
        let mut tw = Tween::<1>::new(METER);
        tw.set(None, t0, true);
        assert_eq!(tw.value(t0), [0.0]);
        assert!(!tw.seeded());
        tw.set(Some([42.0]), t0, true);
        assert_eq!(tw.value(t0), [42.0]);
        assert!(!tw.running(t0));
        tw.set(Some([80.0]), t0, true);
        assert!(tw.running(t0));
        assert_eq!(tw.value(t0), [42.0]);
        let mid = tw.value(t0 + Duration::from_millis(250))[0];
        assert!(mid > 42.0 && mid < 80.0);
        assert_eq!(tw.value(t0 + METER), [80.0]);
        assert!(!tw.running(t0 + METER));
    }

    #[test]
    fn retarget_mid_flight_starts_from_current() {
        let t0 = Instant::now();
        let mut tw = Tween::<1>::new(METER);
        tw.set(Some([0.0]), t0, true);
        tw.set(Some([100.0]), t0, true);
        let t1 = t0 + Duration::from_millis(100);
        let cur = tw.value(t1)[0];
        tw.set(Some([10.0]), t1, true);
        assert!((tw.value(t1)[0] - cur).abs() < 1e-4);
        // null after seeding animates to 0 (useSeededValue: setPct(0), transition on)
        tw.set(None, t1, true);
        assert_eq!(tw.target(), [0.0]);
        assert!(tw.running(t1));
    }

    #[test]
    fn reduced_motion_jumps() {
        let t0 = Instant::now();
        let mut tw = Tween::<1>::new(METER);
        tw.set(Some([1.0]), t0, false);
        tw.set(Some([9.0]), t0, false);
        assert_eq!(tw.value(t0), [9.0]);
    }

    #[test]
    fn clamp_pct_port() {
        assert_eq!(clamp_pct(None), 0.0);
        assert_eq!(clamp_pct(Some(f64::NAN)), 0.0);
        assert_eq!(clamp_pct(Some(-5.0)), 0.0);
        assert_eq!(clamp_pct(Some(150.0)), 100.0);
        assert_eq!(clamp_pct(Some(33.3)), 33.3);
    }

    #[test]
    fn rise_and_alert_curves() {
        let d = Duration::from_millis(40);
        assert_eq!(rise_opacity(Duration::ZERO, d), 0.0);
        assert_eq!(rise_opacity(d, d), 0.0);
        assert_eq!(rise_opacity(d + RISE, d), 1.0);
        assert_eq!(alert_frame(0.0), (0.26, 0.0, 0.85));
        assert_eq!(alert_frame(1.0), (0.0, 11.0, 0.0));
        assert_eq!(ALERT_PULSES, 6);
    }
}
