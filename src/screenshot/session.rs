//! Screenshot session coordination: open the overlay, capture, export.

use std::rc::Rc;

use gpui::{
    App, AppContext, Bounds, Focusable, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    point, px, size,
};

use crate::screenshot::capture::{CapturedFrame, capture_virtual_desktop};
use crate::screenshot::export::{ImageFormat, encode, publish_to_clipboard, write_temp_file};
use crate::screenshot::model::Document;
use crate::screenshot::overlay::{FinishAction, OverlayView};

/// Start a screenshot session: capture the frozen frame, then open a
/// fullscreen overlay. Exports and cancels are handled by callbacks.
pub fn start(cx: &mut App) {
    let Some(frame) = capture_virtual_desktop(crate::config::screenshot_include_cursor()) else {
        crate::platform::log::write("screenshot: capture failed");
        return;
    };
    crate::platform::log::write(&format!(
        "screenshot: captured {}x{} at ({},{})",
        frame.width, frame.height, frame.origin_x, frame.origin_y
    ));

    let display_bounds = Bounds {
        origin: point(px(frame.origin_x as f32), px(frame.origin_y as f32)),
        size: size(px(frame.width as f32), px(frame.height as f32)),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(display_bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("claunch2-screenshot".to_string()),
        ..Default::default()
    };

    let result = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| {
            OverlayView::new(
                frame,
                |action, frame, doc, sel| export_result(action, frame, doc, sel),
                || crate::platform::log::write("screenshot: cancelled"),
                cx,
            )
        });
        window.focus(&view.read(cx).focus_handle(cx));
        // Force OS-level foreground focus: in an RDP/terminal session the
        // invoking console often keeps foreground even though GPUI created a
        // focused window, so key presses would not reach the overlay.
        crate::platform::win::mark_non_rude(window);
        if let Some(hwnd) = crate::platform::win::hwnd(window) {
            activate_overlay(hwnd);
        }
        view
    });

    if let Err(err) = result {
        crate::platform::log::write(&format!("screenshot: open_window failed: {err:?}"));
    }
}

fn export_result(
    action: FinishAction,
    frame: Rc<CapturedFrame>,
    doc: Document,
    sel: (f32, f32, f32, f32),
) {
    let (rgba, w, h) = OverlayView::export_selection(&frame, &doc, sel);
    if w == 0 || h == 0 {
        crate::platform::log::write("screenshot: empty selection; nothing exported");
        return;
    }
    let format = match crate::config::screenshot_file_format() {
        1 => ImageFormat::Jpeg,
        2 => ImageFormat::Bmp,
        _ => ImageFormat::Png,
    };
    let Ok(bytes) = encode(&rgba, w, h, format) else {
        crate::platform::log::write("screenshot: encode failed");
        return;
    };
    match action {
        FinishAction::Copy => {
            let temp = if crate::config::screenshot_paste_as_file() {
                write_temp_file(&bytes, &format).ok()
            } else {
                None
            };
            let bgra = rgba_to_bgra(&rgba);
            match publish_to_clipboard(&bgra, w, h, temp.as_deref()) {
                Ok(()) => crate::platform::log::write(&format!("screenshot: copied {w}x{h} to clipboard")),
                Err(err) => crate::platform::log::write(&format!("screenshot: clipboard failed: {err}")),
            }
        }
        FinishAction::Save => {
            if let Some(path) = crate::platform::dialog::save_png(&format!("screenshot-{}.png", now_stamp())) {
                if std::fs::write(&path, &bytes).is_ok() {
                    crate::platform::log::write(&format!("screenshot: saved {}", path.display()));
                }
            }
        }
    }
}

fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        bgra.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    bgra
}
/// Convert a top-down BGRA buffer to RGBA (used by pin save).
pub fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for p in bgra.chunks_exact(4) {
        rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    rgba
}

fn now_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    secs.to_string()
}

/// Bring the overlay to the OS foreground, sharing the foreground thread's
/// input queue when necessary (same technique as LumaShot's ActivateOverlay).
fn activate_overlay(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        SetWindowPos, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE,
    };
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() && GetForegroundWindow() == hwnd {
            let _ = SetFocus(Some(hwnd));
            return;
        }
        let fg = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let owner = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let attached = owner != 0 && owner != current && AttachThreadInput(current, owner, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(current, owner, false);
        }
        if GetForegroundWindow() != hwnd {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let _: Option<HWND> = None;
    }
}
