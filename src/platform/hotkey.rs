//! Global hotkey registration for the screenshot editor and future modules.
//!
//! A hidden top-level window owns the hotkeys. RegisterHotKey MUST be called
//! from the thread that owns the window (Windows error 1408 otherwise), so all
//! registration happens inside the hotkey window's thread and `apply` posts a
//! private message to it. WM_HOTKEY is forwarded to the app through a channel.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;

use async_channel::Sender;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, RegisterClassW,
    TranslateMessage, WM_APP, WM_HOTKEY, WNDCLASSW, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::w;

pub const ID_SCREENSHOT: i32 = 1;
pub const ID_OCR: i32 = 2;
pub const ID_TRANSLATE: i32 = 3;
pub const ID_SELECTION_TRANSLATE: i32 = 4;

const WM_APPLY: u32 = WM_APP + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    Screenshot,
    Ocr,
    Translate,
    SelectionTranslate,
}

/// A binding: modifiers are raw HOT_KEY_MODIFIERS bits; key is a virtual key.
#[derive(Clone, Copy, Debug)]
pub struct HotkeyBinding {
    pub modifiers: u32,
    pub key: u32,
}

static SENDER: OnceLock<Sender<HotkeyEvent>> = OnceLock::new();
static HOTKEY_HWND: AtomicIsize = AtomicIsize::new(0);

/// Default screenshot binding: Ctrl+F1 (LumaShot's default).
pub fn default_binding() -> HotkeyBinding {
    HotkeyBinding {
        modifiers: MOD_CONTROL.0,
        key: 0x70, // VK_F1
    }
}

/// Parse a hotkey string such as "Ctrl+F1", "Ctrl+E", "Ctrl+Alt+S",
/// "Alt+Shift+A", "Win+R". Case-insensitive. Returns None if invalid.
pub fn parse_binding(text: &str) -> Option<HotkeyBinding> {
    let parts: Vec<&str> = text.split('+').map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { return None; }
    let mut modifiers = 0u32;
    let mut key_part = "";
    for part in &parts {
        let up = part.to_ascii_uppercase();
        match up.as_str() {
            "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL.0,
            "ALT" => modifiers |= MOD_ALT.0,
            "SHIFT" => modifiers |= MOD_SHIFT.0,
            "WIN" | "SUPER" | "META" => modifiers |= MOD_WIN.0,
            _ => {
                if !key_part.is_empty() { return None; } // more than one key
                key_part = part;
            }
        }
    }
    if key_part.is_empty() { return None; }
    let key = parse_key(key_part)?;
    Some(HotkeyBinding { modifiers, key })
}

/// Resolve the screenshot binding from config; fall back to default when invalid.
pub fn binding_from_config() -> HotkeyBinding {
    let text = crate::config::screenshot_hotkey();
    parse_binding(&text).unwrap_or_else(default_binding)
}

/// Format a binding back into a human-readable string.
pub fn format_binding(binding: &HotkeyBinding) -> String {
    let mut parts: Vec<String> = Vec::new();
    if binding.modifiers & MOD_CONTROL.0 != 0 { parts.push("Ctrl".to_string()); }
    if binding.modifiers & MOD_ALT.0 != 0 { parts.push("Alt".to_string()); }
    if binding.modifiers & MOD_SHIFT.0 != 0 { parts.push("Shift".to_string()); }
    if binding.modifiers & MOD_WIN.0 != 0 { parts.push("Win".to_string()); }
    parts.push(format_key(binding.key));
    parts.join("+")
}

fn parse_key(key: &str) -> Option<u32> {
    let up = key.to_ascii_uppercase();
    if let Some(n) = up.strip_prefix('F') {
        if let Ok(v) = n.parse::<u32>() {
            if (1..=24).contains(&v) { return Some(0x6F + v); } // VK_F1=0x70
        }
    }
    if up.len() == 1 {
        let c = up.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() { return Some(c as u32); }
    }
    let named: &[(&str, u32)] = &[
        ("SPACE", 0x20), ("ENTER", 0x0D), ("TAB", 0x09), ("ESC", 0x1B),
        ("INSERT", 0x2D), ("DELETE", 0x2E), ("HOME", 0x24), ("END", 0x23),
        ("PAGEUP", 0x21), ("PAGEDOWN", 0x22),
        ("UP", 0x26), ("DOWN", 0x28), ("LEFT", 0x25), ("RIGHT", 0x27),
    ];
    named.iter().find(|(n, _)| *n == up).map(|(_, v)| *v)
}

fn format_key(key: u32) -> String {
    if (0x70..=0x87).contains(&key) { return format!("F{}", key - 0x6F); }
    match key {
        0x20 => "Space".into(), 0x0D => "Enter".into(), 0x09 => "Tab".into(),
        0x1B => "Esc".into(), 0x2D => "Insert".into(), 0x2E => "Delete".into(),
        0x24 => "Home".into(), 0x23 => "End".into(), 0x21 => "PageUp".into(),
        0x22 => "PageDown".into(), 0x26 => "Up".into(), 0x28 => "Down".into(),
        0x25 => "Left".into(), 0x27 => "Right".into(),
        k if (b'A' as u32..=b'Z' as u32).contains(&k)
          || (b'0' as u32..=b'9' as u32).contains(&k) => (k as u8 as char).to_string(),
        k => format!("VK{k}"),
    }
}

pub fn start(sender: Sender<HotkeyEvent>) {
    if SENDER.set(sender).is_err() {
        return;
    }
    std::thread::spawn(|| unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => HINSTANCE(h.0),
            Err(_) => return,
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance,
            lpszClassName: w!("claunch2Hotkey"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            crate::platform::log::write("hotkey: RegisterClassW failed");
            return;
        }
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("claunch2Hotkey"), w!("claunch2Hotkey"),
            WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(hinstance), None,
        ) else {
            crate::platform::log::write("hotkey: CreateWindowExW failed");
            return;
        };
        HOTKEY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        crate::platform::log::write("hotkey: window thread started");

        // Register defaults here, on the owning thread.
        register_on_thread(&[Some(binding_from_config()), None, None, None]);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

unsafe fn register_on_thread(bindings: &[Option<HotkeyBinding>; 4]) -> bool {
    let raw = HOTKEY_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    let ids = [ID_SCREENSHOT, ID_OCR, ID_TRANSLATE, ID_SELECTION_TRANSLATE];
    for &id in &ids {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
    let mut registered = Vec::new();
    for (binding, &id) in bindings.iter().zip(ids.iter()) {
        if let Some(b) = binding {
            match RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(b.modifiers), b.key) {
                Ok(()) => registered.push(id),
                Err(err) => {
                    for &rid in &registered {
                        let _ = UnregisterHotKey(Some(hwnd), rid);
                    }
                    crate::platform::log::write(&format!(
                        "hotkey: RegisterHotKey id={id} failed: {err:?}"
                    ));
                    return false;
                }
            }
        }
    }
    crate::platform::log::write(&format!(
        "hotkey: registered {} bindings",
        registered.len()
    ));
    true
}

/// Ask the hotkey thread to (re)register bindings. Returns false if the
/// window is not ready yet.
pub fn apply(bindings: &[Option<HotkeyBinding>; 4]) -> bool {
    let raw = HOTKEY_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return false;
    }
    unsafe {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // Box the bindings and pass the pointer through the message. The
        // hotkey thread frees it after registering.
        let boxed = Box::new(*bindings);
        let ptr = Box::into_raw(boxed) as usize;
        let _ = PostMessageW(Some(hwnd), WM_APPLY, WPARAM(ptr), LPARAM(0));
    }
    true
}

/// Kept for callers that expect an explicit defaults call; registration now
/// happens in the hotkey thread at startup, so this is a no-op success.
pub fn register_defaults() -> bool {
    true
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if let Some(sender) = SENDER.get() {
                let event = match wparam.0 as i32 {
                    ID_SCREENSHOT => Some(HotkeyEvent::Screenshot),
                    ID_OCR => Some(HotkeyEvent::Ocr),
                    ID_TRANSLATE => Some(HotkeyEvent::Translate),
                    ID_SELECTION_TRANSLATE => Some(HotkeyEvent::SelectionTranslate),
                    _ => None,
                };
                if let Some(event) = event {
                    let _ = sender.try_send(event);
                }
            }
            LRESULT(0)
        }
        WM_APPLY => {
            let ptr = wparam.0 as *mut [Option<HotkeyBinding>; 4];
            if !ptr.is_null() {
                let bindings = Box::from_raw(ptr);
                register_on_thread(&bindings);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
