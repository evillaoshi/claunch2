#![allow(unsafe_op_in_unsafe_fn)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, IDI_APPLICATION, LoadIconW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{PCWSTR, w};

use super::monitor::MonitorEvent;

const TRAY_ID: u32 = 1;
const TRAY_CALLBACK: u32 = 0x8000 + 1; // WM_APP + 1
const CMD_SHOW: usize = 1;
const CMD_SETTINGS: usize = 2;
const CMD_RELOAD: usize = 3;
const CMD_OPEN_CONFIG: usize = 4;
const CMD_QUIT: usize = 5;
const CMD_PIN: usize = 6;
const CMD_SCREENSHOT: usize = 7;

static TRAY_SENDER: OnceLock<async_channel::Sender<MonitorEvent>> = OnceLock::new();
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn spawn(sender: async_channel::Sender<MonitorEvent>) {
    if TRAY_SENDER.set(sender).is_err() {
        return;
    }

    std::thread::spawn(move || unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(handle) => handle,
            Err(err) => {
                super::log::write(&format!("tray: GetModuleHandleW failed: {err:?}"));
                return;
            }
        };

        let window_class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: w!("claunch2Tray"),
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            super::log::write("tray: RegisterClassW failed");
            return;
        }

        // A normal hidden top-level window (not HWND_MESSAGE) so the native
        // popup menu can become foreground and dismiss correctly.
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("claunch2Tray"),
            w!("claunch2Tray"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(hinstance.0)),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                super::log::write(&format!("tray: CreateWindowExW failed: {err:?}"));
                return;
            }
        };

        TRAY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        add_icon(hwnd);
        super::log::write("tray: icon thread started");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        super::log::write("tray: message loop ended");
    });
}

pub fn remove() {
    let raw = TRAY_HWND.swap(0, Ordering::Relaxed);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut c_void);
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
    super::log::write("tray: icon removed");
}

unsafe fn add_icon(hwnd: HWND) {
    // Prefer the app icon embedded as resource id 1; fall back to the generic one.
    let icon = {
        let hinstance = GetModuleHandleW(None).ok();
        match LoadIconW(hinstance.map(|h| HINSTANCE(h.0)), PCWSTR::from_raw(1usize as *const u16)) {
            Ok(icon) => icon,
            Err(err) => {
                super::log::write(&format!(
                    "tray: resource icon not found, fallback: {err:?}"
                ));
                match LoadIconW(None, IDI_APPLICATION) {
                    Ok(icon) => icon,
                    Err(err) => {
                        super::log::write(&format!("tray: LoadIconW failed: {err:?}"));
                        return;
                    }
                }
            }
        }
    };

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: TRAY_CALLBACK,
        hIcon: icon,
        ..Default::default()
    };
    let tip: Vec<u16> = "claunch2".encode_utf16().take(127).collect();
    for (dst, src) in nid.szTip.iter_mut().zip(tip) {
        *dst = src;
    }

    if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
        super::log::write("tray: icon added");
        show_startup_balloon(hwnd);
    } else {
        super::log::write("tray: Shell_NotifyIconW(NIM_ADD) failed");
    }
}

unsafe fn show_startup_balloon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        Anonymous: NOTIFYICONDATAW_0 { uTimeout: 5000 },
        ..Default::default()
    };
    copy_utf16(&mut nid.szInfoTitle, "claunch2 已启动");
    copy_utf16(&mut nid.szInfo, "右键托盘图标 → 选项... 可编辑分组和程序；屏幕底边左键点击可显示面板。");
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

fn copy_utf16(dst: &mut [u16], value: &str) {
    for unit in dst.iter_mut() {
        *unit = 0;
    }
    for (slot, unit) in dst.iter_mut().zip(value.encode_utf16()) {
        *slot = unit;
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        TRAY_CALLBACK => {
            let event = (lparam.0 as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP => send(MonitorEvent::Show),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            remove();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = match CreatePopupMenu() {
        Ok(menu) => menu,
        Err(err) => {
            super::log::write(&format!("tray: CreatePopupMenu failed: {err:?}"));
            return;
        }
    };

    let pinned = crate::config::load_or_create().pinned;
    let pin_flags = if pinned {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    };
    let _ = AppendMenuW(menu, MF_STRING, CMD_SCREENSHOT, w!("截图"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW, w!("显示面板"));
    let _ = AppendMenuW(menu, pin_flags, CMD_PIN, w!("固定面板（不自动隐藏）"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
    let _ = AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("选项..."));
    let _ = AppendMenuW(menu, MF_STRING, CMD_RELOAD, w!("重新加载配置"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CONFIG, w!("打开配置文件夹"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
    let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("退出"));

    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = SetForegroundWindow(hwnd);
    let selected = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        point.x,
        point.y,
        Some(0),
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

    let command = selected.0 as usize;
    if command != 0 {
        handle_command(command);
    }
}

fn handle_command(command: usize) {
    match command {
        CMD_SCREENSHOT => send(MonitorEvent::Screenshot),
        CMD_SHOW => send(MonitorEvent::Show),
        CMD_SETTINGS => send(MonitorEvent::OpenSettings { item: None }),
        CMD_RELOAD => send(MonitorEvent::ReloadConfig),
        CMD_OPEN_CONFIG => {
            let dir = crate::config::config_dir();
            crate::platform::shell::launch(&dir.to_string_lossy());
        }
        CMD_QUIT => {
            remove();
            send(MonitorEvent::Quit);
            unsafe {
                PostQuitMessage(0);
            }
        }
        CMD_PIN => {
            let mut config = crate::config::load_or_create();
            config.pinned = !config.pinned;
            match crate::config::save(&config) {
                Ok(()) => {
                    crate::platform::log::write(&format!(
                        "tray: pinned={}",
                        config.pinned
                    ));
                    send(MonitorEvent::ReloadConfig);
                }
                Err(err) => {
                    crate::platform::log::write(&format!("tray: failed to save pin: {err}"));
                }
            }
        }
        _ => {}
    }
}

fn send(event: MonitorEvent) {
    if let Some(sender) = TRAY_SENDER.get() {
        let _ = sender.send_blocking(event);
    }
}
