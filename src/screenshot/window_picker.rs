//! Window detection for screenshot "click a window" selection.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetWindowRect, IsWindowVisible, WindowFromPoint};

/// Visible window bounds in virtual-desktop physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WindowRect {
    pub fn as_tuple(&self) -> (f32, f32, f32, f32) {
        (self.left as f32, self.top as f32, self.right as f32, self.bottom as f32)
    }
}

/// Find the topmost real top-level window under a physical point and return
/// its visible bounds. Enumeration walks the Z order and skips our own overlay,
/// cloaked windows, and minimized windows, so the fullscreen capture overlay
/// itself is never mistaken for the window under the cursor.
pub fn window_at_point(x: i32, y: i32) -> Option<WindowRect> {
    use windows::Win32::Foundation::LPARAM;
    use windows::core::BOOL;
    use windows::Win32::Graphics::Dwm::DWMWA_CLOAKED;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsIconic, IsWindowVisible};

    struct Ctx { x: i32, y: i32, result: Option<WindowRect> }
    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
            return BOOL(1);
        }
        if is_our_window(hwnd) { return BOOL(1); }
        let mut cloaked = 0u32;
        if unsafe {
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<u32>() as u32)
        }.is_ok() && cloaked != 0 {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        let ok = unsafe {
            DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut rect as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<RECT>() as u32)
        }.is_ok();
        if !ok || rect.right <= rect.left || rect.bottom <= rect.top {
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() { return BOOL(1); }
        }
        if rect.right <= rect.left || rect.bottom <= rect.top { return BOOL(1); }
        if ctx.x < rect.left || ctx.x >= rect.right || ctx.y < rect.top || ctx.y >= rect.bottom {
            return BOOL(1);
        }
        ctx.result = Some(WindowRect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom });
        BOOL(0)
    }
    let mut ctx = Ctx { x, y, result: None };
    unsafe { EnumWindows(Some(collect), LPARAM(&mut ctx as *mut Ctx as isize)); }
    ctx.result
}

/// Exclude our own overlay/pin windows from window detection. GPUI registers
/// its window class as "Zed::Window", so compare the owning process id first
/// and keep the class-name check as a fallback.
pub fn is_our_window(hwnd: HWND) -> bool {
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId};
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() { return true; }
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let class = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    class.contains("GPUI") || class.contains("claunch2") || class.contains("Zed::Window")
}

/// Return the HWND under a physical point (for checking whether it is ours).
pub fn window_at_hwnd(x: i32, y: i32) -> HWND {
    unsafe { WindowFromPoint(POINT { x, y }) }
}

/// Return the visible work area of the display containing the point, in
/// virtual-desktop physical pixels. Used for the F (full screen) shortcut.
pub fn display_at_point(x: i32, y: i32) -> Option<(f32, f32, f32, f32)> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let r = info.rcMonitor;
        Some((r.left as f32, r.top as f32, r.right as f32, r.bottom as f32))
    }
}
