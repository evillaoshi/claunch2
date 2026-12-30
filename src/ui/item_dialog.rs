//! Standalone project properties dialog opened from the popup item menu.

use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, Render,
    SharedString, Stateful, Window, div, prelude::*, px, rgb, rgba,
};

use crate::config::{self, AppConfig, ItemConfig};
use crate::platform;
use crate::platform::monitor::MonitorEvent;
use crate::ui::text_input::TextInput;

const BG: u32 = 0xF3F3F3;
const CARD: u32 = 0xFFFFFF;
const BORDER: u32 = 0xD8D8D8;
const TEXT: u32 = 0x1B1B1B;
const MUTED: u32 = 0x616161;
const ACCENT: u32 = 0x005FB8;
const HOVER: u32 = 0xEDEDED;
const BG_DARK: u32 = 0x202020;
const CARD_DARK: u32 = 0x2B2B2B;
const BORDER_DARK: u32 = 0x3B3B3B;
const TEXT_DARK: u32 = 0xF3F3F3;
const MUTED_DARK: u32 = 0xA6A6A6;
const ACCENT_DARK: u32 = 0x60CDFF;
const HOVER_DARK: u32 = 0x333333;

fn palette(dark: bool) -> (u32, u32, u32, u32, u32, u32, u32) {
    if dark {
        (BG_DARK, CARD_DARK, BORDER_DARK, TEXT_DARK, MUTED_DARK, ACCENT_DARK, HOVER_DARK)
    } else {
        (BG, CARD, BORDER, TEXT, MUTED, ACCENT, HOVER)
    }
}

pub struct ItemPropertiesView {
    page: usize,
    index: usize,
    label: Entity<TextInput>,
    command: Entity<TextInput>,
    args: Entity<TextInput>,
    workdir: Entity<TextInput>,
    icon: Entity<TextInput>,
    focus_handle: FocusHandle,
    sender: async_channel::Sender<MonitorEvent>,
    status: SharedString,
    appearance: crate::theme::SystemAppearance,
    _appearance_sub: gpui::Subscription,
}

impl ItemPropertiesView {
    pub fn new(
        config: &AppConfig,
        page: usize,
        index: usize,
        sender: async_channel::Sender<MonitorEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let item = config
            .pages
            .get(page)
            .and_then(|page| page.items.get(index))
            .cloned()
            .unwrap_or(ItemConfig::empty());
        let label = cx.new(|cx| TextInput::new("程序名称", item.label.clone(), cx));
        let command = cx.new(|cx| TextInput::new("程序或文件路径", item.command.clone(), cx));
        let args = cx.new(|cx| {
            TextInput::new("参数（可选）", item.args.clone().unwrap_or_default(), cx)
                .with_height(px(44.))
        });
        let workdir = cx.new(|cx| {
            TextInput::new(
                "工作目录（可选）",
                item.working_dir.clone().unwrap_or_default(),
                cx,
            )
        });
        let icon = cx.new(|cx| {
            TextInput::new(
                "图标路径（留空使用命令）",
                item.icon.clone().unwrap_or_default(),
                cx,
            )
        });
        let appearance = platform::win::system_appearance();
        let theme = crate::theme::by_id(&config.theme);
        let _appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.appearance = platform::win::system_appearance();
                        cx.notify();
        });
                Self {
            page,
            index,
            label,
            command,
            args,
            workdir,
            icon,
            focus_handle: cx.focus_handle(),
            sender,
            status: "修改后点“确定”保存".into(),
            appearance,
            _appearance_sub,
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut config = config::load_or_create();
        let Some(page) = config.pages.get_mut(self.page) else {
            self.status = "分组已不存在".into();
            cx.notify();
            return;
        };
        let Some(item) = page.items.get_mut(self.index) else {
            self.status = "程序已不存在".into();
            cx.notify();
            return;
        };

        let label = self.label.read(cx).text().trim().to_string();
        let command = self.command.read(cx).text().trim().to_string();
        let args = self.args.read(cx).text().trim().to_string();
        let workdir = self.workdir.read(cx).text().trim().to_string();
        let icon = self.icon.read(cx).text().trim().to_string();

        item.label = if label.is_empty() {
            "未命名".to_string()
        } else {
            label
        };
        item.command = command;
        item.args = (!args.is_empty()).then_some(args);
        item.working_dir = (!workdir.is_empty()).then_some(workdir);
        item.icon = (!icon.is_empty()).then_some(icon);
        item.enabled = true;

        if let Err(err) = config::save(&config) {
            self.status = format!("保存失败：{err}").into();
            cx.notify();
            return;
        }
        if self.sender.try_send(MonitorEvent::ReloadConfig).is_err() {
            platform::log::write("item dialog: failed to send ReloadConfig");
        }
        platform::log::write(&format!(
            "item dialog: saved page {} item {}",
            self.page, self.index
        ));
        window.remove_window();
    }
}

impl Focusable for ItemPropertiesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ItemPropertiesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = self.appearance != crate::theme::SystemAppearance::Light;
        let (bg, card, border, text, muted, accent, hover) = palette(dark);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(bg))
            .text_color(rgb(text))
            .font_family("Segoe UI Variable")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(field("名称", self.label.clone(), dark))
                    .child(field_with_browse(
                        "文件名",
                        self.command.clone(),
                        "browse-command",
                        dark,
                        cx,
                    ))
                    .child(field("参数", self.args.clone(), dark))
                    .child(field("工作目录", self.workdir.clone(), dark))
                    .child(field_with_browse(
                        "图标",
                        self.icon.clone(),
                        "browse-icon",
                        dark,
                        cx,
                    )),
            )
            .child(
                div()
                    .h(px(52.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(rgb(border))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(if dark { MUTED_DARK } else { MUTED }))
                            .child(self.status.clone()),
                    )
                    .child(
                        button("item-dialog-cancel", "取消", false)
                            .on_click(cx.listener(|_this, _event, window, _cx| {
                                window.remove_window();
                            })),
                    )
                    .child(
                        button("item-dialog-ok", "确定", true)
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.confirm(window, cx);
                            })),
                    ),
            )
    }
}

fn field(label: &'static str, input: Entity<TextInput>, dark: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(if dark { MUTED_DARK } else { MUTED }))
                .child(label),
        )
        .child(input)
}

fn field_with_browse(
    label: &'static str,
    input: Entity<TextInput>,
    id: &'static str,
    dark: bool,
    cx: &mut Context<ItemPropertiesView>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(if dark { MUTED_DARK } else { MUTED }))
                .child(label),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().flex_1().child(input.clone()))
                .child(
                    button(id, "浏览...", false).on_click(cx.listener(
                        move |this, _event, window, cx| {
                            if let Some(path) =
                                platform::dialog::pick_file(window, "选择文件")
                            {
                                let text = path.to_string_lossy().to_string();
                                let target = if id == "browse-command" {
                                    &this.command
                                } else {
                                    &this.icon
                                };
                                target.update(cx, |input, cx| input.set_text(text, cx));
                            }
                        },
                    )),
                ),
        )
}

fn button(id: impl Into<gpui::ElementId>, text: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(if primary { ACCENT } else { BORDER }))
        .bg(rgb(if primary { ACCENT } else { CARD }))
        .text_size(px(11.))
        .text_color(rgb(if primary { 0xFFFFFF } else { TEXT }))
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(if primary { 0x0A6CCB } else { HOVER })))
        .child(text)
}
