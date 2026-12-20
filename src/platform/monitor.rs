use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};

/// Events produced by the global edge monitor.
pub enum MonitorEvent {
    Screenshot,
    Show,
    Hide,
    ReloadConfig,
    OpenSettings { item: Option<(usize, usize)> },
    OpenItemDialog { page: usize, index: usize },
    Quit,
}

static POPUP_VISIBLE: AtomicBool = AtomicBool::new(false);
static POPUP_HWND: AtomicIsize = AtomicIsize::new(0);
static EDGE_CLICK: AtomicBool = AtomicBool::new(true);
static AUTO_HIDE: AtomicBool = AtomicBool::new(true);
static HIDE_DELAY_MS: AtomicU64 = AtomicU64::new(300);
static CONTEXT_MENU_OPEN: AtomicBool = AtomicBool::new(false);

/// Pauses the leave-to-hide timer while a native item menu is open.
pub fn set_context_menu_open(open: bool) {
    CONTEXT_MENU_OPEN.store(open, Ordering::Relaxed);
}

pub fn is_context_menu_open() -> bool {
    CONTEXT_MENU_OPEN.load(Ordering::Relaxed)
}


/// Applies the behaviour options from config. Safe to call at runtime.
pub fn configure(edge_click: bool, auto_hide: bool, hide_delay_ms: u64) {
    EDGE_CLICK.store(edge_click, Ordering::Relaxed);
    AUTO_HIDE.store(auto_hide, Ordering::Relaxed);
    HIDE_DELAY_MS.store(hide_delay_ms.clamp(50, 10_000), Ordering::Relaxed);
    super::log::write(&format!(
        "monitor: configured edge_click={edge_click} auto_hide={auto_hide} hide_delay={hide_delay_ms}ms"
    ));
}

/// Called by the UI whenever the popup is shown/hidden.
pub fn note_popup(hwnd: Option<HWND>, visible: bool) {
    POPUP_HWND.store(
        hwnd.map(|h| h.0 as isize).unwrap_or(0),
        Ordering::Relaxed,
    );
    POPUP_VISIBLE.store(visible, Ordering::Relaxed);
}

/// Bottom-edge activation: move the cursor to the bottom edge and left-click.
/// This intentionally does not show on hover (that is not how the original
/// CLaunch edge/click functions behave) and has no dwell timer, so the panel
/// can appear immediately after the click.
pub fn spawn(sender: async_channel::Sender<MonitorEvent>) {
    std::thread::spawn(move || {
        // 8 ms polling: a normal click is far longer than this, so the click
        // is picked up in the same input frame instead of after a 30 ms poll.
        let poll_interval = Duration::from_millis(8);
        let edge_px = 3;

        let mut leave_since: Option<Instant> = None;
        let mut trigger_latched = false;

        loop {
            std::thread::sleep(poll_interval);

            // Call GetAsyncKeyState every tick, even when not on the edge, so
            // the "pressed since last call" bit cannot leak into a later tick.
            let key_state = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16;
            let pressed_since_last = (key_state & 0x0001) != 0;
            let button_down = (key_state & 0x8000) != 0;

            let mut point = POINT::default();
            if unsafe { GetCursorPos(&mut point) }.is_err() {
                continue;
            }

            let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
                continue;
            }

            let screen = info.rcMonitor;
            let at_bottom = point.y >= screen.bottom - edge_px;
            if !at_bottom || !button_down {
                trigger_latched = false;
            }

            let auto_hide = AUTO_HIDE.load(Ordering::Relaxed);
            let hide_dwell = Duration::from_millis(HIDE_DELAY_MS.load(Ordering::Relaxed));

            if POPUP_VISIBLE.load(Ordering::Relaxed) {
                if CONTEXT_MENU_OPEN.load(Ordering::Relaxed) {
                    leave_since = None;
                    continue;
                }
                let raw = POPUP_HWND.load(Ordering::Relaxed);
                if raw == 0 {
                    continue;
                }
                let hwnd = HWND(raw as *mut c_void);
                let mut rect = RECT::default();
                if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                    continue;
                }
                let inside_popup = point.x >= rect.left
                    && point.x < rect.right
                    && point.y >= rect.top
                    && point.y < rect.bottom;
                // Keep the popup while the cursor is still on the activation edge.
                let inside = inside_popup || at_bottom;

                if inside || !auto_hide {
                    leave_since = None;
                } else {
                    let since = leave_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= hide_dwell {
                        super::log::write("monitor: cursor left popup; requesting Hide");
                        POPUP_VISIBLE.store(false, Ordering::Relaxed);
                        leave_since = None;
                        let _ = sender.send_blocking(MonitorEvent::Hide);
                    }
                }
            } else if EDGE_CLICK.load(Ordering::Relaxed)
                && at_bottom
                && (pressed_since_last || button_down)
                && !trigger_latched
            {
                trigger_latched = true;
                super::log::write("monitor: bottom-edge click detected; requesting Show");
                // Do not wait for the next tick; send immediately.
                let _ = sender.send_blocking(MonitorEvent::Show);
            }
        }
    });
}
