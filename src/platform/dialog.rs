//! Native file picker used by the project property editor.

use std::path::PathBuf;

use gpui::Window;
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MessageBoxW,
    MESSAGEBOX_RESULT,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::core::{PCWSTR, PWSTR};

/// Opens the standard Windows "Open" dialog. Returns `None` when the user
/// cancels or the dialog cannot be shown.
pub fn pick_file(window: &Window, title: &str) -> Option<PathBuf> {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let filter_wide: Vec<u16> =
        "所有文件\0*.*\0INI 配置\0*.ini\0程序\0*.exe;*.com;*.bat;*.cmd;*.msc;*.cpl\0\0"
            .encode_utf16()
            .collect();
    let mut file_buf = [0u16; 32768];

    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter_wide.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title_wide.as_ptr()),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        return None;
    }
    let end = file_buf.iter().position(|&ch| ch == 0).unwrap_or(file_buf.len());
    let path = PathBuf::from(String::from_utf16_lossy(&file_buf[..end]));
    crate::platform::log::write(&format!("file dialog: selected {}", path.display()));
    Some(path)
}

/// Native confirmation used when external drag-and-drop targets an occupied
/// tile. Returns true only when the user presses Yes.
pub fn confirm_replace(window: &Window, existing_label: &str) -> bool {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let message: Vec<u16> = format!(
        "目标位置已有程序：{}\n\n是否用拖入的程序替换它？\n取消则不会改变任何图标位置。",
        existing_label
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();
    let caption: Vec<u16> = "替换程序？"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
        )
    };
    result == MESSAGEBOX_RESULT(IDYES.0)
}

/// Native confirmation used before removing a group from the tab bar.
pub fn confirm_delete_group_page(window: &Window, name: &str, item_count: usize) -> bool {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let message: Vec<u16> = format!(
        "删除分组“{}”？\n\n该分组中的 {} 个程序会一起删除，并且无法撤销。",
        name, item_count
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();
    let caption: Vec<u16> = "删除分组？"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
        )
    };
    result == MESSAGEBOX_RESULT(IDYES.0)
}

/// Simple informational message box.
pub fn info(window: &Window, caption: &str, message: &str) {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let message_wide: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let caption_wide: Vec<u16> = caption.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message_wide.as_ptr()),
            PCWSTR(caption_wide.as_ptr()),
            MB_ICONINFORMATION | MB_OK,
        );
    }
}

/// Warning dialog used when an operation would hide existing programs.
pub fn warn(window: &Window, caption: &str, message: &str) {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let message_wide: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let caption_wide: Vec<u16> = caption.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message_wide.as_ptr()),
            PCWSTR(caption_wide.as_ptr()),
            MB_ICONWARNING | MB_OK,
        );
    }
}

/// Confirmation used before deleting one program from a group.
pub fn confirm_delete_program(window: &Window, label: &str) -> bool {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let message: Vec<u16> = format!("删除程序“{}”？\n\n该图标会从分组中移除，并且无法撤销。", label)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let caption: Vec<u16> = "删除程序？"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
        )
    };
    result == MESSAGEBOX_RESULT(IDYES.0)
}

/// Confirmation used before deleting a whole group and its programs.
pub fn confirm_delete_group(window: &Window, name: &str, item_count: usize) -> bool {
    let owner = crate::platform::win::hwnd(window).unwrap_or_default();
    let message: Vec<u16> = format!(
        "删除分组“{}”？\n\n该分组及其中的 {} 个程序会一起删除，并且无法撤销。",
        name, item_count
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();
    let caption: Vec<u16> = "删除分组？"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(message.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
        )
    };
    result == MESSAGEBOX_RESULT(IDYES.0)
}

/// Opens the standard Windows "Save As" dialog for a PNG screenshot.
/// Returns None when cancelled.
pub fn save_png(default_name: &str) -> Option<PathBuf> {
    let mut file_buf = [0u16; 32768];
    for (slot, unit) in file_buf.iter_mut().zip(default_name.encode_utf16()) {
        *slot = unit;
    }
    let filter: Vec<u16> = "PNG 图片 (*.png)\0*.png\0\0".encode_utf16().collect();
    let defext: Vec<u16> = "png\0".encode_utf16().collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: Default::default(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrDefExt: PCWSTR(defext.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !unsafe { GetSaveFileNameW(&mut dialog) }.as_bool() {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])))
}
