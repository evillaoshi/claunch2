//! Fullscreen screenshot overlay view (LumaShot-style capture/annotation).
//!
//! One GPUI popup window covers the virtual desktop. It paints the frozen
//! frame, the selection rectangle, a compact toolbar, a magnifier and live
//! annotation marks. All annotation coordinates are virtual-desktop physical
//! pixels; GPUI logical pixels are converted with the window scale factor.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, Styled,
    Window, canvas, div, fill, point, px, rgba, size,
};
use image::Frame;
use smallvec::SmallVec;

use crate::screenshot::capture::CapturedFrame;
use crate::screenshot::model::{Document, Mark, MarkKind, MarkProperties, Pt, Tool};
use crate::screenshot::control_scan::{ControlScanner, ScanResult, WindowSnapshot};

const ACCENT: u32 = 0x0078D4FF;
const DIM: u32 = 0x00000070; // black, alpha 0x70 (GPUI uses 0xRRGGBBAA)
const MAGNIFIER_SIZE: f32 = 122.0;
const MAGNIFIER_ZOOM: f32 = 6.0;
const MAGNIFIER_SOURCE: i32 = 20;
fn gpui_rgba(color: u32) -> gpui::Rgba {
    let a = color & 0xFF00_0000;
    let r = (color >> 16) & 0xFF;
    let g = (color >> 8) & 0xFF;
    let b = color & 0xFF;
    rgba((r << 24) | (g << 16) | (b << 8) | (a >> 24))
}
const DIM_INITIAL: u32 = 0x00000040; // lighter full-screen mask before a selection exists

fn cursor_for_handle(handle: Option<u8>) -> gpui::CursorStyle {
    match handle {
        Some(0) | Some(4) => gpui::CursorStyle::ResizeUpLeftDownRight,
        Some(2) | Some(6) => gpui::CursorStyle::ResizeUpRightDownLeft,
        Some(1) | Some(5) => gpui::CursorStyle::ResizeUpDown,
        Some(3) | Some(7) => gpui::CursorStyle::ResizeLeftRight,
        None => gpui::CursorStyle::Arrow,
        _ => gpui::CursorStyle::Arrow,
    }
}
/// Toolbar button action.
#[derive(Clone, Debug, PartialEq)]
enum BarAction {
    Tool(Tool),
    Undo,
    Redo,
    Pin,
    Save,
    Copy,
    Cancel,
    Color(u32),
    WidthDelta(f32),
    OpacityCycle,
    FillToggle,
    ArrowHeadCycle,
    MosaicModeCycle,
    MosaicMethodCycle,
    TextBgCycle,
    LineStyleCycle,
    CornerRadiusCycle,
    FillOpacityCycle,
    TextBoldToggle,
    FontSizeDelta,
    NumberShapeCycle,
    NumberOpacityCycle,
    MosaicBlockDelta(i32),
    NumberReset,
    LongCapture,
}

impl BarAction {
    fn icon_id(&self) -> Option<i32> {
        match self {
            BarAction::Tool(Tool::Select) => Some(0),
            BarAction::Tool(Tool::Rectangle) => Some(1),
            BarAction::Tool(Tool::Ellipse) => Some(2),
            BarAction::Tool(Tool::Arrow) => Some(3),
            BarAction::Tool(Tool::Pen) => Some(4),
            BarAction::Tool(Tool::Highlighter) => Some(4),
            BarAction::Tool(Tool::Text) => Some(5),
            BarAction::Tool(Tool::Mosaic) => Some(6),
            BarAction::Tool(Tool::Number) => Some(14),
            BarAction::Undo => Some(7), BarAction::Redo => Some(8),
            BarAction::Pin => Some(13), BarAction::Save => Some(9),
            BarAction::Copy => Some(10), BarAction::Cancel => Some(11),
            BarAction::LongCapture => Some(17),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct BarButton {
    label: String,
    icon: Option<i32>,
    /// Window-local logical rect (x, y, w, h).
    rect: (f32, f32, f32, f32),
    action: BarAction,
    active: bool,
    color: Option<u32>,
}

/// Compute toolbar buttons in window-local logical coordinates.
fn toolbar_buttons(tool: Tool, props: &crate::screenshot::model::MarkProperties,
                   can_undo: bool, can_redo: bool, selected_color: u32, number_next: Option<u32>) -> Vec<BarButton> {
    use crate::screenshot::model::PALETTE;
    let mut out = Vec::new();
    let mut x = 4.0_f32;
    let y = 4.0_f32;
    let h = 26.0_f32;
    let add = |out: &mut Vec<BarButton>, label: &str, x: &mut f32, w: f32, action: BarAction, active: bool, color: Option<u32>| {
        let icon = action.icon_id();
        out.push(BarButton { label: label.to_string(), icon, rect: (*x, y, w, h), action, active, color });
        *x += w + 2.0;
    };
    let tools: &[(Tool, &str)] = &[
        (Tool::Select, "选择"), (Tool::Rectangle, "矩形"), (Tool::Ellipse, "椭圆"),
        (Tool::Arrow, "箭头"), (Tool::Pen, "画笔"), (Tool::Highlighter, "荧光笔"),
        (Tool::Text, "文字"), (Tool::Mosaic, "马赛克"), (Tool::Number, "序号"),
    ];
    for &(t, label) in tools {
        add(&mut out, label, &mut x, 32.0, BarAction::Tool(t), tool == t, None);
    }
    // Fixed actions: 选择/撤销/重做 | 长截图/钉图/复制/保存 | 取消.
    x += 12.0;
    if can_undo { add(&mut out, "撤销", &mut x, 32.0, BarAction::Undo, false, None); }
    if can_redo { add(&mut out, "重做", &mut x, 32.0, BarAction::Redo, false, None); }
    x += 12.0;
    add(&mut out, "长截图", &mut x, 32.0, BarAction::LongCapture, false, None);
    add(&mut out, "钉图", &mut x, 32.0, BarAction::Pin, false, None);
    add(&mut out, "复制", &mut x, 32.0, BarAction::Copy, false, None);
    add(&mut out, "保存", &mut x, 32.0, BarAction::Save, false, None);
    x += 12.0;
    add(&mut out, "取消", &mut x, 32.0, BarAction::Cancel, false, None);

    if tool != Tool::Select {
        x = 4.0;
        let y2 = y + h + 3.0;
        if tool != Tool::Mosaic && tool != Tool::Number {
            // palette swatches
            for &(c, _name) in PALETTE {
                out.push(BarButton { label: String::new(), icon: None, rect: (x, y2, 18.0, 18.0),
                    action: BarAction::Color(c), active: props.color == c, color: Some(c) });
                x += 20.0;
            }
            x += 6.0;
            out.push(BarButton { label: "-".into(), icon: None, rect: (x, y2, 18.0, 18.0), action: BarAction::WidthDelta(-1.0), active: false, color: None });
            x += 20.0;
            out.push(BarButton { label: format!("{}", props.width as i32), icon: None, rect: (x, y2, 26.0, 18.0), action: BarAction::WidthDelta(0.0), active: false, color: None });
            x += 28.0;
            out.push(BarButton { label: "+".into(), icon: None, rect: (x, y2, 18.0, 18.0), action: BarAction::WidthDelta(1.0), active: false, color: None });
            x += 20.0;
            out.push(BarButton { label: format!("透明{}", (props.opacity*100.0) as i32), icon: None, rect: (x, y2, 56.0, 18.0), action: BarAction::OpacityCycle, active: false, color: None });
            x += 58.0;
        }
        match tool {
            Tool::Rectangle | Tool::Ellipse => {
                out.push(BarButton { label: if props.fill_color.is_some() {"填充:开".into()} else {"填充:关".into()}, icon: None,
                    rect: (x, y2, 56.0, 18.0), action: BarAction::FillToggle, active: false, color: None });
                x += 58.0;
                let ls = match props.line_style {
                    crate::screenshot::model::LineStyle::Solid => "实线", crate::screenshot::model::LineStyle::Dash => "虚线",
                    crate::screenshot::model::LineStyle::Dot => "点线" };
                out.push(BarButton { label: ls.into(), icon: None, rect: (x, y2, 40.0, 18.0), action: BarAction::LineStyleCycle, active: false, color: None });
                x += 42.0;
                out.push(BarButton { label: format!("圆角{}", props.corner_radius as i32), icon: None, rect: (x, y2, 52.0, 18.0),
                    action: BarAction::CornerRadiusCycle, active: false, color: None });
                x += 54.0;
                out.push(BarButton { label: format!("填充透明{}", (props.fill_opacity*100.0) as i32), icon: None, rect: (x, y2, 66.0, 18.0),
                    action: BarAction::FillOpacityCycle, active: false, color: None });
            }
            Tool::Arrow => {
                let head = match props.arrow_head {
                    crate::screenshot::model::ArrowHead::Filled => "实心", crate::screenshot::model::ArrowHead::Open => "空心",
                    crate::screenshot::model::ArrowHead::Diamond => "菱形", crate::screenshot::model::ArrowHead::None => "无头" };
                out.push(BarButton { label: head.into(), icon: None, rect: (x, y2, 50.0, 18.0), action: BarAction::ArrowHeadCycle, active: false, color: None });
            }
            Tool::Number => {
                for &(c, _name) in PALETTE {
                    out.push(BarButton { label: String::new(), icon: None, rect: (x, y2, 18.0, 18.0),
                        action: BarAction::Color(c), active: selected_color == c, color: Some(c) });
                    x += 20.0;
                }
                x += 4.0;
                let sh = match props.number_shape {
                    crate::screenshot::model::NumberShape::Circle => "圆形", crate::screenshot::model::NumberShape::Square => "方形",
                    crate::screenshot::model::NumberShape::Rounded => "圆角", crate::screenshot::model::NumberShape::Capsule => "胶囊" };
                out.push(BarButton { label: sh.into(), icon: None, rect: (x, y2, 40.0, 18.0), action: BarAction::NumberShapeCycle, active: false, color: None });
                x += 42.0;
                out.push(BarButton { label: format!("透明{}%", (props.opacity * 100.0).round() as i32), icon: None,
                    rect: (x, y2, 62.0, 18.0), action: BarAction::NumberOpacityCycle, active: false, color: None });
                x += 64.0;
                let reset_label = match number_next {
                    Some(n) => format!("重置(下一个{})", n),
                    None => "重置编号".to_string(),
                };
                let reset_w = 34.0 + reset_label.chars().count() as f32 * 12.0;
                out.push(BarButton { label: reset_label, icon: None, rect: (x, y2, reset_w, 18.0), action: BarAction::NumberReset, active: false, color: None });
            }
            Tool::Mosaic => {
                // The property row uses the same 26px button slots as the main toolbar.
                let add_prop = |out: &mut Vec<BarButton>, label: &str, x: &mut f32, width: f32,
                                action: BarAction, active: bool| {
                    out.push(BarButton { label: label.into(), icon: None,
                        rect: (*x, y2, width, h), action, active, color: None });
                    *x += width + 2.0;
                };
                add_prop(&mut out, "像素", &mut x, 42.0, BarAction::MosaicModeCycle,
                    props.mosaic_mode == crate::screenshot::model::MosaicMode::Pixel);
                add_prop(&mut out, "模糊", &mut x, 42.0, BarAction::MosaicModeCycle,
                    props.mosaic_mode == crate::screenshot::model::MosaicMode::Blur);
                x += 6.0;
                add_prop(&mut out, "涂抹", &mut x, 42.0, BarAction::MosaicMethodCycle,
                    props.mosaic_method == crate::screenshot::model::MosaicMethod::Brush);
                add_prop(&mut out, "框选", &mut x, 42.0, BarAction::MosaicMethodCycle,
                    props.mosaic_method == crate::screenshot::model::MosaicMethod::Rectangle);
                x += 6.0;
                add_prop(&mut out, "-", &mut x, 26.0, BarAction::MosaicBlockDelta(-1), false);
                add_prop(&mut out, format!("{} px", props.mosaic_block).as_str(), &mut x, 48.0,
                    BarAction::MosaicBlockDelta(0), false);
                add_prop(&mut out, "+", &mut x, 26.0, BarAction::MosaicBlockDelta(1), false);
                x += 6.0;
                add_prop(&mut out, format!("强度 {}%", (props.opacity * 100.0) as i32).as_str(), &mut x, 72.0,
                    BarAction::OpacityCycle, false);
            }
            Tool::Text => {
                let bg = match props.text_background {
                    crate::screenshot::model::TextBackground::None => "底:无", crate::screenshot::model::TextBackground::White => "底:白",
                    crate::screenshot::model::TextBackground::Black => "底:黑", crate::screenshot::model::TextBackground::Yellow => "底:黄" };
                out.push(BarButton { label: bg.into(), icon: None, rect: (x, y2, 50.0, 18.0), action: BarAction::TextBgCycle, active: false, color: None });
                x += 52.0;
                out.push(BarButton { label: if props.text_bold {"粗体:开".into()} else {"粗体:关".into()}, icon: None,
                    rect: (x, y2, 56.0, 18.0), action: BarAction::TextBoldToggle, active: false, color: None });
                x += 58.0;
                out.push(BarButton { label: format!("字号{}", props.font_size as i32), icon: None, rect: (x, y2, 52.0, 18.0),
                    action: BarAction::FontSizeDelta, active: false, color: None });
            }
            _ => {}
        }
    }
    out
}


#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FinishAction {
    Copy,
    Save,
}

/// Active drag operation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DragMode {
    None,
    Select,       // drawing a new selection
    MoveSelection,
    Resize(u8),   // 0..7 handle index
    Mark,
    MoveMark,     // dragging an existing annotation (LumaShot mark_moving_)
}

pub struct OverlayView {
    focus_handle: FocusHandle,
    frame: Rc<CapturedFrame>,
    image: Arc<gpui::RenderImage>,
    /// Selection in virtual-desktop physical pixels: left, top, right, bottom.
    selection: Option<(f32, f32, f32, f32)>,
    /// True only after the selection drag is finished (mouse up). The toolbar
    /// must not appear while the user is still drawing the selection.
    selection_confirmed: bool,
    selection_before_drag: Option<(f32, f32, f32, f32)>,
    drag_start: Option<Pt>,
    drag_mode: DragMode,
    /// Id of the annotation currently selected for moving/editing.
    selected_mark: Option<u64>,
    /// Original mark captured when a move drag starts (for undo-free preview).
    mark_drag_original: Option<crate::screenshot::model::Mark>,
    tool: Tool,
    props: MarkProperties,
    doc: Document,
    draft: Option<Mark>,
    pointer: Pt,
    /// Window under pointer while hovering (for click-to-select-window).
    hover_window: Option<(f32, f32, f32, f32)>,
    /// Resize handle under the pointer, for the cursor style.
    hover_handle: Option<u8>,
    candidate_window: Option<(f32, f32, f32, f32)>,
    show_magnifier: bool,
    set_hint: Option<String>,
    text_editor: Option<Entity<crate::ui::text_input::TextInput>>,
    text_pos: Pt,
    done: bool,
    /// Long-capture active: keep the dim overlay visible but ignore all input.
    longshot_active: bool,
    on_finish: Option<Box<dyn FnOnce(FinishAction, Rc<CapturedFrame>, Document, (f32, f32, f32, f32)) + 'static>>,
    on_cancel: Option<Box<dyn FnOnce() + 'static>>,
    control_scanner: ControlScanner,
    control_scan: Option<ScanResult>,
    scan_generation: u64,
    last_scan_at: std::time::Instant,
    /// After a serial-number reset: the next number to assign (overrides
    /// deriving max(existing)+1), incremented for every following badge.
    number_next: Option<u32>,
}

impl OverlayView {
    pub fn new(
        frame: CapturedFrame,
        on_finish: impl FnOnce(FinishAction, Rc<CapturedFrame>, Document, (f32, f32, f32, f32)) + 'static,
        on_cancel: impl FnOnce() + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let frame = Rc::new(frame);
        // GPUI RenderImage expects BGRA bytes (it swaps R/B itself when loading
        // ordinary images). Our capture buffer is already BGRA, so pass it
        // through directly; converting to RGBA here made blues look yellow.
        let rgba: image::RgbaImage = image::ImageBuffer::from_raw(
            frame.width, frame.height, frame.bgra.clone())
            .expect("capture buffer");
        let image = Arc::new(gpui::RenderImage::new(SmallVec::from_elem(Frame::new(rgba), 1)));
        let mut view = Self {
            focus_handle: cx.focus_handle(),
            frame,
            image,
            selection: None,
            selection_confirmed: false,
            selection_before_drag: None,
            drag_start: None,
            drag_mode: DragMode::None,
            selected_mark: None,
            mark_drag_original: None,
            tool: Tool::Select,
            props: MarkProperties::default(),
            doc: Document::default(),
            draft: None,
            pointer: (0.0, 0.0),
            hover_window: None,
            control_scanner: ControlScanner::new(),
            control_scan: None,
            hover_handle: None,
            scan_generation: 0,
            last_scan_at: std::time::Instant::now() - std::time::Duration::from_secs(10),
            number_next: None,
            candidate_window: None,
            show_magnifier: true,
            set_hint: None,
            text_editor: None,
            text_pos: (0.0, 0.0),
            done: false,
            longshot_active: false,
            on_finish: Some(Box::new(on_finish)),
            on_cancel: Some(Box::new(on_cancel)),
        };
        view.request_control_scan();
        view
    }

    pub fn focus_handle(&self, _: &App) -> FocusHandle { self.focus_handle.clone() }

    fn to_virtual(&self, p: Point<Pixels>, scale: f32) -> Pt {
        (
            p.x / px(1.0) / scale + self.frame.origin_x as f32,
            p.y / px(1.0) / scale + self.frame.origin_y as f32,
        )
    }
    fn request_control_scan(&mut self) {
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::core::BOOL;
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, IsIconic, IsWindowVisible};
        use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
        if self.last_scan_at.elapsed() < std::time::Duration::from_millis(700) { return; }
        self.last_scan_at = std::time::Instant::now();
        let mut windows: Vec<WindowSnapshot> = Vec::new();
        let frame_rect = RECT {
            left: self.frame.origin_x,
            top: self.frame.origin_y,
            right: self.frame.origin_x + self.frame.width as i32,
            bottom: self.frame.origin_y + self.frame.height as i32,
        };
        unsafe extern "system" fn collect(hwnd: windows::Win32::Foundation::HWND, lparam: LPARAM) -> BOOL {
            let list = unsafe { &mut *(lparam.0 as *mut Vec<WindowSnapshot>) };
            if list.len() >= 32 || !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
                return BOOL(1);
            }
            let mut cloaked: u32 = 0;
            unsafe { let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, std::mem::size_of::<u32>() as u32); }
            if cloaked != 0 { return BOOL(1); }
            let mut rect = RECT::default();
            let dwm_ok = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut rect as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32) }.is_ok();
            if !dwm_ok && unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() { return BOOL(1); }
            if rect.right > rect.left && rect.bottom > rect.top {
                list.push(WindowSnapshot { hwnd: hwnd.0 as isize, rect: (rect.left, rect.top, rect.right, rect.bottom) });
            }
            BOOL(1)
        }
        unsafe { EnumWindows(Some(collect), LPARAM(&mut windows as *mut _ as isize)); }
        windows.retain(|w| {
            let (l,t,r,b) = w.rect;
            l < frame_rect.right && r > frame_rect.left && t < frame_rect.bottom && b > frame_rect.top
                && !crate::screenshot::window_picker::is_our_window(windows::Win32::Foundation::HWND(w.hwnd as *mut core::ffi::c_void))
        });
        self.scan_generation = self.scan_generation.wrapping_add(1);
        self.control_scanner.request(self.scan_generation, windows);
    }

    fn start_longshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection_confirmed { return; }
        let Some(sel) = self.selection else { return; };
        let fx = self.frame.origin_x as f32;
        let fy = self.frame.origin_y as f32;
        let fr = (self.frame.origin_x + self.frame.width as i32) as f32;
        let fb = (self.frame.origin_y + self.frame.height as i32) as f32;
        let region = (
            sel.0.max(fx).floor() as i32,
            sel.1.max(fy).floor() as i32,
            sel.2.min(fr).ceil() as i32,
            sel.3.min(fb).ceil() as i32,
        );
        if region.2 - region.0 < 32 || region.3 - region.1 < 32 {
            self.set_hint = Some("选区太小，无法进行长截图".into());
            cx.notify();
            return;
        }
        crate::platform::log::write(&format!("longshot: requested region=({},{},{},{})", region.0, region.1, region.2, region.3));
        self.done = true;
        self.longshot_active = true;
        let overlay_hwnd = crate::platform::win::hwnd_isize(window).unwrap_or(0);
        // Keep only the selection outline during long capture: the live desktop
        // must remain visible and receive wheel input while the app scrolls.
        if overlay_hwnd != 0 {
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, GWL_EXSTYLE, SetWindowLongPtrW, WS_EX_TRANSPARENT};
                let h = windows::Win32::Foundation::HWND(overlay_hwnd as *mut core::ffi::c_void);
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                let _ = SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT.0 as isize);
                use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            }
        }
        let overlay_handle = window.window_handle();
        cx.spawn(async move |_this, cx| {
            let _ = cx.update(|cx| crate::screenshot::longshot::start(region, Some(overlay_handle), cx));
        }).detach();
    }

    fn pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done || self.selection.is_none() { return; }
        let sel = self.selection.unwrap();
        let (bgra, w, h) = Self::export_selection_bgra(&self.frame, &self.doc, sel);
        if w == 0 || h == 0 {
            crate::platform::log::write("pin: empty selection; nothing pinned");
            return;
        }
        // Open a topmost pinned window at the bottom-left corner of the selection.
        let pos = (sel.0, sel.1);
        crate::screenshot::pin::start(bgra, w, h, pos.0, pos.1, crate::config::screenshot_pin_auto_ocr(), cx);
        crate::platform::log::write(&format!("pin: created {}x{} at ({},{})", w, h, pos.0, pos.1));
        self.done = true;
        window.remove_window();
        cx.notify();
    }

    fn finish(&mut self, action: FinishAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.done || self.selection.is_none() { return; }
        self.done = true;
        if let Some(cb) = self.on_finish.take() {
            let sel = self.selection.unwrap();
            cb(action, self.frame.clone(), self.doc.clone(), sel);
        }
        window.remove_window();
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done { return; }
        self.done = true;
        if let Some(cb) = self.on_cancel.take() { cb(); }
        window.remove_window();
        cx.notify();
    }

    /// Which selection handle (0..7) is under a point, if any.
    fn handle_at(&self, p: Pt) -> Option<u8> {
        let sel = self.selection?;
        let (l, t, r, b) = sel;
        let h = 8.0_f32; // handle radius in physical px
        let near = |x: f32, y: f32| (p.0 - x).abs() <= h && (p.1 - y).abs() <= h;
        if near(l, t) { Some(0) }
        else if near((l + r) / 2.0, t) { Some(1) }
        else if near(r, t) { Some(2) }
        else if near(r, (t + b) / 2.0) { Some(3) }
        else if near(r, b) { Some(4) }
        else if near((l + r) / 2.0, b) { Some(5) }
        else if near(l, b) { Some(6) }
        else if near(l, (t + b) / 2.0) { Some(7) }
        else { None }
    }

    fn inside_selection(&self, p: Pt) -> bool {
        if let Some((l, t, r, b)) = self.selection {
            p.0 >= l && p.0 <= r && p.1 >= t && p.1 <= b
        } else { false }
    }

    /// Hit the topmost annotation under a point (LumaShot Document::HitTest).
    /// Number marks are a point (a==b); use a circular tolerance so the badge
    /// can be grabbed, not just a square around it.
    fn hit_mark(&self, p: Pt) -> Option<u64> {
        use crate::screenshot::model::MarkKind;
        let tol = 8.0_f32;
        for mark in self.doc.marks().iter().rev() {
            let hit = match &mark.kind {
                MarkKind::Number { .. } => {
                    let r = (mark.props.number_size * 0.5).max(9.0) + tol;
                    let cx = (mark.a.0 + mark.b.0) * 0.5;
                    let cy = (mark.a.1 + mark.b.1) * 0.5;
                    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt() <= r
                }
                MarkKind::Rectangle | MarkKind::Ellipse => {
                    let (l, t, r, b) = mark.bounds();
                    if mark.props.fill_color.is_some() {
                        p.0 >= l - tol && p.0 <= r + tol && p.1 >= t - tol && p.1 <= b + tol
                    } else {
                        // Border-only hit (LumaShot HitMark for unfilled shapes).
                        let inside = p.0 >= l - tol && p.0 <= r + tol && p.1 >= t - tol && p.1 <= b + tol;
                        let deep = p.0 >= l + tol && p.0 <= r - tol && p.1 >= t + tol && p.1 <= b - tol;
                        inside && !deep
                    }
                }
                _ => mark.hit_test(p, tol),
            };
            if hit { return Some(mark.id); }
        }
        None
    }

    /// Move the selected annotation by the drag delta.
    fn move_mark(&mut self, p: Pt) {
        let Some(start) = self.drag_start else { return };
        let Some(orig) = self.mark_drag_original.clone() else { return };
        let dx = p.0 - start.0;
        let dy = p.1 - start.1;
        let clamped = |v: f32, lo: f32, hi: f32| v.clamp(lo, hi);
        let (ox, oy) = (self.frame.origin_x as f32, self.frame.origin_y as f32);
        let (fx, fy) = (ox + self.frame.width as f32, oy + self.frame.height as f32);
        for mark in self.doc.marks_mut() {
            if mark.id == orig.id {
                mark.a = (clamped(orig.a.0 + dx, ox, fx), clamped(orig.a.1 + dy, oy, fy));
                mark.b = (clamped(orig.b.0 + dx, ox, fx), clamped(orig.b.1 + dy, oy, fy));
                break;
            }
        }
    }

    fn resize_selection(&mut self, handle: u8, p: Pt) {
        let Some((l, t, r, b)) = self.selection_before_drag else { return };
        let (mut nl, mut nt, mut nr, mut nb) = (l, t, r, b);
        match handle {
            0 => { nl = p.0.min(nr - 1.0); nt = p.1.min(nb - 1.0); }
            1 => { nt = p.1.min(nb - 1.0); }
            2 => { nr = p.0.max(nl + 1.0); nt = p.1.min(nb - 1.0); }
            3 => { nr = p.0.max(nl + 1.0); }
            4 => { nr = p.0.max(nl + 1.0); nb = p.1.max(nt + 1.0); }
            5 => { nb = p.1.max(nt + 1.0); }
            6 => { nl = p.0.min(nr - 1.0); nb = p.1.max(nt + 1.0); }
            7 => { nl = p.0.min(nr - 1.0); }
            _ => {}
        }
        self.selection = Some((nl, nt, nr, nb));
    }

    fn move_selection(&mut self, p: Pt) {
        let Some(start) = self.drag_start else { return };
        let Some((l, t, r, b)) = self.selection_before_drag else { return };
        let dx = p.0 - start.0;
        let dy = p.1 - start.1;
        self.selection = Some((l + dx, t + dy, r + dx, b + dy));
    }

    /// Cancels the current pointer drag (capture lost, window deactivated, or
    /// release outside the overlay) without committing a draft or moving marks.
    fn cancel_pointer_drag(&mut self, cx: &mut Context<Self>) {
        let mode = self.drag_mode;
        if mode == DragMode::MoveMark {
            if let Some(orig) = self.mark_drag_original.clone() {
                for mark in self.doc.marks_mut() {
                    if mark.id == orig.id {
                        *mark = orig.clone();
                        break;
                    }
                }
            }
        }
        if matches!(mode, DragMode::MoveSelection | DragMode::Resize(_)) {
            if let Some(sel) = self.selection_before_drag {
                self.selection = Some(sel);
            }
        } else if mode == DragMode::Select && !self.selection_confirmed {
            self.selection = self.selection_before_drag;
        }
        self.drag_start = None;
        self.drag_mode = DragMode::None;
        self.selection_before_drag = None;
        self.mark_drag_original = None;
        self.candidate_window = None;
        self.draft = None;
        cx.notify();
    }

    /// Crop the composed frame to the selection.
    pub fn export_selection(frame: &CapturedFrame, doc: &Document, sel: (f32, f32, f32, f32)) -> (Vec<u8>, u32, u32) {
        let composed = crate::screenshot::export::compose(frame, doc.marks());
        let l = sel.0.max(frame.origin_x as f32).max(0.0) as usize;
        let t = sel.1.max(frame.origin_y as f32).max(0.0) as usize;
        let r = sel.2.min((frame.origin_x + frame.width as i32) as f32).max(0.0) as usize;
        let b = sel.3.min((frame.origin_y + frame.height as i32) as f32).max(0.0) as usize;
        let w = r.saturating_sub(l);
        let h = b.saturating_sub(t);
        let mut out = Vec::with_capacity(w * h * 4);
        if w > 0 && h > 0 {
            let fw = frame.width as usize;
            for y in t..b {
                let start = (y * fw + l) * 4;
                let end = start + w * 4;
                if end <= composed.len() { out.extend_from_slice(&composed[start..end]); }
            }
        }
        (out, w as u32, h as u32)
    }

    /// Like `export_selection`, but returns BGRA bytes (the pin's RenderImage
    /// expects BGRA directly, same as the frozen-frame image).
    pub fn export_selection_bgra(frame: &CapturedFrame, doc: &Document, sel: (f32, f32, f32, f32)) -> (Vec<u8>, u32, u32) {
        let composed = crate::screenshot::export::compose(frame, doc.marks());
        let l = sel.0.max(frame.origin_x as f32).max(0.0) as usize;
        let t = sel.1.max(frame.origin_y as f32).max(0.0) as usize;
        let r = sel.2.min((frame.origin_x + frame.width as i32) as f32).max(0.0) as usize;
        let b = sel.3.min((frame.origin_y + frame.height as i32) as f32).max(0.0) as usize;
        let w = r.saturating_sub(l);
        let h = b.saturating_sub(t);
        let mut out = Vec::with_capacity(w * h * 4);
        if w > 0 && h > 0 {
            let fw = frame.width as usize;
            for y in t..b {
                let start = (y * fw + l) * 4;
                let end = start + w * 4;
                if end <= composed.len() {
                    // composed is RGBA; convert to BGRA for RenderImage.
                    for px in composed[start..end].chunks_exact(4) {
                        out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                    }
                }
            }
        }
        (out, w as u32, h as u32)
    }
}

impl Focusable for OverlayView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus_handle.clone() }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(result) = self.control_scanner.try_take() {
            if result.generation == self.scan_generation {
                self.control_scan = Some(result);
            }
        }
        let scale = window.scale_factor();
        let origin_x = self.frame.origin_x as f32;
        let origin_y = self.frame.origin_y as f32;
        let fw = self.frame.width as f32;
        let fh = self.frame.height as f32;
        let doc = self.doc.clone();
        let draft = self.draft.clone();
        let selection = self.selection;
        let hover_window = if self.selection.is_none() {
            self.control_scan.as_ref().and_then(|scan| {
                crate::screenshot::control_scan::hit_test(scan, windows::Win32::Foundation::POINT {
                    x: self.pointer.0 as i32, y: self.pointer.1 as i32,
                }).map(|(l, t, r, b)| (l as f32, t as f32, r as f32, b as f32))
            }).or(self.hover_window)
        } else { self.hover_window };
        let pointer = self.pointer;
        let magnifier = self.show_magnifier && !self.longshot_active;
        let hover_handle = self.hover_handle;
        let cursor_style = cursor_for_handle(hover_handle);
        let selection_confirmed = self.selection_confirmed;
        let longshot_active = self.longshot_active;
        let tool = self.tool;
        let image = self.image.clone();
        let frame = self.frame.clone();

        // LumaShot places the follow-up toolbar just BELOW the selection;
        // if there is not enough room, it flips above the selection.
        let sel_bottom_local = self.selection.map(|s| s.3 - origin_y).unwrap_or(100.0);
        let sel_top_local = self.selection.map(|s| s.1 - origin_y).unwrap_or(100.0);
        let bar_y = if sel_bottom_local + 58.0 < fh { sel_bottom_local + 10.0 }
                    else if sel_top_local > 70.0 { sel_top_local - 52.0 }
                    else { 8.0 };
        // The follow-up toolbar only exists after a selection is confirmed.
        let bar_buttons = if self.selection_confirmed && !self.longshot_active {
            toolbar_buttons(self.tool, &self.props, self.doc.can_undo(), self.doc.can_redo(), self.props.color, self.number_next)
        } else {
            Vec::new()
        };
        let bar_buttons_paint = bar_buttons.clone();
        // Right-align the toolbar to the selection's right edge.
        let panel_w = bar_buttons_paint.iter()
            .map(|b| b.rect.0 + b.rect.2).fold(0.0_f32, f32::max) + 4.0;
        let bar_x = self.selection
            .map(|s| (s.2 - origin_x) - panel_w)
            .unwrap_or(12.0)
            .max(4.0);
        let bar_origin = (bar_x, bar_y);
        

        div()
            .size_full()
            .bg(rgba(0x00000000))
            .track_focus(&self.focus_handle)
            .cursor(cursor_style)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                if this.longshot_active { return; }
                // Toolbar hit test first (window-local logical coords).
                {
                    let lx = event.position.x / px(1.0) / window.scale_factor();
                    let ly = event.position.y / px(1.0) / window.scale_factor();
                    let bx = lx - bar_origin.0;
                    let by = ly - bar_origin.1;
                    for btn in &bar_buttons {
                        let (rx, ry, rw, rh) = btn.rect;
                        if bx >= rx && bx <= rx + rw && by >= ry && by <= ry + rh {
                            match &btn.action {
                                BarAction::Tool(t) => this.tool = *t,
                                BarAction::Undo => { this.doc.undo(); }
                                BarAction::Redo => { this.doc.redo(); }
                                BarAction::Pin => { this.pin(window, cx); }
                                BarAction::Save => { this.finish(FinishAction::Save, window, cx); }
                                BarAction::Copy => { this.finish(FinishAction::Copy, window, cx); }
                                BarAction::Cancel => { this.cancel(window, cx); }
                                BarAction::Color(c) => this.props.color = *c,
                                BarAction::WidthDelta(d) => this.props.width = (this.props.width + d).clamp(1.0, 32.0),
                                BarAction::OpacityCycle => this.props.opacity = if this.props.opacity > 0.25 { this.props.opacity - 0.25 } else { 1.0 },
                                BarAction::FillToggle => this.props.fill_color = if this.props.fill_color.is_some() { None } else { Some(this.props.color) },
                                BarAction::ArrowHeadCycle => {
                                    use crate::screenshot::model::ArrowHead;
                                    this.props.arrow_head = match this.props.arrow_head {
                                        ArrowHead::Filled => ArrowHead::Open, ArrowHead::Open => ArrowHead::Diamond,
                                        ArrowHead::Diamond => ArrowHead::None, ArrowHead::None => ArrowHead::Filled };
                                }
                                BarAction::MosaicModeCycle => {
                                    use crate::screenshot::model::MosaicMode;
                                    this.props.mosaic_mode = match this.props.mosaic_mode {
                                        MosaicMode::Pixel => MosaicMode::Blur, MosaicMode::Blur => MosaicMode::Pixel };
                                }
                                BarAction::MosaicMethodCycle => {
                                    use crate::screenshot::model::MosaicMethod;
                                    this.props.mosaic_method = match this.props.mosaic_method {
                                        MosaicMethod::Brush => MosaicMethod::Rectangle, MosaicMethod::Rectangle => MosaicMethod::Brush };
                                }
                                BarAction::TextBgCycle => {
                                    use crate::screenshot::model::TextBackground;
                                    this.props.text_background = match this.props.text_background {
                                        TextBackground::None => TextBackground::White, TextBackground::White => TextBackground::Black,
                                        TextBackground::Black => TextBackground::Yellow, TextBackground::Yellow => TextBackground::None };
                                }
                                BarAction::LineStyleCycle => {
                                    use crate::screenshot::model::LineStyle;
                                    this.props.line_style = match this.props.line_style {
                                        LineStyle::Solid => LineStyle::Dash, LineStyle::Dash => LineStyle::Dot, LineStyle::Dot => LineStyle::Solid };
                                }
                                BarAction::CornerRadiusCycle => {
                                    this.props.corner_radius = if this.props.corner_radius >= 24.0 { 0.0 } else { this.props.corner_radius + 4.0 };
                                }
                                BarAction::FillOpacityCycle => {
                                    this.props.fill_opacity = if this.props.fill_opacity > 0.1 { this.props.fill_opacity - 0.1 } else { 1.0 };
                                }
                                BarAction::TextBoldToggle => { this.props.text_bold = !this.props.text_bold; }
                                BarAction::FontSizeDelta => {
                                    this.props.font_size = (this.props.font_size + 4.0).clamp(8.0, 120.0);
                                    if this.props.font_size > 120.0 { this.props.font_size = 8.0; }
                                }
                                BarAction::NumberOpacityCycle => {
                                    // 100 -> 80 -> 60 -> 40 -> 20 -> 0 -> 100, 20% per click.
                                    let step = (this.props.opacity * 100.0).round() as i32;
                                    let next = if step > 0 { step - 20 } else { 100 };
                                    this.props.opacity = (next as f32 / 100.0).clamp(0.0, 1.0);
                                }
                                BarAction::NumberShapeCycle => {
                                    use crate::screenshot::model::NumberShape;
                                    this.props.number_shape = match this.props.number_shape {
                                        NumberShape::Circle => NumberShape::Square, NumberShape::Square => NumberShape::Rounded,
                                        NumberShape::Rounded => NumberShape::Capsule, NumberShape::Capsule => NumberShape::Circle };
                                }
                                BarAction::NumberReset => {
                                    this.number_next = Some(1);
                                    crate::platform::log::write("screenshot: number sequence reset to 1");
                                }
                                BarAction::LongCapture => {
                                    this.start_longshot(window, cx);
                                    return;
                                }
                                BarAction::MosaicBlockDelta(d) => {
                                    if *d == 0 { return; }
                                    this.props.mosaic_block = (this.props.mosaic_block as i32 + *d).clamp(4, 48) as u32;
                                }
                            }
                            cx.notify();
                            return;
                        }
                    }
                }
                let p = this.to_virtual(event.position, window.scale_factor());
                if let Some(result) = this.control_scanner.try_take() {
                    if result.generation == this.scan_generation { this.control_scan = Some(result); }
                }
                // LumaShot PointerDoubleClick: a double-click inside the confirmed
                // range (outside the toolbar) finishes with Copy, same as Enter.
                if event.click_count >= 2 && this.selection_confirmed && this.inside_selection(p) {
                    this.finish(FinishAction::Copy, window, cx);
                    return;
                }
                // LumaShot: once a range is selected, clicking outside it starts a
                // fresh selection and discards the previous edit session (undo too).
                if this.selection_confirmed && this.selection.is_some() && !this.inside_selection(p) {
                    this.number_next = None;
                    this.doc = Document::default();
                    this.draft = None;
                    this.text_editor = None;
                    this.tool = Tool::Select;
                    this.selection_confirmed = false;
                    this.selection = Some((p.0, p.1, p.0, p.1));
                    this.candidate_window = this.control_scan.as_ref().and_then(|scan| {
                        crate::screenshot::control_scan::hit_test(scan, windows::Win32::Foundation::POINT { x: p.0 as i32, y: p.1 as i32 })
                            .map(|(l, t, r, b)| (l as f32, t as f32, r as f32, b as f32))
                    }).or_else(|| {
                        crate::screenshot::window_picker::window_at_point(p.0 as i32, p.1 as i32).map(|r| r.as_tuple())
                    });
                    this.drag_start = Some(p);
                    this.drag_mode = DragMode::Select;
                    this.selection_before_drag = None;
                    cx.notify();
                    return;
                }
                this.drag_start = Some(p);
                this.selection_before_drag = this.selection;
                // LumaShot: before any range is confirmed, a drag always draws a
                // selection even if a drawing tool happens to be active.
                if this.selection.is_none() {
                    this.candidate_window = this.control_scan.as_ref().and_then(|scan| {
                        crate::screenshot::control_scan::hit_test(scan, windows::Win32::Foundation::POINT { x: p.0 as i32, y: p.1 as i32 })
                            .map(|(l, t, r, b)| (l as f32, t as f32, r as f32, b as f32))
                    }).or_else(|| {
                        crate::screenshot::window_picker::window_at_point(p.0 as i32, p.1 as i32).map(|r| r.as_tuple())
                    });
                    this.selection = Some((p.0, p.1, p.0, p.1));
                    this.selection_confirmed = false;
                    this.drag_mode = DragMode::Select;
                    cx.notify();
                    return;
                }
                if this.tool == Tool::Select {
                    if let Some(handle) = this.handle_at(p) {
                        this.drag_mode = DragMode::Resize(handle);
                    } else if let Some(id) = this.hit_mark(p) {
                        // Select tool: grab an existing annotation (LumaShot
                        // document_.selected + mark_moving_).
                        this.selected_mark = Some(id);
                        this.mark_drag_original = this.doc.marks().iter().find(|m| m.id == id).cloned();
                        this.drag_mode = DragMode::MoveMark;
                        window.set_window_cursor_style(gpui::CursorStyle::Arrow);
                        cx.notify();
                        return;
                    } else if this.inside_selection(p) {
                        this.drag_mode = DragMode::MoveSelection;
                    } else {
                        // Remember the window under the pointer for a possible
                        // click-to-select on mouse-up. A drag still draws a free
                        // selection rectangle, like LumaShot.
                        this.candidate_window = this.control_scan.as_ref().and_then(|scan| {
                            crate::screenshot::control_scan::hit_test(scan, windows::Win32::Foundation::POINT { x: p.0 as i32, y: p.1 as i32 })
                                .map(|(l, t, r, b)| (l as f32, t as f32, r as f32, b as f32))
                        }).or_else(|| {
                            crate::screenshot::window_picker::window_at_point(p.0 as i32, p.1 as i32)
                                .filter(|_| !crate::screenshot::window_picker::is_our_window(
                                    crate::screenshot::window_picker::window_at_hwnd(p.0 as i32, p.1 as i32)))
                                .map(|r| r.as_tuple())
                        });
                        this.selection = Some((p.0, p.1, p.0, p.1));
                        this.selection_confirmed = false;
                        this.drag_mode = DragMode::Select;
                    }
                } else if this.tool == Tool::Text {
                    // Open an inline text editor at the click position.
                    let editor = cx.new(|cx| crate::ui::text_input::TextInput::new("输入文字", "", cx));
                    let focus = editor.read(cx).focus_handle(cx);
                    this.text_editor = Some(editor);
                    this.text_pos = p;
                    window.focus(&focus);
                    this.drag_mode = DragMode::None;
                    cx.notify();
                    return;
                } else {
                    // LumaShot: clicking an existing annotation from any drawing
                    // tool selects it and switches to the Select tool, so it can
                    // be dragged. To draw another number, pick the tool again.
                    if let Some(id) = this.hit_mark(p) {
                        this.tool = Tool::Select;
                        this.selected_mark = Some(id);
                        this.mark_drag_original = this.doc.marks().iter().find(|m| m.id == id).cloned();
                        this.drag_mode = DragMode::MoveMark;
                        this.draft = None;
                        window.set_window_cursor_style(gpui::CursorStyle::Arrow);
                        cx.notify();
                        return;
                    }
                    this.drag_mode = DragMode::Mark;
                    let id = this.doc.next_id();
                    let mark = match this.tool {
                        Tool::Rectangle => Mark { id, kind: MarkKind::Rectangle, a: p, b: p, props: this.props.clone() },
                        Tool::Ellipse => Mark { id, kind: MarkKind::Ellipse, a: p, b: p, props: this.props.clone() },
                        Tool::Arrow => Mark { id, kind: MarkKind::Arrow { freehand: false }, a: p, b: p, props: this.props.clone() },
                        Tool::Pen => Mark { id, kind: MarkKind::Pen { highlighter: false }, a: p, b: p, props: this.props.clone() },
                        Tool::Highlighter => Mark { id, kind: MarkKind::Pen { highlighter: true }, a: p, b: p, props: this.props.clone() },
                        Tool::Number => {
                            let value = match this.number_next {
                                Some(n) => { this.number_next = Some(n + 1); n }
                                None => this.doc.next_number(),
                            };
                            crate::platform::log::write(&format!("screenshot: number placed value={value}"));
                            Mark { id, kind: MarkKind::Number { value }, a: p, b: p, props: this.props.clone() }
                        }
                        Tool::Mosaic => Mark { id, kind: MarkKind::Mosaic { blocks: vec![] }, a: p, b: p, props: this.props.clone() },
                        Tool::Text | Tool::Select => return,
                    };
                    this.draft = Some(mark);
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                let raw = this.to_virtual(event.position, window.scale_factor());
                let p = (
                    raw.0.clamp(this.frame.origin_x as f32, (this.frame.origin_x + this.frame.width as i32) as f32),
                    raw.1.clamp(this.frame.origin_y as f32, (this.frame.origin_y + this.frame.height as i32) as f32),
                );
                if let Some(result) = this.control_scanner.try_take() {
                    if result.generation == this.scan_generation { this.control_scan = Some(result); }
                }
                this.pointer = p;
                // LumaShot: hovering an annotation shows the selection cursor
                // (arrow / move) even while a drawing tool is active, so the
                // user can tell it is grabbable.
                let over_mark = this.hit_mark(p).is_some();
                if over_mark && this.drag_start.is_none() {
                    window.set_window_cursor_style(gpui::CursorStyle::Arrow);
                }
                let next_hover_handle = if this.tool == Tool::Select && this.selection.is_some() {
                    this.handle_at(p)
                } else { None };
                let handle_changed = next_hover_handle != this.hover_handle;
                if handle_changed {
                    cx.notify();
                }
                this.hover_handle = next_hover_handle;
                if this.selection.is_none() {
                    let old_hover = this.hover_window;
                    let win_hover = crate::screenshot::window_picker::window_at_point(p.0 as i32, p.1 as i32).map(|r| r.as_tuple());
                    let ctrl_hit = this.control_scan.as_ref().and_then(|scan| {
                        crate::screenshot::control_scan::hit_test(scan, windows::Win32::Foundation::POINT { x: p.0 as i32, y: p.1 as i32 })
                            .map(|(l,t,r,b)| (l as f32,t as f32,r as f32,b as f32))
                    });
                    this.hover_window = ctrl_hit.or(win_hover);
                } else {
                    this.hover_window = None;
                }
                if let Some(start) = this.drag_start {
                    match this.drag_mode {
                        DragMode::Select => {
                            if let Some(sel) = this.selection.as_mut() {
                                *sel = (start.0.min(p.0), start.1.min(p.1), start.0.max(p.0), start.1.max(p.1));
                            }
                        }
                        DragMode::MoveSelection => this.move_selection(p),
                        DragMode::MoveMark => this.move_mark(p),
                        DragMode::Resize(handle) => this.resize_selection(handle, p),
                        DragMode::Mark => {
                            if let Some(mark) = this.draft.as_mut() {
                                let p = if let Some(sel) = this.selection {
                                    (p.0.clamp(sel.0, sel.2), p.1.clamp(sel.1, sel.3))
                                } else { p };
                                mark.b = p;
                                if let MarkKind::Mosaic { blocks } = &mut mark.kind {
                                    let step = mark.props.mosaic_block.max(2) as i32;
                                    let bx = (p.0 / step as f32) as i32 * step;
                                    let by = (p.1 / step as f32) as i32 * step;
                                    if !blocks.contains(&(bx, by)) { blocks.push((bx, by)); }
                                }
                            }
                        }
                        DragMode::None => {}
                    }
                    cx.notify();
                } else if handle_changed || this.hover_window.is_some() || this.show_magnifier {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                // A click (no meaningful drag) on the desktop selects the whole
                // window under the pointer; a drag keeps the free rectangle.
                if this.drag_mode == DragMode::Select {
                    if let (Some(start), Some(sel)) = (this.drag_start, this.selection) {
                        let moved = (sel.2 - sel.0).abs() + (sel.3 - sel.1).abs();
                        if moved < 3.0 {
                            if let Some(win) = this.candidate_window {
                                this.selection = Some(win);
                            }
                        }
                        let _ = start;
                        this.selection_confirmed = this.selection.is_some();
                        if this.selection_confirmed {
                            this.hover_handle = this.handle_at(this.pointer);
                            window.set_window_cursor_style(cursor_for_handle(this.hover_handle));
                        }
                    }
                }
                this.drag_start = None;
                this.drag_mode = DragMode::None;
                this.selection_before_drag = None;
                this.candidate_window = None;
                if let Some(mark) = this.draft.take() {
                    let dist = ((mark.b.0 - mark.a.0).powi(2) + (mark.b.1 - mark.a.1).powi(2)).sqrt();
                    let keep = matches!(mark.kind, MarkKind::Pen { .. } | MarkKind::Mosaic { .. } | MarkKind::Number { .. }) || dist > 1.0;
                    if keep { this.doc.push(mark); }
                }
                cx.notify();
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _event, _window, cx| {
                this.cancel_pointer_drag(cx);
            }))
            .on_mouse_cancel(cx.listener(|this, _event, _window, cx| {
                this.cancel_pointer_drag(cx);
            }))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let control = event.keystroke.modifiers.control;
                if this.text_editor.is_some() {
                    if key == "escape" {
                        this.text_editor = None;
                        cx.notify();
                        return;
                    }
                    if key == "enter" {
                        if let Some(editor) = this.text_editor.take() {
                            let text = editor.read(cx).text().to_string();
                            if !text.trim().is_empty() {
                                let id = this.doc.next_id();
                                let mark = Mark {
                                    id, kind: MarkKind::Text { text }, a: this.text_pos, b: this.text_pos,
                                    props: this.props.clone(),
                                };
                                this.doc.push(mark);
                            }
                        }
                        cx.notify();
                        return;
                    }
                    // Let the editor consume ordinary typing; skip tool shortcuts.
                    return;
                }
                if key == "f3" { this.pin(window, cx); return; }
                if key == "escape" { this.cancel(window, cx); return; }
                if control && key == "z" { this.doc.undo(); cx.notify(); return; }
                if control && key == "y" { this.doc.redo(); cx.notify(); return; }
                if key == "delete" {
                    if let Some(sel) = this.selection {
                        let mid = ((sel.0 + sel.2) / 2.0, (sel.1 + sel.3) / 2.0);
                        if let Some(mark) = this.doc.top_at(mid, 8.0) {
                            let id = mark.id;
                            this.doc.remove(id);
                            cx.notify();
                        }
                    }
                    return;
                }
                if key == "enter" || (control && key == "c") { this.finish(FinishAction::Copy, window, cx); return; }
                if control && key == "s" { this.finish(FinishAction::Save, window, cx); return; }
                // LumaShot: F (current display) / A (all displays) only before a
                // range is confirmed; afterwards A selects the Arrow tool.
                if !this.selection_confirmed && (key == "f" || key == "a") {
                    if key == "f" {
                        if let Some(r) = crate::screenshot::window_picker::display_at_point(this.pointer.0 as i32, this.pointer.1 as i32) {
                            this.selection = Some(r);
                            this.selection_confirmed = true;
                            cx.notify();
                        }
                    } else {
                        this.selection = Some((
                            this.frame.origin_x as f32, this.frame.origin_y as f32,
                            (this.frame.origin_x + this.frame.width as i32) as f32,
                            (this.frame.origin_y + this.frame.height as i32) as f32,
                        ));
                        this.selection_confirmed = true;
                        cx.notify();
                    }
                    return;
                }
                if key == "c" && !control {
                    // Copy the colour under the pointer to the clipboard.
                    let rgba = sample_pixel(&this.frame, this.pointer);
                    let text = format!("#{:02X}{:02X}{:02X}", rgba[0], rgba[1], rgba[2]);
                    crate::platform::clipboard::set_clipboard_text(&text);
                    this.set_hint = Some(format!("已复制颜色 {text}"));
                    cx.notify();
                    return;
                }
                // Magnifier toggle
                if key == "g" { this.show_magnifier = !this.show_magnifier; cx.notify(); return; }
                if key == "l" && this.selection_confirmed { this.start_longshot(window, cx); return; }
                // Colour palette shortcuts
                if let Some(idx) = key.parse::<usize>().ok() {
                    if idx >= 1 && idx <= 9 {
                        let palette = crate::screenshot::model::PALETTE;
                        if let Some(&(c, _)) = palette.get(idx - 1) {
                            this.props.color = c;
                            cx.notify();
                            return;
                        }
                    }
                }
                // LumaShot tool shortcuts: V/R/E/A/P/T/M (plus N for Number).
                if this.selection_confirmed {
                    this.tool = match key {
                        "v" => Tool::Select,
                        "r" => Tool::Rectangle,
                        "e" => Tool::Ellipse,
                        "a" => Tool::Arrow,
                        "p" => Tool::Pen,
                        "t" => Tool::Text,
                        "n" => Tool::Number,
                        "m" => Tool::Mosaic,
                        _ => this.tool,
                    };
                    cx.notify();
                }
                cx.notify();
            }))
            .child(
                if let Some(editor) = self.text_editor.clone() {
                    let p = self.text_pos;
                    let (ox, oy) = (self.frame.origin_x as f32, self.frame.origin_y as f32);
                    let sc = window.scale_factor();
                    div()
                        .absolute()
                        .left(px((p.0 - ox) * sc))
                        .top(px((p.1 - oy) * sc))
                        .w(px(300.0 * sc))
                        .h(px(30.0 * sc))
                        .bg(rgba(0xFFFFFFFF))
                        .border_1()
                        .border_color(rgba(0x0078D4FF))
                        .child(editor)
                } else {
                    div()
                }
            )
            .child(canvas(
                move |_bounds, _window, _cx| {
                    (image, frame, doc, draft, selection, hover_window, pointer, magnifier, tool, origin_x, origin_y, fw, fh, bar_origin, bar_buttons_paint, selection_confirmed, longshot_active)
                },
                move |_bounds, (image, frame, doc, draft, selection, hover_window, pointer, magnifier, tool, origin_x, origin_y, fw, fh, bar_origin, bar_buttons_paint, selection_confirmed, longshot_active), window, cx| {
                    let s = window.scale_factor();
                    let to_local = |p: Pt| -> Point<Pixels> {
                        point(px((p.0 - origin_x) * s), px((p.1 - origin_y) * s))
                    };
                    let screen = size(px(fw * s), px(fh * s));
                    if !longshot_active {
                        // During long capture the real desktop must stay visible
                        // so the user can see the app scrolling. Only draw the
                        // frozen frame for the normal screenshot editor.
                        window.paint_image(
                            Bounds { origin: point(px(0.), px(0.)), size: screen },
                            gpui::Corners::default(), image, 0, false,
                        ).ok();
                    }
                    // LumaShot: before a selection is confirmed, hovering sets the
                    // preview range to the control/window/display under the pointer.
                    let active_selection = selection.or(hover_window);
                    if let Some(sel) = active_selection {
                        let l = to_local((sel.0, sel.1));
                        let r = to_local((sel.2, sel.3));
                        let sb = Bounds::from_corners(l, r);
                        let (sw, sh) = (screen.width, screen.height);
                        // Keep the mask outside the live capture region. The
                        // selected region itself remains transparent/live, so
                        // scrolling is visible while the rest of the desktop is
                        // still visually dimmed like the normal screenshot flow.
                        window.paint_quad(fill(Bounds { origin: point(px(0.), px(0.)), size: size(sb.origin.x, sh) }, rgba(DIM)));
                        window.paint_quad(fill(Bounds { origin: point(sb.origin.x, px(0.)), size: size(sb.size.width, sb.origin.y) }, rgba(DIM)));
                        window.paint_quad(fill(Bounds { origin: point(sb.origin.x, sb.origin.y + sb.size.height), size: size(sb.size.width, sh - sb.origin.y - sb.size.height) }, rgba(DIM)));
                        window.paint_quad(fill(Bounds { origin: point(sb.origin.x + sb.size.width, px(0.)), size: size(sw - sb.origin.x - sb.size.width, sh) }, rgba(DIM)));
                        let mut path = gpui::PathBuilder::stroke(px(1.5 * s));
                        path.move_to(sb.origin);
                        path.line_to(point(sb.origin.x + sb.size.width, sb.origin.y));
                        path.line_to(point(sb.origin.x + sb.size.width, sb.origin.y + sb.size.height));
                        path.line_to(point(sb.origin.x, sb.origin.y + sb.size.height));
                        path.close();
                        if let Ok(p) = path.build() { window.paint_path(p, rgba(ACCENT)); }
                        if selection.is_some() && selection_confirmed {
                            // 8 handles only after the selection is confirmed.
                            let hs = px(7.0 * s);
                            let hx = [sb.origin.x, sb.origin.x + sb.size.width / 2.0, sb.origin.x + sb.size.width, sb.origin.x + sb.size.width, sb.origin.x + sb.size.width, sb.origin.x + sb.size.width / 2.0, sb.origin.x, sb.origin.x];
                            let hy = [sb.origin.y, sb.origin.y, sb.origin.y, sb.origin.y + sb.size.height / 2.0, sb.origin.y + sb.size.height, sb.origin.y + sb.size.height, sb.origin.y + sb.size.height, sb.origin.y + sb.size.height / 2.0];
                            for i in 0..8 {
                                window.paint_quad(fill(Bounds { origin: point(hx[i] - hs / 2.0, hy[i] - hs / 2.0), size: size(hs, hs) }, rgba(0xFFFFFFFF)));
                            }
                        }
                        // Size chip at the top-left of the active range.
                        let w = (sel.2 - sel.0).abs() as i32;
                        let h = (sel.3 - sel.1).abs() as i32;
                        let chip_x = l.x;
                        let chip_y = (l.y - px(30.0 * s)).max(px(6.0 * s));
                        window.paint_quad(fill(Bounds { origin: point(chip_x, chip_y), size: size(px(106.0 * s), px(25.0 * s)) }, rgba(0x1E1E1EEE)));
                        let label = format!("{w} × {h}");
                        let run = gpui::TextRun {
                            len: label.len(), font: gpui::font(".SystemUIFont"),
                            color: gpui::rgba(0xF5FAFFFF).into(), background_color: None,
                            underline: None, strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            gpui::SharedString::from(label), px(13.0 * s), &[run], None);
                        let _ = shaped.paint(point(chip_x + px(8.0 * s), chip_y + px(3.0 * s)), px(16.0 * s), window, cx);
                    } else {
                        window.paint_quad(fill(Bounds { origin: point(px(0.), px(0.)), size: screen }, rgba(DIM_INITIAL)));
                    }
                    // Marks
                    for mark in doc.marks().iter().chain(draft.iter()) {
                        let a = to_local(mark.a);
                        let b = to_local(mark.b);
                        let color = gpui_rgba(mark.props.color);
                        let width = px(mark.props.width * s);
                        match &mark.kind {
                            MarkKind::Rectangle => {
                                let l = a.x.min(b.x); let t = a.y.min(b.y);
                                let r = a.x.max(b.x); let bm = a.y.max(b.y);
                                // Fill with rounded corners
                                if let Some(fill_c) = mark.props.fill_color {
                                    window.paint_quad(gpui::fill(
                                        Bounds::from_corners(point(l, t), point(r, bm)),
                                        gpui_rgba(fill_c),
                                    ));
                                }
                                let mut path = gpui::PathBuilder::stroke(width);
                                path.move_to(point(l, t)); path.line_to(point(r, t));
                                path.line_to(point(r, bm)); path.line_to(point(l, bm));
                                path.close();
                                if let Ok(p) = path.build() { window.paint_path(p, color); }
                            }
                            MarkKind::Ellipse => {
                                let cx = (a.x + b.x) / 2.0; let cy = (a.y + b.y) / 2.0;
                                let rx = (a.x - b.x).abs() / 2.0; let ry = (a.y - b.y).abs() / 2.0;
                                if let Some(fill_c) = mark.props.fill_color {
                                    let mut fp = gpui::PathBuilder::fill();
                                    for i in 0..=32 {
                                        let th = std::f32::consts::TAU * i as f32 / 32.0;
                                        let pt = point(cx + rx * th.cos(), cy + ry * th.sin());
                                        if i == 0 { fp.move_to(pt); } else { fp.line_to(pt); }
                                    }
                                    if let Ok(p) = fp.build() { window.paint_path(p, gpui_rgba(fill_c)); }
                                }
                                let mut path = gpui::PathBuilder::stroke(width);
                                for i in 0..=32 {
                                    let th = std::f32::consts::TAU * i as f32 / 32.0;
                                    let pt = point(cx + rx * th.cos(), cy + ry * th.sin());
                                    if i == 0 { path.move_to(pt); } else { path.line_to(pt); }
                                }
                                if let Ok(p) = path.build() { window.paint_path(p, color); }
                            }
                            MarkKind::Arrow { .. } => {
                                let mut path = gpui::PathBuilder::stroke(width);
                                path.move_to(a); path.line_to(b);
                                if let Ok(p) = path.build() { window.paint_path(p, color); }
                                // Arrow head
                                use crate::screenshot::model::ArrowHead;
                                if mark.props.arrow_head != ArrowHead::None {
                                    let angle = ((b.y / px(1.0)) - (a.y / px(1.0))).atan2((b.x / px(1.0)) - (a.x / px(1.0)));
                                    let head = mark.props.arrow_size * s;
                                    let delta = match mark.props.arrow_head {
                                        ArrowHead::Filled => 0.42,
                                        ArrowHead::Open => 0.42,
                                        ArrowHead::Diamond => 0.5,
                                        ArrowHead::None => 0.42,
                                    };
                                    for sign in [-1.0_f32, 1.0_f32] {
                                        let ang = angle + std::f32::consts::PI + sign * delta;
                                        let e = point(b.x + px(head * ang.cos()), b.y + px(head * ang.sin()));
                                        let mut hp = gpui::PathBuilder::stroke(width);
                                        hp.move_to(b); hp.line_to(e);
                                        if let Ok(p) = hp.build() { window.paint_path(p, color); }
                                    }
                                }
                            }
                            MarkKind::Pen { highlighter } => {
                                let w = if *highlighter { mark.props.width * 4.0 } else { mark.props.width };
                                let mut path = gpui::PathBuilder::stroke(px(w * s));
                                path.move_to(a); path.line_to(b);
                                if let Ok(p) = path.build() { window.paint_path(p, color); }
                            }
                            MarkKind::Text { text } => {
                                // Background
                                use crate::screenshot::model::TextBackground;
                                let (bg, pad) = match mark.props.text_background {
                                    TextBackground::White => (Some(rgba(0xFFFFFFFF)), 4.0),
                                    TextBackground::Black => (Some(rgba(0x243142FF)), 4.0),
                                    TextBackground::Yellow => (Some(rgba(0xFFE58FFF)), 4.0),
                                    TextBackground::None => (None, 0.0),
                                };
                                let lines = text.lines().count().max(1) as f32;
                                let fs = mark.props.font_size * s;
                                let tw = text.chars().count() as f32 * fs * 0.6;
                                let th = lines * fs * 1.2;
                                if let Some(bgc) = bg {
                                    window.paint_quad(fill(Bounds {
                                        origin: point(a.x - px(pad*s), a.y - px(pad*s)),
                                        size: size(px(tw + pad*s*2.0), px(th + pad*s*2.0)),
                                    }, bgc));
                                }
                                let run = gpui::TextRun {
                                    len: text.len(),
                                    font: gpui::font(".SystemUIFont"),
                                    color: gpui_rgba(mark.props.color).into(),
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let shaped = window.text_system().shape_line(
                                    gpui::SharedString::from(text.clone()), px(fs), &[run], None);
                                let _ = shaped.paint(point(a.x, a.y), px(fs * 1.2), window, cx);
                            }
                            MarkKind::Number { value } => {
                                let r = mark.props.number_size * s / 2.0;
                                let label_size = px((r * 1.35).max(10.0));
                                // Opacity applies to the whole badge (badge fill
                                // and digits), like LumaShot's D2D brush alpha.
                                let op = mark.props.opacity.clamp(0.0, 1.0);
                                let badge = gpui::Rgba { r: color.r, g: color.g, b: color.b, a: color.a * op };
                                use crate::screenshot::model::NumberShape;
                                match mark.props.number_shape {
                                    NumberShape::Circle => {
                                        let mut fp = gpui::PathBuilder::fill();
                                        for i in 0..=24 {
                                            let th = std::f32::consts::TAU * i as f32 / 24.0;
                                            let pt = point(a.x + px(r * th.cos()), a.y + px(r * th.sin()));
                                            if i == 0 { fp.move_to(pt); } else { fp.line_to(pt); }
                                        }
                                        if let Ok(p) = fp.build() { window.paint_path(p, badge); }
                                    }
                                    _ => {
                                        window.paint_quad(gpui::fill(Bounds::from_corners(
                                            point(a.x - px(r), a.y - px(r)), point(a.x + px(r), a.y + px(r))), badge));
                                    }
                                }
                                let label = value.to_string();
                                let run = gpui::TextRun {
                                    len: label.len(),
                                    font: gpui::Font { family: ".SystemUIFont".into(), features: Default::default(), fallbacks: None, weight: gpui::FontWeight::BOLD, style: gpui::FontStyle::Normal },
                                    color: gpui::Rgba { r: 1.0, g: 1.0, b: 1.0, a: op }.into(), background_color: None,
                                    underline: None, strikethrough: None,
                                };
                                let shaped = window.text_system().shape_line(
                                    gpui::SharedString::from(label), label_size, &[run], None);
                                let _ = shaped.paint(point(a.x - label_size * 0.28, a.y - label_size * 0.48), label_size * 1.15, window, cx);
                            }
                            MarkKind::Mosaic { blocks } => {
                                let block = mark.props.mosaic_block.max(2) as i32;
                                let bs = px(block as f32 * s);
                                let fw_usize = frame.width as usize;
                                let fh_i = frame.height as i32;
                                for &(gx, gy) in blocks {
                                    let pt = point(px((gx as f32 - origin_x) * s), px((gy as f32 - origin_y) * s));
                                    // Sample the real pixels under this block in the
                                    // frozen frame and average them (BGRA -> RGBA), so
                                    // the preview matches the exported mosaic.
                                    let mut sum = [0u32; 3];
                                    let mut cnt = 0u32;
                                    let lx = gx - frame.origin_x;
                                    let ly = gy - frame.origin_y;
                                    for by in ly..(ly + block).min(fh_i) {
                                        for bx in lx..(lx + block).min(frame.width as i32) {
                                            if bx < 0 || by < 0 { continue; }
                                            let idx = ((by as usize) * fw_usize + bx as usize) * 4;
                                            if idx + 2 < frame.bgra.len() {
                                                sum[0] += frame.bgra[idx + 2] as u32; // R
                                                sum[1] += frame.bgra[idx + 1] as u32; // G
                                                sum[2] += frame.bgra[idx] as u32;     // B
                                                cnt += 1;
                                            }
                                        }
                                    }
                                    let (r, g, b) = if cnt > 0 {
                                        ((sum[0] / cnt) as u8, (sum[1] / cnt) as u8, (sum[2] / cnt) as u8)
                                    } else { (0x80, 0x80, 0x80) };
                                    let a = (mark.props.opacity.clamp(0.0, 1.0) * 255.0) as u32;
                                    let col = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a;
                                    window.paint_quad(fill(Bounds { origin: pt, size: size(bs, bs) }, rgba(col)));
                                }
                            }
                        }
                    }
                    // Toolbar: background + buttons (drawn directly so it is
                    // never covered by the frozen-frame canvas).
                    if !bar_buttons_paint.is_empty() {
                        let (bx, by) = bar_origin;
                        // panel background: hug the buttons, no empty right gap.
                        let max_right = bar_buttons_paint.iter()
                            .map(|b| b.rect.0 + b.rect.2).fold(0.0_f32, f32::max);
                        let max_bottom = bar_buttons_paint.iter()
                            .map(|b| b.rect.1 + b.rect.3).fold(0.0_f32, f32::max);
                        window.paint_quad(gpui::fill(
                            Bounds { origin: point(px(bx * s), px(by * s)),
                                     size: size(px((max_right + 4.0) * s), px((max_bottom + 4.0) * s)) },
                            rgba(0x1E1E1EEE),
                        ));
                        for btn in &bar_buttons_paint {
                            let (rx, ry, rw, rh) = btn.rect;
                            let bx0 = (bx + rx) * s;
                            let by0 = (by + ry) * s;
                            // LumaShot-style: icon buttons have no fill; only
                            // the active tool gets a blue highlight, and colour
                            // swatches paint their own colour. Property chips
                            // get a subtle fill so their labels stay legible.
                            if let Some(c) = btn.color {
                                let inset = if btn.active { 2.0 * s } else { 0.0 };
                                if btn.active {
                                    let outline = if c == 0xFFFFFFFF { 0xFF000000 } else { 0xFFFFFFFF };
                                    window.paint_quad(gpui::fill(
                                        Bounds { origin: point(px(bx0 - 2.0*s), px(by0 - 2.0*s)), size: size(px((rw + 4.0) * s), px((rh + 4.0) * s)) },
                                        gpui_rgba(outline),
                                    ).corner_radii(px(5.0 * s)));
                                }
                                window.paint_quad(gpui::fill(
                                    Bounds { origin: point(px(bx0 + inset), px(by0 + inset)), size: size(px(rw * s - 2.0*inset), px(rh * s - 2.0*inset)) },
                                    gpui_rgba(c),
                                ).corner_radii(px((if btn.active { 3.0 } else { 4.0 }) * s)));
                            } else if btn.active {
                                window.paint_quad(
                                    gpui::fill(
                                        Bounds { origin: point(px(bx0), px(by0)), size: size(px(rw * s), px(rh * s)) },
                                        rgba(0x0078D4FF),
                                    ).corner_radii(px(4.0 * s)),
                                );
                            }
                            if let Some(icon_id) = btn.icon {
                                // LumaShot vector icon, centred in the 32px slot.
                                crate::screenshot::toolbar::draw_icon(
                                    window, icon_id,
                                    (bx0 + 1.0*s, by0 + 1.0*s, bx0 + rw*s, by0 + rh*s),
                                    0xFFFFFFFF,
                                );
                            } else if !btn.label.is_empty() {
                                let run = gpui::TextRun {
                                    len: btn.label.len(), font: gpui::font(".SystemUIFont"),
                                    color: gpui::rgba(0xFFFFFFFF).into(), background_color: None,
                                    underline: None, strikethrough: None,
                                };
                                let shaped = window.text_system().shape_line(
                                    gpui::SharedString::from(btn.label.clone()), px(11.0 * s), &[run], None);
                                let _ = shaped.paint(point(px(bx0 + 3.0*s), px(by0 + 3.0*s)), px(14.0*s), window, cx);
                            }
                            }
                        }
                    // LumaShot-style pixel-grid magnifier: sample 20x20 source pixels,
                    // enlarge 6x with nearest-neighbour, and draw a central crosshair.
                    if magnifier && selection.is_none() && pointer.0 >= origin_x && pointer.1 >= origin_y {
                        let lens = MAGNIFIER_SIZE;
                        let zoom = MAGNIFIER_ZOOM;
                        let source_size = MAGNIFIER_SOURCE as f32;
                        let cell = lens / source_size;
                        let lens_x = ((pointer.0 - origin_x) + 22.0).clamp(0.0, (fw - lens).max(0.0));
                        let lens_y = ((pointer.1 - origin_y) + 24.0).clamp(0.0, (fh - lens).max(0.0));
                        let source_x = ((pointer.0 - origin_x) - source_size / 2.0).clamp(0.0, (fw - source_size).max(0.0));
                        let source_y = ((pointer.1 - origin_y) - source_size / 2.0).clamp(0.0, (fh - source_size).max(0.0));
                        for gy in 0..MAGNIFIER_SOURCE {
                            for gx in 0..MAGNIFIER_SOURCE {
                                let sx = (source_x as u32 + gx as u32).min(frame.width.saturating_sub(1)) as usize;
                                let sy = (source_y as u32 + gy as u32).min(frame.height.saturating_sub(1)) as usize;
                                let idx = (sy * frame.width as usize + sx) * 4;
                                if idx + 3 >= frame.bgra.len() { continue; }
                                let px_color = rgba(((frame.bgra[idx + 2] as u32) << 24)
                                    | ((frame.bgra[idx + 1] as u32) << 16)
                                    | ((frame.bgra[idx] as u32) << 8) | 0xFF);
                                let cell_bounds = Bounds {
                                    origin: point(px((lens_x + 1.0 + gx as f32 * cell) * s), px((lens_y + 1.0 + gy as f32 * cell) * s)),
                                    size: size(px(cell * s), px(cell * s)),
                                };
                                window.paint_quad(fill(cell_bounds, px_color));
                            }
                        }
                        // Reference implementation's lens includes a 1px blue frame
                        // and a two-axis crosshair through the sampled centre.
                        let frame_bounds = Bounds { origin: point(px(lens_x * s), px(lens_y * s)), size: size(px(lens * s), px(lens * s)) };
                        window.paint_quad(gpui::quad(
                            frame_bounds, gpui::Corners::default(), gpui::rgba(0x00000000), gpui::Edges::default(),
                            rgba(0x0078D4FF), gpui::BorderStyle::Solid,
                        ).border_widths(gpui::Edges { top: px(1.0*s), right: px(1.0*s), bottom: px(1.0*s), left: px(1.0*s) }));
                        let cross = rgba(0x1686FFFF);
                        let cross_x = lens_x + lens / 2.0;
                        let cross_y = lens_y + lens / 2.0;
                        window.paint_quad(fill(Bounds { origin: point(px((cross_x - 0.5) * s), px(lens_y * s)), size: size(px(1.0*s), px(lens*s)) }, cross));
                        window.paint_quad(fill(Bounds { origin: point(px(lens_x * s), px((cross_y - 0.5) * s)), size: size(px(lens*s), px(1.0*s)) }, cross));
                        let _ = zoom;
                    }
                },
            ).size_full())
    }
}

fn sample_pixel(frame: &CapturedFrame, p: Pt) -> [u8; 3] {
    let x = (p.0 - frame.origin_x as f32) as i32;
    let y = (p.1 - frame.origin_y as f32) as i32;
    if x < 0 || y < 0 || x >= frame.width as i32 || y >= frame.height as i32 {
        return [0, 0, 0];
    }
    let i = ((y as usize) * frame.width as usize + x as usize) * 4;
    [frame.bgra[i + 2], frame.bgra[i + 1], frame.bgra[i]]
}
