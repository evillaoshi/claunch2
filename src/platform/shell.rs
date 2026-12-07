use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

pub fn launch(command: &str) {
    launch_with_args(command, None, None);
}

/// Launches a target with optional command-line parameters and working directory.
pub fn launch_with_args(command: &str, args: Option<&str>, working_dir: Option<&str>) {
    let wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let params: Vec<u16> = args
        .filter(|args| !args.trim().is_empty())
        .map(|args| args.encode_utf16().chain(std::iter::once(0)).collect())
        .unwrap_or_default();
    let params_ptr = if params.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(params.as_ptr())
    };
    let dir: Vec<u16> = working_dir
        .filter(|dir| !dir.trim().is_empty())
        .map(|dir| dir.encode_utf16().chain(std::iter::once(0)).collect())
        .unwrap_or_default();
    let dir_ptr = if dir.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(dir.as_ptr())
    };
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            params_ptr,
            dir_ptr,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value <= 32 on failure.
    let code = result.0 as isize;
    if code <= 32 {
        super::log::write(&format!("ShellExecuteW failed ({code}) for {command}"));
    } else {
        super::log::write(&format!("launched {command}"));
    }
}
