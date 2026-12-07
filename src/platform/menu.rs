//! Native right-click menu for an item tile.
//!
//! The first stage implements the three commands required from the original
//! CLaunch Item Menu:
//! - Open Parent Folder
//! - Delete
//! - Properties (the claunch2 item editor)

use std::ffi::c_void;
use std::path::PathBuf;

use gpui::Window;
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, GetDesktopWindow,
    GetForegroundWindow, MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_NULL,
};
use windows::core::{PCWSTR, w};

const CMD_OPEN_PARENT: usize = 1;
const CMD_DELETE: usize = 2;
const CMD_PROPERTIES: usize = 3;

#[derive(Debug)]
pub enum ItemMenuAction {
    OpenParent(PathBuf),
    Delete,
    Properties,
}

/// Shows the item menu at the current mouse position and returns the chosen
/// action. The monitor's auto-hide timer is paused while the native menu is
/// open, so moving onto the menu cannot make the panel disappear.
pub fn show_item_menu(window: &Window, command: &str) -> Option<ItemMenuAction> {
    let parent = parent_folder(command);
    let hwnd = window_hwnd(window).or_else(|| unsafe {
        let hwnd = GetForegroundWindow();
        (!hwnd.0.is_null()).then_some(hwnd)
    });
    let owner = match hwnd {
        Some(hwnd) => hwnd,
        // This should only happen if the GPUI window is being torn down.
        // The desktop window still provides a valid menu owner.
        None => unsafe { GetDesktopWindow() },
    };

    super::monitor::set_context_menu_open(true);
    let action = unsafe { show_item_menu_inner(owner, parent) };
    super::monitor::set_context_menu_open(false);
    action
}

unsafe fn show_item_menu_inner(owner: HWND, parent: Option<PathBuf>) -> Option<ItemMenuAction> {
    let menu = match unsafe { CreatePopupMenu() } {
        Ok(menu) => menu,
        Err(err) => {
            super::log::write(&format!("item menu: CreatePopupMenu failed: {err:?}"));
            return None;
        }
    };

    let open_flags = if parent.is_some() {
        MF_STRING
    } else {
        MF_STRING | MF_GRAYED
    };
    let _ = unsafe { AppendMenuW(menu, open_flags, CMD_OPEN_PARENT, w!("打开父文件夹")) };
    let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_DELETE, w!("删除")) };
    let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_PROPERTIES, w!("属性")) };

    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    let _ = unsafe { SetForegroundWindow(owner) };
    let selected = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            Some(0),
            owner,
            None,
        )
    };
    let _ = unsafe { DestroyMenu(menu) };
    let _ = unsafe { PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0)) };

    match selected.0 as usize {
        CMD_OPEN_PARENT => parent.map(ItemMenuAction::OpenParent),
        CMD_DELETE => Some(ItemMenuAction::Delete),
        CMD_PROPERTIES => Some(ItemMenuAction::Properties),
        _ => None,
    }
}

/// Which part of the settings tree was right-clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeMenuKind {
    /// Empty area below the tree: only group creation is offered.
    Empty,
    /// A group row: add a program or delete the whole group.
    Group,
    /// A program row: add another program or delete this one.
    Program,
}

/// Result of the settings tree context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeMenuAction {
    AddGroup,
    AddProgram,
    DeleteGroup,
    DeleteProgram,
}

const CMD_ADD_GROUP: usize = 21;
const CMD_ADD_PROGRAM: usize = 22;
const CMD_DELETE_GROUP: usize = 23;
const CMD_DELETE_PROGRAM: usize = 24;

/// Shows the "分组和程序" tree context menu at the cursor.
pub fn show_tree_menu(window: &Window, kind: TreeMenuKind) -> Option<TreeMenuAction> {
    let hwnd = window_hwnd(window)
        .or_else(|| unsafe {
            let hwnd = GetForegroundWindow();
            (!hwnd.0.is_null()).then_some(hwnd)
        })
        .unwrap_or_else(|| unsafe { GetDesktopWindow() });

    super::monitor::set_context_menu_open(true);
    let action = unsafe { show_tree_menu_inner(hwnd, kind) };
    super::monitor::set_context_menu_open(false);
    action
}

unsafe fn show_tree_menu_inner(owner: HWND, kind: TreeMenuKind) -> Option<TreeMenuAction> {
    let menu = match unsafe { CreatePopupMenu() } {
        Ok(menu) => menu,
        Err(err) => {
            super::log::write(&format!("tree menu: CreatePopupMenu failed: {err:?}"));
            return None;
        }
    };

    match kind {
        TreeMenuKind::Empty => {
            let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_ADD_GROUP, w!("新建分组")) };
        }
        TreeMenuKind::Group => {
            let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_ADD_PROGRAM, w!("插入程序")) };
            let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
            let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_DELETE_GROUP, w!("删除分组")) };
        }
        TreeMenuKind::Program => {
            let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_ADD_PROGRAM, w!("插入程序")) };
            let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
            let _ = unsafe { AppendMenuW(menu, MF_STRING, CMD_DELETE_PROGRAM, w!("删除程序")) };
        }
    }

    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    let _ = unsafe { SetForegroundWindow(owner) };
    let selected = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            Some(0),
            owner,
            None,
        )
    };
    let _ = unsafe { DestroyMenu(menu) };
    let _ = unsafe { PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0)) };

    match selected.0 as usize {
        CMD_ADD_GROUP => Some(TreeMenuAction::AddGroup),
        CMD_ADD_PROGRAM => Some(TreeMenuAction::AddProgram),
        CMD_DELETE_GROUP => Some(TreeMenuAction::DeleteGroup),
        CMD_DELETE_PROGRAM => Some(TreeMenuAction::DeleteProgram),
        _ => None,
    }
}

fn window_hwnd(window: &Window) -> Option<HWND> {
    let handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

/// Resolves an item's launch command to a filesystem target, then returns its
/// containing folder. Bare commands such as `notepad.exe` are looked up in the
/// current/exe directories, System32, Windows and PATH.
fn parent_folder(command: &str) -> Option<PathBuf> {
    let target = resolve_target(command)?;
    let parent = target.parent()?;
    parent.is_dir().then(|| parent.to_path_buf())
}

fn resolve_target(command: &str) -> Option<PathBuf> {
    let raw = command.trim();
    if raw.is_empty() {
        return None;
    }
    let unquoted = if let Some(rest) = raw.strip_prefix('"') {
        rest.split('"').next().unwrap_or(rest).trim()
    } else {
        raw
    };
    if unquoted.is_empty()
        || unquoted.contains("://")
        || unquoted.starts_with("ms-")
        || unquoted.starts_with("shell:")
        || unquoted.starts_with("mailto:")
    {
        return None;
    }

    let candidate = PathBuf::from(unquoted);
    if candidate.is_absolute() {
        // Keep the candidate even if the file has been removed: the containing
        // folder may still exist and is exactly what "Open Parent Folder" means.
        return Some(candidate);
    }

    let mut dirs = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.to_path_buf());
    }
    if let Some(windir) = std::env::var_os("WINDIR") {
        let windir = PathBuf::from(windir);
        dirs.push(windir.join("System32"));
        dirs.push(windir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WindowsApps"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }

    for dir in dirs {
        let direct = dir.join(unquoted);
        if direct.is_file() || direct.is_dir() {
            return Some(direct);
        }
        for ext in [".exe", ".com", ".bat", ".cmd", ".msc", ".cpl"] {
            let with_ext = dir.join(format!("{unquoted}{ext}"));
            if with_ext.is_file() {
                return Some(with_ext);
            }
        }
    }
    None
}
