//! Screen capture backend for the screenshot editor.
//!
//! Captures the whole virtual desktop with GDI BitBlt into a top-down BGRA
//! buffer. The buffer is shared by the GPUI overlay (via RenderImage) and the
//! CPU renderer / clipboard export.

use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, SRCCOPY, BitBlt,
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

/// A frozen frame of the virtual desktop, in top-down BGRA order.
#[derive(Clone)]
pub struct CapturedFrame {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
    /// Top-down, 32-bit BGRA pixels.
    pub bgra: Vec<u8>,
}

impl CapturedFrame {
    /// Convert to RGBA in row-major, top-down order for the `image` crate.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(self.bgra.len());
        for px in self.bgra.chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        rgba
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.origin_x
            && y >= self.origin_y
            && x < self.origin_x + self.width as i32
            && y < self.origin_y + self.height as i32
    }
}

/// RAII helper owning the GDI objects needed for one capture.
struct CaptureDc {
    screen: HDC,
    mem: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl CaptureDc {
    fn new(width: i32, height: i32) -> Option<Self> {
        unsafe {
            let screen = GetDC(None);
            if screen.0.is_null() {
                return None;
            }
            let mem = CreateCompatibleDC(Some(screen));
            if mem.0.is_null() {
                let _ = ReleaseDC(None, screen);
                return None;
            }
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            if bitmap.0.is_null() {
                let _ = DeleteDC(mem);
                let _ = ReleaseDC(None, screen);
                return None;
            }
            let old = SelectObject(mem, HGDIOBJ(bitmap.0));
            Some(Self { screen, mem, bitmap, old })
        }
    }
}

impl Drop for CaptureDc {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.mem);
            let _ = ReleaseDC(None, self.screen);
        }
    }
}

/// Capture the entire virtual desktop, including layered windows when the
/// platform allows it. Returns None when no display is available.
pub fn capture_virtual_desktop(include_cursor: bool) -> Option<CapturedFrame> {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return None;
        }
        let dc = CaptureDc::new(width, height)?;
        BitBlt(
            dc.mem, 0, 0, width, height, Some(dc.screen), x, y, SRCCOPY | CAPTUREBLT,
        )
        .ok()?;

        if include_cursor {
            use windows::Win32::UI::WindowsAndMessaging::{
                CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo,
            };
            use windows::Win32::UI::WindowsAndMessaging::HICON;
            let mut info = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut info).is_ok() && !info.hCursor.0.is_null() {
                let cx = info.ptScreenPos.x - x;
                let cy = info.ptScreenPos.y - y;
                let _ = DrawIconEx(
                    dc.mem, cx, cy, HICON(info.hCursor.0), 0, 0, 0, None, DI_NORMAL,
                );
            }
        }

        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
        let read = GetDIBits(
            dc.mem,
            dc.bitmap,
            0,
            height as u32,
            Some(bgra.as_mut_ptr() as *mut core::ffi::c_void),
            &mut info,
            DIB_RGB_COLORS,
        );
        if read <= 0 {
            return None;
        }
        // GDI does not preserve the alpha byte in 32bpp BI_RGB captures (it
        // usually comes back 0). Force opaque alpha like LumaShot's desktop
        // capture so saved PNGs and clipboard DIBs are opaque everywhere.
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Some(CapturedFrame {
            origin_x: x,
            origin_y: y,
            width: width as u32,
            height: height as u32,
            bgra,
        })
    }
}
