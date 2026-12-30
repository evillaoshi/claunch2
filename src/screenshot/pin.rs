//! Pinned screenshot ("置顶贴图") window.
//!
//! A borderless, always-on-top GPUI window that displays a cropped screenshot.
//! Mirrors LumaShot's pin: drag to move, X to close, mouse wheel to zoom
//! (with a percentage badge), and a right-click menu (lock / copy / save /
//! close). Model-based items (OCR text, translate, re-recognise) are omitted.

use std::sync::Arc;

use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, Focusable, IntoElement, MouseButton,
    InteractiveElement, MouseDownEvent, ParentElement, Render, ScrollDelta, ScrollWheelEvent, Styled,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    canvas, div, fill, point, px, rgba, size,
};
use image::Frame;
use smallvec::SmallVec;

use windows::Win32::UI::WindowsAndMessaging::{
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

const CLOSE_SIZE: f32 = 22.0;
const TITLE_H: f32 = 30.0;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;
/// Text selection handles (mirror LumaShot pin/selection_tools.cpp).
const HANDLE_RADIUS: f32 = 5.5;
const HANDLE_HIT_RADIUS: f32 = 10.0;
const HANDLE_STEM: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OcrHandle { Start, End }

#[derive(Clone, Copy)]
struct OcrHandleDrag {
    /// Which endpoint of the selection moves (true = caret, false = anchor).
    endpoint_is_caret: bool,
    off_x: f32,
    off_y: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PinMenu {
    Lock,
    Copy,
    Save,
    Ocr,
    Close,
}

pub struct PinView {
    focus_handle: FocusHandle,
    image: Arc<gpui::RenderImage>,
    /// Original top-down BGRA bytes, kept for copy/save.
    bgra: Vec<u8>,
    width: f32,
    height: f32,
    zoom: f32,
    locked: bool,
    menu_open: bool,
    menu_pos: (f32, f32),
    badge_until: Option<std::time::Instant>,
    done: bool,
    ocr: Option<OcrState>,
    ocr_selecting: bool,
    ocr_handle: Option<OcrHandleDrag>,
}

#[derive(Clone, Debug)]
pub(crate) struct OcrWord {
    pub(crate) text: String,
    pub(crate) rect: (f32, f32, f32, f32),
    pub(crate) line: u32,
}

#[derive(Clone, Debug, Default)]
struct OcrState {
    words: Vec<OcrWord>,
    /// Caret positions (0..=words.len()) like LumaShot's ocr::Selection{anchor,caret}.
    anchor: Option<usize>,
    caret: Option<usize>,
    recognizing: bool,
    error: Option<String>,
}

impl OcrState {
    fn ordered(&self) -> Option<(usize, usize)> {
        let (Some(a), Some(b)) = (self.anchor, self.caret) else { return None; };
        let n = self.words.len();
        let a = a.min(n);
        let b = b.min(n);
        if a == b { None } else if a < b { Some((a, b)) } else { Some((b, a)) }
    }

    fn selected_text(&self) -> String {
        let Some((lo, hi)) = self.ordered() else { return String::new(); };
        let mut out = String::new();
        let mut prev_line: Option<u32> = None;
        for w in &self.words[lo..hi] {
            if let Some(pl) = prev_line {
                if pl != w.line { out.push_str("\r\n"); }
            }
            out.push_str(&w.text);
            prev_line = Some(w.line);
        }
        out
    }

    /// Merge selected glyphs per line into one box per line (LumaShot SelectionBoxes).
    fn selection_boxes(&self) -> Vec<(f32, f32, f32, f32)> {
        let Some((lo, hi)) = self.ordered() else { return Vec::new(); };
        let mut boxes: Vec<(f32, f32, f32, f32)> = Vec::new();
        let mut cur_line: Option<u32> = None;
        for w in &self.words[lo..hi] {
            let r = w.rect;
            if cur_line == Some(w.line) {
                let b = boxes.last_mut().unwrap();
                b.0 = b.0.min(r.0);
                b.1 = b.1.min(r.1);
                b.2 = b.2.max(r.2);
                b.3 = b.3.max(r.3);
            } else {
                boxes.push(r);
                cur_line = Some(w.line);
            }
        }
        boxes
    }

    /// Start handle above the first selected line's left edge, end handle below the
    /// last selected line's right edge (LumaShot TextHandles; coordinates in image px).
    fn handles(&self) -> Option<((f32, f32), (f32, f32))> {
        let boxes = self.selection_boxes();
        let first = *boxes.first()?;
        let last = *boxes.last()?;
        Some(((first.0, first.1 - 5.0), (last.2, last.3 + 5.0)))
    }

    /// LumaShot ocr::Hit: returns a caret position (0..=words.len()).
    /// nearest=false requires the point inside a glyph box; nearest=true picks the
    /// closest glyph and places the caret before/after it by x vs glyph center.
    fn caret_at(&self, x: f32, y: f32, nearest: bool, max_dist: Option<f32>) -> Option<usize> {
        if self.words.is_empty() { return None; }
        let mut best: Option<(usize, f32)> = None;
        for (i, w) in self.words.iter().enumerate() {
            let (l, t, r, b) = w.rect;
            let inside = x >= l && x <= r && y >= t && y <= b;
            let dx = (l - x).max(0.0).max(x - r);
            let dy = (t - y).max(0.0).max(y - b);
            let d = dx * dx + dy * dy * 4.0;
            if inside || nearest {
                if best.map_or(true, |(_, bd)| d < bd) { best = Some((i, d)); }
                if inside && !nearest { break; }
            }
        }
        let (i, d) = best?;
        if let Some(max) = max_dist {
            if d > max * max { return None; }
        }
        let w = &self.words[i];
        Some(i + if x > (w.rect.0 + w.rect.2) * 0.5 { 1 } else { 0 })
    }

    fn word_index_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.words.is_empty() { return None; }
        let mut best: Option<(usize, f32)> = None;
        for (i, w) in self.words.iter().enumerate() {
            let (l, t, r, b) = w.rect;
            if x >= l && x <= r && y >= t && y <= b { return Some(i); }
            let dx = (l - x).max(0.0).max(x - r);
            let dy = (t - y).max(0.0).max(y - b);
            let d = dx * dx + dy * dy * 4.0;
            if best.map_or(true, |(_, bd)| d < bd) { best = Some((i, d)); }
        }
        best.filter(|(_, d)| *d <= 16.0 * 16.0).map(|(i, _)| i)
    }

    /// Select whole word for a double click / whole line for a triple click (mirrors LumaShot Word()).
    fn word_range(&self, index: usize, entire_line: bool) -> (usize, usize) {
        let Some(g) = self.words.get(index) else { return (0, 0); };
        if entire_line {
            let line = g.line;
            let mut a = index;
            while a > 0 && self.words[a - 1].line == line { a -= 1; }
            let mut b = index + 1;
            while b < self.words.len() && self.words[b].line == line { b += 1; }
            return (a, b);
        }
        let cat = |s: &str| -> u8 {
            match s.chars().next() {
                Some(c) if c.is_ascii_alphanumeric() || c == '_' => 1,
                Some(c) if ('\u{3400}'..='\u{9fff}').contains(&c) => 2,
                _ => 0,
            }
        };
        let c = cat(&g.text);
        if c == 0 { return (index, index + 1); }
        let line = g.line;
        let mut a = index;
        while a > 0 && self.words[a - 1].line == line && cat(&self.words[a - 1].text) == c { a -= 1; }
        let mut b = index + 1;
        while b < self.words.len() && self.words[b].line == line && cat(&self.words[b].text) == c { b += 1; }
        (a, b)
    }
}

impl PinView {
    pub fn new(bgra: Vec<u8>, width: u32, height: u32, cx: &mut Context<Self>) -> Self {
        let img = image::ImageBuffer::from_raw(width, height, bgra.clone()).expect("pin image buffer");
        let render = Arc::new(gpui::RenderImage::new(SmallVec::from_elem(Frame::new(img), 1)));
        Self {
            focus_handle: cx.focus_handle(),
            image: render,
            bgra,
            width: width as f32,
            height: height as f32,
            zoom: 1.0,
            locked: false,
            menu_open: false,
            menu_pos: (0.0, 0.0),
            badge_until: None,
            done: false,
            ocr: None,
            ocr_selecting: false,
            ocr_handle: None,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done { return; }
        self.done = true;
        window.remove_window();
        cx.notify();
    }

    fn apply_window_size(&self, window: &mut Window) {
        // Use GPUI's resize so its internal bounds stay in sync with the
        // native window. The old native SetWindowPos left GPUI bounds stale,
        // which pushed the close button (drawn at the image's right edge)
        // outside the visible area after zooming.
        let w = (self.width * self.zoom).round().max(32.0);
        let h = (self.height * self.zoom).round().max(32.0) + TITLE_H;
        window.resize(size(px(w), px(h)));
        if let Some(hwnd) = crate::platform::win::hwnd(window) {
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    fn start_ocr(&mut self, cx: &mut Context<Self>) {
        if self.ocr.as_ref().is_some_and(|o| o.recognizing) { return; }
        self.ocr = Some(OcrState { recognizing: true, ..Default::default() });
        let bgra = self.bgra.clone();
        let width = self.width as u32;
        let height = self.height as u32;
        let weak = cx.weak_entity();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_, cx| {
            let result = executor.spawn(async move { crate::screenshot::ocr::recognize(bgra, width, height) }).await;
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(words) => {
                        crate::platform::log::write(&format!("pin: OCR recognized {} words", words.len()));
                        this.ocr = Some(OcrState { words, recognizing: false, ..Default::default() })
                    },
                    Err(error) => {
                        crate::platform::log::write(&format!("pin: OCR failed: {error}"));
                        this.ocr = Some(OcrState { recognizing: false, error: Some(error), ..Default::default() })
                    },
                }
                cx.notify();
            });
        }).detach();
    }

    fn copy_selected_ocr(&self) {
        if let Some(ocr) = &self.ocr {
            let text = ocr.selected_text();
            if !text.is_empty() {
                let sel = ocr.ordered().map(|(a, b)| format!("{a}..{b}")).unwrap_or_default();
                crate::platform::log::write(&format!("pin: OCR copy {} chars (sel {sel}): {text:?}", text.chars().count()));
                let _ = crate::platform::clipboard::set_clipboard_text(&text);
            }
        }
    }

    fn menu_items() -> &'static [(PinMenu, &'static str)] {
        &[
            (PinMenu::Lock, "锁定/解锁"),
            (PinMenu::Copy, "复制图片"),
            (PinMenu::Save, "保存图片..."),
            (PinMenu::Ocr, "识别文字"),
            (PinMenu::Close, "关闭贴图"),
        ]
    }

    /// Handle a click on the open context menu. Returns true if consumed.
    fn menu_click(&mut self, item: PinMenu, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.menu_open = false;
        match item {
            PinMenu::Lock => { self.locked = !self.locked; return true; }
            PinMenu::Close => { self.close(window, cx); return true; }
            PinMenu::Copy => {
                let w = self.width as u32;
                let h = self.height as u32;
                match crate::screenshot::export::publish_to_clipboard(&self.bgra, w, h, None) {
                    Ok(()) => crate::platform::log::write("pin: copied image to clipboard"),
                    Err(err) => crate::platform::log::write(&format!("pin: copy failed: {err}")),
                }
                return true;
            }
            PinMenu::Ocr => { self.start_ocr(cx); return true; }
            PinMenu::Save => {
                let w = self.width as u32;
                let h = self.height as u32;
                if let Some(path) = crate::platform::dialog::save_png("pin.png") {
                    let rgba = crate::screenshot::session::bgra_to_rgba(&self.bgra);
                    if let Ok(bytes) = crate::screenshot::export::encode(
                        &rgba, w, h, crate::screenshot::export::ImageFormat::Png)
                    {
                        if std::fs::write(&path, &bytes).is_ok() {
                            crate::platform::log::write(&format!("pin: saved {}", path.display()));
                        }
                    }
                }
                return true;
            }
        }
    }
}

impl Focusable for PinView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus_handle.clone() }
}

impl PinView {
    fn ocr_handle_hit(&self, x: f32, y: f32) -> Option<OcrHandle> {
        let ocr = self.ocr.as_ref()?;
        let (start, end) = ocr.handles()?;
        let sx = start.0 * self.zoom;
        let sy = TITLE_H + start.1 * self.zoom;
        let ex = end.0 * self.zoom;
        let ey = TITLE_H + end.1 * self.zoom;
        if (x - sx).hypot(y - sy) <= HANDLE_HIT_RADIUS { return Some(OcrHandle::Start); }
        if (x - ex).hypot(y - ey) <= HANDLE_HIT_RADIUS { return Some(OcrHandle::End); }
        None
    }

    fn log_ocr_selection(&self, tag: &str) {
        let Some(ocr) = self.ocr.as_ref() else { return; };
        if let Some((a, b)) = ocr.ordered() {
            let (start, end) = ocr.handles().unwrap_or(((0.0, 0.0), (0.0, 0.0)));
            crate::platform::log::write(&format!(
                "pin: OCR {tag} sel {a}..{b} start=({:.1},{:.1}) end=({:.1},{:.1})",
                start.0, start.1, end.0, end.1
            ));
        } else {
            crate::platform::log::write(&format!("pin: OCR {tag} selection cleared"));
        }
    }

    fn finish_ocr_pointer(&mut self, log: bool, cx: &mut Context<Self>) {
        let had_handle = self.ocr_handle.take().is_some();
        let was_selecting = self.ocr_selecting;
        self.ocr_selecting = false;
        if log && (had_handle || was_selecting) {
            self.log_ocr_selection(if had_handle { "handle" } else { "drag" });
        }
        cx.notify();
    }
}

impl Render for PinView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let image = self.image.clone();
        let zoom = self.zoom;
        let img_w = self.width * zoom;
        let img_h = self.height * zoom;
        let win_w = img_w;
        // Close button lives in the fixed title bar, never scaled/moved by zoom.
        let close_x = win_w - CLOSE_SIZE - 6.0;
        let close_y = (TITLE_H - CLOSE_SIZE) * 0.5;
        let show_badge = self.badge_until.map(|t| t.elapsed().as_millis() < 1100).unwrap_or(false);
        let menu_open = self.menu_open;
        let menu_pos = self.menu_pos;
        let locked = self.locked;
        let ocr = self.ocr.clone();
        let ocr_title = ocr.as_ref().map(|state| {
            if state.recognizing { "贴图 · 正在识别文字…" }
            else if state.error.is_some() { "贴图 · OCR失败" }
            else if !state.words.is_empty() { "贴图 · 已识别文字" }
            else { "贴图" }
        }).unwrap_or("贴图");

        div()
            .size_full()
            .bg(rgba(0x00000000))
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                let x = event.position.x / px(1.0);
                let y = event.position.y / px(1.0);
                // Menu hit test first.
                if this.menu_open {
                    let (mx, my) = this.menu_pos;
                    let row_h = 26.0;
                    let rel_x = x - mx;
                    let rel_y = y - my;
                    if rel_x >= 0.0 && rel_x <= 150.0 && rel_y >= 0.0 {
                        let idx = (rel_y / row_h) as usize;
                        if let Some(&(item, _)) = Self::menu_items().get(idx) {
                            this.menu_click(item, window, cx);
                            return;
                        }
                    }
                    this.menu_open = false;
                    cx.notify();
                    return;
                }
                if x >= close_x && x <= close_x + CLOSE_SIZE
                    && y >= close_y && y <= close_y + CLOSE_SIZE
                {
                    this.close(window, cx);
                    return;
                }
                // 1) Selection handles (start/end) take priority over text.
                if let Some(handle) = this.ocr_handle_hit(x, y) {
                    let ix = x / this.zoom;
                    let iy = (y - TITLE_H) / this.zoom;
                    if let Some(ocr) = this.ocr.as_ref() {
                        let a = ocr.anchor.unwrap_or(0);
                        let b = ocr.caret.unwrap_or(0);
                        // Start handle moves the smaller endpoint, end handle the larger one.
                        let endpoint_is_caret = match handle {
                            OcrHandle::Start => a > b,
                            OcrHandle::End => a <= b,
                        };
                        let boxes = ocr.selection_boxes();
                        let (bx, by) = if handle == OcrHandle::Start {
                            let b = boxes.first().copied().unwrap_or((0.0, 0.0, 0.0, 0.0));
                            (b.0, (b.1 + b.3) * 0.5)
                        } else {
                            let b = boxes.last().copied().unwrap_or((0.0, 0.0, 0.0, 0.0));
                            (b.2, (b.1 + b.3) * 0.5)
                        };
                        this.ocr_handle = Some(OcrHandleDrag { endpoint_is_caret, off_x: bx - ix, off_y: by - iy });
                        this.ocr_selecting = false;
                        cx.notify();
                        return;
                    }
                }
                // 2) OCR text click/drag: caret-based selection; falls back to nearest
                //    glyph so selecting the first/last word is easy.
                let ix = x / this.zoom;
                let iy = (y - TITLE_H) / this.zoom;
                let ocr_down = this.ocr.as_ref().and_then(|ocr| {
                    if ocr.recognizing || ocr.words.is_empty() { return None; }
                    let caret = ocr.caret_at(ix, iy, false, None)
                        .or_else(|| ocr.caret_at(ix, iy, true, Some(16.0)))?;
                    Some((caret, ocr.word_index_at(ix, iy)))
                });
                if let Some((caret, word)) = ocr_down {
                    if event.click_count >= 2 {
                        this.ocr_selecting = false;
                        if let (Some(word), Some(ocr)) = (word, this.ocr.as_mut()) {
                            let (a, b) = ocr.word_range(word, event.click_count >= 3);
                            ocr.anchor = Some(a);
                            ocr.caret = Some(b);
                        }
                    } else {
                        this.ocr_selecting = true;
                        if let Some(ocr) = this.ocr.as_mut() {
                            ocr.anchor = Some(caret);
                            ocr.caret = Some(caret);
                        }
                    }
                    cx.notify();
                    return;
                }
                if !this.locked {
                    crate::platform::win::begin_window_drag(window);
                }
            }))
            .on_mouse_move(cx.listener(move |this, event: &gpui::MouseMoveEvent, _window, cx| {
                let Some(hd) = this.ocr_handle else {
                    if !this.ocr_selecting { return; }
                    let x = event.position.x / px(1.0);
                    let y = event.position.y / px(1.0);
                    let ix = x / this.zoom;
                    let iy = (y - TITLE_H) / this.zoom;
                    if let Some(caret) = this.ocr.as_ref().and_then(|o| o.caret_at(ix, iy, true, None)) {
                        if let Some(ocr) = this.ocr.as_mut() { ocr.caret = Some(caret); }
                        cx.notify();
                    }
                    return;
                };
                // Dragging a start/end handle: keep the grabbed offset so the boundary
                // doesn't jump to the cursor's exact x/y (mirrors LumaShot handle offset).
                let x = event.position.x / px(1.0);
                let y = event.position.y / px(1.0);
                let ix = x / this.zoom + hd.off_x;
                let iy = (y - TITLE_H) / this.zoom + hd.off_y;
                if let Some(caret) = this.ocr.as_ref().and_then(|o| o.caret_at(ix, iy, true, None)) {
                    if let Some(ocr) = this.ocr.as_mut() {
                        if hd.endpoint_is_caret { ocr.caret = Some(caret); } else { ocr.anchor = Some(caret); }
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _event: &gpui::MouseUpEvent, _window, cx| {
                this.finish_ocr_pointer(true, cx);
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _event: &gpui::MouseUpEvent, _window, cx| {
                this.finish_ocr_pointer(true, cx);
            }))
            .on_mouse_cancel(cx.listener(|this, _event, _window, cx| {
                this.finish_ocr_pointer(false, cx);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if event.keystroke.modifiers.control && key == "c" { this.copy_selected_ocr(); cx.notify(); }
                else if event.keystroke.modifiers.control && key == "a" {
                    if let Some(ocr) = this.ocr.as_mut() {
                        if !ocr.words.is_empty() { ocr.anchor = Some(0); ocr.caret = Some(ocr.words.len()); }
                    }
                    cx.notify();
                } else if key == "escape" {
                    let had = this.ocr.as_ref().is_some_and(|o| o.ordered().is_some());
                    if had {
                        if let Some(ocr) = this.ocr.as_mut() { ocr.anchor = None; ocr.caret = None; }
                        cx.notify();
                    } else {
                        this.close(window, cx);
                    }
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                this.menu_open = true;
                this.menu_pos = (event.position.x / px(1.0), event.position.y / px(1.0));
                cx.notify();
            }))
            .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, window, cx| {
                let delta = match &event.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => p.y / px(40.0),
                };
                if delta.abs() < 0.01 { return; }
                let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
                this.zoom = (this.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
                this.badge_until = Some(std::time::Instant::now());
                this.apply_window_size(window);
                cx.notify();
            }))
            .child(canvas(
                move |_bounds, _window, _cx| (image, img_w, img_h, zoom, close_x, close_y, show_badge, menu_open, menu_pos, locked, ocr),
                move |_bounds, (image, img_w, img_h, zoom, close_x, close_y, show_badge, menu_open, menu_pos, locked, ocr), window, cx| {
                    // Fixed caption bar (Windows-like): does NOT scale with zoom.
                    // The close button and title live here so zooming never loses
                    // them. The old scaled shadow/border frame is removed.
                    let bar = Bounds { origin: point(px(0.), px(0.)), size: size(px(img_w), px(TITLE_H)) };
                    window.paint_quad(fill(bar, rgba(0x2B2B2BF2)));
                    // thin bottom separator
                    window.paint_quad(fill(Bounds { origin: point(px(0.), px(TITLE_H - 1.0)), size: size(px(img_w), px(1.0)) }, rgba(0x565656FF)));
                    // Title text
                    let title = if locked { "贴图 (已锁定)" } else { ocr_title };
                    let run = gpui::TextRun { len: title.len(), font: gpui::font(".SystemUIFont"), color: gpui::rgba(0xE6E6E6FF).into(), background_color: None, underline: None, strikethrough: None };
                    let shaped = window.text_system().shape_line(gpui::SharedString::from(title), px(12.0), &[run], None);
                    let _ = shaped.paint(point(px(10.0), px((TITLE_H - 14.0) * 0.5)), px(16.0), window, cx);
                    // Image below the caption bar.
                    let bounds = Bounds { origin: point(px(0.), px(TITLE_H)), size: size(px(img_w), px(img_h)) };
                    let _ = window.paint_image(bounds, gpui::Corners::default(), image, 0, false);
                    if let Some(ocr) = &ocr {
                        // Per-line merged selection boxes (LumaShot SelectionBoxes).
                        for b in ocr.selection_boxes() {
                            window.paint_quad(fill(Bounds {
                                origin: point(px(b.0 * zoom), px(TITLE_H + b.1 * zoom)),
                                size: size(px((b.2 - b.0) * zoom), px((b.3 - b.1) * zoom)),
                            }, rgba(0x3388FF52)));
                        }
                        // Start/end selection handles (LumaShot DrawTextHandles):
                        // blue dots with a stem, start above the first line, end below the last.
                        if let Some((start, end)) = ocr.handles() {
                            let sx = start.0 * zoom;
                            let sy = TITLE_H + start.1 * zoom;
                            let ex = end.0 * zoom;
                            let ey = TITLE_H + end.1 * zoom;
                            for (hx, hy, up) in [(sx, sy, false), (ex, ey, true)] {
                                let sw = 1.7;
                                let top = if up { hy - HANDLE_STEM } else { hy };
                                window.paint_quad(fill(Bounds {
                                    origin: point(px(hx - sw * 0.5), px(top)),
                                    size: size(px(sw), px(HANDLE_STEM)),
                                }, rgba(0x087CFFFF)));
                                let mut q = fill(Bounds {
                                    origin: point(px(hx - HANDLE_RADIUS), px(hy - HANDLE_RADIUS)),
                                    size: size(px(HANDLE_RADIUS * 2.0), px(HANDLE_RADIUS * 2.0)),
                                }, rgba(0x087CFFFF));
                                q.corner_radii = gpui::Corners::from(px(HANDLE_RADIUS));
                                window.paint_quad(q);
                            }
                        }
                    }
                    // Close button (fixed in caption bar).
                    let cb = Bounds { origin: point(px(close_x), px(close_y)), size: size(px(CLOSE_SIZE), px(CLOSE_SIZE)) };
                    window.paint_quad(fill(cb, rgba(0x3C3C3CFF)));
                    let pad = 6.0;
                    let mut p = gpui::PathBuilder::stroke(px(1.5));
                    p.move_to(point(px(close_x + pad), px(close_y + pad)));
                    p.line_to(point(px(close_x + CLOSE_SIZE - pad), px(close_y + CLOSE_SIZE - pad)));
                    p.move_to(point(px(close_x + CLOSE_SIZE - pad), px(close_y + pad)));
                    p.line_to(point(px(close_x + pad), px(close_y + CLOSE_SIZE - pad)));
                    if let Ok(path) = p.build() { window.paint_path(path, rgba(0xFFFFFFFF)); }
                    // Zoom badge (top-left of the image area, below caption).
                    if show_badge {
                        let label = format!("{}%", (zoom * 100.0).round() as i32);
                        let bb = Bounds { origin: point(px(8.0), px(TITLE_H + 6.0)), size: size(px(64.0), px(22.0)) };
                        window.paint_quad(fill(bb, rgba(0x000000CC)));
                        let run = gpui::TextRun { len: label.len(), font: gpui::font(".SystemUIFont"), color: gpui::rgba(0xFFFFFFFF).into(), background_color: None, underline: None, strikethrough: None };
                        let shaped = window.text_system().shape_line(gpui::SharedString::from(label), px(12.0), &[run], None);
                        let _ = shaped.paint(point(px(12.0), px(TITLE_H + 9.0)), px(16.0), window, cx);
                    }
                    // Context menu
                    if menu_open {
                        let items = Self::menu_items();
                        let mh = items.len() as f32 * 26.0;
                        let mb = Bounds {
                            origin: point(px(menu_pos.0), px(menu_pos.1)),
                            size: size(px(150.0), px(mh)),
                        };
                        window.paint_quad(fill(mb, rgba(0x2B2B2BF0)));
                        for (idx, (_item, label)) in items.iter().enumerate() {
                            let run = gpui::TextRun { len: label.len(), font: gpui::font(".SystemUIFont"), color: gpui::rgba(0xFFFFFFFF).into(), background_color: None, underline: None, strikethrough: None };
                            let shaped = window.text_system().shape_line(gpui::SharedString::from(*label), px(12.0), &[run], None);
                            let _ = shaped.paint(point(px(menu_pos.0 + 12.0), px(menu_pos.1 + idx as f32 * 26.0 + 5.0)), px(16.0), window, cx);
                        }
                    }
                },
            ))
    }
}

/// Open a pinned-screenshot window at the given virtual-desktop position.
pub fn start(bgra: Vec<u8>, width: u32, height: u32, at_x: f32, at_y: f32, auto_ocr: bool, cx: &mut App) {
    let bounds = Bounds {
        origin: point(px(at_x), px(at_y)),
        size: size(px(width as f32), px(height as f32 + TITLE_H)),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None, focus: false, show: true, kind: WindowKind::PopUp,
        is_movable: false, is_resizable: false, is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("claunch2-pin".to_string()),
        ..Default::default()
    };
    let result = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| PinView::new(bgra, width, height, cx));
        if auto_ocr {
            view.update(cx, |pin, cx| pin.start_ocr(cx));
        }
        if let Some(hwnd) = crate::platform::win::hwnd(window) {
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        view
    });
    if let Err(err) = result {
        crate::platform::log::write(&format!("pin: open_window failed: {err:?}"));
    }
}
