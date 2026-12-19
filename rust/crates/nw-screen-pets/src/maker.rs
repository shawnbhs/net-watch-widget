//! Installed-pack list + "Make your own pet" draft (W5-PETS-UI). Plain data,
//! GPUI-free. The real work (unzip/convert, GIF writing) is done by the app
//! through nw-petmaker / nw-shimeji; this crate only collects intent and
//! emits [`PetsRequest`]s (see `PetsRuntime::take_requests`).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::manifest::ACTIONS;

pub const FPS_MIN: u32 = 1;
pub const FPS_MAX: u32 = 24;
pub const SIZE_MIN: u32 = 16;
pub const SIZE_MAX: u32 = 512;
pub const NAME_MAX: usize = 24;
pub const FRAMES_MAX: usize = 200;

/// Where an installed pack came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackKind {
    /// `<app_data_dir>/pets/<species>/` (pet-maker output or installed species pack).
    Custom,
    /// `<app_data_dir>/shimeji/<pack>/`.
    Shimeji,
}

impl PackKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PackKind::Custom => "custom",
            PackKind::Shimeji => "shimeji",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PackKind::Custom => "Custom",
            PackKind::Shimeji => "Shimeji",
        }
    }
}

/// One installed pack row.
#[derive(Clone, Debug, PartialEq)]
pub struct InstalledPack {
    pub name: String,
    pub kind: PackKind,
    pub icon_path: Option<PathBuf>,
}

/// Frames `start..=end` (0-based) play as `action`.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRange {
    pub action: String,
    pub start: usize,
    pub end: usize,
}

/// The "Make your own" sheet state.
#[derive(Clone, Debug, PartialEq)]
pub struct MakerDraft {
    pub frames: Vec<PathBuf>,
    pub name: String,
    pub fps: u32,
    pub size: u32,
    pub mapping: Vec<FrameRange>,
}

impl Default for MakerDraft {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            name: String::new(),
            fps: 8,
            size: 64,
            mapping: Vec::new(),
        }
    }
}

/// What the app must do (drained with `PetsRuntime::take_requests`).
#[derive(Clone, Debug, PartialEq)]
pub enum PetsRequest {
    /// Install packs (files/dirs picked by the user).
    InstallPack(Vec<PathBuf>),
    /// Build a custom pet from the draft.
    CreatePet(MakerDraft),
    /// Delete an installed pack, then call `PetsRuntime::refresh_packs`.
    RemovePack { name: String, kind: PackKind },
}

fn is_frame_file(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "gif"))
}

impl MakerDraft {
    /// Append picked files (png/gif only, duplicates skipped, capped).
    /// Returns how many were added.
    pub fn add_frames(&mut self, paths: &[PathBuf]) -> usize {
        let old = self.frames.len();
        for p in paths {
            if self.frames.len() >= FRAMES_MAX {
                break;
            }
            if is_frame_file(p) && !self.frames.contains(p) {
                self.frames.push(p.clone());
            }
        }
        let n = self.frames.len();
        if n > old {
            match self.mapping.last_mut() {
                None => self.mapping.push(FrameRange {
                    action: "idle".into(),
                    start: 0,
                    end: n - 1,
                }),
                Some(r) if old > 0 && r.end + 1 == old => r.end = n - 1,
                Some(_) => {}
            }
        }
        n - old
    }

    /// Remove frame `i`; ranges shrink / shift, empty ones vanish.
    pub fn remove_frame(&mut self, i: usize) {
        if i >= self.frames.len() {
            return;
        }
        self.frames.remove(i);
        let n = self.frames.len();
        let mut out = Vec::new();
        for mut r in std::mem::take(&mut self.mapping) {
            if r.start > i {
                r.start -= 1;
                r.end -= 1;
            } else if r.end >= i {
                if r.start == r.end {
                    continue; // its only frame is gone
                }
                r.end -= 1;
            }
            out.push(r);
        }
        let _ = n;
        self.mapping = out;
    }

    /// Edit range `i` (any field), keeping `start <= end < frames`.
    pub fn set_range(
        &mut self,
        i: usize,
        action: Option<&str>,
        start: Option<usize>,
        end: Option<usize>,
    ) {
        let n = self.frames.len();
        let Some(r) = self.mapping.get_mut(i) else {
            return;
        };
        if let Some(a) = action.filter(|a| ACTIONS.contains(a)) {
            r.action = a.to_string();
        }
        let last = n.saturating_sub(1);
        if let Some(s) = start {
            r.start = s.min(last);
            r.end = r.end.max(r.start);
        }
        if let Some(e) = end {
            r.end = e.min(last);
            r.start = r.start.min(r.end);
        }
    }

    /// New range after the last one, with the first action not yet used.
    pub fn add_range(&mut self) {
        let n = self.frames.len();
        if n == 0 {
            return;
        }
        let used: Vec<&str> = self.mapping.iter().map(|r| r.action.as_str()).collect();
        let action = ACTIONS.iter().rev().find(|a| !used.contains(a)).copied();
        let Some(action) = action else { return };
        let start = self.mapping.last().map_or(0, |r| (r.end + 1).min(n - 1));
        self.mapping.push(FrameRange {
            action: action.into(),
            start,
            end: n - 1,
        });
    }

    pub fn remove_range(&mut self, i: usize) {
        if i < self.mapping.len() {
            self.mapping.remove(i);
        }
    }

    /// Why Create is disabled (`None` = ready).
    pub fn problem(&self) -> Option<&'static str> {
        if self.frames.is_empty() {
            return Some("Pick at least one frame (PNG or GIF).");
        }
        if self.name.trim().is_empty() {
            return Some("Give your pet a name.");
        }
        if self.mapping.is_empty() {
            return Some("Map the frames to at least one action.");
        }
        let n = self.frames.len();
        if self.mapping.iter().any(|r| r.start > r.end || r.end >= n) {
            return Some("A frame range is out of bounds.");
        }
        for (i, r) in self.mapping.iter().enumerate() {
            if self.mapping[..i].iter().any(|o| o.action == r.action) {
                return Some("Two ranges use the same action.");
            }
        }
        None
    }

    /// Frame index (into `frames`) shown `t_ms` into the preview: the first
    /// range loops at `fps`.
    pub fn preview_frame(&self, t_ms: f64) -> Option<usize> {
        let r = self.mapping.first()?;
        let len = r.end.checked_sub(r.start)? + 1;
        if r.end >= self.frames.len() {
            return None;
        }
        let step = if t_ms.is_finite() && t_ms > 0.0 {
            (t_ms / 1000.0 * f64::from(self.fps.max(1))) as usize
        } else {
            0
        };
        Some(r.start + step % len)
    }

    /// JSON handed to the app (also used in `Action::Pets`).
    pub fn to_value(&self) -> Value {
        json!({
            "name": self.name.trim(),
            "fps": self.fps,
            "size": self.size,
            "frames": self.frames.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            "mapping": self.mapping.iter()
                .map(|r| json!({"action": r.action, "start": r.start, "end": r.end}))
                .collect::<Vec<_>>(),
        })
    }
}

/// Next/previous action name in [`ACTIONS`] order (wraps).
pub fn cycle_action(cur: &str, dir: i32) -> &'static str {
    let i = ACTIONS.iter().position(|a| *a == cur).unwrap_or(0) as i32;
    let n = ACTIONS.len() as i32;
    ACTIONS[(i + dir).rem_euclid(n) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(n: &str) -> PathBuf {
        PathBuf::from(n)
    }

    #[test]
    fn frames_filter_dedupe_and_default_range() {
        let mut d = MakerDraft::default();
        assert_eq!(
            d.add_frames(&[p("a.png"), p("b.GIF"), p("c.txt"), p("a.png")]),
            2
        );
        assert_eq!(d.mapping.len(), 1);
        assert_eq!((d.mapping[0].start, d.mapping[0].end), (0, 1));
        assert_eq!(d.mapping[0].action, "idle");
        d.add_frames(&[p("d.png")]);
        assert_eq!(d.mapping[0].end, 2);
    }

    #[test]
    fn remove_frame_shrinks_ranges() {
        let mut d = MakerDraft::default();
        d.add_frames(&[p("a.png"), p("b.png"), p("c.png")]);
        d.set_range(0, None, None, Some(0));
        d.add_range();
        assert_eq!((d.mapping[1].start, d.mapping[1].end), (1, 2));
        d.remove_frame(0);
        assert_eq!(d.frames.len(), 2);
        assert_eq!((d.mapping[0].start, d.mapping[0].end), (0, 1));
        d.remove_frame(0);
        d.remove_frame(0);
        assert!(d.mapping.is_empty());
    }

    #[test]
    fn range_edit_keeps_order() {
        let mut d = MakerDraft::default();
        d.add_frames(&[p("a.png"), p("b.png"), p("c.png")]);
        d.set_range(0, Some("walk"), Some(2), None);
        assert_eq!((d.mapping[0].start, d.mapping[0].end), (2, 2));
        d.set_range(0, Some("nope"), None, Some(0));
        assert_eq!((d.mapping[0].start, d.mapping[0].end), (0, 0));
        assert_eq!(d.mapping[0].action, "walk");
    }

    #[test]
    fn problems() {
        let mut d = MakerDraft::default();
        assert!(d.problem().is_some());
        d.add_frames(&[p("a.png")]);
        assert_eq!(d.problem(), Some("Give your pet a name."));
        d.name = "Bob".into();
        assert_eq!(d.problem(), None);
        d.mapping.push(FrameRange {
            action: "idle".into(),
            start: 0,
            end: 0,
        });
        assert_eq!(d.problem(), Some("Two ranges use the same action."));
    }

    #[test]
    fn preview_loops_first_range() {
        let mut d = MakerDraft::default();
        d.add_frames(&[p("a.png"), p("b.png"), p("c.png")]);
        d.fps = 10;
        assert_eq!(d.preview_frame(0.0), Some(0));
        assert_eq!(d.preview_frame(100.0), Some(1));
        assert_eq!(d.preview_frame(350.0), Some(0));
        assert_eq!(MakerDraft::default().preview_frame(5.0), None);
    }

    #[test]
    fn cycle_wraps() {
        assert_eq!(cycle_action("fall_from_grab", -1), "land");
        assert_eq!(cycle_action("land", 1), "fall_from_grab");
    }
}
