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

impl ClipboardView {
    pub fn new(
        entries: Vec<ClipboardEntry>,
        limit: usize,
        item_font_size: u32,
        theme: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new("搜索剪贴板历史", "", cx));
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
            .gap(px(3.))
            .overflow_y_scroll();

        let mut shown = 0usize;
        for entry in &self.entries {
            if shown >= self.limit {
                break;
            }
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
                    .p(px(5.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .rounded(px(6.))
                    .bg(rgb(card))
                    .border_1()
                    .border_color(rgb(border))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(hover)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(self.item_font_size.saturating_sub(2).max(8) as f32))
                                    .text_color(rgb(muted))
                                    .child(SharedString::from(format!("{kind} · {when}"))),
                            )
                            .child(
                                div()
                                    .text_size(px(self.item_font_size.saturating_sub(2).max(8) as f32))
                                    .text_color(rgb(theme.accent))
                                    .child("粘贴"),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_overflow(gpui::TextOverflow::Truncate("".into()))
                            .text_size(px(self.item_font_size as f32))
                            .text_color(rgb(text))
                            .child(SharedString::from(preview)),
                    )
                    .on_click(cx.listener(move |_this, _event, window, _cx| {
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
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(rgb(card))
                            .border_1()
                            .border_color(rgb(border))
                            .child(self.query.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(muted))
                            .child("Win+V 打开 · 点击记录即可粘贴 · 按时间从新到旧排列"),
                    ))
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
