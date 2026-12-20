//! Window capture: FindWindowW by title, PrintWindow(PW_RENDERFULLCONTENT)
//! into a memory DC (works when the window is covered/unfocused, and
//! captures DirectComposition content), GetDIBits to top-down BGRA, PNG.
//! PrintWindow is declared by raw FFI because the workspace `windows`
//! crate does not enable `Win32_Storage_Xps` (CONTRACT ISSUES).
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HDC, ReleaseDC, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};
use windows::core::HSTRING;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}
const PW_RENDERFULLCONTENT: u32 = 2;

/// BGRA buffer size for a w*h window, in usize with overflow checks (B13 #7).
fn buf_len(w: i32, h: i32) -> Option<usize> {
    let (w, h) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    w.checked_mul(h)?.checked_mul(4)
}

pub fn capture(title: &str, out: &std::path::Path) -> Result<(u32, u32), String> {
    // SAFETY: plain Win32 GDI calls on handles we create and release here;
    // every buffer passed is sized from the same w/h; PrintWindow matches
    // the documented user32 signature (HWND, HDC, UINT) -> BOOL.
    unsafe {
        let hwnd =
            FindWindowW(None, &HSTRING::from(title)).map_err(|e| format!("FindWindowW: {e}"))?;
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).map_err(|e| format!("GetWindowRect: {e}"))?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return Err(format!("bad rect {w}x{h}"));
        }
        let len = buf_len(w, h).ok_or_else(|| format!("rect too large {w}x{h}"))?;
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("GetDC failed".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        if mem.is_invalid() {
            ReleaseDC(None, screen);
            return Err("CreateCompatibleDC failed".into());
        }
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if bmp.is_invalid() {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(mem, bmp.into());
        let printed = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; len];
        SelectObject(mem, old);
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if printed == 0 {
            return Err("PrintWindow failed".into());
        }
        if lines != h {
            return Err(format!("GetDIBits copied {lines}/{h} lines"));
        }
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        image::save_buffer(
            out,
            &buf,
            w as u32,
            h as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("png: {e}"))?;
        Ok((w as u32, h as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::buf_len;

    #[test]
    fn buf_len_checked() {
        assert_eq!(buf_len(10, 20), Some(800));
        assert_eq!(buf_len(-1, 5), None);
        assert_eq!(buf_len(0, 0), Some(0));
        // i32 math would wrap here (w*h*4 > i32::MAX); usize math is exact on 64-bit.
        assert_eq!(
            buf_len(i32::MAX, i32::MAX),
            usize::try_from(i32::MAX)
                .ok()
                .and_then(|m| m.checked_mul(m))
                .and_then(|p| p.checked_mul(4))
        );
    }
}
