#![allow(unsafe_op_in_unsafe_fn)]

//! Clipboard history backend: SQLite storage, clipboard listener and Win+V hook.

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use rusqlite::{Connection, params};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, GetKeyState, ToUnicodeEx, VK_BACK, VK_CAPITAL,
    VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN,
    VK_RIGHT, VK_RWIN, VK_SHIFT, keybd_event, KEYEVENTF_KEYUP,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowThreadProcessId, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PostQuitMessage,
    RegisterClassW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_CLIPBOARDUPDATE,
    WM_DESTROY, WM_KEYDOWN, WM_SYSKEYDOWN, WNDCLASSW,
};
use windows::core::w;

#[derive(Clone, Debug)]
pub struct ClipboardEntry {
    pub id: i64,
    pub kind: i32, // 0 = text, 1 = file list
    pub text: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub enum SearchCommand {
    Insert(String),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    SelectAll,
    Escape,
}

#[derive(Clone, Debug)]
pub enum ClipboardEvent {
    /// History was updated; an open panel should reload its list.
    Changed,
    Show,
    Search(SearchCommand),
}

static SENDER: OnceLock<async_channel::Sender<ClipboardEvent>> = OnceLock::new();
static PASTE_FOREGROUND: AtomicIsize = AtomicIsize::new(0);
static PASTE_FOCUS: AtomicIsize = AtomicIsize::new(0);
static PASTE_THREAD: AtomicU32 = AtomicU32::new(0);
static PASTE_ACTIVE: AtomicIsize = AtomicIsize::new(0);
static PASTE_CARET_X: AtomicIsize = AtomicIsize::new(0);
static PASTE_CARET_Y: AtomicIsize = AtomicIsize::new(0);
static PASTE_CARET_VALID: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(true);
/// Set when Win+V arrives while a temporary find/search window is active.
/// In that case the native chord is consumed but our clipboard history is not
/// opened, so the external search box keeps its focus and stays open.
static SUPPRESS_ONCE: AtomicBool = AtomicBool::new(false);
static LAST_SEQ: AtomicU32 = AtomicU32::new(0);
static LIMIT: AtomicUsize = AtomicUsize::new(100);
/// HWND of the visible Win+V clipboard panel. While non-zero, the low-level
/// keyboard hook forwards keys to this window without activating it, so the
/// original target window remains active (Ozone's find popup stays open).
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn note_panel_hwnd(hwnd_bits: isize) {
    PANEL_HWND.store(hwnd_bits, Ordering::Relaxed);
    crate::platform::log::write(&format!("clipboard: search keyboard capture armed hwnd={hwnd_bits}"));
}

pub fn clear_panel_hwnd() {
    if PANEL_HWND.swap(0, Ordering::Relaxed) != 0 {
        crate::platform::log::write("clipboard: search keyboard capture disarmed");
    }
}

unsafe fn forward_search_key(key: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    if !down {
        return true;
    }
    let vk = key.vkCode;
    let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
    let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
    let win = (GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0
        || (GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0;

    let command = if vk == VK_BACK.0 as u32 {
        Some(SearchCommand::Backspace)
    } else if vk == VK_DELETE.0 as u32 {
        Some(SearchCommand::Delete)
    } else if vk == VK_LEFT.0 as u32 {
        Some(SearchCommand::Left)
    } else if vk == VK_RIGHT.0 as u32 {
        Some(SearchCommand::Right)
    } else if vk == VK_HOME.0 as u32 {
        Some(SearchCommand::Home)
    } else if vk == VK_END.0 as u32 {
        Some(SearchCommand::End)
    } else if vk == VK_ESCAPE.0 as u32 {
        Some(SearchCommand::Escape)
    } else if vk == VK_RETURN.0 as u32 {
        None
    } else if ctrl && vk == 'A' as u32 {
        Some(SearchCommand::SelectAll)
    } else {
        None
    };

    if let Some(command) = command {
        if let Some(sender) = SENDER.get() {
            let _ = sender.try_send(ClipboardEvent::Search(command));
        }
        return true;
    }

    // Modifier-only keys and modified chords should not insert text.
    if ctrl || alt || win
        || matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0x14 | 0x90 | 0x91)
    {
        return true;
    }

    let mut keyboard_state = [0u8; 256];
    let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
    if shift {
        keyboard_state[VK_SHIFT.0 as usize] = 0x80;
    }
    if (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 {
        keyboard_state[VK_CAPITAL.0 as usize] = 0x01;
    }
    let foreground = GetForegroundWindow();
    let thread = if foreground.0.is_null() {
        0
    } else {
        GetWindowThreadProcessId(foreground, None)
    };
    let layout = GetKeyboardLayout(thread);
    let mut buffer = [0u16; 8];
    let count = ToUnicodeEx(
        vk,
        key.scanCode,
        &keyboard_state,
        &mut buffer,
        0,
        Some(layout),
    );
    if count > 0 {
        let text = String::from_utf16_lossy(&buffer[..count as usize]);
        if let Some(sender) = SENDER.get() {
            let _ = sender.try_send(ClipboardEvent::Search(SearchCommand::Insert(text)));
        }
    }
    true
}

/// Consumes the one-shot suppression flag from the UI event loop.
pub fn consume_suppressed_hotkey() -> bool {
    SUPPRESS_ONCE.swap(false, Ordering::Relaxed)
}

pub fn configure(enabled: bool, persist: bool, limit: usize) {
    ENABLED.store(enabled, Ordering::Relaxed);
    SUPPRESS_ONCE.store(false, Ordering::Relaxed);
    LIMIT.store(limit, Ordering::Relaxed);
    if let Err(err) = init_db(persist) {
        crate::platform::log::write(&format!("clipboard: init db failed: {err}"));
    }
    crate::platform::log::write(&format!(
        "clipboard: configured enabled={enabled} persist={persist} db={}",
        db_path().display()
    ));
}

pub fn remember_paste_target(target: crate::platform::win::PasteTarget) {
    PASTE_FOREGROUND.store(target.foreground, Ordering::Relaxed);
    PASTE_FOCUS.store(target.focus, Ordering::Relaxed);
    PASTE_THREAD.store(target.thread, Ordering::Relaxed);
    PASTE_ACTIVE.store(target.active, Ordering::Relaxed);
    PASTE_CARET_X.store(target.caret_x as isize, Ordering::Relaxed);
    PASTE_CARET_Y.store(target.caret_y as isize, Ordering::Relaxed);
    PASTE_CARET_VALID.store(target.caret_valid, Ordering::Relaxed);
    crate::platform::log::write(&format!(
        "clipboard: remembered paste target foreground={} focus={} active={} thread={} caret=({},{}) valid={}",
        target.foreground, target.focus, target.active, target.thread,
        target.caret_x, target.caret_y, target.caret_valid
    ));
}

pub fn paste_to_target() {
    let foreground = PASTE_FOREGROUND.load(Ordering::Relaxed);
    let focus = PASTE_FOCUS.load(Ordering::Relaxed);
    let thread = PASTE_THREAD.load(Ordering::Relaxed);
    let active = PASTE_ACTIVE.load(Ordering::Relaxed);
    let caret_x = PASTE_CARET_X.load(Ordering::Relaxed) as i32;
    let caret_y = PASTE_CARET_Y.load(Ordering::Relaxed) as i32;
    let caret_valid = PASTE_CARET_VALID.load(Ordering::Relaxed);
    if foreground == 0 {
        crate::platform::log::write("clipboard: no remembered paste target; only clipboard was updated");
        return;
    }
    crate::platform::win::paste_into_target(crate::platform::win::PasteTarget {
        foreground,
        focus,
        active,
        thread,
        caret_x,
        caret_y,
        caret_valid,
    });
}

pub fn spawn(sender: async_channel::Sender<ClipboardEvent>) {
    if SENDER.set(sender).is_err() {
        return;
    }
    spawn_clipboard_listener();
    spawn_win_v_hook();
}

pub fn db_path_for_ui() -> std::path::PathBuf {
    db_path()
}

fn db_path() -> std::path::PathBuf {
    crate::config::config_dir().join("clipboard.db")
}

fn open_db() -> rusqlite::Result<Connection> {
    let db = Connection::open(db_path())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            digest TEXT NOT NULL UNIQUE,
            kind INTEGER NOT NULL,
            text TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS history_time ON history(created_at DESC);",
    )?;
    Ok(db)
}

fn init_db(persist: bool) -> rusqlite::Result<()> {
    let db = open_db()?;
    if !persist {
        db.execute_batch("DELETE FROM history;")?;
    }
    Ok(())
}

pub fn add_entry(kind: i32, text: &str, limit: usize) {
    if !ENABLED.load(Ordering::Relaxed) || text.trim().is_empty() {
        return;
    }
    let digest = digest(kind, text);
    let now = unix_seconds();
    if let Err(err) = open_db().and_then(|db| {
        db.execute(
            "INSERT INTO history(digest, kind, text, created_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(digest) DO UPDATE SET created_at=excluded.created_at, text=excluded.text;",
            params![digest, kind, text, now],
        )?;
        crate::platform::log::write(&format!(
            "clipboard: saved kind={kind} len={} digest={digest}",
            text.len()
        ));
        db.execute(
            "DELETE FROM history WHERE id IN (
                SELECT id FROM history ORDER BY created_at DESC LIMIT -1 OFFSET ?1
             );",
            params![limit as i64],
        )?;
        Ok(())
    }) {
        crate::platform::log::write(&format!("clipboard: save failed: {err}"));
    }
}

pub fn load_entries(limit: usize) -> Vec<ClipboardEntry> {
    let Ok(db) = open_db() else {
        return Vec::new();
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT id, kind, text, created_at FROM history ORDER BY created_at DESC, id DESC LIMIT ?1",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![limit as i64], |row| {
        Ok(ClipboardEntry {
            id: row.get(0)?,
            kind: row.get(1)?,
            text: row.get(2)?,
            created_at: row.get(3)?,
        })
    }) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok).collect()
}

pub fn clear() {
    if let Err(err) = open_db().and_then(|db| {
        db.execute_batch("DELETE FROM history;")?;
        Ok(())
    }) {
        crate::platform::log::write(&format!("clipboard: clear failed: {err}"));
    }
}

pub fn set_clipboard_text(text: &str) -> bool {
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = windows::Win32::System::DataExchange::EmptyClipboard();
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * 2;
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(mem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        let _ = GlobalUnlock(mem);
        let ok = windows::Win32::System::DataExchange::SetClipboardData(
            CF_UNICODETEXT.0 as u32,
            Some(HANDLE(mem.0)),
        )
        .is_ok();
        let _ = CloseClipboard();
        ok
    }
}

/// Normalizes clipboard text for duplicate detection.
///
/// Clipboard copies from editors often differ only by CRLF vs LF or by trailing
/// tabs/spaces at the end of lines. Those are the same logical content to the
/// user, so they should not create separate history entries.
fn normalize_for_digest(text: &str) -> String {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = unified
        .split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect();
    lines.join("\n").trim().to_string()
}

fn digest(kind: i32, text: &str) -> String {
    let normalized = if kind == 0 { normalize_for_digest(text) } else { text.to_string() };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    kind.hash(&mut hasher);
    normalized.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn spawn_clipboard_listener() {
    std::thread::spawn(|| unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(handle) => HINSTANCE(handle.0),
            Err(_) => return,
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(clipboard_proc),
            hInstance: hinstance,
            lpszClassName: w!("claunch2ClipboardListener"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = match CreateWindowExW(
            Default::default(),
            w!("claunch2ClipboardListener"),
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return,
        };
        if AddClipboardFormatListener(hwnd).is_err() {
            crate::platform::log::write("clipboard: AddClipboardFormatListener failed");
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = DispatchMessageW(&msg);
        }
        let _ = RemoveClipboardFormatListener(hwnd);
    });
}

unsafe extern "system" fn clipboard_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            let sequence = GetClipboardSequenceNumber();
            if sequence == LAST_SEQ.load(Ordering::Relaxed) {
                return LRESULT(0);
            }
            LAST_SEQ.store(sequence, Ordering::Relaxed);
            if ENABLED.load(Ordering::Relaxed)
                && let Some((kind, text)) = read_clipboard()
            {
                // Write immediately on the listener thread. Going through the
                // UI channel made fast successive copies arrive late or appear
                // all at once when the panel was opened.
                add_entry(kind, &text, LIMIT.load(Ordering::Relaxed));
                if let Some(sender) = SENDER.get() {
                    let _ = sender.try_send(ClipboardEvent::Changed);
                }
            } else {
                crate::platform::log::write(&format!(
                    "clipboard: update seq={sequence} produced no readable text/files"
                ));
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = RemoveClipboardFormatListener(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn read_clipboard() -> Option<(i32, String)> {
    unsafe {
        let mut opened = false;
        for attempt in 0..6 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            crate::platform::log::write(&format!(
                "clipboard: OpenClipboard failed (attempt {}), retrying",
                attempt + 1
            ));
            std::thread::sleep(std::time::Duration::from_millis(15 * (attempt + 1)));
        }
        if !opened {
            return None;
        }
        let text = if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            GetClipboardData(CF_UNICODETEXT.0 as u32)
                .ok()
                .and_then(|handle| read_unicode(handle))
                .filter(|text| !text.is_empty())
        } else {
            None
        };
        let result = if let Some(text) = text {
            Some((0, text))
        } else if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
            GetClipboardData(CF_HDROP.0 as u32)
                .ok()
                .and_then(|handle| read_file_list(handle))
                .filter(|text| !text.is_empty())
                .map(|text| (1, text))
        } else {
            None
        };
        let _ = CloseClipboard();
        result
    }
}

unsafe fn read_unicode(handle: HANDLE) -> Option<String> {
    let global = HGLOBAL(handle.0);
    let ptr = GlobalLock(global) as *const u16;
    if ptr.is_null() {
        let _ = GlobalUnlock(global);
        return None;
    }
    let mut units = Vec::new();
    let mut index = 0usize;
    while index < 4_000_000 {
        let unit = *ptr.add(index);
        if unit == 0 {
            break;
        }
        units.push(unit);
        index += 1;
    }
    let _ = GlobalUnlock(global);
    let text = String::from_utf16_lossy(&units).trim().to_string();
    (!text.is_empty()).then_some(text)
}

unsafe fn read_file_list(handle: HANDLE) -> Option<String> {
    let hdrop = HDROP(handle.0);
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None) as usize;
    if count == 0 || count > 256 {
        return None;
    }
    let mut paths = Vec::new();
    for index in 0..count {
        let len = DragQueryFileW(hdrop, index as u32, None) as usize;
        if len == 0 || len > 32768 {
            continue;
        }
        let mut buf = vec![0u16; len + 1];
        DragQueryFileW(hdrop, index as u32, Some(&mut buf));
        paths.push(String::from_utf16_lossy(&buf[..len]));
    }
    (!paths.is_empty()).then(|| paths.join("\n"))
}

// Win+V low-level keyboard hook. The callback only touches atomics and a
// non-blocking channel; UI work happens on the app thread.
fn spawn_win_v_hook() {
    std::thread::spawn(|| unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(handle) => handle,
            Err(_) => return,
        };
        let hook = match SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(win_v_proc),
            Some(HINSTANCE(hinstance.0)),
            0,
        ) {
            Ok(hook) => hook,
            Err(err) => {
                crate::platform::log::write(&format!("clipboard: Win+V hook failed: {err:?}"));
                return;
            }
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
    });
}

struct Chord {
    held: bool,
}

unsafe extern "system" fn win_v_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let key = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    if key.flags.contains(LLKHF_INJECTED) {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);

    if key.vkCode == 'V' as u32 {
        let allowed = ENABLED.load(Ordering::Relaxed);
        static CHORD: std::sync::Mutex<Chord> = std::sync::Mutex::new(Chord { held: false });
        let Ok(mut chord) = CHORD.lock() else {
            return CallNextHookEx(None, code, wparam, lparam);
        };
        if chord.held {
            if !down {
                chord.held = false;
                SUPPRESS_ONCE.store(false, Ordering::Relaxed);
            }
            return LRESULT(1);
        }
        let win = ((GetAsyncKeyState(VK_LWIN.0 as i32) as u16
                | GetAsyncKeyState(VK_RWIN.0 as i32) as u16)
                & 0x8000)
            != 0;
        let other = ((GetAsyncKeyState(VK_CONTROL.0 as i32) as u16
                | GetAsyncKeyState(VK_MENU.0 as i32) as u16
                | GetAsyncKeyState(VK_SHIFT.0 as i32) as u16)
                & 0x8000)
            != 0;
        if down && win && !other && allowed {
            chord.held = true;
            if let Some(target) = crate::platform::win::capture_paste_target() {
                remember_paste_target(target);
            } else if !crate::platform::win::foreground_is_self() {
                PASTE_FOREGROUND.store(0, Ordering::Relaxed);
                PASTE_FOCUS.store(0, Ordering::Relaxed);
                PASTE_THREAD.store(0, Ordering::Relaxed);
                PASTE_ACTIVE.store(0, Ordering::Relaxed);
                PASTE_CARET_VALID.store(false, Ordering::Relaxed);
            }
            keybd_event(0xE8, 0, Default::default(), 0);
            keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
            if let Some(sender) = SENDER.get() {
                let _ = sender.try_send(ClipboardEvent::Show);
            }
            return LRESULT(1);
        }
    }

    if PANEL_HWND.load(Ordering::Relaxed) != 0 {
        forward_search_key(key, down);
        return LRESULT(1);
    }

    CallNextHookEx(None, code, wparam, lparam)
}
