//! Bounded asynchronous control scan for screenshot control snapping.
//!
//! Faithful Rust port of LumaShot's `capture/elements.cpp` + `elements_worker.cpp`:
//! 1. Native child windows (EnumChildWindows) are published first (fast, no COM).
//! 2. UIA control view is walked with a cached cache-request (one cross-process
//!    round trip per element instead of one per property), depth <= 24, skipping
//!    offscreen elements and text controls, bounded by a 520 ms deadline.
//! 3. When the scan returns, windows that moved since the snapshot are dropped.
//!
//! The worker thread never runs on the GPUI event thread.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationTreeWalker, TreeScope_Element, UIA_BoundingRectanglePropertyId,
    UIA_ControlTypePropertyId, UIA_IsOffscreenPropertyId, UIA_TextControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetParent, GetWindowRect, IsWindowVisible};
use windows::core::{BOOL, Interface};

const SCAN_BUDGET: Duration = Duration::from_millis(520);
const MAX_WINDOWS: usize = 32;
const MAX_REGIONS: usize = 1024;
const MAX_DEPTH: usize = 24;
const MIN_EDGE: i32 = 6;
const WINDOW_GEOMETRY_TOLERANCE: i32 = 2;

#[derive(Clone, Copy, Debug)]
pub struct WindowSnapshot {
    /// Raw HWND as isize so scan requests are Send across the worker channel.
    pub hwnd: isize,
    pub rect: (i32, i32, i32, i32),
}

#[derive(Clone, Copy, Debug)]
pub struct ControlRect {
    pub window_index: usize,
    pub rect: (i32, i32, i32, i32),
}

#[derive(Clone, Debug, Default)]
pub struct ScanResult {
    pub generation: u64,
    pub windows: Vec<WindowSnapshot>,
    pub controls: Vec<ControlRect>,
}

enum Message {
    Scan { generation: u64, windows: Vec<WindowSnapshot> },
    Stop,
}

pub struct ControlScanner {
    tx: Sender<Message>,
    rx: Receiver<ScanResult>,
    worker: Option<JoinHandle<()>>,
}

impl ControlScanner {
    pub fn new() -> Self {
        let (tx, worker_rx) = mpsc::channel::<Message>();
        let (worker_tx, rx) = mpsc::channel::<ScanResult>();
        let worker = thread::Builder::new().name("claunch-uia-scan".into()).spawn(move || {
            worker_loop(worker_rx, worker_tx);
        }).ok();
        Self { tx, rx, worker }
    }

    pub fn request(&self, generation: u64, windows: Vec<WindowSnapshot>) {
        let _ = self.tx.send(Message::Scan { generation, windows });
    }

    pub fn try_take(&self) -> Option<ScanResult> {
        let mut latest = None;
        while let Ok(result) = self.rx.try_recv() { latest = Some(result); }
        latest
    }
}

impl Drop for ControlScanner {
    fn drop(&mut self) {
        let _ = self.tx.send(Message::Stop);
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

fn worker_loop(rx: Receiver<Message>, tx: Sender<ScanResult>) {
    while let Ok(message) = rx.recv() {
        match message {
            Message::Stop => break,
            Message::Scan { generation, windows } => {
                // Like LumaShot's worker process: never let a hung automation
                // provider block later requests. A scan that exceeds the 600 ms
                // budget is abandoned (its thread is detached, matching the
                // original's TerminateJobObject after WaitForSingleObject).
                let (done_tx, done_rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let result = scan_controls(generation, windows);
                    let _ = done_tx.send(result);
                });
                match done_rx.recv_timeout(Duration::from_millis(600)) {
                    Ok(result) => {
                        let _ = tx.send(result);
                    }
                    Err(_) => {
                        crate::platform::log::write("uia scan: timeout (600 ms), keeping window fallback");
                    }
                }
            }
        }
    }
}

fn current_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut rect as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_ok()
            || GetWindowRect(hwnd, &mut rect).is_ok() {
            if rect.right > rect.left && rect.bottom > rect.top { return Some(rect); }
        }
    }
    None
}

fn close_enough(a: RECT, b: RECT) -> bool {
    let d = |x: i32, y: i32| (x - y).abs() <= WINDOW_GEOMETRY_TOLERANCE;
    d(a.left,b.left) && d(a.top,b.top) && d(a.right,b.right) && d(a.bottom,b.bottom)
}

fn rect_tuple(r: RECT) -> (i32, i32, i32, i32) { (r.left,r.top,r.right,r.bottom) }

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let l = a.left.max(b.left);
    let t = a.top.max(b.top);
    let r = a.right.min(b.right);
    let bt = a.bottom.min(b.bottom);
    if r > l && bt > t { Some(RECT { left: l, top: t, right: r, bottom: bt }) } else { None }
}

fn push_region(out: &mut Vec<ControlRect>, window_index: usize, rect: RECT, bounds: RECT) {
    if out.len() >= MAX_REGIONS { return; }
    let Some(clipped) = intersect(rect, bounds) else { return; };
    if clipped.right - clipped.left < MIN_EDGE || clipped.bottom - clipped.top < MIN_EDGE { return; }
    let tuple = rect_tuple(clipped);
    if out.iter().any(|c| c.window_index == window_index && c.rect == tuple) { return; }
    out.push(ControlRect { window_index, rect: tuple });
}

struct ChildCtx<'a> {
    window_index: usize,
    root: HWND,
    bounds: RECT,
    deadline: Instant,
    out: &'a mut Vec<ControlRect>,
}

unsafe extern "system" fn child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut ChildCtx) };
    if Instant::now() >= ctx.deadline || ctx.out.len() >= MAX_REGIONS { return BOOL(0); }
    if !unsafe { IsWindowVisible(hwnd).as_bool() } { return BOOL(1); }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() { return BOOL(1); }
    // Clip by each ancestor up to (but excluding) the scanned top-level window.
    let mut parent = unsafe { GetParent(hwnd).unwrap_or_default() };
    while !parent.0.is_null() && parent != ctx.root {
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(parent, &mut bounds) }.is_err() { return BOOL(1); }
        let Some(clipped) = intersect(rect, bounds) else { return BOOL(1); };
        rect = clipped;
        parent = unsafe { GetParent(parent).unwrap_or_default() };
    }
    push_region(ctx.out, ctx.window_index, rect, ctx.bounds);
    BOOL(1)
}

fn scan_native_children(windows: &[WindowSnapshot], deadline: Instant, out: &mut Vec<ControlRect>) {
    for (index, snapshot) in windows.iter().enumerate() {
        if Instant::now() >= deadline || out.len() >= MAX_REGIONS { break; }
        let hwnd = HWND(snapshot.hwnd as *mut core::ffi::c_void);
        let bounds = RECT { left: snapshot.rect.0, top: snapshot.rect.1, right: snapshot.rect.2, bottom: snapshot.rect.3 };
        let mut ctx = ChildCtx { window_index: index, root: hwnd, bounds, deadline, out };
        unsafe {
            EnumChildWindows(Some(hwnd), Some(child_proc), LPARAM(&mut ctx as *mut ChildCtx as isize));
        }
    }
}

fn scan_uia(windows: &[WindowSnapshot], deadline: Instant, out: &mut Vec<ControlRect>) {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if initialized.is_err() { return; }
    let automation: windows::core::Result<IUIAutomation> = unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
    };
    if let Ok(automation) = automation {
        if let Ok(automation2) = automation.cast::<IUIAutomation2>() {
            unsafe {
                let _ = automation2.SetConnectionTimeout(80);
                let _ = automation2.SetTransactionTimeout(80);
            }
        }
        let cache: windows::core::Result<IUIAutomationCacheRequest> = unsafe { automation.CreateCacheRequest() };
        if let Ok(cache) = cache {
            unsafe {
                let _ = cache.SetTreeScope(TreeScope_Element);
                let _ = cache.AddProperty(UIA_BoundingRectanglePropertyId);
                let _ = cache.AddProperty(UIA_IsOffscreenPropertyId);
                let _ = cache.AddProperty(UIA_ControlTypePropertyId);
            }
            if let Ok(walker) = unsafe { automation.ControlViewWalker() } {
                for (index, snapshot) in windows.iter().enumerate() {
                    if Instant::now() >= deadline || out.len() >= MAX_REGIONS { break; }
                    let hwnd = HWND(snapshot.hwnd as *mut core::ffi::c_void);
                    let Ok(root) = (unsafe { automation.ElementFromHandle(hwnd) }) else { continue; };
                    let bounds = RECT { left: snapshot.rect.0, top: snapshot.rect.1, right: snapshot.rect.2, bottom: snapshot.rect.3 };
                    walk_cached(&walker, &root, &cache, index, bounds, 0, deadline, out);
                }
            }
        }
    }
    unsafe { CoUninitialize(); }
}

#[allow(clippy::too_many_arguments)]
fn walk_cached(
    walker: &IUIAutomationTreeWalker,
    parent: &IUIAutomationElement,
    cache: &IUIAutomationCacheRequest,
    window_index: usize,
    window_bounds: RECT,
    depth: usize,
    deadline: Instant,
    out: &mut Vec<ControlRect>,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_REGIONS || Instant::now() >= deadline { return; }
    let Ok(mut child) = (unsafe { walker.GetFirstChildElementBuildCache(parent, cache) }) else { return; };
    loop {
        if out.len() >= MAX_REGIONS || Instant::now() >= deadline { break; }
        unsafe {
            let offscreen = child.CachedIsOffscreen().map(|v| v.as_bool()).unwrap_or(true);
            let typ = child.CachedControlType().ok();
            if !offscreen && typ != Some(UIA_TextControlTypeId) {
                if let Ok(rect) = child.CachedBoundingRectangle() {
                    push_region(out, window_index, rect, window_bounds);
                }
            }
        }
        walk_cached(walker, &child, cache, window_index, window_bounds, depth + 1, deadline, out);
        match unsafe { walker.GetNextSiblingElementBuildCache(&child, cache) } {
            Ok(next) => child = next,
            Err(_) => break,
        }
    }
}

fn scan_controls(generation: u64, mut windows: Vec<WindowSnapshot>) -> ScanResult {
    windows.truncate(MAX_WINDOWS);
    let deadline = Instant::now() + SCAN_BUDGET;
    let mut controls = Vec::new();
    // Publish native child bounds before entering any third-party automation provider.
    scan_native_children(&windows, deadline, &mut controls);
    scan_uia(&windows, deadline, &mut controls);
    // Drop all rectangles belonging to windows that moved, closed, or became invalid.
    let valid: Vec<bool> = windows.iter().map(|w| {
        current_rect(HWND(w.hwnd as *mut core::ffi::c_void)).map(|r| close_enough(r, RECT { left:w.rect.0, top:w.rect.1, right:w.rect.2, bottom:w.rect.3 })).unwrap_or(false)
    }).collect();
    controls.retain(|c| valid.get(c.window_index).copied().unwrap_or(false));
    ScanResult { generation, windows, controls }
}

/// Choose the smallest valid control containing the pointer in the topmost
/// window under it (LumaShot `HitTestElements`). If that window has no control
/// under the pointer, fall back to the window rectangle itself.
pub fn hit_test(result: &ScanResult, point: POINT) -> Option<(i32,i32,i32,i32)> {
    for (window_index, window) in result.windows.iter().enumerate() {
        let (l,t,r,b) = window.rect;
        if point.x < l || point.x >= r || point.y < t || point.y >= b { continue; }
        let best = result.controls.iter().filter(|c| c.window_index == window_index).filter_map(|c| {
            let (cl,ct,cr,cb)=c.rect;
            let il=cl.max(l); let it=ct.max(t); let ir=cr.min(r); let ib=cb.min(b);
            if ir-il < MIN_EDGE || ib-it < MIN_EDGE || point.x<il || point.x>=ir || point.y<it || point.y>=ib { None }
            else { Some(((ir-il) as i64*(ib-it) as i64,(il,it,ir,ib))) }
        }).min_by_key(|(area,_)|*area).map(|(_,rect)|rect);
        return best.or(Some((l,t,r,b)));
    }
    None
}
