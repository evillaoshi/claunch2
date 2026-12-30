//! Windows-11-like clipboard history panel shown on Win+V.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, MouseButton,
    MouseDownEvent, Render, SharedString, Window, div, prelude::*, px, rgb, rgba,
};
use crate::platform;

use crate::platform::clipboard::{ClipboardEntry, DeletedEntry, SearchCommand};
use crate::platform::clipboard_sensitive;
use crate::theme::Theme;
use crate::ui::text_input::TextInput;

#[derive(Clone, Copy)]
struct ContextMenu {
    id: i64,
    x: f32,
    y: f32,
}

struct NoteEdit {
    id: i64,
    input: Entity<TextInput>,
}

pub struct ClipboardView {
    entries: Vec<ClipboardEntry>,
    query: Entity<TextInput>,
    focus_handle: FocusHandle,
    theme: &'static Theme,
    limit: usize,
    item_font_size: u32,
    mask_sensitive: bool,
    selected: usize,
    menu: Option<ContextMenu>,
    editing: Option<NoteEdit>,
    notice: Option<(String, Instant, u64)>,
    notice_seq: u64,
    undo: Option<(DeletedEntry, Instant)>,
    revealed: HashSet<i64>,
    _appearance_sub: gpui::Subscription,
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
        mask_sensitive: bool,
        theme: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let _appearance_sub = cx.observe_window_appearance(window, |_this, window, cx| {
                        cx.notify();
        });
        let query = cx.new(|cx| TextInput::new("搜索剪贴板历史", "", cx));
        cx.observe(&query, |this, _entity, cx| {
            this.selected = 0;
            cx.notify();
        })
        .detach();
        Self {
            entries,
            query,
            focus_handle: cx.focus_handle(),
            theme,
            limit,
            item_font_size,
            mask_sensitive,
            selected: 0,
            menu: None,
            editing: None,
            notice: None,
            notice_seq: 0,
            undo: None,
            revealed: HashSet::new(),
            _appearance_sub,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.entries = crate::platform::clipboard::load_entries(self.limit);
        let count = self.visible_indices(cx).len();
        self.selected = if count == 0 { 0 } else { self.selected.min(count - 1) };
        cx.notify();
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.query.read(cx).focus_handle(cx);
        window.focus(&handle);
    }

    fn visible_indices(&self, cx: &App) -> Vec<usize> {
        let query = self.query.read(cx).text().trim().to_ascii_lowercase();
        let mut out = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            if query.is_empty() {
                out.push(idx);
                continue;
            }
            let hit = entry.text.to_ascii_lowercase().contains(&query)
                || entry.note.to_ascii_lowercase().contains(&query)
                || entry.source_app.to_ascii_lowercase().contains(&query)
                || entry.source_process.to_ascii_lowercase().contains(&query);
            if hit {
                out.push(idx);
            }
        }
        out
    }

    fn selected_entry(&self, cx: &App) -> Option<ClipboardEntry> {
        let visible = self.visible_indices(cx);
        let &entry_idx = visible.get(self.selected)?;
        self.entries.get(entry_idx).cloned()
    }

    fn entry_by_id(&self, id: i64) -> Option<ClipboardEntry> {
        self.entries.iter().find(|e| e.id == id).cloned()
    }

    fn set_notice(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.notice_seq = self.notice_seq.wrapping_add(1);
        let seq = self.notice_seq;
        self.notice = Some((text.into(), Instant::now(), seq));
        let weak = cx.weak_entity();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_, cx| {
            executor.timer(Duration::from_secs(4)).await;
            let _ = weak.update(cx, |this, cx| {
                if this.notice.as_ref().is_some_and(|(_, _, s)| *s == seq) {
                    this.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn copy_entry_to_clipboard(&mut self, entry: &ClipboardEntry, plain_path: bool, cx: &mut Context<Self>) {
        if crate::platform::clipboard::copy_entry_to_clipboard(entry, plain_path) {
            self.set_notice("已复制到剪贴板", cx);
        } else {
            self.set_notice("无法写入剪贴板", cx);
        }
        cx.notify();
    }

    fn paste_entry(
        &mut self,
        entry: ClipboardEntry,
        plain_path: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = crate::platform::clipboard::remembered_paste_target();
        let uipi = target.is_some_and(|t| crate::platform::win::uipi_target_higher(t.foreground));
        if !crate::platform::clipboard::copy_entry_to_clipboard(&entry, plain_path) {
            self.set_notice("无法写入剪贴板", cx);
            cx.notify();
            return;
        }
        if uipi {
            self.set_notice("目标为管理员窗口，已复制到剪贴板，请按 Ctrl+V 粘贴", cx);
            cx.notify();
            return;
        }
        self.menu = None;
        self.editing = None;
        crate::platform::clipboard::clear_panel_hwnd();
        window.remove_window();
        match target {
            Some(target) => {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(50));
                    crate::platform::win::paste_into_target(target);
                });
            }
            None => crate::platform::log::write("clipboard: no paste target; only clipboard updated"),
        }
    }

    fn paste_by_id(&mut self, id: i64, plain_path: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry_by_id(id) {
            self.paste_entry(entry, plain_path, window, cx);
        }
    }

    fn delete_by_id(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(deleted) = crate::platform::clipboard::delete_entry(id) {
            self.undo = Some((deleted, Instant::now()));
            self.menu = None;
            self.reload(cx);
            self.set_notice("已删除，5 秒内按 Ctrl+Z 撤销", cx);
            cx.notify();
        }
    }

    fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let Some((deleted, when)) = self.undo.take() else {
            return;
        };
        if when.elapsed() > Duration::from_secs(5) {
            self.set_notice("撤销已过期", cx);
            cx.notify();
            return;
        }
        if crate::platform::clipboard::restore_deleted(&deleted, self.limit) {
            self.reload(cx);
            self.set_notice("已恢复删除的条目", cx);
        } else {
            self.set_notice("恢复删除失败", cx);
        }
        cx.notify();
    }

    fn begin_note_edit_by_id(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_by_id(id) else {
            return;
        };
        let input = cx.new(|cx| TextInput::new("备注（Enter 保存，Esc 取消）", entry.note.clone(), cx));
        let handle = input.read(cx).focus_handle(cx);
        self.editing = Some(NoteEdit { id, input });
        self.menu = None;
        window.focus(&handle);
        cx.notify();
    }

    fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else {
            return;
        };
        let text = edit.input.read(cx).text().trim().to_string();
        if crate::platform::clipboard::set_note(edit.id, &text) {
            self.reload(cx);
            if text.is_empty() {
                self.set_notice("备注已清除", cx);
            } else {
                self.set_notice("备注已保存", cx);
            }
        } else {
            self.set_notice("保存备注失败", cx);
        }
        cx.notify();
    }

    fn toggle_pin_by_id(&mut self, id: i64, cx: &mut Context<Self>) {
        let pinned = crate::platform::clipboard::toggle_pin(id);
        self.menu = None;
        self.reload(cx);
        self.set_notice(if pinned { "已置顶（不会被数量上限清理）" } else { "已取消置顶" }, cx);
        cx.notify();
    }

    pub fn apply_search_command(
        &mut self,
        command: SearchCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Route text-editing commands to the note editor when it is open.
        if let Some(edit) = &self.editing {
            let input = edit.input.clone();
            match command {
                SearchCommand::Escape => {
                    self.editing = None;
                    self.set_notice("已取消编辑备注", cx);
                    cx.notify();
                    return;
                }
                SearchCommand::Enter | SearchCommand::ShiftEnter => {
                    self.save_note(cx);
                    return;
                }
                command @ (SearchCommand::Insert(_)
                | SearchCommand::Backspace
                | SearchCommand::Delete
                | SearchCommand::Left
                | SearchCommand::Right
                | SearchCommand::Home
                | SearchCommand::End
                | SearchCommand::SelectAll) => {
                    input.update(cx, |input, cx| {
                        input.apply_search_command(command, window, cx);
                    });
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        match command {
            SearchCommand::Escape => {
                if self.menu.take().is_some() {
                    cx.notify();
                    return;
                }
                if !self.query.read(cx).text().is_empty() {
                    self.query.update(cx, |input, cx| input.set_text("", cx));
                    self.selected = 0;
                    cx.notify();
                } else {
                    crate::platform::clipboard::clear_panel_hwnd();
                    window.remove_window();
                }
            }
            SearchCommand::Up => {
                self.menu = None;
                self.selected = self.selected.saturating_sub(1);
                cx.notify();
            }
            SearchCommand::Down => {
                self.menu = None;
                let count = self.visible_indices(cx).len();
                if count > 0 {
                    self.selected = (self.selected + 1).min(count - 1);
                }
                cx.notify();
            }
            SearchCommand::Enter => {
                if self.menu.take().is_some() {
                    cx.notify();
                    return;
                }
                if let Some(entry) = self.selected_entry(cx) {
                    self.paste_entry(entry, false, window, cx);
                }
            }
            SearchCommand::ShiftEnter => {
                if self.menu.take().is_some() {
                    cx.notify();
                    return;
                }
                if let Some(entry) = self.selected_entry(cx) {
                    self.paste_entry(entry, true, window, cx);
                }
            }
            SearchCommand::Delete => {
                if self.query.read(cx).text().trim().is_empty() {
                    if let Some(entry) = self.selected_entry(cx) {
                        self.delete_by_id(entry.id, cx);
                    }
                } else {
                    self.query.update(cx, |input, cx| {
                        input.apply_search_command(SearchCommand::Delete, window, cx);
                    });
                    cx.notify();
                }
            }
            SearchCommand::Undo => {
                self.undo_delete(cx);
            }
            SearchCommand::EditNote => {
                if let Some(entry) = self.selected_entry(cx) {
                    self.begin_note_edit_by_id(entry.id, window, cx);
                }
            }
            SearchCommand::QuickPaste(slot) => {
                if slot == 0 {
                    return;
                }
                if !self.query.read(cx).text().is_empty() {
                    // While searching, digits type into the search box.
                    let text = ((b'0' + slot as u8) as char).to_string();
                    self.query.update(cx, |input, cx| {
                        input.apply_search_command(SearchCommand::Insert(text), window, cx);
                    });
                    self.selected = 0;
                    cx.notify();
                    return;
                }
                let visible = self.visible_indices(cx);
                if let Some(&entry_idx) = visible.get(slot - 1) {
                    if let Some(entry) = self.entries.get(entry_idx).cloned() {
                        self.paste_entry(entry, false, window, cx);
                    }
                }
            }
            command @ (SearchCommand::Insert(_)
            | SearchCommand::Backspace
            | SearchCommand::Left
            | SearchCommand::Right
            | SearchCommand::Home
            | SearchCommand::End
            | SearchCommand::SelectAll) => {
                self.query.update(cx, |input, cx| {
                    input.apply_search_command(command, window, cx);
                });
                self.selected = 0;
                cx.notify();
            }
        }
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

fn format_remaining(expires_at: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let seconds = (expires_at - now).max(0);
    if seconds < 60 {
        "即将销毁".to_string()
    } else {
        format!("{} 分钟后销毁", (seconds + 59) / 60)
    }
}

impl Render for ClipboardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let muted = theme.muted;
        let text = theme.text;
        let border = theme.border();
        let hover = theme.hover();
        let card = theme.card;
        let frame = theme.frame;
        let accent = theme.accent;

        let visible = self.visible_indices(cx);
        if visible.is_empty() {
            self.selected = 0;
        } else if self.selected >= visible.len() {
            self.selected = visible.len() - 1;
        }
        let needle = self.query.read(cx).text().trim().to_string();
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let mut list = div()
            .id("clipboard-list")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .overflow_y_scroll();

        for (vis_pos, &entry_idx) in visible.iter().enumerate() {
            let entry = &self.entries[entry_idx];
            let id = entry.id;
            let is_selected = vis_pos == self.selected;
            let masked = entry.sensitive && self.mask_sensitive && !self.revealed.contains(&id);
            let first_line = entry.text.lines().next().unwrap_or("");
            let preview = if masked {
                clipboard_sensitive::mask_text(first_line)
            } else {
                first_line.to_string()
            };
            let kind = if entry.kind == 1 { "文件" } else { "文本" };
            let when = format_time(entry.created_at);
            let source = if !entry.source_process.is_empty() {
                entry.source_process.clone()
            } else {
                entry.source_app.chars().take(28).collect()
            };
            let mut meta_parts = vec![kind.to_string(), when];
            if !source.is_empty() {
                meta_parts.push(source);
            }
            if entry.pinned {
                meta_parts.push("置顶".to_string());
            }
            if entry.sensitive {
                meta_parts.push("敏感".to_string());
            }
            if entry.expires_at > now_unix && !entry.pinned {
                meta_parts.push(format_remaining(entry.expires_at));
            }
            let meta = meta_parts.join(" · ");
            let note = entry.note.clone();
            let sensitive = entry.sensitive;
            let revealed_now = self.revealed.contains(&id);
            let mask_enabled = self.mask_sensitive;
            let mut card_div = div()
                .id(SharedString::from(format!("clipboard-{id}")))
                .p(px(4.))
                .flex()
                .flex_col()
                .gap(px(1.))
                .rounded(px(6.))
                .bg(rgb(if is_selected { hover } else { card }))
                .border_1()
                .border_color(rgb(if is_selected { accent } else { border }))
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
                                .flex_1()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_overflow(gpui::TextOverflow::Truncate("".into()))
                                .text_size(px((self.item_font_size / 2).max(7) as f32))
                                .text_color(rgb(muted))
                                .child(SharedString::from(meta)),
                        )
                        .child(
                            div()
                                .text_size(px((self.item_font_size / 2).max(7) as f32))
                                .text_color(rgb(accent))
                                .child("粘贴"),
                        ),
                );

            if !note.is_empty() {
                card_div = card_div.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_overflow(gpui::TextOverflow::Truncate("".into()))
                        .line_height(px((self.item_font_size / 2).max(7) as f32 * 1.2))
                        .text_size(px((self.item_font_size / 2).max(7) as f32))
                        .text_color(rgb(muted))
                        .child(SharedString::from(format!("备注：{note}"))),
                );
            }
            if sensitive && mask_enabled {
                let label = if revealed_now { "隐藏敏感内容" } else { "显示敏感内容" };
                card_div = card_div.child(
                    div()
                        .id(SharedString::from(format!("clipboard-reveal-{id}")))
                        .px(px(4.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(border))
                        .text_size(px((self.item_font_size / 2).max(7) as f32))
                        .text_color(rgb(accent))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            cx.stop_propagation();
                            if !this.revealed.remove(&id) {
                                this.revealed.insert(id);
                            }
                            cx.notify();
                        }))
                        .child(label),
                );
            }

            card_div = card_div
                .on_click(cx.listener(move |this, _event, window, cx| {
                    if this.editing.is_some() {
                        return;
                    }
                    if this.menu.take().is_some() {
                        cx.notify();
                        return;
                    }
                    this.paste_by_id(id, false, window, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let x = event.position.x / px(1.0);
                        let y = event.position.y / px(1.0);
                        let vp = window.viewport_size();
                        let max_x = (f32::from(vp.width) - 190.0).max(0.0);
                        let max_y = (f32::from(vp.height) - 210.0).max(0.0);
                        this.menu = Some(ContextMenu {
                            id,
                            x: x.min(max_x),
                            y: y.min(max_y),
                        });
                        cx.notify();
                    }),
                );
            list = list.child(card_div);
        }

        if visible.is_empty() {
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

        let mut header = div()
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
            );

        if let Some(edit) = &self.editing {
            let input = edit.input.clone();
            let edit_id = edit.id;
            header = header.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .px(px(5.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(card))
                            .border_1()
                            .border_color(rgb(accent))
                            .child(input),
                    )
                    .child(
                        div()
                            .id("clipboard-note-save")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(accent))
                            .text_size(px(11.))
                            .text_color(rgb(text))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                let _ = edit_id;
                                this.save_note(cx);
                            }))
                            .child("保存"),
                    )
                    .child(
                        div()
                            .id("clipboard-note-cancel")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(border))
                            .text_size(px(11.))
                            .text_color(rgb(muted))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.editing = None;
                                this.set_notice("已取消编辑备注", cx);
                                cx.notify();
                            }))
                            .child("取消"),
                    ),
            );
        }

        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(frame))
            .text_size(px(12.))
            .track_focus(&self.focus_handle);

        if let Some((message, _, _)) = &self.notice {
            let msg = message.clone();
            root = root.child(
                div()
                    .mx(px(6.))
                    .mb(px(2.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(rgb(card))
                    .border_1()
                    .border_color(rgb(accent))
                    .text_size(px(11.))
                    .text_color(rgb(text))
                    .child(SharedString::from(msg)),
            );
        }

        root = root
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .px(px(6.))
                    .pb(px(6.))
                    .child(list),
            );

        if let Some(menu) = self.menu {
            if let Some(entry) = self.entry_by_id(menu.id) {
                let id = menu.id;
                let pinned_label = if entry.pinned { "取消置顶" } else { "置顶" };
                let sensitive = entry.sensitive;
                let revealed_now = self.revealed.contains(&id);
                let mask_label = if revealed_now { "隐藏敏感内容" } else { "显示敏感内容" };
                let menu_item = |item_id: String, label: &'static str| {
                    div()
                        .id(SharedString::from(item_id))
                        .px(px(10.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(rgb(text))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(hover)))
                        .child(label)
                };
                let mut menu_div = div()
                    .id("clipboard-context-menu")
                    .absolute()
                    .left(px(menu.x))
                    .top(px(menu.y))
                    .w(px(168.))
                    .flex()
                    .flex_col()
                    .p(px(4.))
                    .rounded(px(6.))
                    .bg(rgb(card))
                    .border_1()
                    .border_color(rgb(border))
                    .occlude();

                menu_div = menu_div
                    .child(
                        menu_item(format!("clipboard-menu-paste-{id}"), "粘贴").on_click(cx.listener(
                            move |this, _event, window, cx| {
                                cx.stop_propagation();
                                this.paste_by_id(id, false, window, cx);
                            },
                        )),
                    )
                    .child(
                        menu_item(format!("clipboard-menu-paste-plain-{id}"), "仅粘贴路径/纯文本")
                            .on_click(cx.listener(move |this, _event, window, cx| {
                                cx.stop_propagation();
                                this.paste_by_id(id, true, window, cx);
                            })),
                    )
                    .child(
                        menu_item(format!("clipboard-menu-copy-{id}"), "复制到剪贴板").on_click(
                            cx.listener(move |this, _event, _window, cx| {
                                cx.stop_propagation();
                                if let Some(entry) = this.entry_by_id(id) {
                                    this.copy_entry_to_clipboard(&entry, false, cx);
                                }
                                this.menu = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        menu_item(format!("clipboard-menu-pin-{id}"), pinned_label).on_click(
                            cx.listener(move |this, _event, _window, cx| {
                                cx.stop_propagation();
                                this.toggle_pin_by_id(id, cx);
                            }),
                        ),
                    )
                    .child(
                        menu_item(format!("clipboard-menu-note-{id}"), "编辑备注").on_click(
                            cx.listener(move |this, _event, window, cx| {
                                cx.stop_propagation();
                                this.begin_note_edit_by_id(id, window, cx);
                            }),
                        ),
                    );
                if sensitive {
                    menu_div = menu_div.child(
                        menu_item(format!("clipboard-menu-mask-{id}"), mask_label).on_click(
                            cx.listener(move |this, _event, _window, cx| {
                                cx.stop_propagation();
                                if !this.revealed.remove(&id) {
                                    this.revealed.insert(id);
                                }
                                this.menu = None;
                                cx.notify();
                            }),
                        ),
                    );
                }
                menu_div = menu_div.child(
                    menu_item(format!("clipboard-menu-delete-{id}"), "删除").on_click(
                        cx.listener(move |this, _event, _window, cx| {
                            cx.stop_propagation();
                            this.delete_by_id(id, cx);
                        }),
                    ),
                );
                root = root.child(menu_div);
            }
        }

        root
    }
}
