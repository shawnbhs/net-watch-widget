//! Species manifest, built from `app/assets/pets` exactly like
//! `app/electron/pets.js getManifest` (F6 §1.2).

use std::collections::HashMap;
use std::path::Path;

use nw_pets_engine::Variant;
use serde_json::Value;

/// Clip actions, longest first so `walk_fast` wins over `walk` (`pets.js:53-56`).
pub const ACTIONS: [&str; 13] = [
    "fall_from_grab",
    "wallclimb",
    "wallgrab",
    "walk_fast",
    "with_ball",
    "stand",
    "swipe",
    "idle",
    "walk",
    "run",
    "lie",
    "jump",
    "land",
];

/// `SPECIES_SCALE` (`pets.js:66-72`); absent species = 1.
const SPECIES_SCALE: &[(&str, f64)] = &[
    ("crab", 0.72),
    ("snail", 0.66),
    ("rat", 0.74),
    ("rubber-duck", 0.78),
    ("zappy", 0.8),
    ("chicken", 0.85),
    ("snake", 0.85),
    ("monkey", 0.9),
    ("cockatiel", 0.85),
    ("turtle", 0.8),
    ("fox", 1.0),
    ("dog", 1.0),
    ("panda", 1.05),
    ("raccoon", 0.95),
    ("clippy", 0.95),
    ("skeleton", 1.0),
    ("mod", 0.95),
    ("deno", 0.95),
    ("rocky", 0.7),
    ("morph", 0.9),
    ("totoro", 1.25),
    ("horse", 1.3),
];

/// `SPECIES_LABEL` overrides (`pets.js:74-80`).
const SPECIES_LABEL: &[(&str, &str)] = &[
    ("rubber-duck", "Rubber Duck"),
    ("mod", "Mod the Bot"),
    ("totoro", "Totoro"),
];

/// One colour of a species.
#[derive(Clone, Debug)]
pub struct VariantInfo {
    pub color: String,
    pub label: String,
    /// Engine variant: key `<species>/<color>`, clips `action -> "<species>/<file>"`.
    pub variant: Variant,
    /// `"<species>/<file>"` of the icon (PNG or the idle GIF).
    pub icon: Option<String>,
}

/// One manifest entry.
#[derive(Clone, Debug)]
pub struct SpeciesInfo {
    pub id: String,
    pub label: String,
    pub scale: f64,
    pub variants: Vec<VariantInfo>,
}

/// `titleCase` split on `-`/`_`.
pub fn title_case(s: &str) -> String {
    s.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Drop a trailing `_<N>fps` (custom pets use their own fps, `_8fps` in the built-ins).
fn strip_fps(stem: &str) -> &str {
    if let Some((head, tail)) = stem.rsplit_once('_')
        && let Some(n) = tail.strip_suffix("fps")
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
    {
        return head;
    }
    stem
}

/// `<colour>_<action>_8fps.gif` / `<action>.gif` -> (colour, action).
pub fn parse_clip(file: &str) -> Option<(String, &'static str)> {
    let stem = file.strip_suffix(".gif")?;
    let stem = strip_fps(stem);
    ACTIONS.iter().find_map(|&a| {
        if stem == a {
            Some(("default".to_string(), a))
        } else {
            stem.strip_suffix(a)
                .and_then(|p| p.strip_suffix('_'))
                .filter(|c| !c.is_empty())
                .map(|c| (c.to_string(), a))
        }
    })
}

fn metric(v: &Value) -> Option<[f64; 6]> {
    let a = v.as_array()?;
    let mut m = [0.0; 6];
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = a.get(i)?.as_f64()?;
    }
    Some(m)
}

/// Scan `root` (sorted species dirs) into the manifest. Unreadable dirs and
/// species without clips are skipped; missing `metrics.json` = no metrics.
pub fn build_manifest(root: &Path) -> Vec<SpeciesInfo> {
    let metrics: serde_json::Map<String, Value> =
        std::fs::read_to_string(root.join("metrics.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    dirs.sort();
    dirs.iter()
        .filter_map(|id| species(root, id, &metrics))
        .collect()
}

pub(crate) fn species(
    root: &Path,
    id: &str,
    metrics: &serde_json::Map<String, Value>,
) -> Option<SpeciesInfo> {
    let mut files: Vec<String> = std::fs::read_dir(root.join(id))
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    files.sort();
    let mut by_color: HashMap<String, Vec<(&'static str, String)>> = HashMap::new();
    for f in &files {
        if let Some((c, a)) = parse_clip(f) {
            by_color.entry(c).or_default().push((a, f.clone()));
        }
    }
    let has = |f: &str| files.iter().any(|x| x == f);
    let mut colors: Vec<String> = by_color.keys().cloned().collect();
    colors.sort_by_key(|c| c.to_lowercase());
    let variants: Vec<VariantInfo> = colors
        .into_iter()
        .map(|color| {
            let clips_raw = &by_color[&color];
            let clips: Vec<(String, String)> = clips_raw
                .iter()
                .map(|(a, f)| (a.to_string(), format!("{id}/{f}")))
                .collect();
            let m: HashMap<String, [f64; 6]> = clips
                .iter()
                .filter_map(|(a, p)| metrics.get(p).and_then(metric).map(|m| (a.clone(), m)))
                .collect();
            let base_h = ["idle", "stand", "walk", "lie", "run"]
                .iter()
                .find_map(|a| m.get(*a))
                .or_else(|| clips.iter().find_map(|(a, _)| m.get(a)))
                .map_or(0.0, |m| m[5]);
            let colour_icon = format!("icon_{color}.png");
            let icon = if has(&colour_icon) {
                Some(format!("{id}/{colour_icon}"))
            } else if has("icon.png") {
                Some(format!("{id}/icon.png"))
            } else {
                clips
                    .iter()
                    .find(|(a, _)| a == "idle")
                    .map(|(_, p)| p.clone())
            };
            VariantInfo {
                label: title_case(&color),
                variant: Variant {
                    key: format!("{id}/{color}"),
                    clips,
                    m,
                    base_h,
                },
                icon,
                color,
            }
        })
        .collect();
    if variants.is_empty() {
        return None;
    }
    Some(SpeciesInfo {
        id: id.to_string(),
        label: SPECIES_LABEL
            .iter()
            .find(|(k, _)| *k == id)
            .map_or_else(|| title_case(id), |(_, l)| l.to_string()),
        scale: SPECIES_SCALE
            .iter()
            .find(|(k, _)| *k == id)
            .map_or(1.0, |(_, s)| *s),
        variants,
    })
}

/// Species of the user dirs (`<app_data_dir>/pets/*`, `<app_data_dir>/shimeji/*`):
/// same layout as the built-ins, but every clip/icon path is ABSOLUTE
/// (`PathBuf::join` of an absolute path replaces the assets root), so the
/// runtime needs no second root. Dirs without clips are skipped.
pub fn build_user_manifest(root: &Path) -> Vec<SpeciesInfo> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    dirs.sort();
    let none = serde_json::Map::new();
    let prefix = format!(
        "{}/",
        root.to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/")
    );
    dirs.iter()
        .filter_map(|id| species(root, id, &none))
        .map(|mut sp| {
            for v in &mut sp.variants {
                for c in &mut v.variant.clips {
                    c.1 = format!("{prefix}{}", c.1);
                }
                v.icon = v.icon.take().map(|i| format!("{prefix}{i}"));
            }
            sp
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_names() {
        assert_eq!(
            parse_clip("brown_walk_fast_8fps.gif"),
            Some(("brown".into(), "walk_fast"))
        );
        assert_eq!(parse_clip("idle.gif"), Some(("default".into(), "idle")));
        assert_eq!(
            parse_clip("paint_beige_walk_8fps.gif"),
            Some(("paint_beige".into(), "walk"))
        );
        assert_eq!(
            parse_clip("blue_walk_12fps.gif"),
            Some(("blue".into(), "walk"))
        );
        assert_eq!(parse_clip("icon.png"), None);
        assert_eq!(title_case("gray_jimothy"), "Gray Jimothy");
    }
}
