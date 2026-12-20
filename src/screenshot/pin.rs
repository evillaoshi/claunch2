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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PinMenu {
    Lock,
    Copy,
    Save,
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

    fn menu_items() -> &'static [(PinMenu, &'static str)] {
        &[
            (PinMenu::Lock, "锁定/解锁"),
            (PinMenu::Copy, "复制图片"),
            (PinMenu::Save, "保存图片..."),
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
                if !this.locked {
                    crate::platform::win::begin_window_drag(window);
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
                move |_bounds, _window, _cx| (image, img_w, img_h, zoom, close_x, close_y, show_badge, menu_open, menu_pos, locked),
                move |_bounds, (image, img_w, img_h, zoom, close_x, close_y, show_badge, menu_open, menu_pos, locked), window, cx| {
                    // Fixed caption bar (Windows-like): does NOT scale with zoom.
                    // The close button and title live here so zooming never loses
                    // them. The old scaled shadow/border frame is removed.
                    let bar = Bounds { origin: point(px(0.), px(0.)), size: size(px(img_w), px(TITLE_H)) };
                    window.paint_quad(fill(bar, rgba(0x2B2B2BF2)));
                    // thin bottom separator
                    window.paint_quad(fill(Bounds { origin: point(px(0.), px(TITLE_H - 1.0)), size: size(px(img_w), px(1.0)) }, rgba(0x565656FF)));
                    // Title text
                    let title = if locked { "贴图 (已锁定)" } else { "贴图" };
                    let run = gpui::TextRun { len: title.len(), font: gpui::font(".SystemUIFont"), color: gpui::rgba(0xE6E6E6FF).into(), background_color: None, underline: None, strikethrough: None };
                    let shaped = window.text_system().shape_line(gpui::SharedString::from(title), px(12.0), &[run], None);
                    let _ = shaped.paint(point(px(10.0), px((TITLE_H - 14.0) * 0.5)), px(16.0), window, cx);
                    // Image below the caption bar.
                    let bounds = Bounds { origin: point(px(0.), px(TITLE_H)), size: size(px(img_w), px(img_h)) };
                    let _ = window.paint_image(bounds, gpui::Corners::default(), image, 0, false);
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
pub fn start(bgra: Vec<u8>, width: u32, height: u32, at_x: f32, at_y: f32, cx: &mut App) {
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
