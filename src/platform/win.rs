#![allow(unsafe_op_in_unsafe_fn)]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::BOOL;
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, LPARAM, POINT, RECT, S_FALSE, S_OK,
    WPARAM,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, HMONITOR, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetAsyncKeyState, MapVirtualKeyW, ReleaseCapture, SendInput, SetActiveWindow, SetFocus,
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetClassNameW, GetClientRect, GetCaretPos, GetCursorPos,
    GetForegroundWindow, GetGUIThreadInfo, GetParent, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    GUITHREADINFO, GWL_EXSTYLE, GW_OWNER, HTCAPTION, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
    IsIconic, IsWindow, IsWindowVisible, PostMessageW, SetWindowLongPtrW, SetForegroundWindow,
    SetPropW, SetWindowPos, ShowWindow, SW_HIDE, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WM_NCLBUTTONDOWN, WM_PAINT,
    WS_EX_NOACTIVATE,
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
    pub active: isize,
    pub thread: u32,
    pub caret_x: i32,
    pub caret_y: i32,
    pub caret_valid: bool,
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

/// Returns the foreground window class/title for diagnostics.
pub fn foreground_info() -> (String, String) {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return (String::new(), String::new());
        }
        (window_class(foreground), window_title(foreground))
    }
}

/// A temporary input window is a small top-level window with an edit control
/// focused. Ozone's Ctrl+F find bar is one example. Taking focus away from such
/// a window dismisses it, so Win+V must not steal the keyboard from it.
pub fn foreground_is_transient_input() -> bool {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        let thread = GetWindowThreadProcessId(foreground, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }

        let class = window_class(foreground);
        let title = window_title(foreground);
        let looks_like_find = class.contains("chrome_widgetwin")
            || class.contains("win32 window")
            || title.contains("查找")
            || title.contains("搜索")
            || title == "find"
            || title == "search";

        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let has_focused_edit = if GetGUIThreadInfo(thread, &mut info).is_ok()
            && !info.hwndFocus.0.is_null()
        {
            let focus_class = window_class(info.hwndFocus);
            focus_class.contains("edit")
                || focus_class.contains("combobox")
                || focus_class.contains("richedit")
                || focus_class.contains("chrome_renderwidgethosthwnd")
        } else {
            false
        };

        let mut rect = RECT::default();
        // Keep this deliberately narrow: only a small popup window should be
        // treated as transient. A maximized browser window with a focused
        // address bar must still open clipboard history on Win+V.
        let small = GetWindowRect(foreground, &mut rect).is_ok()
            && rect.right - rect.left <= 900
            && rect.bottom - rect.top <= 260;

        looks_like_find && has_focused_edit && small
    }
}

unsafe fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = GetClassNameW(hwnd, &mut buffer);
    String::from_utf16_lossy(&buffer[..len as usize]).to_ascii_lowercase()
}

unsafe fn window_title(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd) as usize;
    if len == 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; len + 1];
    let len = GetWindowTextW(hwnd, &mut buffer) as usize;
    String::from_utf16_lossy(&buffer[..len]).to_ascii_lowercase()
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

        let active = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        let mut caret = POINT::default();
        let mut caret_valid = false;
        if !info.hwndCaret.0.is_null() {
            if GetCaretPos(&mut caret).is_ok() {
                unsafe {
                    ClientToScreen(focus, &mut caret);
                }
                caret_valid = true;
            }
        }
        Some(PasteTarget {
            foreground: foreground.0 as isize,
            focus: focus.0 as isize,
            active: active.0 as isize,
            thread,
            caret_x: caret.x,
            caret_y: caret.y,
            caret_valid,
        })
    }
}

fn is_key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn send_input_key(vk: u16, up: bool) -> u32 {
    unsafe {
        let scan = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16;
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                    ..Default::default()
                },
            },
        };
        SendInput(&[input], size_of::<INPUT>() as i32)
    }
}

fn release_held_modifiers_for_paste() {
    // Wait briefly for the user's fingers to release trigger keys (Ctrl/Alt/Shift/Win).
    for _ in 0..14 {
        let ctrl = is_key_down(VK_CONTROL.0 as i32) || is_key_down(VK_LCONTROL.0 as i32) || is_key_down(VK_RCONTROL.0 as i32);
        let alt = is_key_down(VK_MENU.0 as i32) || is_key_down(VK_LMENU.0 as i32) || is_key_down(VK_RMENU.0 as i32);
        let shift = is_key_down(VK_SHIFT.0 as i32) || is_key_down(VK_LSHIFT.0 as i32) || is_key_down(VK_RSHIFT.0 as i32);
        let win = is_key_down(VK_LWIN.0 as i32) || is_key_down(VK_RWIN.0 as i32);
        if !(ctrl || alt || shift || win) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ctrl = is_key_down(VK_CONTROL.0 as i32) || is_key_down(VK_LCONTROL.0 as i32) || is_key_down(VK_RCONTROL.0 as i32);
    let alt = is_key_down(VK_MENU.0 as i32) || is_key_down(VK_LMENU.0 as i32) || is_key_down(VK_RMENU.0 as i32);
    let shift = is_key_down(VK_SHIFT.0 as i32) || is_key_down(VK_LSHIFT.0 as i32) || is_key_down(VK_RSHIFT.0 as i32);
    let win = is_key_down(VK_LWIN.0 as i32) || is_key_down(VK_RWIN.0 as i32);
    unsafe {
        if alt {
            // Ctrl mask prevents the target's menu bar from activating on Alt release.
            let _ = send_input_key(VK_CONTROL.0, false);
            let _ = send_input_key(VK_CONTROL.0, true);
            let _ = send_input_key(VK_MENU.0, true);
        }
        if shift {
            let _ = send_input_key(VK_SHIFT.0, true);
        }
        if ctrl {
            let _ = send_input_key(VK_CONTROL.0, true);
        }
        if win {
            let _ = send_input_key(0xE8, false);
            let _ = send_input_key(0xE8, true);
            let _ = send_input_key(VK_LWIN.0, true);
            let _ = send_input_key(VK_RWIN.0, true);
        }
    }
    std::thread::sleep(Duration::from_millis(6));
}

fn send_ctrl_v() -> bool {
    if send_input_key(VK_CONTROL.0, false) == 0 {
        return false;
    }
    std::thread::sleep(Duration::from_millis(8));
    let v_sent = send_input_key(b'V' as u16, false);
    std::thread::sleep(Duration::from_millis(12));
    if v_sent > 0 {
        let _ = send_input_key(b'V' as u16, true);
        std::thread::sleep(Duration::from_millis(8));
    }
    let _ = send_input_key(VK_CONTROL.0, true);
    v_sent > 0
}

/// Foreground window title and process stem (lowercase, no .exe), used for
/// clipboard source metadata and privacy blacklists.
pub fn foreground_app_info() -> (String, String) {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return (String::new(), String::new());
        }
        let len = GetWindowTextLengthW(hwnd) as usize;
        let title = if len > 0 {
            let mut buf = vec![0u16; len.min(512) + 1];
            let n = GetWindowTextW(hwnd, &mut buf) as usize;
            String::from_utf16_lossy(&buf[..n]).chars().take(200).collect()
        } else {
            String::new()
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut process = String::new();
        if pid != 0 {
            if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut buf = vec![0u16; 1024];
                let mut size = buf.len() as u32;
                if QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_FORMAT(0),
                    windows::core::PWSTR(buf.as_mut_ptr()),
                    &mut size,
                )
                .is_ok()
                {
                    let path = String::from_utf16_lossy(&buf[..size as usize]);
                    if let Some(stem) = std::path::Path::new(&path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                    {
                        process = stem.to_ascii_lowercase();
                    }
                }
                let _ = CloseHandle(handle);
            }
        }
        (title, process)
    }
}

fn query_token_integrity_rid(token: windows::Win32::Foundation::HANDLE) -> Option<u32> {
    unsafe {
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        if GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut c_void),
            needed,
            &mut needed,
        )
        .is_err()
        {
            return None;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        if sid.0.is_null() {
            return None;
        }
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() || *count_ptr == 0 {
            return None;
        }
        let rid_ptr = GetSidSubAuthority(sid, (*count_ptr as u32) - 1);
        if rid_ptr.is_null() {
            return None;
        }
        Some(*rid_ptr)
    }
}

fn current_integrity_level() -> u32 {
    static LEVEL: OnceLock<u32> = OnceLock::new();
    *LEVEL.get_or_init(|| unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
            let rid = query_token_integrity_rid(token);
            let _ = CloseHandle(token);
            if let Some(v) = rid {
                return v;
            }
        }
        0x2000
    })
}

/// Returns Ok(rid), or Err(true) when access was denied (typically a
/// higher-integrity process).
fn process_integrity_rid(pid: u32) -> Result<u32, bool> {
    if pid == 0 {
        return Err(false);
    }
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let mut token = windows::Win32::Foundation::HANDLE::default();
                let result = if OpenProcessToken(handle, TOKEN_QUERY, &mut token).is_ok() {
                    let rid = query_token_integrity_rid(token);
                    let _ = CloseHandle(token);
                    rid.ok_or(false)
                } else {
                    Err(GetLastError() == ERROR_ACCESS_DENIED)
                };
                let _ = CloseHandle(handle);
                result
            }
            Err(_) => Err(GetLastError() == ERROR_ACCESS_DENIED),
        }
    }
}

/// True when the target window's process runs at a higher integrity level
/// (elevated Administrator), in which case UIPI blocks our SendInput Ctrl+V.
pub fn uipi_target_higher(hwnd_bits: isize) -> bool {
    if hwnd_bits == 0 {
        return false;
    }
    unsafe {
        let hwnd = HWND(hwnd_bits as *mut c_void);
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        let self_rid = current_integrity_level();
        match process_integrity_rid(pid) {
            Ok(target_rid) => target_rid > self_rid && target_rid >= 0x3000,
            Err(access_denied) => access_denied && self_rid < 0x3000,
        }
    }
}

/// Detect light-dismiss transient popups (Excel AutoFilter, WPS/Qt filter
/// dropdown, Win32 combo/menu) and fragile Explorer text inputs. Activating
/// their owner window dismisses/collapses them, breaking paste.
pub fn foreground_is_transient_or_fragile() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let root_cls = window_class(fg);
        if matches!(
            root_cls.as_str(),
            "net ui tool window"
                | "netuihwnd"
                | "msocommandbarpopup"
                | "excel:"
                | "combobox"
                | "#32768"
                | "auto-suggest dropdown"
                | "dropdown"
                | "qt5qwindowtoolsavebits"
                | "qt6qwindowtoolsavebits"
        ) {
            return true;
        }
        if root_cls.contains("popup")
            && (root_cls.starts_with("qt") || root_cls.starts_with("mso") || root_cls.contains("dropdown"))
        {
            return true;
        }
        let is_explorer_root = matches!(root_cls.as_str(), "cabinetwclass" | "explorewclass" | "progman" | "workerw" | "#32770");
        if !is_explorer_root {
            return false;
        }
        let thread = GetWindowThreadProcessId(fg, None);
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_err() {
            return false;
        }
        let mut focus = if !info.hwndFocus.0.is_null() { info.hwndFocus } else { fg };
        let focus_cls = window_class(focus);
        let mut ancestors: Vec<String> = Vec::new();
        let mut cur = focus;
        for _ in 0..8 {
            let parent = GetParent(cur).unwrap_or_default();
            if parent.0.is_null() {
                break;
            }
            ancestors.push(window_class(parent));
            cur = parent;
        }
        let focus_is_edit = focus_cls == "edit"
            || focus_cls == "richedit20w"
            || focus_cls == "richeditd2dpt"
            || focus_cls == "directuihwnd"
            || focus_cls == "searcheditboxwrapperclass"
            || focus_cls == "windows.ui.core.corewindow"
            || focus_cls == "windows.ui.input.inputsite.windowclass"
            || focus_cls == "microsoft.ui.content.desktopchildsitebridge"
            || focus_cls == "combobox"
            || focus_cls == "comboboxex32"
            || focus_cls == "uirnameedit";
        if !focus_is_edit {
            return false;
        }
        // Exclude folder file lists and navigation trees.
        if ancestors.iter().any(|c| c == "syslistview32" || c == "systreeview32") {
            // Rename edit inside a file list still sits under SHELLDLL_DefView + UIRenameControl.
            if !(focus_cls == "edit" || focus_cls == "uirnameedit")
                || !ancestors.iter().any(|c| c == "uirnamecontrol" || c == "directuihwnd")
            {
                return false;
            }
        }
        let _ = &mut focus;
        ancestors.iter().any(|c| {
            c.contains("searcheditboxwrapper")
                || c.contains("search box")
                || c.contains("universalsearchband")
                || c.contains("modernsearchbox")
                || c.contains("address band root")
                || c.contains("address")
                || c.contains("search")
                || c.contains("travelband")
                || c.contains("rebar")
                || c.contains("navigation")
                || c.contains("desktopchildsitebridge")
                || c.contains("xaml")
                || c.contains("uirnamecontrol")
        }) || focus_cls == "edit"
            || focus_cls == "richedit20w"
            || focus_cls == "richeditd2dpt"
            || focus_cls == "combobox"
            || focus_cls == "comboboxex32"
    }
}

static PASTE_SERIAL_LOCK: Mutex<()> = Mutex::new(());

/// Restores the original paste target (only when needed) and sends Ctrl+V.
/// If an external window is already foreground we never call
/// SetForegroundWindow, so transient popups and Explorer text inputs keep
/// their focus.
pub fn paste_into_target(target: PasteTarget) {
    let _serial = PASTE_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        if target.foreground == 0 {
            return;
        }
        let foreground = HWND(target.foreground as *mut c_void);
        let focus = HWND(target.focus as *mut c_void);
        let active = HWND(target.active as *mut c_void);
        let cur_pid = GetCurrentProcessId();
        let fg = GetForegroundWindow();
        let mut fg_pid = 0u32;
        if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        }
        let external_fg = fg_pid != 0 && fg_pid != cur_pid;
        if !external_fg {
            // We (or nobody) currently hold foreground: restore the target.
            let restore = if IsWindow(Some(foreground)).as_bool() && IsWindowVisible(foreground).as_bool() {
                foreground
            } else {
                GetWindow(foreground, GW_OWNER).unwrap_or(foreground)
            };
            if IsWindow(Some(restore)).as_bool() {
                let current_thread = GetCurrentThreadId();
                let attached = target.thread != 0
                    && target.thread != current_thread
                    && AttachThreadInput(current_thread, target.thread, true).as_bool();
                if IsIconic(restore).as_bool() {
                    let _ = ShowWindow(restore, SW_RESTORE);
                }
                let _ = BringWindowToTop(restore);
                if !SetForegroundWindow(restore).as_bool() {
                    super::log::write("paste target: SetForegroundWindow failed");
                }
                let _ = SetActiveWindow(restore);
                if target.active != 0 && IsWindow(Some(active)).as_bool() {
                    let _ = SetActiveWindow(active);
                }
                if target.focus != 0 && IsWindow(Some(focus)).as_bool() {
                    let _ = SetFocus(Some(focus));
                }
                if attached {
                    let _ = AttachThreadInput(current_thread, target.thread, false);
                }
            }
            std::thread::sleep(Duration::from_millis(60));
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
        release_held_modifiers_for_paste();
        if uipi_target_higher(target.foreground) {
            super::log::write("paste target: UIPI blocks SendInput into elevated window");
            return;
        }
        let ok = send_ctrl_v();
        super::log::write(&format!(
            "paste target: foreground={} focus={} thread={} external_fg={} ctrl_v_sent={}",
            target.foreground, target.focus, target.thread, external_fg, ok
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
            // The clipboard panel's own search box is a valid paste target.
            // Only the launcher flyout itself should be rejected.
            if foreground_is_launcher_popup(foreground) {
                return None;
            }
        }

        // Prefer a *reliable* UI Automation edit control rectangle. Ozone's
        // Ctrl+F "Find Text" popup is a good example: the editor caret can be
        // stale while the real focused control is the small search field.
        if let Some(rect) = uia_focused_rect() {
            if focus_rect_is_reliable(rect) {
                return Some(rect);
            }
        }

        let thread = GetWindowThreadProcessId(foreground, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_ok() {
            if !info.hwndCaret.0.is_null() {
                let mut caret = info.rcCaret;
                if caret.right > caret.left && caret.bottom > caret.top {
                    if info.hwndCaret != foreground {
                        let mut origin = POINT { x: caret.left, y: caret.top };
                        ClientToScreen(info.hwndCaret, &mut origin);
                        caret.left = origin.x;
                        caret.top = origin.y;
                        caret.right = origin.x + (info.rcCaret.right - info.rcCaret.left);
                        caret.bottom = origin.y + (info.rcCaret.bottom - info.rcCaret.top);
                    }
                    if focus_rect_is_reliable(TargetRect {
                        left: caret.left, top: caret.top, right: caret.right, bottom: caret.bottom,
                    }) {
                        return Some(TargetRect {
                            left: caret.left,
                            top: caret.top,
                            right: caret.right,
                            bottom: caret.bottom,
                        });
                    }
                }
            }
            if !info.hwndFocus.0.is_null() {
                let mut focus = RECT::default();
                if GetWindowRect(info.hwndFocus, &mut focus).is_ok() {
                    let rect = TargetRect {
                        left: focus.left,
                        top: focus.top,
                        right: focus.right,
                        bottom: focus.bottom,
                    };
                    if focus_rect_is_reliable(rect) {
                        return Some(rect);
                    }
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

fn focus_rect_is_reliable(target: TargetRect) -> bool {
    let width = target.right - target.left;
    let height = target.bottom - target.top;
    if width <= 0 || height <= 0 {
        return false;
    }
    // UIA sometimes returns a whole document/window rectangle. Those huge
    // rectangles are not paste targets and caused the clipboard panel to be
    // positioned at the top of the wrong monitor.
    width <= 1600 && height <= 400
}

unsafe fn foreground_is_launcher_popup(foreground: HWND) -> bool {
    let class = window_class(foreground);
    let mut rect = RECT::default();
    let small = GetWindowRect(foreground, &mut rect).is_ok()
        && rect.right - rect.left <= 1000
        && rect.bottom - rect.top <= 300;
    class.contains("claunch2") || class.contains("gpui") && small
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

#[derive(Clone, Copy, Debug)]
pub struct MonitorGeometry {
    pub rect: RECT,
    pub work: RECT,
    pub scale: f32,
}

unsafe fn monitor_geometry(monitor: HMONITOR) -> Option<MonitorGeometry> {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let mut dpi_x = 0u32;
        let mut dpi_y = 0u32;
        let scale = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x > 0
        {
            dpi_x as f32 / 96.0
        } else {
            1.0
        };
        Some(MonitorGeometry {
            rect: info.rcMonitor,
            work: info.rcWork,
            scale,
        })
    }
}

pub fn monitor_geometry_for_point(x: i32, y: i32) -> Option<MonitorGeometry> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        monitor_geometry(monitor)
    }
}

pub fn monitor_geometry_for_window(hwnd: HWND) -> Option<MonitorGeometry> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        monitor_geometry(monitor)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ClipboardPlacement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub anchor_x: i32,
    pub anchor_y: i32,
}

/// Computes a logical-pixel window position for the clipboard history panel.
/// The panel prefers to sit just below the paste target. When that would not
/// fit on the target monitor's work area, it is placed just above instead.
/// Returns `None` when UI Automation failed to produce a real editable
/// control rectangle. In that case the caller should not force the window to
/// a guessed position; Windows/GPUI can place it normally.
pub fn clipboard_bounds_for_target_checked(
    target: TargetRect,
    logical_width: f32,
    logical_height: f32,
) -> Option<ClipboardPlacement> {
    if focus_rect_is_reliable(target) {
        return Some(clipboard_bounds_for_target(target, logical_width, logical_height));
    }
    super::log::write(&format!(
        "clipboard placement: target rect ({},{},{},{}) rejected; using foreground/cursor fallback",
        target.left, target.top, target.right, target.bottom
    ));
    clipboard_fallback_bounds(logical_width, logical_height)
}

/// Fallback when the focused control rectangle is unavailable: use the
/// current foreground window's monitor (and cursor if it is inside that
/// window), never the primary display unconditionally.
pub fn clipboard_fallback_bounds(
    logical_width: f32,
    logical_height: f32,
) -> Option<ClipboardPlacement> {
    unsafe {
        let foreground = GetForegroundWindow();
        let mut fg_rect = RECT::default();
        let has_fg = !foreground.0.is_null()
            && GetWindowRect(foreground, &mut fg_rect).is_ok()
            && fg_rect.right > fg_rect.left
            && fg_rect.bottom > fg_rect.top;
        let mut cursor = POINT::default();
        let has_cursor = GetCursorPos(&mut cursor).is_ok();
        let anchor = if has_fg && has_cursor
            && cursor.x >= fg_rect.left && cursor.x <= fg_rect.right
            && cursor.y >= fg_rect.top && cursor.y <= fg_rect.bottom
        {
            cursor
        } else if has_fg {
            POINT { x: (fg_rect.left + fg_rect.right) / 2, y: (fg_rect.top + fg_rect.bottom) / 2 }
        } else if has_cursor {
            cursor
        } else {
            return None;
        };
        let target = TargetRect {
            left: anchor.x,
            top: anchor.y - 10,
            right: anchor.x + 1,
            bottom: anchor.y + 10,
        };
        super::log::write(&format!(
            "clipboard placement: fallback anchor=({},{}) foreground=({},{},{},{}) cursor=({}, {})",
            anchor.x, anchor.y, fg_rect.left, fg_rect.top, fg_rect.right, fg_rect.bottom,
            if has_cursor { cursor.x } else { 0 }, if has_cursor { cursor.y } else { 0 }
        ));
        Some(clipboard_bounds_for_target(target, logical_width, logical_height))
    }
}

pub fn clipboard_bounds_for_target(
    target: TargetRect,
    logical_width: f32,
    logical_height: f32,
) -> ClipboardPlacement {
    unsafe {
        // Use the upper-left corner rather than the centre: an input control can
        // straddle two monitors, and its anchored edge must decide the display.
        let anchor = POINT {
            x: target.left,
            y: target.top,
        };
        let geometry = monitor_geometry_for_point(anchor.x, anchor.y).unwrap_or(MonitorGeometry {
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            scale: 1.0,
        });
        let scale = geometry.scale.max(0.25);
        let work = geometry.work;

        let work_left = work.left as f32 / scale;
        let work_top = work.top as f32 / scale;
        let work_right = work.right as f32 / scale;
        let work_bottom = work.bottom as f32 / scale;
        let max_width = (work_right - work_left - 16.0).max(320.0);
        let max_height = (work_bottom - work_top - 16.0).max(400.0);
        let width = logical_width.min(max_width);
        let height = logical_height.min(max_height);

        let centre_x = (target.left + target.right) as f32 / 2.0 / scale;
        let top = target.top as f32 / scale;
        let bottom = target.bottom as f32 / scale;
        let margin = 8.0;

        let mut x = centre_x - width / 2.0;
        if x + width > work_right - margin {
            x = work_right - width - margin;
        }
        if x < work_left + margin {
            x = work_left + margin;
        }
        // Keep exactly 32 logical pixels clear of the input control. Native
        // frame offsets are compensated separately when positioning the window.
        const TARGET_GAP: f32 = 32.0;
        let gap = TARGET_GAP;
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

        ClipboardPlacement {
            x,
            y,
            width,
            height,
            scale,
            anchor_x: anchor.x,
            anchor_y: anchor.y,
        }
    }
}
pub fn set_app_user_model_id(id: &str) {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr()));
    }
}

pub fn hwnd_isize(window: &gpui::Window) -> Option<isize> {
    hwnd(window).map(|h| h.0 as isize)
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

/// Finds a GPUI display whose bounds contain the physical point. When the
/// clipboard window is created on a secondary monitor, this makes DPI and
/// coordinate conversion match that monitor from the first frame.
pub fn display_for_physical_point(
    displays: &[std::rc::Rc<dyn gpui::PlatformDisplay>],
    x: f32,
    y: f32,
) -> Option<gpui::DisplayId> {
    let mut fallback = None;
    let mut nearest = None;
    let mut nearest_distance = f32::INFINITY;
    for display in displays {
        let bounds = display.bounds();
        let scale = display.scale_factor().max(0.25);
        let left = f32::from(bounds.origin.x) * scale;
        let top = f32::from(bounds.origin.y) * scale;
        let right = f32::from(bounds.origin.x + bounds.size.width) * scale;
        let bottom = f32::from(bounds.origin.y + bounds.size.height) * scale;
        if x >= left && x <= right && y >= top && y <= bottom {
            return Some(display.id());
        }
        let dx = if x < left { left - x } else if x > right { x - right } else { 0.0 };
        let dy = if y < top { top - y } else if y > bottom { y - bottom } else { 0.0 };
        let distance = dx + dy;
        if distance < nearest_distance {
            nearest_distance = distance;
            nearest = Some(display.id());
        }
        if fallback.is_none() {
            fallback = Some(display.id());
        }
    }
    nearest.or(fallback)
}

/// Centers a normal window in the work area of the monitor under the cursor
/// and returns logical bounds plus the matching GPUI display id.
pub fn centered_window_placement(
    displays: &[std::rc::Rc<dyn gpui::PlatformDisplay>],
    logical_width: f32,
    logical_height: f32,
    min_width: f32,
    min_height: f32,
) -> (f32, f32, f32, f32, Option<gpui::DisplayId>) {
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let geometry = monitor_geometry_for_point(cursor.x, cursor.y).unwrap_or(MonitorGeometry {
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            scale: 1.0,
        });
        let scale = geometry.scale.max(0.25);
        let work = geometry.work;
        let work_left = work.left as f32 / scale;
        let work_top = work.top as f32 / scale;
        let work_width = (work.right - work.left) as f32 / scale;
        let work_height = (work.bottom - work.top) as f32 / scale;
        let width = logical_width.min((work_width - 40.0).max(min_width));
        let height = logical_height.min((work_height - 80.0).max(min_height));
        let x = work_left + (work_width - width) / 2.0;
        let y = work_top + (work_height - height) / 2.0;
        let center_x = (work.left + work.right) as f32 / 2.0;
        let center_y = (work.top + work.bottom) as f32 / 2.0;
        let display_id = display_for_physical_point(displays, center_x, center_y);
        (x, y, width, height, display_id)
    }
}

/// Places a freshly created clipboard window using the already calculated
/// logical bounds. GPUI applies its own default bounds when windows overlap,
/// so without this native correction the panel can open on the primary display.
pub fn place_new_clipboard_window(
    window: &gpui::Window,
    logical_x: f32,
    logical_y: f32,
    logical_width: f32,
    logical_height: f32,
    scale: f32,
) {
    if let Some(bits) = hwnd_isize(window) {
        place_new_clipboard_window_hwnd(bits, logical_x, logical_y, logical_width, logical_height, scale);
    }
}

pub fn place_new_clipboard_window_hwnd(
    hwnd_bits: isize,
    logical_x: f32,
    logical_y: f32,
    logical_width: f32,
    logical_height: f32,
    scale: f32,
) {
    mark_non_rude_hwnd(hwnd_bits);
    unsafe {
        let h = HWND(hwnd_bits as *mut c_void);
        let scale = if scale > 0.0 {
            scale
        } else {
            let dpi = GetDpiForWindow(h);
            if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 }
        };
        let mut rect = RECT::default();
        let mut client = RECT::default();
        let (border_w, border_h, left_offset, top_offset) = if GetWindowRect(h, &mut rect).is_ok()
            && GetClientRect(h, &mut client).is_ok()
        {
            let mut origin = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(h, &mut origin);
            (
                (rect.right - rect.left) - (client.right - client.left),
                (rect.bottom - rect.top) - (client.bottom - client.top),
                origin.x - rect.left,
                origin.y - rect.top,
            )
        } else {
            (0, 0, 0, 0)
        };
        let x = (logical_x * scale).round() as i32 - left_offset;
        let y = (logical_y * scale).round() as i32 - top_offset;
        let width = (logical_width * scale).round() as i32 + border_w.max(0);
        let height = (logical_height * scale).round() as i32 + border_h.max(0);
        let ex_style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex_style | WS_EX_NOACTIVATE.0 as isize);
        let _ = SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        super::log::write(&format!(
            "clipboard placement: new window placed at ({x},{y}) outer {width}x{height} scale={scale}"
        ));
    }
}

/// Removes WS_EX_NOACTIVATE after the first frame has been shown.
/// The window still does not steal focus on creation (we never activate it),
/// but an explicit click by the user can now activate it so the search box
/// receives keyboard input.
pub fn enable_activation_hwnd(hwnd_bits: isize) {
    unsafe {
        let h = HWND(hwnd_bits as *mut c_void);
        let ex_style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let new_style = ex_style & !(WS_EX_NOACTIVATE.0 as isize);
        if new_style != ex_style {
            SetWindowLongPtrW(h, GWL_EXSTYLE, new_style);
            let _ = SetWindowPos(
                h,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

/// Asks Windows to deliver WM_PAINT so GPUI runs its request_frame callback
/// and presents the first DirectComposition frame immediately.
pub fn invalidate_window(window: &gpui::Window) {
    if let Some(bits) = hwnd_isize(window) {
        invalidate_hwnd(bits);
    }
}

pub fn invalidate_hwnd(hwnd_bits: isize) {
    unsafe {
        let h = HWND(hwnd_bits as *mut c_void);
        let _ = InvalidateRect(Some(h), None, false);
        // A DirectComposition/no-redirection-bitmap window can skip the
        // regular WM_PAINT generation. Post it explicitly so GPUI runs its
        // request_frame callback and presents the scene immediately.
        let _ = PostMessageW(Some(h), WM_PAINT, WPARAM(0), LPARAM(0));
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

/// Marks a window as non-rude so Windows does not treat it as a fullscreen
/// app (which would trigger Do Not Disturb / hide notifications).
pub fn mark_non_rude_hwnd(hwnd_bits: isize) {
    if hwnd_bits == 0 {
        return;
    }
    unsafe {
        let _ = SetPropW(
            HWND(hwnd_bits as *mut c_void),
            windows::core::w!("NonRudeHWND"),
            Some(HANDLE(1 as *mut c_void)),
        );
    }
}

pub fn mark_non_rude(window: &gpui::Window) {
    if let Some(bits) = hwnd_isize(window) {
        mark_non_rude_hwnd(bits);
    }
}

/// Detect Windows high-contrast mode via SPI_GETHIGHCONTRAST.
pub fn system_high_contrast() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST};
    unsafe {
        let mut hc = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut _ as *mut c_void),
            Default::default(),
        )
        .is_ok()
            && (hc.dwFlags & HCF_HIGHCONTRASTON) == HCF_HIGHCONTRASTON
    }
}

pub fn system_appearance() -> crate::theme::SystemAppearance {
    if system_high_contrast() {
        crate::theme::SystemAppearance::HighContrast
    } else {
        // UISettings Foreground is light when Windows is in dark mode.
        use windows::UI::ViewManagement::{UIColorType, UISettings};
        let dark = UISettings::new()
            .ok()
            .and_then(|settings| settings.GetColorValue(UIColorType::Foreground).ok())
            .map(|c| (5 * c.G as u32) + (2 * c.R as u32) + c.B as u32 > 8 * 128)
            .unwrap_or(false);
        if dark {
            crate::theme::SystemAppearance::Dark
        } else {
            crate::theme::SystemAppearance::Light
        }
    }
}

/// Safe Win11 window chrome: rounded corners, dark frame and border only.
/// Does NOT change DWM backdrop or hit testing.
pub fn apply_window_chrome(hwnd: HWND, mode: crate::theme::ShellMode, theme: &crate::theme::Theme) {
    mark_non_rude_hwnd(hwnd.0 as isize);
    let rgb_colorref = |rgb: u32| -> u32 {
        ((rgb & 0xFF) << 16) | (rgb & 0x00FF00) | ((rgb >> 16) & 0xFF)
    };
    let appearance = system_appearance();
    let dark: BOOL = mode.use_dark_frame(appearance, theme).into();
    unsafe {
        let corner = DWM_WINDOW_CORNER_PREFERENCE(match mode {
            crate::theme::ShellMode::Pin | crate::theme::ShellMode::Overlay => 1,
            _ => 2,
        });
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const c_void,
            size_of::<BOOL>() as u32,
        );
        let border: u32 = if appearance == crate::theme::SystemAppearance::HighContrast {
            rgb_colorref(theme.text)
        } else if matches!(mode, crate::theme::ShellMode::Pin | crate::theme::ShellMode::Overlay) {
            0xFFFF_FFFE
        } else {
            rgb_colorref(theme.border())
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const c_void,
            size_of::<u32>() as u32,
        );
    }
}

pub fn prepare_popup(hwnd: HWND) {
    apply_window_chrome(hwnd, crate::theme::ShellMode::Flyout, crate::theme::by_id(&crate::config::load_or_create().theme));
}
/// Places an existing clipboard window at an exact logical client position.
pub fn place_clipboard_at(
    window: &gpui::Window,
    logical_x: f32,
    logical_y: f32,
    logical_width: f32,
    logical_height: f32,
    always_on_top: bool,
    scale: f32,
) {
    if let Some(bits) = hwnd_isize(window) {
        place_clipboard_at_hwnd(bits, logical_x, logical_y, logical_width, logical_height, always_on_top, scale);
    }
}

pub fn place_clipboard_at_hwnd(
    hwnd_bits: isize,
    logical_x: f32,
    logical_y: f32,
    logical_width: f32,
    logical_height: f32,
    always_on_top: bool,
    scale: f32,
) {
    let hwnd = HWND(hwnd_bits as *mut c_void);
    unsafe {
        let scale = if scale > 0.0 {
            scale
        } else {
            let dpi = GetDpiForWindow(hwnd);
            if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 }
        };
        let client_width = (logical_width * scale).round() as i32;
        let client_height = (logical_height * scale).round() as i32;

        let mut window_rect = RECT::default();
        let mut client_rect = RECT::default();
        let (border_w, border_h, left_offset, top_offset) = if GetWindowRect(hwnd, &mut window_rect).is_ok()
            && GetClientRect(hwnd, &mut client_rect).is_ok()
        {
            let mut origin = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(hwnd, &mut origin);
            (
                (window_rect.right - window_rect.left)
                    - (client_rect.right - client_rect.left),
                (window_rect.bottom - window_rect.top)
                    - (client_rect.bottom - client_rect.top),
                origin.x - window_rect.left,
                origin.y - window_rect.top,
            )
        } else {
            (0, 0, 0, 0)
        };

        let x = (logical_x * scale).round() as i32 - left_offset;
        let y = (logical_y * scale).round() as i32 - top_offset;
        let width = client_width + border_w.max(0);
        let height = client_height + border_h.max(0);

        // The clipboard history window must stay above the paste target even
        // though it intentionally does not take keyboard focus.
        if let Err(err) = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        ) {
            super::log::write(&format!("clipboard placement: SetWindowPos failed: {err:?}"));
        } else {
            super::log::write(&format!(
                "clipboard placement: moved existing window to ({x},{y}) outer {width}x{height}"
            ));
        }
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
        let mut probe_cursor = POINT::default();
        let _ = GetCursorPos(&mut probe_cursor);
        let scale = monitor_geometry_for_point(probe_cursor.x, probe_cursor.y)
            .map(|geometry| geometry.scale)
            .unwrap_or_else(|| {
                let dpi = GetDpiForWindow(hwnd);
                if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 }
            });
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
                    "placed at ({x},{y}) outer {width}x{height}, client {client_width}x{client_height}, border {border_w}x{border_h} (logical {logical_width}x{logical_height}); cursor=({},{}); screen=({},{},{},{}); bottom_flush=true; topmost={always_on_top}; scale={scale}",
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

        // SetWindowPos(HWND_TOPMOST) does not reorder a window that is already
        // topmost, so it can stay behind other topmost windows (taskbar, our own
        // pins, other launchers). Explicitly move it to the top of the Z order.
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );

        // The activating bottom-edge click was delivered to whatever was under
        // the cursor (usually the taskbar/desktop), not to us, so the Windows
        // foreground lock can reject SetForegroundWindow. A harmless ALT tap
        // satisfies the lock (same trick GPUI's Window::activate uses) and
        // attaching to the foreground thread's input queue makes the call
        // reliable. The window still gets shown even if activation fails.
        keybd_event(VK_MENU.0 as u8, 0, Default::default(), 0);
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        let current_thread = GetCurrentThreadId();
        let mut attached_tid = 0u32;
        let foreground = GetForegroundWindow();
        if !foreground.0.is_null() && foreground != hwnd {
            let tid = GetWindowThreadProcessId(foreground, None);
            if tid != 0 && tid != current_thread {
                if AttachThreadInput(current_thread, tid, true).as_bool() {
                    attached_tid = tid;
                }
            }
        }
        let _ = BringWindowToTop(hwnd);
        if !SetForegroundWindow(hwnd).as_bool() {
            super::log::write("SetForegroundWindow failed (window still shown topmost)");
        }
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached_tid != 0 {
            let _ = AttachThreadInput(current_thread, attached_tid, false);
        }
    }
}

/// Re-asserts the popup's Z order without activating or moving it.
pub fn raise_popup(hwnd: HWND, always_on_top: bool) {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let after = if always_on_top { HWND_TOPMOST } else { HWND_TOP };
        let _ = SetWindowPos(
            hwnd,
            Some(after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if always_on_top {
            // Move to the top of the topmost band even if already topmost.
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Explorer's taskbar (and other topmost windows) can raise itself shortly after
/// the bottom-edge click that revealed the popup, covering it again. Re-assert
/// the popup for a short window after showing so it ends up on top.
pub fn schedule_popup_raise(hwnd: HWND, always_on_top: bool) {
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        for delay in [40u64, 120, 260, 480] {
            std::thread::sleep(Duration::from_millis(delay));
            raise_popup(HWND(raw as *mut c_void), always_on_top);
        }
    });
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
