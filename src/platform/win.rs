#![allow(unsafe_op_in_unsafe_fn)]

use std::ffi::c_void;
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::BOOL;
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, S_FALSE, S_OK, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYEVENTF_KEYUP, ReleaseCapture, SetActiveWindow, SetFocus, VK_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetGUIThreadInfo, GetWindowRect, GetWindowThreadProcessId,
    GUITHREADINFO, HTCAPTION, HWND_NOTOPMOST, HWND_TOPMOST, IsWindow, PostMessageW,
    SW_HIDE, SW_RESTORE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow,
    WM_NCLBUTTONDOWN,
};
use windows::core::PCWSTR;


#[derive(Clone, Copy, Debug)]
pub struct TargetRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct PasteTarget {
    pub foreground: isize,
    pub focus: isize,
    pub thread: u32,
}
/// Whether the current foreground window belongs to this process.
pub fn foreground_is_self() -> bool {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(foreground, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}


/// Captures the window and focused control that should receive a pasted entry.
/// This must be called before the clipboard window takes foreground focus.
pub fn capture_paste_target() -> Option<PasteTarget> {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        let thread = GetWindowThreadProcessId(foreground, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return None;
        }

        let mut focus = foreground;
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_ok() {
            if !info.hwndFocus.0.is_null() {
                focus = info.hwndFocus;
            } else if !info.hwndCaret.0.is_null() {
                focus = info.hwndCaret;
            }
        }

        Some(PasteTarget {
            foreground: foreground.0 as isize,
            focus: focus.0 as isize,
            thread,
        })
    }
}

/// Restores the original paste target and sends Ctrl+V to it.
pub fn paste_into_target(target: PasteTarget) {
    unsafe {
        if target.foreground == 0 {
            return;
        }
        let foreground = HWND(target.foreground as *mut c_void);
        let focus = HWND(target.focus as *mut c_void);
        let current_thread = GetCurrentThreadId();
        let attached = target.thread != 0
            && target.thread != current_thread
            && AttachThreadInput(current_thread, target.thread, true).as_bool();

        if IsWindow(Some(foreground)).as_bool() {
            let _ = ShowWindow(foreground, SW_RESTORE);
            let _ = BringWindowToTop(foreground);
            if !SetForegroundWindow(foreground).as_bool() {
                super::log::write("paste target: SetForegroundWindow failed");
            }
            let _ = SetActiveWindow(foreground);
        }
        if target.focus != 0 && IsWindow(Some(focus)).as_bool() {
            let _ = SetFocus(Some(focus));
        }
        if attached {
            let _ = AttachThreadInput(current_thread, target.thread, false);
        }

        // Give the target window a frame to process the foreground change.
        std::thread::sleep(Duration::from_millis(20));


        keybd_event(VK_CONTROL.0 as u8, 0, Default::default(), 0);
        keybd_event(b'V', 0, Default::default(), 0);
        keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_CONTROL.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        super::log::write(&format!(
            "paste target: restored foreground={} focus={} thread={} and sent Ctrl+V",
            target.foreground, target.focus, target.thread
        ));
    }
}

impl TargetRect {

    fn centre(self) -> POINT {
        POINT {
            x: (self.left + self.right) / 2,
            y: (self.top + self.bottom) / 2,
        }
    }
}

/// Captures the focused paste target before the clipboard window takes focus.
///
/// UI Automation gives the edit control's real screen rectangle in Chromium,
/// Electron, WinUI and most Win32 applications. Native caret/focus rectangles
/// are used as fallbacks because some console and older Win32 controls do not
/// expose a useful UIA element.
pub fn focused_target_bounds() -> Option<TargetRect> {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return None;
        }
        let mut foreground_pid = 0u32;
        GetWindowThreadProcessId(foreground, Some(&mut foreground_pid));
        if foreground_pid == GetCurrentProcessId() {
            return None;
        }

        if let Some(rect) = uia_focused_rect() {
            return Some(rect);
        }

        let thread = GetWindowThreadProcessId(foreground, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_ok() {
            if !info.hwndCaret.0.is_null() {
                let caret = info.rcCaret;
                if caret.right > caret.left && caret.bottom > caret.top {
                    return Some(TargetRect {
                        left: caret.left,
                        top: caret.top,
                        right: caret.right,
                        bottom: caret.bottom,
                    });
                }
            }
            if !info.hwndFocus.0.is_null() {
                let mut focus = RECT::default();
                if GetWindowRect(info.hwndFocus, &mut focus).is_ok() {
                    return Some(TargetRect {
                        left: focus.left,
                        top: focus.top,
                        right: focus.right,
                        bottom: focus.bottom,
                    });
                }
            }
        }

        let mut rect = RECT::default();
        GetWindowRect(foreground, &mut rect).ok()?;
        Some(TargetRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }
}

unsafe fn uia_focused_rect() -> Option<TargetRect> {
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let must_uninit = hr == S_OK;
    if hr != S_OK && hr != S_FALSE {
        return None;
    }

    let result = (|| unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;
        let focused = automation.GetFocusedElement().ok()?;
        let rect = focused.CurrentBoundingRectangle().ok()?;
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return None;
        }

        // Reject the desktop/root element. It spans the whole monitor and is
        // not a meaningful paste target.
        let centre = POINT {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        let monitor = MonitorFromPoint(centre, MONITOR_DEFAULTTONEAREST);
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            return None;
        }
        let work = monitor_info.rcWork;
        if rect.left <= work.left
            && rect.top <= work.top
            && rect.right >= work.right
            && rect.bottom >= work.bottom
        {
            return None;
        }

        Some(TargetRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    })();

    if must_uninit {
        CoUninitialize();
    }
    result
}

/// Computes a logical-pixel window position for the clipboard history panel.
/// The panel prefers to sit just below the paste target. When that would not
/// fit on the target monitor's work area, it is placed just above instead.
pub fn clipboard_bounds_for_target(
    target: TargetRect,
    logical_width: f32,
    logical_height: f32,
) -> (f32, f32, f32, f32) {
    unsafe {
        let centre = target.centre();
        let monitor = MonitorFromPoint(centre, MONITOR_DEFAULTTONEAREST);
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        let (scale, work) = if GetMonitorInfoW(monitor, &mut monitor_info).as_bool()
            && GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            (dpi_x as f32 / 96.0, monitor_info.rcWork)
        } else {
            (1.0, RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            })
        };

        let work_left = work.left as f32 / scale;
        let work_top = work.top as f32 / scale;
        let work_right = work.right as f32 / scale;
        let work_bottom = work.bottom as f32 / scale;
        let max_width = (work_right - work_left - 16.0).max(320.0);
        let max_height = (work_bottom - work_top - 16.0).max(400.0);
        let width = logical_width.min(max_width);
        let height = logical_height.min(max_height);

        let left = target.left as f32 / scale;
        let top = target.top as f32 / scale;
        let bottom = target.bottom as f32 / scale;
        let margin = 8.0;

        let mut x = left;
        if x + width > work_right - margin {
            x = work_right - width - margin;
        }
        if x < work_left + margin {
            x = work_left + margin;
        }
        // Keep at least 32 logical pixels clear of the input control. The
        // returned bounds are client bounds; Windows/GPUI adds the title bar
        // above that origin, so include a frame allowance as well.
        const TARGET_GAP: f32 = 32.0;
        const FRAME_ALLOWANCE: f32 = 24.0;
        let gap = TARGET_GAP + FRAME_ALLOWANCE;
        let below_y = bottom + gap;
        let above_y = top - height - gap;
        let y = if below_y + height <= work_bottom - margin {
            below_y
        } else {
            // Not enough room underneath: prefer the space above the target.
            above_y.max(work_top + margin).min(work_bottom - height - margin)
        };

        super::log::write(&format!(
            "clipboard placement: target=({}, {}, {}, {}) physical, work=({}, {}, {}, {}), scale={}, logical=({}, {}, {}, {})",
            target.left,
            target.top,
            target.right,
            target.bottom,
            work.left,
            work.top,
            work.right,
            work.bottom,
            scale,
            x,
            y,
            width,
            height
        ));

        (x, y, width, height)
    }
}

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
/// Places an existing clipboard window at an exact logical client position.
pub fn place_clipboard_at(
    window: &gpui::Window,
    logical_x: f32,
    logical_y: f32,
    logical_width: f32,
    logical_height: f32,
    always_on_top: bool,
) {
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let client_width = (logical_width * scale).round() as i32;
        let client_height = (logical_height * scale).round() as i32;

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

        let left_offset = border_w.max(0) / 2;
        let top_offset = border_h.max(0) / 2;
        let x = (logical_x * scale).round() as i32 - left_offset;
        let y = (logical_y * scale).round() as i32 - top_offset;
        let width = client_width + border_w.max(0);
        let height = client_height + border_h.max(0);

        if let Err(err) = SetWindowPos(
            hwnd,
            Some(if always_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            x,
            y,
            width,
            height,
            SWP_SHOWWINDOW,
        ) {
            super::log::write(&format!("clipboard placement: SetWindowPos failed: {err:?}"));
        } else {
            super::log::write(&format!(
                "clipboard placement: moved existing window to ({x},{y}) outer {width}x{height}"
            ));
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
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
