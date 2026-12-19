//! macOS probe: `CGDisplayScreenSize` (mm, from the panel EDID) per active display.
//! CG reports 0 or bogus values for unknown panels; `build_cache` drops them via the
//! 30..800 PPI bound, same fallback as every OS.

use super::{Adapter, EdidSize, ProbeResult, join};
use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayPixelsHigh, CGDisplayPixelsWide, CGDisplayScreenSize,
    CGGetActiveDisplayList, CGMainDisplayID,
};
use std::collections::HashMap;

pub(super) fn probe() -> ProbeResult {
    let mut ids = [0u32; 32];
    let mut n = 0u32;
    // SAFETY: ids has room for 32 entries and n is a valid out pointer.
    let rc = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    if rc.0 != 0 {
        return Err((
            "coregraphics",
            format!("CGGetActiveDisplayList rc={}", rc.0),
        ));
    }
    let main = CGMainDisplayID();
    let mut adapters = Vec::new();
    let mut sizes: HashMap<String, EdidSize> = HashMap::new();
    for &id in ids.iter().take(n as usize) {
        let b = CGDisplayBounds(id);
        let sz = CGDisplayScreenSize(id);
        let key = format!("cg{id}");
        let (pw, ph) = (
            CGDisplayPixelsWide(id) as u32,
            CGDisplayPixelsHigh(id) as u32,
        );
        adapters.push(Adapter {
            gdi: key.clone(),
            primary: id == main,
            x: b.origin.x as i32,
            y: b.origin.y as i32,
            w: pw,
            h: ph,
            monitors: vec![key.clone()],
        });
        if sz.width > 0.0 && sz.height > 0.0 {
            sizes.insert(
                key,
                EdidSize {
                    mm_w: sz.width,
                    mm_h: sz.height,
                    px_w: 0,
                    px_h: 0,
                    name: None,
                },
            );
        }
    }
    Ok(join(&adapters, |k| sizes.get(k).cloned()))
}
