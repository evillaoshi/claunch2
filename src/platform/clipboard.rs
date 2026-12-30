#![allow(unsafe_op_in_unsafe_fn)]

//! Clipboard history backend: SQLite storage, clipboard listener and Win+V hook.
//!
//! The Win32 capture/write hardening (thread-local clipboard owner window,
//! retry backoff, internal-write suppression, bounded text reads, file drop
//! writing, sensitive masking hooks) follows patterns from CopyBox (MIT).

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, GetKeyState, ToUnicodeEx, VK_BACK, VK_CAPITAL,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT, VK_LBUTTON,
    VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_UP, keybd_event, KEYEVENTF_KEYUP,
};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowRect, GetWindowThreadProcessId, HWND_MESSAGE,
    IsWindow, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PostQuitMessage, RegisterClassW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_CLIPBOARDUPDATE, WM_DESTROY, WM_KEYDOWN, WM_SYSKEYDOWN, WNDCLASSW,
};
use windows::core::w;

use crate::platform::clipboard_sensitive;

pub const MAX_CAPTURE_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_LIST_COUNT: usize = 1024;
const PASSWORD_MANAGERS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "keepassxc",
    "lastpass",
    "dashlane",
    "enpass",
    "roboform",
    "nordpass",
    "proton pass",
];

#[derive(Clone, Debug)]
pub struct ClipboardEntry {
    pub id: i64,
    pub kind: i32, // 0 = text, 1 = file list
    pub text: String,
    pub created_at: i64,
    pub source_app: String,
    pub source_process: String,
    pub pinned: bool,
    pub note: String,
    /// Unix seconds; 0 = never expires (burn-after-reading).
    pub expires_at: i64,
    pub sensitive: bool,
}

#[derive(Clone, Debug)]
pub struct DeletedEntry {
    pub kind: i32,
    pub text: String,
    pub created_at: i64,
    pub source_app: String,
    pub source_process: String,
    pub pinned: bool,
    pub note: String,
    pub expires_at: i64,
    pub sensitive: bool,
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
    Up,
    Down,
    Enter,
    ShiftEnter,
    Undo,
    EditNote,
    QuickPaste(usize),
}

#[derive(Clone, Debug)]
pub enum ClipboardEvent {
    /// History was updated; an open panel should reload its list.
    Changed,
    Show,
    Hide,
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
static PAUSED: AtomicBool = AtomicBool::new(false);
static IGNORE_PASSWORD_MANAGERS: AtomicBool = AtomicBool::new(true);
static SENSITIVE_MASK: AtomicBool = AtomicBool::new(true);
static BURN_MINUTES: AtomicU64 = AtomicU64::new(5);
static BLACKLIST: Mutex<Vec<String>> = Mutex::new(Vec::new());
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
/// Monotonic internal-write suppression deadline (ms since process epoch).
static SUPPRESS_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

struct DbState {
    conn: Connection,
    persist: bool,
}
static DB: Mutex<Option<DbState>> = Mutex::new(None);

fn now_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Suppress clipboard capture for `ms` milliseconds while we write internally
/// (history paste/copy, screenshot copy). Prevents feedback loops and history
/// pollution.
pub fn suppress_internal(ms: u64) {
    let deadline = now_ms().saturating_add(ms);
    SUPPRESS_UNTIL_MS.fetch_max(deadline, Ordering::SeqCst);
}

pub fn is_suppressed() -> bool {
    now_ms() < SUPPRESS_UNTIL_MS.load(Ordering::SeqCst)
}

thread_local! {
    static CLIPBOARD_OWNER: RefCell<Option<HWND>> = const { RefCell::new(None) };
}

/// Lightweight thread-local `HWND_MESSAGE` owner window for `OpenClipboard`.
/// Passing NULL to OpenClipboard followed by EmptyClipboard makes subsequent
/// SetClipboardData calls intermittently fail with ERROR_CLIPBOARD_NOT_OPEN
/// (1418), especially when writing multiple formats or listeners are active.
pub fn thread_clipboard_owner_hwnd() -> HWND {
    CLIPBOARD_OWNER.with(|cell| {
        let mut guard = cell.borrow_mut();
        let valid = guard.is_some_and(|h| unsafe { IsWindow(Some(h)).as_bool() });
        if !valid {
            if let Ok(hwnd) = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            } {
                *guard = Some(hwnd);
            }
        }
        guard.unwrap_or_default()
    })
}

/// Open the clipboard with the CopyBox-style retry/backoff sequence.
pub fn open_clipboard_retry(owner: Option<HWND>) -> bool {
    const BACKOFF_MS: [u64; 10] = [2, 4, 6, 8, 12, 16, 16, 20, 20, 24];
    let hwnd = owner.unwrap_or_else(thread_clipboard_owner_hwnd);
    for delay in BACKOFF_MS {
        let opened = unsafe {
            if hwnd.0.is_null() {
                OpenClipboard(None)
            } else {
                OpenClipboard(Some(hwnd))
            }
        };
        if opened.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(delay));
    }
    false
}

fn parse_blacklist(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in raw.split([',', ';', '，', '；', '\r', '\n']) {
        let mut name = token.trim().to_ascii_lowercase();
        if let Some(stripped) = name.strip_suffix(".exe") {
            name = stripped.to_string();
        }
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn is_process_blacklisted(proc_name: &str) -> bool {
    let lower = proc_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if IGNORE_PASSWORD_MANAGERS.load(Ordering::Relaxed)
        && PASSWORD_MANAGERS.iter().any(|p| *p == stem)
    {
        return true;
    }
    if let Ok(list) = BLACKLIST.lock() {
        if list.iter().any(|p| p == stem) {
            return true;
        }
    }
    false
}

pub fn configure(config: &crate::config::AppConfig) {
    ENABLED.store(config.clipboard_enabled, Ordering::Relaxed);
    PAUSED.store(config.clipboard_paused, Ordering::Relaxed);
    IGNORE_PASSWORD_MANAGERS.store(config.clipboard_ignore_password_managers, Ordering::Relaxed);
    if let Ok(mut list) = BLACKLIST.lock() {
        *list = parse_blacklist(&config.clipboard_blacklist);
    }
    SENSITIVE_MASK.store(config.clipboard_sensitive_mask, Ordering::Relaxed);
    BURN_MINUTES.store(config.clipboard_burn_minutes as u64, Ordering::Relaxed);
    SUPPRESS_ONCE.store(false, Ordering::Relaxed);
    LIMIT.store(config.clipboard_max_entries, Ordering::Relaxed);
    if let Err(err) = init_db(config.clipboard_persist) {
        crate::platform::log::write(&format!("clipboard: init db failed: {err}"));
    }
    crate::platform::log::write(&format!(
        "clipboard: configured enabled={} paused={} persist={} limit={} ignore_pw={} mask={} burn={}m blacklist={} db={}",
        config.clipboard_enabled,
        config.clipboard_paused,
        config.clipboard_persist,
        config.clipboard_max_entries,
        config.clipboard_ignore_password_managers,
        config.clipboard_sensitive_mask,
        config.clipboard_burn_minutes,
        BLACKLIST.lock().map(|v| v.len()).unwrap_or(0),
        db_path().display()
    ));
}

pub fn sensitive_mask_enabled() -> bool {
    SENSITIVE_MASK.load(Ordering::Relaxed)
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

/// Reconstruct the paste target remembered when Win+V was pressed.
pub fn remembered_paste_target() -> Option<crate::platform::win::PasteTarget> {
    let foreground = PASTE_FOREGROUND.load(Ordering::Relaxed);
    if foreground == 0 {
        return None;
    }
    Some(crate::platform::win::PasteTarget {
        foreground,
        focus: PASTE_FOCUS.load(Ordering::Relaxed),
        active: PASTE_ACTIVE.load(Ordering::Relaxed),
        thread: PASTE_THREAD.load(Ordering::Relaxed),
        caret_x: PASTE_CARET_X.load(Ordering::Relaxed) as i32,
        caret_y: PASTE_CARET_Y.load(Ordering::Relaxed) as i32,
        caret_valid: PASTE_CARET_VALID.load(Ordering::Relaxed),
    })
}

pub fn note_panel_hwnd(hwnd_bits: isize) {
    PANEL_HWND.store(hwnd_bits, Ordering::Relaxed);
    crate::platform::log::write(&format!("clipboard: search keyboard capture armed hwnd={hwnd_bits}"));
}

pub fn clear_panel_hwnd() {
    if PANEL_HWND.swap(0, Ordering::Relaxed) != 0 {
        crate::platform::log::write("clipboard: search keyboard capture disarmed");
    }
}

pub fn spawn(sender: async_channel::Sender<ClipboardEvent>) {
    if SENDER.set(sender).is_err() {
        return;
    }
    spawn_clipboard_listener();
    spawn_win_v_hook();
    spawn_outside_watchdog();
    spawn_expiry_timer();
}

pub fn db_path_for_ui() -> PathBuf {
    db_path()
}

fn db_path() -> PathBuf {
    crate::config::config_dir().join("clipboard.db")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn normalize_for_digest(text: &str) -> String {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = unified
        .split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect();
    lines.join("\n").trim().to_string()
}

fn digest(kind: i32, text: &str) -> String {
    if kind == 0 {
        sha256_hex(normalize_for_digest(text).as_bytes())
    } else {
        sha256_hex(text.as_bytes())
    }
}

fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn column_names(conn: &Connection, table: &str) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) {
            for name in rows.flatten() {
                names.push(name);
            }
        }
    }
    names
}

fn ensure_schema(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            digest TEXT NOT NULL UNIQUE,
            kind INTEGER NOT NULL,
            text TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            source_app TEXT NOT NULL DEFAULT '',
            source_process TEXT NOT NULL DEFAULT '',
            pinned INTEGER NOT NULL DEFAULT 0,
            note TEXT NOT NULL DEFAULT '',
            expires_at INTEGER NOT NULL DEFAULT 0,
            sensitive INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS history_time ON history(created_at DESC);",
    )?;
    let existing = column_names(conn, "history");
    let wanted: [(&str, &str); 7] = [
        ("source_app", "TEXT NOT NULL DEFAULT ''"),
        ("source_process", "TEXT NOT NULL DEFAULT ''"),
        ("pinned", "INTEGER NOT NULL DEFAULT 0"),
        ("note", "TEXT NOT NULL DEFAULT ''"),
        ("expires_at", "INTEGER NOT NULL DEFAULT 0"),
        ("sensitive", "INTEGER NOT NULL DEFAULT 0"),
        ("digest", "TEXT NOT NULL DEFAULT ''"),
    ];
    for (name, def) in wanted {
        if !existing.iter().any(|c| c == name) {
            conn.execute_batch(&format!("ALTER TABLE history ADD COLUMN {name} {def};"))?;
        }
    }
    // Migrate legacy 16-hex DefaultHasher digests to SHA-256 so duplicates
    // keep deduplicating consistently.
    let old_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM history WHERE length(digest) != 64", [], |r| r.get(0))
        .unwrap_or(0);
    if old_count > 0 {
        #[derive(Clone)]
        struct Row {
            digest: String,
            kind: i32,
            text: String,
            created_at: i64,
            source_app: String,
            source_process: String,
            pinned: i32,
            note: String,
            expires_at: i64,
            sensitive: i32,
        }
        let mut rows = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT digest,kind,text,created_at,source_app,source_process,pinned,note,expires_at,sensitive
                 FROM history ORDER BY created_at DESC, id DESC",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok(Row {
                    digest: r.get(0)?,
                    kind: r.get(1)?,
                    text: r.get(2)?,
                    created_at: r.get(3)?,
                    source_app: r.get(4)?,
                    source_process: r.get(5)?,
                    pinned: r.get(6)?,
                    note: r.get(7)?,
                    expires_at: r.get(8)?,
                    sensitive: r.get(9)?,
                })
            })?;
            for row in mapped.flatten() {
                rows.push(row);
            }
        }
        let tx = conn.transaction()?;
        tx.execute_batch("DELETE FROM history;")?;
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            let new_digest = digest(row.kind, &row.text);
            if !seen.insert(new_digest.clone()) {
                continue;
            }
            tx.execute(
                "INSERT INTO history(digest,kind,text,created_at,source_app,source_process,pinned,note,expires_at,sensitive)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    new_digest,
                    row.kind,
                    row.text,
                    row.created_at,
                    row.source_app,
                    row.source_process,
                    row.pinned,
                    row.note,
                    row.expires_at,
                    row.sensitive
                ],
            )?;
        }
        tx.commit()?;
    }
    let _ = conn.pragma_update(None, "user_version", 2);
    Ok(())
}

fn remove_disk_db() {
    let path = db_path();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let p = if suffix.is_empty() {
            path.clone()
        } else {
            PathBuf::from(format!("{}{}", path.display(), suffix))
        };
        let _ = std::fs::remove_file(p);
    }
}

fn init_db(persist: bool) -> rusqlite::Result<()> {
    let mut guard = DB.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = guard.as_ref() {
        if state.persist == persist {
            return Ok(());
        }
    }
    *guard = None;
    if !persist {
        // True privacy mode: in-memory only, remove any stale on-disk history.
        remove_disk_db();
    }
    let conn = if persist {
        let conn = Connection::open(db_path())?;
        let _ = conn.busy_timeout(Duration::from_millis(3000));
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        conn
    } else {
        let conn = Connection::open_in_memory()?;
        let _ = conn.busy_timeout(Duration::from_millis(3000));
        conn
    };
    let mut conn = conn;
    ensure_schema(&mut conn)?;
    *guard = Some(DbState { conn, persist });
    Ok(())
}

fn with_db<T>(f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
    let guard = DB.lock().ok()?;
    let state = guard.as_ref()?;
    match f(&state.conn) {
        Ok(v) => Some(v),
        Err(err) => {
            crate::platform::log::write(&format!("clipboard: db error: {err}"));
            None
        }
    }
}

fn purge_expired_locked(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM history WHERE expires_at > 0 AND expires_at <= ?1 AND pinned = 0",
        params![now],
    )
}

pub fn purge_expired() -> usize {
    let now = unix_seconds();
    with_db(|conn| {
        let removed = purge_expired_locked(conn, now)?;
        Ok(removed)
    })
    .unwrap_or(0)
}

fn prune_locked(conn: &Connection, limit: usize) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM history WHERE pinned = 0 AND id NOT IN (
            SELECT id FROM history WHERE pinned = 0 ORDER BY created_at DESC, id DESC LIMIT ?1
         );",
        params![limit as i64],
    )?;
    Ok(())
}

struct NewCapture {
    kind: i32,
    text: String,
    source_app: String,
    source_process: String,
    sensitive: bool,
    expires_at: i64,
}

fn add_entry_capture(entry: NewCapture, limit: usize) {
    let digest = digest(entry.kind, &entry.text);
    let now = unix_seconds();
    let saved = with_db(|conn| {
        let _ = purge_expired_locked(conn, now);
        conn.execute(
            "INSERT INTO history(digest,kind,text,created_at,source_app,source_process,pinned,note,expires_at,sensitive)
             VALUES(?1,?2,?3,?4,?5,?6,0,'',?7,?8)
             ON CONFLICT(digest) DO UPDATE SET
                created_at=excluded.created_at,
                text=excluded.text,
                kind=excluded.kind,
                source_app=excluded.source_app,
                source_process=excluded.source_process,
                sensitive=excluded.sensitive,
                expires_at=CASE WHEN history.pinned=1 THEN history.expires_at ELSE excluded.expires_at END",
            params![
                digest,
                entry.kind,
                entry.text,
                now,
                entry.source_app,
                entry.source_process,
                entry.expires_at,
                if entry.sensitive { 1i32 } else { 0i32 }
            ],
        )?;
        prune_locked(conn, limit)?;
        Ok(())
    });
    if saved.is_some() {
        crate::platform::log::write(&format!(
            "clipboard: saved kind={} len={} digest={} sensitive={} expires_at={}",
            entry.kind,
            entry.text.len(),
            digest,
            entry.sensitive,
            entry.expires_at
        ));
    }
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipboardEntry> {
    Ok(ClipboardEntry {
        id: row.get(0)?,
        kind: row.get(1)?,
        text: row.get(2)?,
        created_at: row.get(3)?,
        source_app: row.get(4)?,
        source_process: row.get(5)?,
        pinned: row.get::<_, i32>(6)? != 0,
        note: row.get(7)?,
        expires_at: row.get(8)?,
        sensitive: row.get::<_, i32>(9)? != 0,
    })
}

pub fn load_entries(limit: usize) -> Vec<ClipboardEntry> {
    let now = unix_seconds();
    let result = with_db(|conn| {
        let _ = purge_expired_locked(conn, now);
        let mut stmt = conn.prepare(
            "SELECT id,kind,text,created_at,source_app,source_process,pinned,note,expires_at,sensitive
             FROM history ORDER BY pinned DESC, created_at DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], row_to_entry)?;
        Ok(rows.filter_map(Result::ok).collect::<Vec<_>>())
    });
    result.unwrap_or_default()
}

pub fn clear() {
    if with_db(|conn| conn.execute_batch("DELETE FROM history;")).is_none() {
        crate::platform::log::write("clipboard: clear failed");
    }
}

pub fn delete_entry(id: i64) -> Option<DeletedEntry> {
    let now = unix_seconds();
    with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT kind,text,created_at,source_app,source_process,pinned,note,expires_at,sensitive
             FROM history WHERE id=?1",
        )?;
        let mut rows = stmt.query_map(params![id], |row| {
            Ok(DeletedEntry {
                kind: row.get(0)?,
                text: row.get(1)?,
                created_at: row.get(2)?,
                source_app: row.get(3)?,
                source_process: row.get(4)?,
                pinned: row.get::<_, i32>(5)? != 0,
                note: row.get(6)?,
                expires_at: row.get(7)?,
                sensitive: row.get::<_, i32>(8)? != 0,
            })
        })?;
        let Some(entry) = rows.next().transpose()? else {
            return Ok(None);
        };
        let _ = now;
        conn.execute("DELETE FROM history WHERE id=?1", params![id])?;
        Ok(Some(entry))
    })
    .flatten()
}

pub fn restore_deleted(entry: &DeletedEntry, limit: usize) -> bool {
    let digest = digest(entry.kind, &entry.text);
    with_db(|conn| {
        conn.execute(
            "INSERT INTO history(digest,kind,text,created_at,source_app,source_process,pinned,note,expires_at,sensitive)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(digest) DO UPDATE SET
                created_at=excluded.created_at,
                text=excluded.text,
                kind=excluded.kind,
                source_app=excluded.source_app,
                source_process=excluded.source_process,
                pinned=excluded.pinned,
                note=excluded.note,
                expires_at=excluded.expires_at,
                sensitive=excluded.sensitive",
            params![
                digest,
                entry.kind,
                entry.text,
                entry.created_at,
                entry.source_app,
                entry.source_process,
                if entry.pinned { 1i32 } else { 0i32 },
                entry.note,
                entry.expires_at,
                if entry.sensitive { 1i32 } else { 0i32 }
            ],
        )?;
        prune_locked(conn, limit)?;
        Ok(())
    })
    .is_some()
}

/// Toggle pinned state; pinning cancels any burn countdown. Returns new state.
pub fn toggle_pin(id: i64) -> bool {
    let now = unix_seconds();
    let burn_secs = BURN_MINUTES.load(Ordering::Relaxed) as i64 * 60;
    with_db(|conn| {
        let current: Option<(i32, i32)> = conn
            .query_row(
                "SELECT pinned, sensitive FROM history WHERE id=?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((pinned, sensitive)) = current else { return Ok(false) };
        let new_pinned = if pinned == 0 { 1 } else { 0 };
        let expires = if new_pinned == 1 {
            0
        } else if sensitive != 0 && burn_secs > 0 {
            now + burn_secs
        } else {
            0
        };
        conn.execute(
            "UPDATE history SET pinned=?1, expires_at=?2 WHERE id=?3",
            params![new_pinned, expires, id],
        )?;
        Ok(new_pinned != 0)
    })
    .unwrap_or(false)
}

pub fn set_note(id: i64, note: &str) -> bool {
    let trimmed = note.trim().to_string();
    with_db(|conn| {
        conn.execute(
            "UPDATE history SET note=?1 WHERE id=?2",
            params![trimmed, id],
        )?;
        Ok(())
    })
    .is_some()
}

pub fn set_clipboard_text(text: &str) -> bool {
    unsafe {
        let mut utf16: Vec<u16> = Vec::new();
        if utf16.try_reserve(text.len().saturating_add(1)).is_err() {
            return false;
        }
        utf16.extend(text.encode_utf16());
        utf16.push(0);
        if !open_clipboard_retry(None) {
            return false;
        }
        let _ = EmptyClipboard();
        let bytes = utf16.len() * 2;
        let ok = match GlobalAlloc(GMEM_MOVEABLE, bytes) {
            Ok(mem) => {
                let ptr = GlobalLock(mem) as *mut u16;
                if ptr.is_null() {
                    let _ = GlobalFree(Some(mem));
                    false
                } else {
                    std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
                    let _ = GlobalUnlock(mem);
                    let ok = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_ok();
                    if !ok {
                        let _ = GlobalFree(Some(mem));
                    }
                    ok
                }
            }
            Err(_) => false,
        };
        let _ = CloseClipboard();
        ok
    }
}

/// Write CF_HDROP (and optionally CF_UNICODETEXT) in one clipboard transaction.
pub fn set_clipboard_files(paths: &[String], also_text: Option<&str>) -> bool {
    if paths.is_empty() {
        return false;
    }
    unsafe {
        if !open_clipboard_retry(None) {
            return false;
        }
        let _ = EmptyClipboard();

        let mut wide_list: Vec<u16> = Vec::new();
        for path in paths {
            wide_list.extend(path.encode_utf16());
            wide_list.push(0);
        }
        wide_list.push(0);
        let total_bytes = size_of::<DROPFILES>() + wide_list.len() * 2;
        let drop_ok = match GlobalAlloc(GMEM_MOVEABLE, total_bytes) {
            Ok(mem) => {
                let dst = GlobalLock(mem) as *mut u8;
                if dst.is_null() {
                    let _ = GlobalFree(Some(mem));
                    false
                } else {
                    let df = DROPFILES {
                        pFiles: size_of::<DROPFILES>() as u32,
                        pt: Default::default(),
                        fNC: false.into(),
                        fWide: true.into(),
                    };
                    std::ptr::write(dst as *mut DROPFILES, df);
                    std::ptr::copy_nonoverlapping(
                        wide_list.as_ptr() as *const u8,
                        dst.add(size_of::<DROPFILES>()),
                        wide_list.len() * 2,
                    );
                    let _ = GlobalUnlock(mem);
                    let ok = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(mem.0))).is_ok();
                    if !ok {
                        let _ = GlobalFree(Some(mem));
                    }
                    ok
                }
            }
            Err(_) => false,
        };

        let mut text_ok = true;
        if let Some(text) = also_text {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            text_ok = match GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
                Ok(mem) => {
                    let dst = GlobalLock(mem) as *mut u16;
                    if dst.is_null() {
                        let _ = GlobalFree(Some(mem));
                        false
                    } else {
                        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                        let _ = GlobalUnlock(mem);
                        let ok = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_ok();
                        if !ok {
                            let _ = GlobalFree(Some(mem));
                        }
                        ok
                    }
                }
                Err(_) => false,
            };
        }
        let _ = CloseClipboard();
        drop_ok && text_ok
    }
}

pub fn file_paths_from_text(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Write a history entry back to the system clipboard using the configured
/// file output mode (or plain path text when `plain_path` is requested).
pub fn copy_entry_to_clipboard(entry: &ClipboardEntry, plain_path: bool) -> bool {
    suppress_internal(1500);
    if entry.kind == 1 {
        let paths = file_paths_from_text(&entry.text);
        if paths.is_empty() {
            return false;
        }
        let mode = if plain_path {
            1
        } else {
            crate::config::clipboard_file_output_mode()
        };
        let joined = paths.join("\r\n");
        match mode {
            0 => set_clipboard_files(&paths, None),
            1 => set_clipboard_text(&joined),
            _ => set_clipboard_files(&paths, Some(&joined)),
        }
    } else {
        set_clipboard_text(&entry.text)
    }
}

enum UnicodeReadOutcome {
    Empty,
    Text(String),
    TooLarge,
    Unavailable,
}

struct GlobalLockGuard(HGLOBAL);
impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalUnlock(self.0);
        }
    }
}

fn decode_utf16_bounded(slice: &[u16], max_utf8_bytes: usize) -> UnicodeReadOutcome {
    let probe_limit = slice.len().min(max_utf8_bytes.saturating_add(1));
    let probe = &slice[..probe_limit];
    let len = match probe.iter().position(|&c| c == 0) {
        Some(pos) => pos,
        None if slice.len() > max_utf8_bytes => return UnicodeReadOutcome::TooLarge,
        None => probe.len(),
    };
    if len == 0 {
        return UnicodeReadOutcome::Empty;
    }
    let valid = &slice[..len];
    let mut utf8_bytes = 0usize;
    for res in std::char::decode_utf16(valid.iter().copied()) {
        let ch = res.unwrap_or('\u{FFFD}');
        utf8_bytes = utf8_bytes.saturating_add(ch.len_utf8());
        if utf8_bytes > max_utf8_bytes {
            return UnicodeReadOutcome::TooLarge;
        }
    }
    let mut s = String::new();
    if s.try_reserve_exact(utf8_bytes).is_err() {
        return UnicodeReadOutcome::TooLarge;
    }
    for res in std::char::decode_utf16(valid.iter().copied()) {
        s.push(res.unwrap_or('\u{FFFD}'));
    }
    UnicodeReadOutcome::Text(s)
}

unsafe fn read_unicode_text_locked() -> UnicodeReadOutcome {
    let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) else {
        return UnicodeReadOutcome::Unavailable;
    };
    let hmem = HGLOBAL(handle.0);
    let size = GlobalSize(hmem);
    if size < 2 {
        return UnicodeReadOutcome::Empty;
    }
    let ptr = GlobalLock(hmem) as *const u16;
    if ptr.is_null() {
        return UnicodeReadOutcome::Unavailable;
    }
    let _guard = GlobalLockGuard(hmem);
    let slice = std::slice::from_raw_parts(ptr, size / 2);
    decode_utf16_bounded(slice, MAX_CAPTURE_TEXT_BYTES)
}

unsafe fn read_hdrop_locked() -> Vec<String> {
    let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) else {
        return Vec::new();
    };
    let hdrop = HDROP(handle.0);
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None) as usize;
    if count == 0 || count > MAX_FILE_LIST_COUNT {
        return Vec::new();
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
    paths
}

fn clipboard_is_private_locked() -> bool {
    unsafe {
        let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        if exclude != 0 && IsClipboardFormatAvailable(exclude).is_ok() {
            return true;
        }
        for name in [
            w!("CanIncludeInClipboardHistory"),
            w!("CanUploadToCloudClipboard"),
        ] {
            let fmt = RegisterClipboardFormatW(name);
            if fmt == 0 || IsClipboardFormatAvailable(fmt).is_err() {
                continue;
            }
            if let Ok(handle) = GetClipboardData(fmt) {
                let hmem = HGLOBAL(handle.0);
                if GlobalSize(hmem) >= 4 {
                    let ptr = GlobalLock(hmem) as *const u32;
                    if !ptr.is_null() {
                        let value = *ptr;
                        let _ = GlobalUnlock(hmem);
                        if value == 0 {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn is_invisible(c: char) -> bool {
    c.is_whitespace() || c == '\u{FFFC}' || c == '\u{200B}'
}

fn filter_text_candidate(raw: String, has_bitmap: bool) -> Option<String> {
    let first_vis = raw.char_indices().find(|&(_, c)| !is_invisible(c))?.0;
    let last_vis_end = raw
        .char_indices()
        .rev()
        .find(|&(_, c)| !is_invisible(c))
        .map(|(idx, c)| idx + c.len_utf8())?;
    let vis_span = &raw[first_vis..last_vis_end];
    if vis_span.len() <= 512 {
        let visible = if vis_span.contains('\u{FFFC}') || vis_span.contains('\u{200B}') {
            vis_span.replace(['\u{FFFC}', '\u{200B}'], "")
        } else {
            vis_span.to_string()
        };
        if visible.is_empty() {
            return None;
        }
        let lower = visible.to_ascii_lowercase();
        if (lower.starts_with("images\\") || lower.starts_with("images/")) && lower.ends_with(".png") {
            return None;
        }
        if has_bitmap {
            if lower == "[图片]" || lower == "[image]" {
                return None;
            }
            if !visible.contains('\n')
                && (visible.starts_with("\\\\") || visible.get(1..3) == Some(":\\"))
                && [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".ico"]
                    .iter()
                    .any(|ext| lower.ends_with(ext))
            {
                return None;
            }
        }
    }
    let mut out = raw[first_vis..last_vis_end].to_string();
    if out.contains('\u{FFFC}') || out.contains('\u{200B}') {
        out = out.replace(['\u{FFFC}', '\u{200B}'], "");
    }
    if out.contains('\u{000B}') {
        out = out.replace("\r\u{000B}", "\r\n").replace('\u{000B}', "\r\n");
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() { None } else { Some(trimmed) }
}

fn is_transient_chat_image_file(files: &[String], proc_name: &str) -> bool {
    if files.len() != 1 {
        return false;
    }
    let proc_lower = proc_name.to_ascii_lowercase();
    let is_chat_or_browser = [
        "wechat", "weixin", "qq", "tim", "dingtalk", "feishu", "lark", "telegram", "discord",
        "msedge", "chrome", "firefox",
    ]
    .iter()
    .any(|k| proc_lower.contains(k));
    if !is_chat_or_browser {
        return false;
    }
    let path_lower = files[0].to_ascii_lowercase();
    let is_image = [".png", ".jpg", ".jpeg", ".bmp", ".webp", ".gif"]
        .iter()
        .any(|ext| path_lower.ends_with(ext));
    let is_temp = path_lower.contains(r"\temp\")
        || path_lower.contains(r"\cache\")
        || path_lower.contains(r"\msgattach\")
        || path_lower.contains(r"\filestorage\image\");
    is_image && is_temp
}

/// Upgrade plain-text local paths (Explorer "Copy as path", file:/// URIs) to
/// a real File entry when every non-empty line exists on disk.
fn extract_existing_local_file_paths(raw: &str) -> Option<Vec<String>> {
    if raw.len() > 65_536 {
        return None;
    }
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut candidate = line.to_string();
        if (candidate.starts_with('"') && candidate.ends_with('"') && candidate.len() >= 2)
            || (candidate.starts_with('\'') && candidate.ends_with('\'') && candidate.len() >= 2)
        {
            candidate = candidate[1..candidate.len() - 1].to_string();
        }
        if let Some(rest) = candidate.strip_prefix("file:///") {
            let decoded = percent_decode(rest);
            candidate = decoded;
        }
        if candidate.starts_with("\\\\") || candidate.contains("://") {
            return None;
        }
        let normalized = candidate.replace('/', "\\");
        let bytes = normalized.as_bytes();
        if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
            return None;
        }
        let path = std::path::Path::new(&normalized);
        if !path.exists() {
            return None;
        }
        out.push(normalized);
    }
    if out.is_empty() { None } else { Some(out) }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

enum ClipRead {
    Text(String),
    Files(Vec<String>),
    TooLarge,
    None,
}

fn read_clipboard(source_process: &str) -> ClipRead {
    if !open_clipboard_retry(None) {
        crate::platform::log::write("clipboard: OpenClipboard failed after retries");
        return ClipRead::None;
    }
    let result = unsafe {
        if clipboard_is_private_locked() {
            ClipRead::None
        } else {
            let has_text = IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok();
            let has_files = IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok();
            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            let png_mime = RegisterClipboardFormatW(w!("image/png"));
            let has_png = (png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok())
                || (png_mime != 0 && IsClipboardFormatAvailable(png_mime).is_ok());
            let has_bitmap = IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok()
                || IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok();
            let has_image = has_bitmap || has_png;

            if has_text && !has_files {
                match read_unicode_text_locked() {
                    UnicodeReadOutcome::Text(text) => match filter_text_candidate(text, has_image) {
                        Some(clean) => ClipRead::Text(clean),
                        None => ClipRead::None,
                    },
                    UnicodeReadOutcome::TooLarge => ClipRead::TooLarge,
                    UnicodeReadOutcome::Empty | UnicodeReadOutcome::Unavailable => ClipRead::None,
                }
            } else if has_files {
                let files = read_hdrop_locked();
                if has_image && is_transient_chat_image_file(&files, source_process) {
                    // We do not capture clipboard images; skip transient chat
                    // image temp files instead of polluting history.
                    ClipRead::None
                } else if !files.is_empty() {
                    ClipRead::Files(files)
                } else if has_text {
                    match read_unicode_text_locked() {
                        UnicodeReadOutcome::Text(text) => match filter_text_candidate(text, has_image) {
                            Some(clean) => ClipRead::Text(clean),
                            None => ClipRead::None,
                        },
                        UnicodeReadOutcome::TooLarge => ClipRead::TooLarge,
                        _ => ClipRead::None,
                    }
                } else {
                    ClipRead::None
                }
            } else if has_text {
                match read_unicode_text_locked() {
                    UnicodeReadOutcome::Text(text) => match filter_text_candidate(text, has_image) {
                        Some(clean) => ClipRead::Text(clean),
                        None => ClipRead::None,
                    },
                    UnicodeReadOutcome::TooLarge => ClipRead::TooLarge,
                    UnicodeReadOutcome::Empty | UnicodeReadOutcome::Unavailable => ClipRead::None,
                }
            } else {
                ClipRead::None
            }
        }
    };
    let _ = unsafe { CloseClipboard() };
    result
}

fn capture_clipboard_update(sequence: u32) {
    if !ENABLED.load(Ordering::Relaxed) || PAUSED.load(Ordering::Relaxed) {
        return;
    }
    if is_suppressed() {
        crate::platform::log::write(&format!("clipboard: update seq={sequence} ignored (internal write)"));
        return;
    }
    let (source_app, source_process) = crate::platform::win::foreground_app_info();
    if is_process_blacklisted(&source_process) {
        crate::platform::log::write(&format!(
            "clipboard: update seq={sequence} skipped (blacklisted process {source_process})"
        ));
        return;
    }
    let raw = read_clipboard(&source_process);
    let limit = LIMIT.load(Ordering::Relaxed);
    let burn_secs = BURN_MINUTES.load(Ordering::Relaxed) as i64 * 60;
    match raw {
        ClipRead::TooLarge => {
            crate::platform::log::write(&format!(
                "clipboard: skipped oversized text (> {} MiB)",
                MAX_CAPTURE_TEXT_BYTES / (1024 * 1024)
            ));
        }
        ClipRead::None => {
            crate::platform::log::write(&format!(
                "clipboard: update seq={sequence} produced no readable text/files"
            ));
        }
        ClipRead::Files(paths) => {
            let text = paths.join("\n");
            add_entry_capture(
                NewCapture {
                    kind: 1,
                    text,
                    source_app,
                    source_process,
                    sensitive: false,
                    expires_at: 0,
                },
                limit,
            );
            if let Some(sender) = SENDER.get() {
                let _ = sender.try_send(ClipboardEvent::Changed);
            }
        }
        ClipRead::Text(text) => {
            let (kind, final_text) = if let Some(paths) = extract_existing_local_file_paths(&text) {
                (1, paths.join("\n"))
            } else {
                (0, text)
            };
            let sensitive = kind == 0 && clipboard_sensitive::contains_sensitive_data(&final_text);
            let expires_at = if sensitive && burn_secs > 0 {
                unix_seconds() + burn_secs
            } else {
                0
            };
            add_entry_capture(
                NewCapture {
                    kind,
                    text: final_text,
                    source_app,
                    source_process,
                    sensitive,
                    expires_at,
                },
                limit,
            );
            if let Some(sender) = SENDER.get() {
                let _ = sender.try_send(ClipboardEvent::Changed);
            }
        }
    }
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
            capture_clipboard_update(sequence);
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

/// Poll for a left click outside the visible panel and dismiss it.
fn spawn_outside_watchdog() {
    std::thread::spawn(|| {
        let mut prev_down = false;
        loop {
            std::thread::sleep(Duration::from_millis(10));
            let raw = PANEL_HWND.load(Ordering::Relaxed);
            if raw == 0 {
                prev_down = false;
                continue;
            }
            unsafe {
                let fg = GetForegroundWindow();
                if !fg.0.is_null() {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(fg, Some(&mut pid));
                    let target = PASTE_FOREGROUND.load(Ordering::Relaxed) as isize;
                    if pid != 0
                        && pid != std::process::id()
                        && target != 0
                        && fg.0 as isize != target
                    {
                        if let Some(sender) = SENDER.get() {
                            let _ = sender.try_send(ClipboardEvent::Hide);
                        }
                    }
                }
            }
            let state = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16;
            let down = (state & 0x8000) != 0;
            if down && !prev_down {
                let hwnd = HWND(raw as *mut c_void);
                let mut rect = RECT::default();
                let mut pt = POINT::default();
                if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok()
                    && unsafe { GetCursorPos(&mut pt) }.is_ok()
                {
                    let inside = pt.x >= rect.left
                        && pt.x < rect.right
                        && pt.y >= rect.top
                        && pt.y < rect.bottom;
                    if !inside {
                        if let Some(sender) = SENDER.get() {
                            let _ = sender.try_send(ClipboardEvent::Hide);
                        }
                    }
                }
            }
            prev_down = down;
        }
    });
}

fn spawn_expiry_timer() {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(1));
        let removed = purge_expired();
        if removed > 0 {
            crate::platform::log::write(&format!(
                "clipboard: purged {removed} expired sensitive item(s)"
            ));
            if let Some(sender) = SENDER.get() {
                let _ = sender.try_send(ClipboardEvent::Changed);
            }
        }
    });
}

unsafe fn forward_search_key(key: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    if !down {
        return true;
    }
    let vk = key.vkCode;
    let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
    let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
    let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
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
    } else if vk == VK_UP.0 as u32 {
        Some(SearchCommand::Up)
    } else if vk == VK_DOWN.0 as u32 {
        Some(SearchCommand::Down)
    } else if vk == VK_RETURN.0 as u32 {
        if shift {
            Some(SearchCommand::ShiftEnter)
        } else {
            Some(SearchCommand::Enter)
        }
    } else if vk == VK_F2.0 as u32 {
        Some(SearchCommand::EditNote)
    } else if ctrl && vk == 'Z' as u32 {
        Some(SearchCommand::Undo)
    } else if ctrl && vk == 'A' as u32 {
        Some(SearchCommand::SelectAll)
    } else if !ctrl && !win && (b'1' as u32..=b'9' as u32).contains(&vk) {
        Some(SearchCommand::QuickPaste((vk - b'0' as u32) as usize))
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
            keybd_event(0xE8, 0, Default::default(), 0);
            keybd_event(0xE8, 0, KEYEVENTF_KEYUP, 0);
            if PANEL_HWND.load(Ordering::Relaxed) != 0 {
                // Second Win+V toggles the panel closed.
                if let Some(sender) = SENDER.get() {
                    let _ = sender.try_send(ClipboardEvent::Hide);
                }
                return LRESULT(1);
            }
            if let Some(target) = crate::platform::win::capture_paste_target() {
                remember_paste_target(target);
            } else {
                PASTE_FOREGROUND.store(0, Ordering::Relaxed);
                PASTE_FOCUS.store(0, Ordering::Relaxed);
                PASTE_THREAD.store(0, Ordering::Relaxed);
                PASTE_ACTIVE.store(0, Ordering::Relaxed);
                PASTE_CARET_VALID.store(false, Ordering::Relaxed);
            }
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
