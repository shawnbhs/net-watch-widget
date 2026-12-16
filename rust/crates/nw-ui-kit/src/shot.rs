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
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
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
        let mut buf = vec![0u8; (w * h * 4) as usize];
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
