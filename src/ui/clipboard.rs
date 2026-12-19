//! Windows-11-like clipboard history panel shown on Win+V.

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, Render, SharedString, Window,
    div, prelude::*, px, rgb,
};

use crate::platform::clipboard::ClipboardEntry;
use crate::theme::Theme;
use crate::ui::text_input::TextInput;

pub struct ClipboardView {
    entries: Vec<ClipboardEntry>,
    query: Entity<TextInput>,
    focus_handle: FocusHandle,
    theme: &'static Theme,
    limit: usize,
    item_font_size: u32,
}

/// Calculates the preferred logical window height from the configured visible
/// row count. All stored history entries remain in the scrollable list; this
/// value only decides how many rows fit before scrolling is required.
pub fn preferred_window_height(display_count: usize, entry_count: usize, font_size: u32) -> f32 {
    let rows = display_count.min(entry_count).max(1);
    let content_line = font_size as f32 * 1.15;
    let meta_font = (font_size / 2).max(7) as f32;
    let meta_line = meta_font * 1.1;
    let card_height = 8.0 + content_line + 1.0 + meta_line + 2.0; // padding + 2 rows + border
    let header = 4.0 + (font_size.min(24) as f32) + 6.0 + 4.0; // search box + margins
    let list_padding = 6.0 + 6.0;
    let gaps = (rows.saturating_sub(1)) as f32 * 2.0;
    (header + list_padding + rows as f32 * card_height + gaps + 12.0).round().max(160.0)
}

impl ClipboardView {
    pub fn new(
        entries: Vec<ClipboardEntry>,
        limit: usize,
        item_font_size: u32,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new("搜索剪贴板历史", "", cx));
        cx.observe(&query, |_this, _entity, cx| cx.notify()).detach();
        Self {
            entries,
            query,
            focus_handle: cx.focus_handle(),
            theme,
            limit,
            item_font_size,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.entries = crate::platform::clipboard::load_entries(self.limit);
        cx.notify();
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.query.read(cx).focus_handle(cx);
        window.focus(&handle);
    }

    pub fn apply_search_command(
        &mut self,
        command: crate::platform::clipboard::SearchCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(command, crate::platform::clipboard::SearchCommand::Escape) {
            crate::platform::clipboard::clear_panel_hwnd();
            window.remove_window();
            return;
        }
        self.query.update(cx, |input, cx| {
            input.apply_search_command(command, window, cx);
        });
    }
}

impl Drop for ClipboardView {
    fn drop(&mut self) {
        crate::platform::clipboard::clear_panel_hwnd();
    }
}

impl Focusable for ClipboardView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ClipboardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let muted = theme.muted;
        let text = theme.text;
        let border = theme.border();
        let hover = theme.hover();
        let card = theme.card;
        let frame = theme.frame;

        let query = self.query.read(cx).text().to_string();
        let needle = query.trim().to_ascii_lowercase();
        let mut list = div()
            .id("clipboard-list")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .overflow_y_scroll();

        let mut shown = 0usize;
        for entry in &self.entries {
            if !needle.is_empty() && !entry.text.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            shown += 1;
            let preview = entry.text.lines().next().unwrap_or("").to_string();
            let value = entry.text.clone();
            let kind = if entry.kind == 1 { "文件" } else { "文本" };
            let when = format_time(entry.created_at);
            list = list.child(
                div()
                    .id(SharedString::from(format!("clipboard-{}", entry.id)))
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .rounded(px(6.))
                    .bg(rgb(card))
                    .border_1()
                    .border_color(rgb(border))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(hover)))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_overflow(gpui::TextOverflow::Truncate("".into()))
                            .line_height(px(self.item_font_size as f32 * 1.15))
                            .text_size(px(self.item_font_size as f32))
                            .text_color(rgb(text))
                            .child(SharedString::from(preview)),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .line_height(px((self.item_font_size / 2).max(7) as f32 * 1.1))
                            .child(
                                div()
                                    .text_size(px((self.item_font_size / 2).max(7) as f32))
                                    .text_color(rgb(muted))
                                    .child(SharedString::from(format!("{kind} · {when}"))),
                            )
                            .child(
                                div()
                                    .text_size(px((self.item_font_size / 2).max(7) as f32))
                                    .text_color(rgb(theme.accent))
                                    .child("粘贴"),
                            ),
                    )
                    .on_click(cx.listener(move |_this, _event, window, _cx| {
                        crate::platform::clipboard::clear_panel_hwnd();
                        if crate::platform::clipboard::set_clipboard_text(&value) {
                            crate::platform::clipboard::paste_to_target();
                        }
                        window.remove_window();
                    })),
            );
        }

        if shown == 0 {
            list = list.child(
                div()
                    .p(px(8.))
                    .text_size(px(12.))
                    .text_color(rgb(muted))
                    .child(if needle.is_empty() {
                        "剪贴板历史为空。复制文本或文件后会自动出现在这里。"
                    } else {
                        "没有匹配的剪贴板记录。"
                    }),
            );
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(frame))
            .text_size(px(12.))
            .child(
                div()
                    .px(px(6.))
                    .py(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(card))
                            .border_1()
                            .border_color(rgb(border))
                            .child(self.query.clone()),
                    )
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .px(px(6.))
                    .pb(px(6.))
                    .child(list),
            )
    }
}

fn format_time(created_at: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let seconds = (now - created_at).max(0);
    if seconds < 60 {
        "刚刚".to_string()
    } else if seconds < 3600 {
        format!("{} 分钟前", seconds / 60)
    } else if seconds < 86400 {
        format!("{} 小时前", seconds / 3600)
    } else {
        format!("{} 天前", seconds / 86400)
    }
}
