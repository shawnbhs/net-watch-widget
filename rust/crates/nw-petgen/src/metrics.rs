//! Port of `app/tools/gen-metrics.py`: per clip, the union of every frame's
//! opaque bounding box, written as compact sorted JSON.

use anyhow::Result;
use image::AnimationDecoder;
use image::codecs::gif::GifDecoder;
use std::collections::BTreeMap;
use std::io::BufReader;
use std::path::Path;

/// `[canvas_w, canvas_h, box_x, box_y, box_w, box_h]`; whole canvas if blank.
pub fn clip_metrics(path: &Path) -> Result<[u32; 6]> {
    let dec = GifDecoder::new(BufReader::new(std::fs::File::open(path)?))?;
    let mut size = (0, 0);
    let mut bx: Option<(u32, u32, u32, u32)> = None;
    for f in dec.into_frames() {
        let buf = f?.into_buffer();
        size = buf.dimensions();
        for (x, y, p) in buf.enumerate_pixels() {
            if p[3] != 0 {
                bx = Some(match bx {
                    None => (x, y, x + 1, y + 1),
                    Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x + 1), d.max(y + 1)),
                });
            }
        }
    }
    let (cw, ch) = size;
    Ok(match bx {
        None => [cw, ch, 0, 0, cw, ch],
        Some((a, b, c, d)) => [cw, ch, a, b, c - a, d - b],
    })
}

/// Every `<species>/<clip>.gif` under `root`, keyed like the Python tool.
pub fn collect(root: &Path) -> Result<BTreeMap<String, [u32; 6]>> {
    let mut out = BTreeMap::new();
    for sp in std::fs::read_dir(root)? {
        let sp = sp?;
        if !sp.file_type()?.is_dir() {
            continue;
        }
        for f in std::fs::read_dir(sp.path())? {
            let f = f?;
            let name = f.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".gif") {
                continue;
            }
            let key = format!("{}/{}", sp.file_name().to_string_lossy(), name);
            match clip_metrics(&f.path()) {
                Ok(m) => {
                    out.insert(key, m);
                }
                Err(e) => eprintln!("  skipped {key} ({e})"),
            }
        }
    }
    Ok(out)
}

/// `json.dump(out, separators=(',', ':'), sort_keys=True)`, no trailing newline.
pub fn write(src: &Path, target: &Path) -> Result<usize> {
    let m = collect(src)?;
    std::fs::write(target, serde_json::to_string(&m)?)?;
    Ok(m.len())
}
