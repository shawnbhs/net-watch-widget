//! The shared rig pieces `make_heroes.py` exports to the other two packs:
//! poses, `shade`, `rect`, the outliner, the hand-built-palette GIF writer and
//! the picker icon.

use crate::draw::{Img, Rgba};
use crate::gif;
use anyhow::{Result, bail};
use std::collections::HashMap;
use std::path::Path;

pub const H: i32 = 36;
pub const SCALE: usize = 4;
pub const FLOOR: i32 = 35;
pub const FPS: u32 = 8;
pub const ACTIONS: [&str; 8] = [
    "idle",
    "walk",
    "run",
    "swipe",
    "lie",
    "land",
    "jump",
    "fall_from_grab",
];
const OUTLINE: Rgba = [26, 24, 40, 255];

pub type Rgb = [u8; 3];

pub fn c(rgb: Rgb) -> Rgba {
    [rgb[0], rgb[1], rgb[2], 255]
}

/// `shade`: `int(v * f)` clamped, same doubles as Python.
pub fn shade(rgb: Rgb, f: f64) -> Rgb {
    rgb.map(|v| ((v as f64 * f) as i64).clamp(0, 255) as u8)
}

/// `rect`: order the corners, PIL rejects reversed ones.
pub fn rect(d: &mut Img, x0: i32, y0: i32, x1: i32, y1: i32, fill: Rgb) {
    d.rect(
        x0.min(x1),
        y0.min(y1),
        x0.max(x1),
        y0.max(y1),
        Some(c(fill)),
        None,
    );
}

#[derive(Default, Clone, Copy)]
pub struct Pose {
    pub bob: i32,
    pub legs: i32,
    pub arms: i32,
    pub cape: i32,
    pub lean: i32,
    pub punch: i32,
    pub crouch: i32,
    pub tuck: i32,
    pub reach: i32,
}

fn p(bob: i32, legs: i32, arms: i32, cape: i32, lean: i32, punch: i32) -> Pose {
    Pose {
        bob,
        legs,
        arms,
        cape,
        lean,
        punch,
        ..Pose::default()
    }
}

/// `frames_for`: pose list per action.
pub fn frames_for(action: &str) -> Vec<Pose> {
    match action {
        "idle" => vec![
            p(0, 0, 0, 0, 0, 0),
            p(1, 0, 1, 1, 0, 0),
            p(1, 0, 1, 1, 0, 0),
            p(0, 0, 0, 0, 0, 0),
        ],
        "walk" => vec![
            p(0, 3, -1, 1, 0, 0),
            p(1, 0, 0, 0, 0, 0),
            p(0, -3, 1, 1, 0, 0),
            p(1, 0, 0, 0, 0, 0),
        ],
        "run" => vec![
            p(0, 5, -2, 3, 1, 0),
            p(2, 1, 0, 4, 1, 0),
            p(0, -5, 2, 3, 1, 0),
            p(2, -1, 0, 4, 1, 0),
        ],
        "swipe" => vec![
            p(0, 2, -2, 1, -1, 0),
            p(0, 2, 0, 3, 1, 2),
            p(0, 2, 0, 4, 2, 3),
            p(0, 2, 0, 2, 1, 1),
        ],
        "lie" => vec![
            Pose {
                crouch: 7,
                arms: 2,
                ..Pose::default()
            },
            Pose {
                crouch: 8,
                arms: 2,
                ..Pose::default()
            },
        ],
        "land" => vec![
            Pose {
                crouch: 5,
                legs: 3,
                arms: 3,
                cape: 2,
                ..Pose::default()
            },
            Pose {
                crouch: 2,
                legs: 1,
                arms: 1,
                cape: 1,
                ..Pose::default()
            },
        ],
        _ => vec![
            Pose {
                tuck: 1,
                reach: 1,
                bob: -1,
                cape: 4,
                ..Pose::default()
            },
            Pose {
                tuck: 1,
                reach: 1,
                bob: 0,
                cape: 5,
                ..Pose::default()
            },
        ],
    }
}

/// `outline`: 1px ring of OUTLINE round the (binarised) alpha, under the image.
pub fn outline(img: &Img) -> Img {
    let (w, h) = (img.w, img.h);
    let a = |x: i32, y: i32| img.get(x.clamp(0, w - 1), y.clamp(0, h - 1))[3] > 127;
    let mut out = Img::new(w, h, [0; 4]);
    for y in 0..h {
        for x in 0..w {
            let src = img.get(x, y);
            let px = if src[3] != 0 {
                src
            } else {
                let grown = (-1..=1).any(|dy| (-1..=1).any(|dx| a(x + dx, y + dy)));
                let ring = if grown && !a(x, y) { 255 } else { 0 };
                [OUTLINE[0], OUTLINE[1], OUTLINE[2], ring]
            };
            out.put(x, y, px);
        }
    }
    out
}

/// `save_gif`: palette in first-seen order with 0 transparent, x4 nearest, Pillow encode.
pub fn save_gif(frames: &[Img], path: &Path) -> Result<()> {
    let mut seen: HashMap<Rgb, u8> = HashMap::new();
    let mut pal = [0u8; 768];
    let idx: Vec<Vec<u8>> = frames
        .iter()
        .map(|f| {
            f.px.iter()
                .map(|px| {
                    if px[3] < 128 {
                        return Ok(0);
                    }
                    let rgb = [px[0], px[1], px[2]];
                    if let Some(&i) = seen.get(&rgb) {
                        return Ok(i);
                    }
                    let n = seen.len() + 1;
                    if n > 254 {
                        bail!("too many colours for one sprite");
                    }
                    pal[n * 3..n * 3 + 3].copy_from_slice(&rgb);
                    seen.insert(rgb, n as u8);
                    Ok(n as u8)
                })
                .collect::<Result<Vec<u8>>>()
                .map(|v| upscale(&v, f.w as usize, f.h as usize))
        })
        .collect::<Result<_>>()?;
    let (w, h) = (frames[0].w as usize * SCALE, frames[0].h as usize * SCALE);
    let fr: Vec<gif::Frame> = idx.iter().map(|i| gif::Frame { w, h, idx: i }).collect();
    std::fs::write(path, gif::encode(&fr, &pal, 1000 / FPS))?;
    Ok(())
}

fn upscale<T: Copy>(v: &[T], w: usize, h: usize) -> Vec<T> {
    (0..h * SCALE)
        .flat_map(|y| (0..w * SCALE).map(move |x| v[(y / SCALE) * w + x / SCALE]))
        .collect()
}

/// Picker icon: alpha bbox, crop, x4 nearest, PNG.
pub fn save_icon(img: &Img, path: &Path) -> Result<()> {
    let (mut x0, mut y0, mut x1, mut y1) = (img.w, img.h, 0, 0);
    for y in 0..img.h {
        for x in 0..img.w {
            if img.get(x, y)[3] != 0 {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
            }
        }
    }
    let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let crop: Vec<Rgba> = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| img.get(x, y)))
        .collect();
    let raw: Vec<u8> = upscale(&crop, cw, ch).concat();
    image::save_buffer(
        path,
        &raw,
        (cw * SCALE) as u32,
        (ch * SCALE) as u32,
        image::ColorType::Rgba8,
    )?;
    Ok(())
}

/// One generator run: every clip per character, an icon each, and `icon.png` from the first.
pub fn write_pack<T>(
    chars: &[T],
    id: fn(&T) -> &str,
    draw: fn(&T, &Pose) -> Img,
    out: &Path,
) -> Result<usize> {
    std::fs::create_dir_all(out)?;
    let mut made = 0;
    for ch in chars {
        for action in ACTIONS {
            let frames: Vec<Img> = frames_for(action).iter().map(|p| draw(ch, p)).collect();
            save_gif(
                &frames,
                &out.join(format!("{}_{}_{}fps.gif", id(ch), action, FPS)),
            )?;
            made += 1;
        }
        save_icon(
            &draw(ch, &frames_for("idle")[0]),
            &out.join(format!("icon_{}.png", id(ch))),
        )?;
    }
    save_icon(
        &draw(&chars[0], &frames_for("idle")[0]),
        &out.join("icon.png"),
    )?;
    Ok(made)
}
