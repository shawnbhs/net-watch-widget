//! GIF decode into per-frame BGRA `RenderImage`s + delays, played by elapsed time.

use std::path::Path;
use std::sync::Arc;

use gpui::RenderImage;
use image::{AnimationDecoder, Frame, RgbaImage, codecs::gif::GifDecoder, imageops};

/// One decoded clip: plain and mirrored frames (GPUI `img` cannot flip).
pub struct Sprite {
    pub frames: Vec<Arc<RenderImage>>,
    pub flipped: Vec<Arc<RenderImage>>,
    /// Per-frame delay in ms (browser rule: <= 10 ms plays as 100 ms).
    pub delays: Vec<f64>,
    pub w: u32,
    pub h: u32,
}

/// Browser GIF delay rule.
pub fn norm_delay(ms: f64) -> f64 {
    if ms <= 10.0 { 100.0 } else { ms }
}

/// Frame index shown `t_ms` into a looping clip.
pub fn frame_at(delays: &[f64], t_ms: f64) -> usize {
    let total: f64 = delays.iter().sum();
    if delays.len() < 2 || total <= 0.0 || !t_ms.is_finite() {
        return 0;
    }
    let mut t = t_ms.rem_euclid(total);
    for (i, d) in delays.iter().enumerate() {
        if t < *d {
            return i;
        }
        t -= d;
    }
    delays.len() - 1
}

fn bgra(mut buf: RgbaImage) -> Arc<RenderImage> {
    for p in buf.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(buf)]))
}

/// Decode `path` (GIF; PNG falls back to one frame). `None` on any error.
pub fn decode(path: &Path) -> Option<Sprite> {
    let bytes = std::fs::read(path).ok()?;
    let raw: Vec<(RgbaImage, f64)> = match GifDecoder::new(std::io::Cursor::new(&bytes)) {
        Ok(dec) => dec
            .into_frames()
            .filter_map(Result::ok)
            .map(|f| {
                let (n, d) = f.delay().numer_denom_ms();
                (f.into_buffer(), norm_delay(n as f64 / d.max(1) as f64))
            })
            .collect(),
        Err(_) => vec![(image::load_from_memory(&bytes).ok()?.into_rgba8(), 100.0)],
    };
    let (w, h) = raw.first()?.0.dimensions();
    let mut s = Sprite {
        frames: Vec::with_capacity(raw.len()),
        flipped: Vec::with_capacity(raw.len()),
        delays: Vec::with_capacity(raw.len()),
        w,
        h,
    };
    for (buf, d) in raw {
        s.flipped.push(bgra(imageops::flip_horizontal(&buf)));
        s.frames.push(bgra(buf));
        s.delays.push(d);
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing() {
        let d = [100.0, 200.0, 100.0];
        assert_eq!(frame_at(&d, 0.0), 0);
        assert_eq!(frame_at(&d, 99.0), 0);
        assert_eq!(frame_at(&d, 100.0), 1);
        assert_eq!(frame_at(&d, 299.0), 1);
        assert_eq!(frame_at(&d, 300.0), 2);
        assert_eq!(frame_at(&d, 400.0), 0);
        assert_eq!(frame_at(&[50.0], 1234.0), 0);
        assert_eq!(norm_delay(0.0), 100.0);
        assert_eq!(norm_delay(125.0), 125.0);
    }
}
