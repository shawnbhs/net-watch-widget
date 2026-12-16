//! Pillow 12.3 `GifImagePlugin` writer for the exact call the generators make:
//! `save(save_all=True, duration=d, loop=0, transparency=0, disposal=2, optimize=False)`
//! on `P` frames that share one 768-byte palette. LZW is `libImaging/GifEncode.c`'s
//! `glzwe`, so the output is byte-for-byte what Pillow writes.

use std::collections::HashMap;

/// One indexed frame at final size.
pub struct Frame<'a> {
    pub w: usize,
    pub h: usize,
    pub idx: &'a [u8],
}

pub fn encode(frames: &[Frame], pal: &[u8; 768], dur_ms: u32) -> Vec<u8> {
    let (w, h) = (frames[0].w, frames[0].h);
    // Pillow drops a frame identical to the previous kept one and adds its duration.
    let mut kept: Vec<(usize, u32)> = vec![(0, dur_ms)];
    for (i, f) in frames.iter().enumerate().skip(1) {
        let last = kept.last_mut().unwrap();
        if f.idx == frames[last.0].idx {
            last.1 += dur_ms;
        } else {
            kept.push((i, dur_ms));
        }
    }
    let mut out = Vec::new();
    if kept.len() == 1 {
        // _write_single_frame: no LCT, interlaced unless a side is < 16
        header(&mut out, w, h, pal);
        let il = w.min(h) >= 16;
        gce(&mut out, kept[0].1);
        desc(&mut out, 0, 0, w, h, if il { 0x40 } else { 0 }, None);
        let rows: Vec<usize> = if il {
            (0..h)
                .step_by(8)
                .chain((4..h).step_by(8))
                .chain((2..h).step_by(4))
                .chain((1..h).step_by(2))
                .collect()
        } else {
            (0..h).collect()
        };
        let data: Vec<u8> = rows
            .iter()
            .flat_map(|&y| frames[0].idx[y * w..(y + 1) * w].iter().copied())
            .collect();
        blocks(&mut out, &lzw(&data));
    } else {
        for (k, &(i, d)) in kept.iter().enumerate() {
            let f = &frames[i];
            let bbox = if k == 0 { None } else { bbox(f) };
            match bbox {
                None => {
                    // Pillow re-emits the global header for any frame without a bbox
                    header(&mut out, w, h, pal);
                    gce(&mut out, d);
                    desc(&mut out, 0, 0, w, h, 0, None);
                    blocks(&mut out, &lzw(f.idx));
                }
                Some((x0, y0, x1, y1)) => {
                    gce(&mut out, d);
                    desc(&mut out, x0, y0, x1 - x0, y1 - y0, 0, Some(pal));
                    let crop: Vec<u8> = (y0..y1)
                        .flat_map(|y| f.idx[y * w + x0..y * w + x1].iter().copied())
                        .collect();
                    blocks(&mut out, &lzw(&crop));
                }
            }
        }
    }
    out.push(b';');
    out
}

fn header(o: &mut Vec<u8>, w: usize, h: usize, pal: &[u8; 768]) {
    o.extend_from_slice(b"GIF89a");
    o.extend_from_slice(&(w as u16).to_le_bytes());
    o.extend_from_slice(&(h as u16).to_le_bytes());
    o.extend_from_slice(&[0x87, 0, 0]);
    o.extend_from_slice(pal);
    o.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00");
}

fn gce(o: &mut Vec<u8>, dur_ms: u32) {
    o.extend_from_slice(&[0x21, 0xf9, 4, 0x09]);
    o.extend_from_slice(&((dur_ms / 10) as u16).to_le_bytes());
    o.extend_from_slice(&[0, 0]);
}

fn desc(
    o: &mut Vec<u8>,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    flags: u8,
    lct: Option<&[u8; 768]>,
) {
    o.push(b',');
    for v in [x, y, w, h] {
        o.extend_from_slice(&(v as u16).to_le_bytes());
    }
    o.push(flags | if lct.is_some() { 0x87 } else { 0 });
    if let Some(p) = lct {
        o.extend_from_slice(p);
    }
    o.push(8);
}

/// Box of non-zero indices, `(x0, y0, x1, y1)` exclusive, as `getbbox` gives.
fn bbox(f: &Frame) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..f.h {
        for x in 0..f.w {
            if f.idx[y * f.w + x] != 0 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    (x1 > 0).then_some((x0, y0, x1, y1))
}

fn blocks(o: &mut Vec<u8>, data: &[u8]) {
    for c in data.chunks(255) {
        o.push(c.len() as u8);
        o.extend_from_slice(c);
    }
    o.push(0);
}

/// `glzwe` with 8-bit codes: clear first, insert after each emitted head,
/// width grows when next_code passes max_code, clear when the table is full.
pub fn lzw(data: &[u8]) -> Vec<u8> {
    const CLEAR: u32 = 256;
    const END: u32 = 257;
    let mut out = Vec::new();
    let (mut acc, mut nbits) = (0u64, 0u32);
    let mut put = |code: u32, width: u32, out: &mut Vec<u8>| {
        acc |= (code as u64) << nbits;
        nbits += width;
        while nbits >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            nbits -= 8;
        }
    };
    let mut table: HashMap<(u32, u8), u32> = HashMap::new();
    let (mut next, mut max, mut width) = (END + 1, 511u32, 9u32);
    put(CLEAR, width, &mut out);
    let mut head = data[0] as u32;
    for &tail in &data[1..] {
        if let Some(&c) = table.get(&(head, tail)) {
            head = c;
            continue;
        }
        put(head, width, &mut out);
        if next < 4096 {
            table.insert((head, tail), next);
            if next > max {
                max = max * 2 + 1;
                width += 1;
            }
            next += 1;
        } else {
            put(CLEAR, width, &mut out);
            table.clear();
            next = END + 1;
            max = 511;
            width = 9;
        }
        head = tail as u32;
    }
    put(head, width, &mut out);
    put(END, width, &mut out);
    if nbits > 0 {
        out.push(acc as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf29ce484222325u64, |h, &c| {
            (h ^ c as u64).wrapping_mul(0x100000001b3)
        })
    }
    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = (s * 1103515245 + 12345) & 0x7fffffff;
                1 + ((s >> 16) % 37) as u8
            })
            .collect()
    }
    fn pal() -> [u8; 768] {
        let mut p = [0u8; 768];
        for i in 1..256 {
            p[i * 3] = (i * 5 % 256) as u8;
            p[i * 3 + 1] = (i * 11 % 256) as u8;
            p[i * 3 + 2] = (i * 17 % 256) as u8;
        }
        p
    }

    // Reference values: Pillow 12.3 run of scratch ref.py (same noise, palette, save args).
    #[test]
    fn multi_frame_matches_pillow() {
        let n = noise(128 * 128, 7);
        let mut sq = vec![0u8; 128 * 128];
        for y in 40..52 {
            for x in 10..30 {
                sq[y * 128 + x] = 5;
            }
        }
        let fr = [
            Frame {
                w: 128,
                h: 128,
                idx: &n,
            },
            Frame {
                w: 128,
                h: 128,
                idx: &n,
            },
            Frame {
                w: 128,
                h: 128,
                idx: &sq,
            },
        ];
        let b = encode(&fr, &pal(), 125);
        assert_eq!((b.len(), fnv(&b)), (15573, 0x68e9910746529ae9));
    }

    #[test]
    fn single_frame_matches_pillow() {
        let n = noise(400, 3);
        let fr = [
            Frame {
                w: 20,
                h: 20,
                idx: &n,
            },
            Frame {
                w: 20,
                h: 20,
                idx: &n,
            },
        ];
        let b = encode(&fr, &pal(), 125);
        assert_eq!((b.len(), fnv(&b)), (1241, 0x3ee62660dce08dc2));
    }
}
