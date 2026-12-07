use std::ffi::c_void;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetWindowRect, HTCAPTION, HWND_NOTOPMOST, HWND_TOPMOST,
    PostMessageW, SW_HIDE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow,
    WM_NCLBUTTONDOWN,
};
use windows::core::PCWSTR;

pub fn set_app_user_model_id(id: &str) {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr()));
    }
}

pub fn hwnd(window: &gpui::Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => {
            Some(HWND(win32.hwnd.get() as *mut c_void))
        }
        _ => None,
    }
}

/// Starts the native window move loop from a left-button down on the custom
/// title bar. Posting WM_NCLBUTTONDOWN instead of sending it avoids GPUI's
/// re-entrant mouse handling; DefWindowProc then performs the standard move.
pub fn begin_window_drag(window: &gpui::Window) {
    let Some(hwnd) = hwnd(window) else {
        super::log::write("window drag: could not get native HWND");
        return;
    };
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(
            Some(hwnd),
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(0),
        );
    }
    super::log::write("window drag: posted HTCAPTION move request");
}

pub fn prepare_popup(hwnd: HWND) {
    unsafe {
        // Windows 11 rounded corners.
        let preference = DWM_WINDOW_CORNER_PREFERENCE(2); // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        // The panel uses the light Win11 palette; keep DWM from forcing a dark frame.
        let dark: BOOL = false.into();
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            std::mem::size_of::<BOOL>() as u32,
        );

        // Hide the 1px DWM border where supported (DWMWA_COLOR_NONE).
        let border: u32 = 0xFFFF_FFFE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const c_void,
            4,
        );

        let dpi = GetDpiForWindow(hwnd);
        super::log::write(&format!("prepare_popup hwnd={hwnd:?} dpi={dpi}"));
    }
}

/// Places the popup flush with the bottom of the monitor under the cursor,
/// centred horizontally on the mouse cursor, then shows it topmost. This
/// deliberately ignores the taskbar work area: the original CLaunch panel
/// sits on the screen edge and covers the taskbar area instead of leaving a
/// gap above it.
/// Places the popup at the screen bottom. When `anchor_x` is `Some`, that
/// client-space X is used as the horizontal anchor instead of the cursor, so a
/// re-layout keeps the window visually where the user left it.
pub fn place_and_show_at(
    hwnd: HWND,
    logical_width: f32,
    logical_height: f32,
    always_on_top: bool,
    anchor_x: Option<i32>,
) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let client_width = (logical_width * scale).round() as i32;
        let client_height = (logical_height * scale).round() as i32;
        if client_width <= 0 || client_height <= 0 {
            super::log::write(&format!(
                "invalid window size {client_width}x{client_height}"
            ));
            return;
        }

        // SetWindowPos takes the OUTER window rectangle. GPUI lays out the
        // client area, so add the non-client border offset instead of hoping
        // the two sizes are equal. This was the source of the clipped second
        // row of labels on some DPI/frame combinations.
        let mut window_rect = RECT::default();
        let mut client_rect = RECT::default();
        let (border_w, border_h) = if GetWindowRect(hwnd, &mut window_rect).is_ok()
            && GetClientRect(hwnd, &mut client_rect).is_ok()
        {
            (
                (window_rect.right - window_rect.left)
                    - (client_rect.right - client_rect.left),
                (window_rect.bottom - window_rect.top)
                    - (client_rect.bottom - client_rect.top),
            )
        } else {
            (0, 0)
        };
        let width = client_width + border_w.max(0);
        let height = client_height + border_h.max(0);

        let mut cursor = POINT::default();
        let cursor_ok = GetCursorPos(&mut cursor).is_ok();
        if !cursor_ok {
            super::log::write("GetCursorPos failed");
        }

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            super::log::write("GetMonitorInfoW failed");
            return;
        }

        // Use rcMonitor, not rcWork: the panel must touch the physical bottom
        // of the screen. Using rcWork made it float above the taskbar with an
        // 8px gap.
        let screen = monitor_info.rcMonitor;

        // `anchor_x` is the distance from the screen edge to the desired window
        // centre, measured in screen space.
        let centre = anchor_x.unwrap_or(cursor.x);
        let x = clamp(centre - width / 2, screen.left, screen.right - width);
        let y = (screen.bottom - height).max(screen.top);

        match SetWindowPos(
            hwnd,
            Some(if always_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            x,
            y,
            width,
            height,
            SWP_SHOWWINDOW,
        ) {
            Ok(()) => {
                super::log::write(&format!(
                    "placed at ({x},{y}) outer {width}x{height}, client {client_width}x{client_height}, border {border_w}x{border_h} (logical {logical_width}x{logical_height}); cursor=({},{}); screen=({},{},{},{}); bottom_flush=true; topmost={always_on_top}; dpi={dpi}",
                    cursor.x,
                    cursor.y,
                    screen.left,
                    screen.top,
                    screen.right,
                    screen.bottom
                ));
            }
            Err(err) => {
                super::log::write(&format!("SetWindowPos failed: {err:?}"));
            }
        }

        if !SetForegroundWindow(hwnd).as_bool() {
            super::log::write("SetForegroundWindow failed (window still shown topmost)");
        }
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// Returns the screen-X centre of the window's outer rectangle, used to keep
/// the popup in place across re-layouts.
pub fn window_centre_x(hwnd: HWND) -> Option<i32> {
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).ok()?;
        Some((rect.left + rect.right) / 2)
    }
}

pub fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        super::log::write(&format!("hidden hwnd={hwnd:?}"));
    }
}

fn clamp(value: i32, low: i32, high: i32) -> i32 {
    if high < low {
        low
    } else {
        value.max(low).min(high)
    }
}
