//! Custom pet builder.

use crate::{Error, Result, sanitize_name};
use image::{GenericImageView, RgbaImage, imageops};
use nw_pets_engine::manifest::ACTIONS;
use std::io::Cursor;
use std::path::{Path, PathBuf};

pub const MAX_FRAMES: usize = 500;
pub const MAX_DIM: u32 = 4096;

/// Maps frames `start..=end` (0-based, inclusive) to one action.
#[derive(Clone, Debug)]
pub struct ActionMap {
    pub action: String,
    pub start: usize,
    pub end: usize,
}

/// Builder options.
#[derive(Clone, Debug)]
pub struct BuildSpec {
    /// Species dir name (sanitized).
    pub name: String,
    pub display_name: String,
    pub author: String,
    /// Colour variant (sanitized); `default` if empty.
    pub variant: String,
    /// 1..=60, stored as GIF frame delay.
    pub fps: u32,
    /// Longest side of the output frames, 16..=512.
    pub size: u32,
    pub actions: Vec<ActionMap>,
}

fn check_dims(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
        return Err(Error::Limit(format!(
            "image {w}x{h} (max {MAX_DIM}x{MAX_DIM})"
        )));
    }
    Ok(())
}

/// Decode PNG frames (in the given order).
pub fn frames_from_pngs(pngs: &[Vec<u8>]) -> Result<Vec<RgbaImage>> {
    if pngs.len() > MAX_FRAMES {
        return Err(Error::Limit(format!("more than {MAX_FRAMES} frames")));
    }
    pngs.iter()
        .map(|b| {
            let r = image::ImageReader::new(Cursor::new(b)).with_guessed_format()?;
            let (w, h) = r.into_dimensions()?;
            check_dims(w, h)?;
            Ok(image::load_from_memory(b)?.to_rgba8())
        })
        .collect()
}

/// Decode every frame of an animated GIF (composited by the image crate).
pub fn frames_from_gif(bytes: &[u8]) -> Result<Vec<RgbaImage>> {
    use image::AnimationDecoder;
    let dec = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?;
    let (w, h) = image::ImageDecoder::dimensions(&dec);
    check_dims(w, h)?;
    let mut out = Vec::new();
    for f in dec.into_frames() {
        if out.len() >= MAX_FRAMES {
            return Err(Error::Limit(format!("more than {MAX_FRAMES} frames")));
        }
        out.push(f?.into_buffer());
    }
    if out.is_empty() {
        return Err(Error::Invalid("gif has no frames".into()));
    }
    Ok(out)
}

/// Cut a `rows x cols` grid, row-major. `count` limits cells used.
pub fn frames_from_sheet(
    sheet: &RgbaImage,
    rows: u32,
    cols: u32,
    count: Option<usize>,
) -> Result<Vec<RgbaImage>> {
    check_dims(sheet.width(), sheet.height())?;
    if rows == 0 || cols == 0 || rows > 64 || cols > 64 {
        return Err(Error::Invalid("rows/cols must be 1..=64".into()));
    }
    let (cw, ch) = (sheet.width() / cols, sheet.height() / rows);
    if cw == 0 || ch == 0 {
        return Err(Error::Invalid("grid larger than the sheet".into()));
    }
    let total = (rows * cols) as usize;
    let n = count.unwrap_or(total).min(total) as u32;
    Ok((0..n)
        .map(|i| {
            sheet
                .view((i % cols) * cw, (i / cols) * ch, cw, ch)
                .to_image()
        })
        .collect())
}

fn bbox(frames: &[&RgbaImage]) -> Option<(u32, u32, u32, u32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    let mut any = false;
    for f in frames {
        for (x, y, p) in f.enumerate_pixels() {
            if p[3] >= 128 {
                any = true;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    any.then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

/// Trim to the union bounds of all frames, scale to `size`, hard-threshold alpha.
fn prepare(frames: &[&RgbaImage], size: u32) -> Result<Vec<RgbaImage>> {
    let (x, y, w, h) =
        bbox(frames).ok_or_else(|| Error::Invalid("action frames are fully transparent".into()))?;
    let k = f64::from(size) / f64::from(w.max(h));
    let nw = ((f64::from(w) * k).round() as u32).max(1);
    let nh = ((f64::from(h) * k).round() as u32).max(1);
    Ok(frames
        .iter()
        .map(|f| {
            let c = f.view(x, y, w, h).to_image();
            let mut r = imageops::resize(&c, nw, nh, imageops::FilterType::Triangle);
            for p in r.pixels_mut() {
                *p = if p[3] >= 128 {
                    image::Rgba([p[0], p[1], p[2], 255])
                } else {
                    image::Rgba([0, 0, 0, 0])
                };
            }
            r
        })
        .collect())
}

/// Encode looping GIF; per-frame NeuQuant palette, alpha<128 = transparent.
pub fn encode_gif(frames: &[RgbaImage], fps: u32) -> Result<Vec<u8>> {
    let first = frames
        .first()
        .ok_or_else(|| Error::Invalid("no frames".into()))?;
    let (w, h) = (first.width() as u16, first.height() as u16);
    let delay = (100.0 / f64::from(fps.clamp(1, 60))).round().max(1.0) as u16;
    let mut buf = Vec::new();
    {
        let g = |e: gif::EncodingError| Error::Gif(e.to_string());
        let mut enc = gif::Encoder::new(&mut buf, w, h, &[]).map_err(g)?;
        enc.set_repeat(gif::Repeat::Infinite).map_err(g)?;
        for f in frames {
            let mut px = f.as_raw().clone();
            let mut fr = gif::Frame::from_rgba_speed(w, h, &mut px, 10);
            fr.delay = delay;
            fr.dispose = gif::DisposalMethod::Background;
            enc.write_frame(&fr).map_err(g)?;
        }
    }
    Ok(buf)
}

/// Build/extend `<pets_root>/<name>/` and return that dir. Writes
/// `<variant>_<action>_8fps.gif`, `icon.png`, `icon_<variant>.png`, `meta.json`.
pub fn build_species(pets_root: &Path, frames: &[RgbaImage], spec: &BuildSpec) -> Result<PathBuf> {
    let name = sanitize_name(&spec.name)?;
    let variant = if spec.variant.trim().is_empty() {
        "default".to_string()
    } else {
        sanitize_name(&spec.variant)?
    };
    if !(1..=60).contains(&spec.fps) {
        return Err(Error::Invalid("fps must be 1..=60".into()));
    }
    if !(16..=512).contains(&spec.size) {
        return Err(Error::Invalid("size must be 16..=512".into()));
    }
    if spec.actions.is_empty() {
        return Err(Error::Invalid("no actions mapped".into()));
    }
    let mut seen: Vec<&str> = Vec::new();
    for a in &spec.actions {
        if !ACTIONS.contains(&a.action.as_str()) {
            return Err(Error::Invalid(format!("unknown action {:?}", a.action)));
        }
        if seen.contains(&a.action.as_str()) {
            return Err(Error::Invalid(format!(
                "action {:?} mapped twice",
                a.action
            )));
        }
        if a.start > a.end || a.end >= frames.len() {
            return Err(Error::Invalid(format!(
                "action {:?}: range {}..={} outside {} frames",
                a.action,
                a.start,
                a.end,
                frames.len()
            )));
        }
        seen.push(&a.action);
    }
    // Encode everything first so a failure leaves the dir untouched.
    let mut files = Vec::new();
    let mut icon: Option<RgbaImage> = None;
    for a in &spec.actions {
        let refs: Vec<&RgbaImage> = frames[a.start..=a.end].iter().collect();
        let prepared = prepare(&refs, spec.size)?;
        if icon.is_none() || a.action == "idle" {
            icon = Some(prepared[0].clone());
        }
        files.push((
            format!("{variant}_{}_8fps.gif", a.action),
            encode_gif(&prepared, spec.fps)?,
        ));
    }
    let dir = pets_root.join(&name);
    std::fs::create_dir_all(&dir)?;
    for (f, b) in &files {
        std::fs::write(dir.join(f), b)?;
    }
    if let Some(i) = icon {
        i.save(dir.join(format!("icon_{variant}.png")))?;
        if !dir.join("icon.png").exists() || variant == "default" {
            i.save(dir.join("icon.png"))?;
        }
    }
    let display = if spec.display_name.trim().is_empty() {
        name.as_str()
    } else {
        spec.display_name.trim()
    };
    let meta = serde_json::json!({
        "display_name": display,
        "author": spec.author.trim(),
        "created": nw_core::now_epoch() as u64,
    });
    std::fs::write(
        dir.join("meta.json"),
        serde_json::to_vec_pretty(&meta).unwrap_or_default(),
    )?;
    Ok(dir)
}
