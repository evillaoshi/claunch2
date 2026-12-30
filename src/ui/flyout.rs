use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, MouseButton, ObjectFit, Pixels, Point, Render, RenderImage, ScrollDelta,
    ScrollWheelEvent, SharedString, Subscription, TextOverflow, Window, div, img, prelude::*, px, rgb,
};

use crate::config::{self, AppConfig};
use crate::model::Page;
use crate::platform;
use crate::platform::monitor::MonitorEvent;
use crate::ui::text_input::TextInput;
use crate::ui::{label_line_height, tile_height};

// Compact layout modelled on the reference window (577x154 at 100% DPI):
// 12 columns x 2 rows, ~48x56 cells, 1px panel padding, 18px header, 22px tabs.
const TILE_W: f32 = 48.0;
const PADDING: f32 = 1.0;
const HEADER_H: f32 = 18.0;
// The tab label was increased by 30% (10px -> 13px); the row and item heights
// grow with it so the larger line box is not clipped.
const TAB_H: f32 = 25.0;
const TAB_ITEM_H: f32 = 21.0;
const TAB_FONT: f32 = 13.0;
const TAB_LINE: f32 = 17.0;


#[derive(Clone)]
struct DragItem {
    page: usize,
    index: usize,
    label: String,
    icon: Option<Arc<RenderImage>>,
    tint: u32,
    icon_size: f32,
    label_size: f32,
    show_labels: bool,
    tile_h: f32,
    bg: u32,
    text: u32,
    border: u32,
}

struct DragPreview {
    label: String,
    icon: Option<Arc<RenderImage>>,
    tint: u32,
    icon_size: f32,
    label_size: f32,
    show_labels: bool,
    tile_h: f32,
    bg: u32,
    text: u32,
    border: u32,
    position: Point<Pixels>,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let label_line = label_line_height(self.label_size);
        let label_top = ((self.tile_h - (self.icon_size + 2.0 + label_line)) / 2.0)
            .max(0.0)
            .floor();

        let mut tile = div()
            .w(px(TILE_W))
            .h(px(self.tile_h))
            .flex()
            .flex_col()
            .items_center()
            .rounded(px(6.))
            .bg(rgb(self.bg))
            .opacity(0.94)
            .border_1()
            .border_color(rgb(self.border))
            .shadow_md();

        if self.show_labels {
            tile = tile.justify_start().pt(px(label_top)).gap(px(2.));
        } else {
            tile = tile.justify_center();
        }

        if let Some(icon) = self.icon.clone() {
            tile = tile.child(img(icon).size(px(self.icon_size)).object_fit(ObjectFit::Contain));
        } else {
            let initial = self.label.chars().next().unwrap_or('?').to_string();
            tile = tile.child(
                div()
                    .size(px(self.icon_size))
                    .rounded(px(6.))
                    .bg(rgb(self.tint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((self.icon_size * 0.44).max(10.)))
                    .text_color(rgb(0xFFFFFF))
                    .child(initial),
            );
        }

        if self.show_labels {
            tile = tile.child(
                div()
                    .w(px(TILE_W - 2.0))
                    // Truncate at the right edge with an empty suffix: show
                    // as many leading characters as fit, but never draw "...".
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_overflow(TextOverflow::Truncate("".into()))
                    .text_center()
                    .font_family("SimSun")
                    .text_size(px(self.label_size))
                    .line_height(px(label_line))
                    .text_color(rgb(self.text))
                    .child(SharedString::from(self.label.clone())),
            );
        }

        div()
            .pl(self.position.x - px(TILE_W / 2.0))
            .pt(self.position.y - px(self.tile_h / 2.0))
            .child(tile)
    }
}

/// In-panel context menu for the tab bar. It is drawn by GPUI itself instead
/// of a native popup menu: a native `TrackPopupMenu` started from a mouse-up
/// handler can treat that same button release as a menu selection, which made
/// a right click jump straight into the "insert group" dialog.
struct TabMenuState {
    /// Tab that was right-clicked, or `None` when the bar background was hit.
    tab: Option<usize>,
    position: Point<Pixels>,
}

#[derive(Clone)]
struct TabDragItem {
    index: usize,
    name: String,
}

struct TabDragPreview {
    name: String,
    position: Point<Pixels>,
    bg: u32,
    text: u32,
    border: u32,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(45.))
            .pt(self.position.y - px(12.))
            .child(
                div()
                    .h(px(24.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(rgb(self.bg))
                    .text_size(px(13.))
                    .text_color(rgb(self.text))
                    .border_1()
                    .border_color(rgb(self.border))
                    .shadow_md()
                    // Half transparent so the tabs underneath stay readable
                    // while the label follows the cursor.
                    .opacity(0.5)
                    .child(SharedString::from(self.name.clone())),
            )
    }
}

pub struct Flyout {
    focus_handle: FocusHandle,
    pages: Vec<Page>,
    page: usize,
    rows: usize,
    cols: usize,
    caption: String,
    auto_hide: bool,
    pinned: bool,
    hide_delay: Duration,
    always_on_top: bool,
    icon_size: f32,
    label_size: f32,
    show_labels: bool,
    tile_h: f32,
    theme: &'static crate::theme::Theme,
    events: async_channel::Sender<MonitorEvent>,
    suppress_click_until: Option<Instant>,
    insert_page: Option<usize>,
    insert_page_name: Entity<TextInput>,
    rename_page: Option<usize>,
    rename_page_name: Entity<TextInput>,
    /// Index of the tab currently being dragged (shared with the drag view
    /// constructor so the source tab can be drawn at 50% opacity).
    tab_drag_index: Rc<Cell<Option<usize>>>,
    /// Insertion slot (0..=pages.len()) the drag would land on.
    tab_insert: Option<usize>,
    /// Cross-page item drag: (target page, insertion slot). While dragging a
    /// program over a tab we activate that tab and preview the drop here.
    item_drop: Option<(usize, usize)>,
    /// Open tab-bar context menu: which tab (if any) and where it was opened.
    tab_menu: Option<TabMenuState>,
    /// Bounds of the rendered tab labels, measured during prepaint.
    tab_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// Screen-space X of the popup centre, kept so a re-layout (e.g. after
    /// reordering tabs) does not make the window jump to the cursor.
    anchor_centre_x: Option<i32>,
    visible: bool,
    started: bool,
    ever_active: bool,
    shown_at: Instant,
    _activation_sub: Subscription,
}

impl Flyout {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        events: async_channel::Sender<MonitorEvent>,
    ) -> Self {
        let config = crate::config::load_or_create();
        let rows = config.rows.clamp(1, 10);
        let cols = config.cols.clamp(1, 20);
        let pages = crate::model::build_pages(&config);
        let auto_hide = config.auto_hide;
        let pinned = config.pinned;
        platform::monitor::configure(config.edge_click, auto_hide && !pinned, config.hide_delay_ms);
        let hide_delay = Duration::from_millis(config.hide_delay_ms.clamp(50, 10_000));
        let icon_size = config.icon_size.clamp(16, 48) as f32;
        let label_size = config.label_size.clamp(8, 18) as f32;
        let show_labels = config.show_labels;
        let tile_h = tile_height(icon_size, label_size, show_labels);
        let theme = crate::theme::by_id(&config.theme);
        let insert_page_name = cx.new(|cx| TextInput::new("分组名称", "", cx));
        let rename_page_name = cx.new(|cx| TextInput::new("分组名称", "", cx));

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if !this.started {
                return;
            }
            if window.is_window_active() {
                this.ever_active = true;
                if !this.visible {
                    platform::log::write("window activated while hidden; showing");
                    this.show_popup(window, cx);
                }
            } else if this.visible
                && this.ever_active
                && this.auto_hide
                && !this.pinned
                && this.insert_page.is_none()
                && this.rename_page.is_none()
                && !platform::monitor::is_context_menu_open()
                && this.shown_at.elapsed() > this.hide_delay
            {
                platform::log::write("window deactivated; hiding");
                this.hide_popup(window, cx);
            }
        });

        Self {
            focus_handle: cx.focus_handle(),
            pages,
            page: 0,
            rows,
            cols,
            caption: config.caption.clone(),
            auto_hide,
            pinned,
            hide_delay,
            always_on_top: config.always_on_top,
            icon_size,
            label_size,
            show_labels,
            tile_h,
            theme,
            events,
            suppress_click_until: None,
            insert_page: None,
            insert_page_name,
            rename_page: None,
            rename_page_name,
            tab_drag_index: Rc::new(Cell::new(None)),
            tab_insert: None,
            item_drop: None,
            tab_menu: None,
            tab_bounds: Rc::new(RefCell::new(Vec::new())),
            anchor_centre_x: None,
            visible: false,
            started: false,
            ever_active: false,
            shown_at: Instant::now(),
            _activation_sub: activation_sub,
        }
    }

    fn open_insert_page_dialog(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = index.min(self.pages.len());
        platform::log::write(&format!(
            "page insert: right-clicked tab bar; proposed index {index}"
        ));
        self.insert_page = Some(index);
        self.insert_page_name
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        window.focus(&self.insert_page_name.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn insert_page_named(
        &mut self,
        index: usize,
        name: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = if name.is_empty() {
            format!("分组 {}", self.pages.len() + 1)
        } else {
            name
        };
        let mut config = config::load_or_create();
        let position = index.min(config.pages.len());
        config.pages.insert(
            position,
            config::PageConfig {
                name: name.clone(),
                items: Vec::new(),
            },
        );
        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("page insert: save failed: {err}"));
            self.insert_page = None;
            cx.notify();
            return;
        }
        self.pages = crate::model::build_pages(&config);
        self.page = position.min(self.pages.len().saturating_sub(1));
        self.insert_page = None;
        platform::log::write(&format!(
            "page insert: created group {name:?} at index {position}"
        ));
        cx.notify();
    }

    fn open_rename_page_dialog(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.pages.get(index) else {
            platform::log::write(&format!("page rename: ignored invalid group index {index}"));
            return;
        };
        let name = page.name.clone();
        platform::log::write(&format!(
            "page rename: opened dialog for group {index} ({name:?})"
        ));
        self.rename_page = Some(index);
        self.rename_page_name
            .update(cx, |input, cx| input.set_text(name, cx));
        window.focus(&self.rename_page_name.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn rename_page_named(&mut self, index: usize, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_string();
        let mut config = config::load_or_create();
        let Some(page) = config.pages.get_mut(index) else {
            platform::log::write(&format!("page rename: config group {index} out of range"));
            self.rename_page = None;
            cx.notify();
            return;
        };
        let old_name = page.name.clone();
        let name = if name.is_empty() { old_name.clone() } else { name };
        page.name = name.clone();
        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("page rename: save failed: {err}"));
            self.rename_page = None;
            cx.notify();
            return;
        }
        self.pages = crate::model::build_pages(&config);
        self.rename_page = None;
        platform::log::write(&format!(
            "page rename: group {index} {old_name:?} -> {name:?}"
        ));
        cx.notify();
    }

    /// Opens the in-panel tab menu at the current cursor position.
    fn open_tab_menu(&mut self, tab: Option<usize>, position: Point<Pixels>, cx: &mut Context<Self>) {
        platform::log::write(&format!("tab menu: opened for tab {tab:?} at {position:?}"));
        self.tab_menu = Some(TabMenuState { tab, position });
        cx.notify();
    }

    fn render_tab_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.tab_menu.as_ref()?;
        let theme = self.theme;
        let tab = state.tab;
        let insert_label = if tab.is_some() {
            "向前插入分组"
        } else {
            "插入分组（末尾）"
        };
        // Keep the menu label short; the confirm dialog names the group.
        let delete_label = "删除分组";
        let position = state.position;
        // Keep the menu inside the popup: the panel can be as small as the
        // tab row plus one grid row, so clamp against a conservative size.
        const MENU_W: f32 = 150.0;
        const MENU_H: f32 = 86.0;
        let panel_w = self.cols as f32 * TILE_W;
        let panel_h = HEADER_H + TAB_H + self.rows as f32 * self.tile_h;
        let left = position.x.min(px((panel_w - MENU_W).max(0.)));
        let top = position.y.min(px((panel_h - MENU_H).max(0.)));

        let menu = div()
            .id("tab-context-menu")
            .absolute()
            .left(left)
            .top(top)
            .w(px(150.))
            .p(px(3.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .rounded(px(6.))
            .bg(rgb(theme.popup))
            .border_1()
            .border_color(rgb(theme.header_border()))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, cx.listener(|_this, _event, _window, cx| {
                // Clicks inside the menu must not fall through to the panel.
                cx.stop_propagation();
            }))
            .when(tab.is_some(), |menu| {
                menu.child(
                    div()
                        .id("tab-menu-rename")
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(rgb(theme.text))
                        .hover(|style| style.bg(rgb(theme.hover())))
                        .child("重命名")
                        .on_click(cx.listener(move |this, _event, window, cx| {
                            let Some(index) = tab else {
                                return;
                            };
                            this.tab_menu = None;
                            this.open_rename_page_dialog(index, window, cx);
                        })),
                )
            })
            .child(
                div()
                    .id("tab-menu-insert")
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(rgb(theme.text))
                    .hover(|style| style.bg(rgb(theme.hover())))
                    .child(SharedString::from(insert_label))
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        this.tab_menu = None;
                        let index = tab.unwrap_or(this.pages.len());
                        this.open_insert_page_dialog(index, window, cx);
                    })),
            )
            .child(
                div()
                    .id("tab-menu-delete")
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .text_color(rgb(if tab.is_some() { 0xC42B1C } else { theme.muted }))
                    .when(tab.is_some(), |this| {
                        this.cursor_pointer()
                            .hover(|style| style.bg(rgb(theme.hover())))
                    })
                    .child(SharedString::from(delete_label))
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        let Some(index) = tab else {
                            return;
                        };
                        this.tab_menu = None;
                        this.delete_page(index, window, cx);
                    })),
            );

        Some(menu.into_any_element())
    }

    fn delete_page(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get(index) else {
            return;
        };
        let name = page.name.clone();
        let active_items = page.items.iter().filter(|item| item.enabled).count();
        if self.pages.len() <= 1 {
            platform::log::write("page delete: refused, last remaining group");
            platform::dialog::info(window, "无法删除", "至少要保留一个分组。");
            return;
        }
        if !platform::dialog::confirm_delete_group_page(window, &name, active_items) {
            platform::log::write("page delete: cancelled by user");
            return;
        }

        let mut config = config::load_or_create();
        if index >= config.pages.len() {
            return;
        }
        config.pages.remove(index);
        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("page delete: save failed: {err}"));
            return;
        }
        self.pages = crate::model::build_pages(&config);
        if self.page > index || self.page >= self.pages.len() {
            self.page = self.page.saturating_sub(1);
        }
        self.page = self.page.min(self.pages.len().saturating_sub(1));
        platform::log::write(&format!(
            "page delete: removed group {name:?} at index {index}, active group now {}",
            self.page
        ));
        cx.notify();
    }

    fn toggle_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut config = config::load_or_create();
        config.pinned = !config.pinned;
        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("pin: failed to save pinned={}: {err}", config.pinned));
            return;
        }
        platform::log::write(&format!("pin: toggled pinned={}", config.pinned));
        self.apply_config(config, window, cx);
    }

    fn show_context_menu(
        &mut self,
        page: usize,
        index: usize,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        platform::log::write(&format!(
            "item menu: open page {page} index {index} command={command}"
        ));
        match platform::menu::show_item_menu(window, command) {
            Some(platform::menu::ItemMenuAction::OpenParent(folder)) => {
                platform::log::write(&format!("item menu: open parent {}", folder.display()));
                platform::shell::launch(&folder.to_string_lossy());
                self.hide_popup(window, cx);
            }
            Some(platform::menu::ItemMenuAction::Delete) => {
                self.delete_item(page, index, cx);
            }
            Some(platform::menu::ItemMenuAction::Properties) => {
                platform::log::write(&format!(
                    "item menu: properties page {page} index {index}"
                ));
                if self
                    .events
                    .try_send(MonitorEvent::OpenItemDialog { page, index })
                    .is_err()
                {
                    platform::log::write("item menu: failed to send OpenItemDialog");
                }
            }
            None => {}
        }
    }

    fn add_external_items(
        &mut self,
        page: usize,
        index: usize,
        paths: &[std::path::PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut new_items = Vec::new();
        for path in paths {
            let label = path
                .file_stem()
                .unwrap_or_else(|| path.as_os_str())
                .to_string_lossy()
                .trim()
                .to_string();
            if label.is_empty() {
                continue;
            }
            let command = path.to_string_lossy().to_string();
            new_items.push(config::ItemConfig {
                label,
                command: command.clone(),
                enabled: true,
                icon: if path.is_file() { Some(command) } else { None },
                tint: None,
                args: None,
                working_dir: path.parent().map(|parent| {
                    parent.to_string_lossy().to_string()
                }),
            });
        }
        if new_items.is_empty() {
            return;
        }

        let mut config = config::load_or_create();
        let Some(config_page) = config.pages.get_mut(page) else {
            platform::log::write("external drop ignored; page is out of range");
            return;
        };

        let base = index;
        let mut extended = 0usize;
        while config_page.items.len() < base {
            config_page.items.push(config::ItemConfig::empty());
            extended += 1;
        }
        let mut filled = 0usize;
        let mut replaced = 0usize;
        let mut appended = 0usize;
        let mut canceled = 0usize;

        for (offset, item) in new_items.into_iter().enumerate() {
            let position = base + offset;
            while config_page.items.len() < position {
                config_page.items.push(config::ItemConfig::empty());
                extended += 1;
            }
            if position == config_page.items.len() {
                config_page.items.push(item);
                appended += 1;
                continue;
            }
            if config_page.items[position].enabled {
                let old_label = config_page.items[position].label.clone();
                if !platform::dialog::confirm_replace(window, &old_label) {
                    canceled += 1;
                    continue;
                }
                config_page.items[position] = item;
                replaced += 1;
            } else {
                config_page.items[position] = item;
                filled += 1;
            }
        }

        if filled + replaced + appended == 0 {
            platform::log::write("external drop canceled; no items changed");
            return;
        }

        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("external drop failed to save config: {err}"));
            return;
        }
        self.pages = crate::model::build_pages(&config);
        self.page = page.min(self.pages.len().saturating_sub(1));
        platform::log::write(&format!(
            "external drop: page {page} at {index}: filled={filled}, replaced={replaced}, appended={appended}, extended={extended}, canceled={canceled}"
        ));
        cx.notify();
    }

    fn delete_item(&mut self, page: usize, index: usize, cx: &mut Context<Self>) {
        let Some(current_page) = self.pages.get(page) else {
            platform::log::write("item menu: delete ignored; page is out of range");
            return;
        };
        let Some(expected) = current_page.items.get(index) else {
            platform::log::write("item menu: delete ignored; item is out of range");
            return;
        };
        let expected_label = expected.label.clone();
        let expected_command = expected.command.clone();
        let expected_args = expected.args.clone();
        let expected_working_dir = expected.working_dir.clone();
        let expected_enabled = expected.enabled;

        let mut config = config::load_or_create();
        let Some(config_page) = config.pages.get(page) else {
            platform::log::write("item menu: delete ignored; config page is out of range");
            return;
        };
        let Some(config_item) = config_page.items.get(index) else {
            platform::log::write("item menu: delete ignored; config item is out of range");
            return;
        };
        if config_item.label != expected_label
            || config_item.command != expected_command
            || config_item.args != expected_args
            || config_item.working_dir != expected_working_dir
            || config_item.enabled != expected_enabled
        {
            platform::log::write("item menu: delete ignored; config changed while the menu was open");
            return;
        }
        let config_item = &mut config.pages[page].items[index];
        config_item.enabled = false;
        config_item.label.clear();
        config_item.command.clear();
        config_item.args = None;
        config_item.working_dir = None;
        config_item.icon = None;
        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("item menu: delete failed to save config: {err}"));
            return;
        }
        if let Some(item) = self
            .pages
            .get_mut(page)
            .and_then(|page| page.items.get_mut(index))
        {
            item.enabled = false;
            item.label.clear();
            item.command.clear();
            item.args = None;
            item.working_dir = None;
            item.icon = None;
        }
        platform::log::write(&format!(
            "item menu: cleared item {index} on page {page} ({expected_label}); other positions unchanged"
        ));
        if self.page == page {
            cx.notify();
        }
    }

    pub fn apply_config(&mut self, config: AppConfig, window: &mut Window, cx: &mut Context<Self>) {
        let pages = crate::model::build_pages(&config);
        if pages.is_empty() {
            platform::log::write("config has no pages; keeping current pages");
            return;
        }
        // Re-placing the popup moves it back to the "follow the mouse"
        // position. Only do that when the geometry actually changed; a tab or
        // item reorder must leave the window where it is on screen.
        let previous_geometry = (
            self.rows,
            self.cols,
            self.icon_size,
            self.label_size,
            self.show_labels,
            self.always_on_top,
        );
        self.rows = config.rows.clamp(1, 10);
        self.cols = config.cols.clamp(1, 20);
        self.caption = config.caption.clone();
        self.auto_hide = config.auto_hide;
        self.pinned = config.pinned;
        self.hide_delay = Duration::from_millis(config.hide_delay_ms.clamp(50, 10_000));
        self.always_on_top = config.always_on_top;
        self.icon_size = config.icon_size.clamp(16, 48) as f32;
        self.label_size = config.label_size.clamp(8, 18) as f32;
        self.show_labels = config.show_labels;
        self.tile_h = tile_height(self.icon_size, self.label_size, self.show_labels);
        self.theme = crate::theme::by_id(&config.theme);
        platform::monitor::configure(
            config.edge_click,
            config.auto_hide && !config.pinned,
            config.hide_delay_ms,
        );
        self.pages = pages;
        if self.page >= self.pages.len() {
            self.page = 0;
        }
        platform::log::write(&format!(
            "config applied: {} pages, {}x{}, pinned={}, theme={}",
            self.pages.len(),
            self.cols,
            self.rows,
            self.pinned,
            self.theme.id
        ));
        let geometry_changed = previous_geometry
            != (
                self.rows,
                self.cols,
                self.icon_size,
                self.label_size,
                self.show_labels,
                self.always_on_top,
            );
        if self.visible && geometry_changed {
            // Size changed: the popup has to be re-placed so it stays anchored
            // to the screen bottom.
            self.show_popup(window, cx);
            cx.notify();
        } else {
            cx.notify();
        }
    }

    fn window_size(&self) -> (f32, f32) {
        let cols = self.cols.max(1) as f32;
        let rows = self.rows.max(1) as f32;
        // +1 px of slack for fractional DPI rounding; the grid still wraps at `cols`.
        (
            cols * TILE_W + 2.0 * PADDING + 1.0,
            // Four extra pixels at the bottom: DPI rounding, the native
            // frame offset, and the last row's label line box must never be
            // clipped by the window edge.
            HEADER_H + TAB_H + rows * self.tile_h + 2.0 * PADDING + 4.0,
        )
    }

    pub fn show_popup(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        self.started = true;
        self.visible = true;
        self.ever_active = false;
        self.shown_at = Instant::now();

        let show_started = std::time::Instant::now();
        if let Some(hwnd) = platform::win::hwnd(window) {
            let (width, height) = self.window_size();
            platform::win::prepare_popup(hwnd);
            let anchor = self.anchor_centre_x;
            platform::win::place_and_show_at(hwnd, width, height, self.always_on_top, anchor);
            platform::win::schedule_popup_raise(hwnd, self.always_on_top);
            if self.anchor_centre_x.is_none() {
                self.anchor_centre_x = platform::win::window_centre_x(hwnd);
            }
            platform::monitor::note_popup(Some(hwnd), true);
            platform::log::write(&format!(
                "show_popup: placed in {}ms",
                show_started.elapsed().as_millis()
            ));
        } else {
            platform::log::write("could not get native HWND");
        }

        window.focus(&self.focus_handle);
        window.refresh();
    }

    pub fn hide_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        // The next show positions itself under the cursor again.
        self.anchor_centre_x = None;
        if let Some(hwnd) = platform::win::hwnd(window) {
            platform::win::hide(hwnd);
            platform::monitor::note_popup(Some(hwnd), false);
        }
        cx.notify();
    }

    fn drop_item(&mut self, drag: &DragItem, target: usize, cx: &mut Context<Self>) {
        self.item_drop = None;
        platform::log::write(&format!(
            "drag: drop source {}:{} -> target page {} slot {}",
            drag.page, drag.index, self.page, target
        ));
        // The drag ends with a mouse-up; suppress the click that would launch
        // the program.
        self.suppress_click_until = Some(Instant::now());

        if drag.index == target && drag.page == self.page {
            return;
        }

        let mut config = config::load_or_create();
        if drag.page >= config.pages.len() || self.page >= config.pages.len() {
            return;
        }

        if drag.page == self.page {
            // Same page: strictly swap the two tiles, everything else stays.
            let items = &mut config.pages[self.page].items;
            if drag.index >= items.len() {
                return;
            }
            while items.len() <= target {
                items.push(config::ItemConfig::empty());
            }
            items.swap(drag.index, target);
        } else {
            // Cross page: remove from the source and insert at the previewed
            // slot in the destination group.
            let item = config.pages[drag.page].items.remove(drag.index);
            let items = &mut config.pages[self.page].items;
            let at = target.min(items.len());
            items.insert(at, item);
        }

        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("drag: failed to save moved item: {err}"));
            return;
        }
        self.pages = crate::model::build_pages(&config);
        if self.page >= self.pages.len() {
            self.page = 0;
        }
        platform::log::write(&format!(
            "drag: moved item {}:{} -> page {} slot {}",
            drag.page, drag.index, self.page, target
        ));
        cx.notify();
    }

    fn drop_tab(
        &mut self,
        drag: &TabDragItem,
        insert: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab_insert = None;
        self.tab_drag_index.set(None);
        let mut config = config::load_or_create();
        let len = config.pages.len();
        if drag.index >= len {
            return;
        }
        let insert = insert.min(len);
        // Dropping into the gap before or after itself changes nothing.
        if insert == drag.index || insert == drag.index + 1 {
            platform::log::write(&format!(
                "tab drag: no-op insert {insert} for page {}",
                drag.index
            ));
            return;
        }
        let page = config.pages.remove(drag.index);
        let at = if drag.index < insert { insert - 1 } else { insert };
        config.pages.insert(at, page);
        if let Err(err) = config::save(&config) {
            platform::log::write(&format!("tab drag: save failed: {err}"));
            return;
        }
        platform::log::write(&format!(
            "tab drag: moved page {} to slot {} -> index {at}",
            drag.index, insert
        ));
        self.page = at.min(config.pages.len().saturating_sub(1));
        self.apply_config(config, window, cx);
        cx.notify();
    }

    fn switch_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.pages.len();
        if count == 0 {
            return;
        }
        let next = (self.page as isize + delta).rem_euclid(count as isize) as usize;
        if next != self.page {
            self.page = next;
            platform::log::write(&format!("switched to page {} ({})", next, self.pages[next].name));
            cx.notify();
        }
    }
}

impl Render for Flyout {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            if self.tab_insert.is_some() || self.tab_drag_index.get().is_some() {
                self.tab_insert = None;
                self.tab_drag_index.set(None);
            }
            if self.item_drop.is_some() {
                self.item_drop = None;
            }
        }
        let flyout_weak = cx.weak_entity();
        let tab_bounds = self.tab_bounds.clone();
        // Only the tab labels matter; the insertion bar is painted inside the
        // same row and must not appear in the measured bounds.
        let tab_count = self.pages.len();
        let tabs: Vec<(usize, String)> = self
            .pages
            .iter()
            .enumerate()
            .map(|(index, page)| (index, page.name.clone()))
            .collect();
        let active_page = self.page;
        let theme = self.theme;
        let panel_bg = theme.panel_bg();
        let header_bg = theme.header_bg();
        let grid_bg = theme.grid_bg();
        let header_border = theme.header_border();
        let text_color = theme.text;
        let text_muted = theme.muted;
        let hover = theme.hover();
        let header_hover = theme.header_hover();
        let tab_active = theme.tab_active();
        let tab_active_text = theme.tab_active_text();
        let tab_inactive = theme.tab_inactive();
        let drag_over = theme.drag_over();
        let items = self
            .pages
            .get(active_page)
            .map(|page| page.items.clone())
            .unwrap_or_default();

        let header = div()
            .h(px(HEADER_H))
            .flex()
            .flex_row()
            .items_center()
            .px(px(4.))
            .gap_1()
            .bg(rgb(header_bg))
            .border_b_1()
            .border_color(rgb(header_border))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .pl(px(2.))
                    .on_mouse_down(MouseButton::Left, cx.listener(|_this, _event, window, _cx| {
                        platform::win::begin_window_drag(window);
                    }))
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(text_muted))
                            .child(SharedString::from(self.caption.clone())),
                    ),
            )
            .child(
                div()
                    .id("pin")
                    .h(px(14.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_size(px(10.))
                    .text_color(if self.pinned { rgb(tab_active) } else { rgb(text_muted) })
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(header_hover)).text_color(rgb(text_color)))
                    .child(if self.pinned { "已固定" } else { "固定" })
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.toggle_pin(window, cx);
                    })),
            )
            .child(
                div()
                    .id("settings")
                    .h(px(14.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_size(px(10.))
                    .text_color(rgb(text_muted))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(header_hover)).text_color(rgb(text_color)))
                    .child("设置")
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.hide_popup(window, cx);
                        let _ = this.events.try_send(MonitorEvent::OpenSettings { item: None });
                    })),
            )
            .child(
                div()
                    .id("hide")
                    .size(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .text_size(px(11.))
                    .text_color(rgb(text_muted))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(header_hover)).text_color(rgb(text_color)))
                    .child("×")
                    .on_click(cx.listener(|this, _event, window, cx| {
                        this.hide_popup(window, cx);
                    })),
            );

        let mut tab_row = div()
            .relative()
            .on_children_prepainted({
                let tab_bounds = tab_bounds.clone();
                move |bounds, _window, _cx| {
                    let mut slot = tab_bounds.borrow_mut();
                    slot.clear();
                    slot.extend(bounds.into_iter().take(tab_count));
                }
            })
            .id("page-tab-row")
            .h(px(TAB_H))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(1.))
            .px(px(1.))
            .bg(rgb(theme.tab_bar_bg()))
            .on_mouse_up(MouseButton::Right, cx.listener(
                |this, event: &gpui::MouseUpEvent, _window, cx| {
                    // Decide from the measured tab geometry instead of relying
                    // on the child hitbox: a right click anywhere inside a tab
                    // must target that tab.
                    let x = event.position.x;
                    let bounds = this.tab_bounds.borrow().clone();
                    let hovered = bounds.iter().position(|bounds| {
                        x >= bounds.origin.x - px(2.)
                            && x <= bounds.origin.x + bounds.size.width + px(2.)
                    });
                    this.open_tab_menu(hovered, event.position, cx);
                },
            ))
            .can_drop(|value, _, _| value.downcast_ref::<TabDragItem>().is_some())
            .on_drop(cx.listener(|this, drag: &TabDragItem, window, cx| {
                let slot = this.tab_insert.unwrap_or(drag.index);
                this.drop_tab(drag, slot, window, cx);
            }))
            .on_drag_move::<TabDragItem>(cx.listener(
                |this, event: &DragMoveEvent<TabDragItem>, _window, cx| {
                    let Some(drag) = event.dragged_item().downcast_ref::<TabDragItem>() else {
                        return;
                    };
                    let drag_index = drag.index;
                    let bounds = this.tab_bounds.borrow().clone();
                    if bounds.is_empty() {
                        return;
                    }
                    let x = event.event.position.x;
                    // Insertion slot: before the first tab whose centre is to
                    // the right of the cursor, otherwise after the last tab.
                    let mut slot = bounds.len();
                    for (index, bounds) in bounds.iter().enumerate() {
                        let center = bounds.origin.x + bounds.size.width / 2.0;
                        if x < center {
                            slot = index;
                            break;
                        }
                    }
                    if slot != this.tab_insert.unwrap_or(usize::MAX) {
                        platform::log::write(&format!(
                            "tab drag: page {drag_index} hovering insert slot {slot}"
                        ));
                        this.tab_insert = Some(slot);
                        cx.notify();
                    }
                },
            ));
        for (index, name) in tabs {
            let active = index == active_page;
            let drag_name = name.clone();
            let flyout_weak = flyout_weak.clone();
            let mut tab = div()
                .id(SharedString::from(format!("tab-{index}")))
                .h(px(TAB_ITEM_H))
                .px(px(7.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .bg(if active { rgb(tab_active) } else { rgb(tab_inactive) })
                .text_size(px(TAB_FONT))
                .line_height(px(TAB_LINE))
                .text_color(if active { rgb(tab_active_text) } else { rgb(text_muted) })
                .cursor_pointer()
                .hover(move |style| {
                    if active {
                        style
                            .bg(rgb(tab_active))
                            .text_color(rgb(tab_active_text))
                    } else {
                        style.bg(rgb(hover)).text_color(rgb(text_muted))
                    }
                })
                .can_drop(|value, _, _| {
                    value.downcast_ref::<DragItem>().is_some()
                        || value.downcast_ref::<TabDragItem>().is_some()
                })
                .on_drag_move::<DragItem>(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<DragItem>, _window, cx| {
                        // Dragging a program over a tab activates that tab so
                        // the user can see the destination group's grid.
                        let pos = event.event.position;
                        let bounds = event.bounds;
                        if pos.x < bounds.origin.x
                            || pos.x > bounds.origin.x + bounds.size.width
                            || pos.y < bounds.origin.y
                            || pos.y > bounds.origin.y + bounds.size.height
                        {
                            return;
                        }
                        let item_count = this
                            .pages
                            .get(index)
                            .map(|page| page.items.len())
                            .unwrap_or(0);
                        let new_target = Some((index, item_count));
                        if this.page != index || this.item_drop != new_target {
                            platform::log::write(&format!(
                                "drag: hovering tab {index}, activating group; append slot {item_count}"
                            ));
                            this.page = index;
                            this.item_drop = new_target;
                            cx.notify();
                        }
                    },
                ))
                .on_drag(
                    TabDragItem {
                        index,
                        name: drag_name,
                    },
                    move |item, position, _window, cx| {
                        let index = item.index;
                        let name = item.name.clone();
                        // Dim the source tab and remember the dragged index so
                        // the insertion bar can be drawn.
                        flyout_weak
                            .update(cx, |this, cx| {
                                this.tab_drag_index.set(Some(index));
                                this.tab_insert = Some(index);

                                cx.notify();
                            })
                            .ok();
                        cx.new(|_| TabDragPreview {
                            name,
                            position,
                            bg: tab_active,
                            text: tab_active_text,
                            border: theme.accent,
                        })
                    },
                );
            if active {
                tab = tab.font_weight(gpui::FontWeight::SEMIBOLD);
            }
            if self.tab_drag_index.get() == Some(index) {
                tab = tab.opacity(0.5);
            }
            tab_row = tab_row.child(tab.child(SharedString::from(name)).on_click(
                cx.listener(move |this, _event, _window, cx| {
                    this.tab_menu = None;
                    this.page = index;
                    cx.notify();
                }),
            ));
        }

        // Insertion indicator: a thin vertical bar between two tabs instead of
        // highlighting a whole tab.
        if self.tab_drag_index.get().is_some() {
            if let Some(slot) = self.tab_insert {
                let bounds = self.tab_bounds.borrow().clone();
                if !bounds.is_empty() {
                    let last = bounds.len() - 1;
                    let first = bounds[0].origin.x;
                    let x = if slot <= last {
                        bounds[slot].origin.x
                    } else {
                        bounds[last].origin.x + bounds[last].size.width
                    };
                    // `bounds` are window coordinates; the bar lives inside the
                    // tab row, whose 1px left padding offsets the first tab.
                    let left = x - first + px(1.) - px(1.5);
                    tab_row = tab_row.child(
                        div()
                            .absolute()
                            .left(left)
                            .top(px(0.))
                            .w(px(3.))
                            .h(px(TAB_H))
                            .bg(rgb(theme.accent)),
                    );
                }
            }
        }

        let mut grid = div()
            .flex_1()
            .flex()
            .flex_row()
            .flex_wrap()
            .bg(rgb(grid_bg))
            .rounded(px(4.))
            .overflow_hidden();
        let label_line = label_line_height(self.label_size);
        let label_top =
            ((self.tile_h - (self.icon_size + 2.0 + label_line)) / 2.0)
                .max(0.0)
                .floor();
        let item_count = items.len();
        for (index, item) in items.into_iter().enumerate() {
            let item_page = self.page;
            let enabled = item.enabled;
            let label = item.label;
            let command = item.command;
            let args = item.args;
            let working_dir = item.working_dir;
            let tint = item.tint;
            let icon = item.icon;

            // Empty slots keep their grid index so deleting an icon never
            // shifts the remaining icons. They are still valid drop targets.
            let drop_slot = self
                .item_drop
                .filter(|(page, _)| *page == self.page)
                .map(|(_, slot)| slot);
            let is_drop_target = drop_slot == Some(index);
            let mut tile = div()
                .id(SharedString::from(format!("tile-{}-{index}", self.page)))
                .w(px(TILE_W))
                .h(px(self.tile_h))
                .flex()
                .flex_col()
                .items_center()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(theme.border()))
                .when(is_drop_target, |this| {
                    this.border_2().border_color(rgb(theme.accent))
                })
                .can_drop(move |value, _, _| {
                    value.downcast_ref::<DragItem>().is_some()
                        || value
                            .downcast_ref::<ExternalPaths>()
                            .is_some_and(|paths| !paths.paths().is_empty())
                })
                .drag_over::<DragItem>(move |style, _, _, _| style.bg(rgb(drag_over)))
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(rgb(drag_over)))
                .on_drag_move::<DragItem>(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<DragItem>, _window, cx| {
                        let pos = event.event.position;
                        let bounds = event.bounds;
                        if pos.x < bounds.origin.x
                            || pos.x > bounds.origin.x + bounds.size.width
                            || pos.y < bounds.origin.y
                            || pos.y > bounds.origin.y + bounds.size.height
                        {
                            return;
                        }
                        // The drag preview is the same size as a tile and is
                        // centred on the cursor, so the tile under the cursor
                        // has the largest overlap. Drop on that tile directly
                        // (same-page drops swap the two tiles).
                        let slot = index;
                        let new_target = Some((this.page, slot));
                        if this.item_drop != new_target {
                            this.item_drop = new_target;
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(move |this, drag: &DragItem, _window, cx| {
                    // Prefer the slot previewed in the destination group.
                    let target = this
                        .item_drop
                        .filter(|(page, _)| *page == this.page)
                        .map(|(_, slot)| slot)
                        .unwrap_or(index);
                    this.drop_item(drag, target, cx);
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    this.add_external_items(item_page, index, paths.paths(), window, cx);
                }));

            if enabled {
                let menu_command = command.clone();
                let drag_item = DragItem {
                    page: self.page,
                    index,
                    label: label.clone(),
                    icon: icon.clone(),
                    tint,
                    icon_size: self.icon_size,
                    label_size: self.label_size,
                    show_labels: self.show_labels,
                    tile_h: self.tile_h,
                    bg: grid_bg,
                    text: text_color,
                    border: theme.accent,
                };
                tile = tile
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(hover)))
                    .on_drag(drag_item, |item, position, _window, cx| {
                        platform::log::write(&format!(
                            "drag: start item {} on page {}",
                            item.index, item.page
                        ));
                        cx.new(|_| DragPreview {
                            label: item.label.clone(),
                            icon: item.icon.clone(),
                            tint: item.tint,
                            icon_size: item.icon_size,
                            label_size: item.label_size,
                            show_labels: item.show_labels,
                            tile_h: item.tile_h,
                            bg: item.bg,
                            text: item.text,
                            border: item.border,
                            position,
                        })
                    })
                    .on_mouse_up(MouseButton::Right, cx.listener(
                        move |this, _event, window, cx| {
                            this.show_context_menu(item_page, index, &menu_command, window, cx);
                        },
                    ))
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        if this
                            .suppress_click_until
                            .is_some_and(|at| at.elapsed() < Duration::from_millis(250))
                        {
                            platform::log::write("drag: suppressed launch after drop");
                            return;
                        }
                        this.suppress_click_until = None;
                        platform::shell::launch_with_args(
                            &command,
                            args.as_deref(),
                            working_dir.as_deref(),
                        );
                        this.hide_popup(window, cx);
                    }));

                if self.show_labels {
                    tile = tile.justify_start().pt(px(label_top)).gap(px(2.));
                } else {
                    tile = tile.justify_center();
                }

                if let Some(icon) = icon {
                    tile = tile.child(
                        img(icon).size(px(self.icon_size)).object_fit(ObjectFit::Contain),
                    );
                } else {
                    let initial = label.chars().next().unwrap_or('?').to_string();
                    tile = tile.child(
                        div()
                            .size(px(self.icon_size))
                            .rounded(px(6.))
                            .bg(rgb(tint))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px((self.icon_size * 0.44).max(10.)))
                            .text_color(rgb(0xFFFFFF))
                            .child(initial),
                    );
                }

                if self.show_labels {
                    tile = tile.child(
                        div()
                            .w(px(TILE_W - 2.0))
                            // No ellipsis in the tile label: keep the longest
                            // prefix that fits the fixed cell width.
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_overflow(TextOverflow::Truncate("".into()))
                            .text_center()
                            .font_family("SimSun")
                            .text_size(px(self.label_size))
                            .line_height(px(label_line))
                            .text_color(rgb(text_color))
                            .child(SharedString::from(label)),
                    );
                }
            } else {
                tile = tile.hover(|style| style.bg(rgb(hover)));
            }
            grid = grid.child(tile);
        }

        // Blank grid cells are drop targets too. Without these, a page with
        // fewer items than cols*rows has nowhere to accept an external file.
        let capacity = self.cols.max(1) * self.rows.max(1);
        for index in item_count..capacity {
            let page = self.page;
            let drop_slot = self
                .item_drop
                .filter(|(page, _)| *page == self.page)
                .map(|(_, slot)| slot);
            let mut tile = div()
                .id(SharedString::from(format!("tile-{}-{index}", self.page)))
                .w(px(TILE_W))
                .h(px(self.tile_h))
                .flex()
                .flex_col()
                .items_center()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(theme.border()))
                .when(drop_slot == Some(index), |this| {
                    this.border_2().border_color(rgb(theme.accent))
                })
                .can_drop(move |value, _, _| {
                    value.downcast_ref::<DragItem>().is_some()
                        || value
                            .downcast_ref::<ExternalPaths>()
                            .is_some_and(|paths| !paths.paths().is_empty())
                })
                .drag_over::<DragItem>(move |style, _, _, _| style.bg(rgb(drag_over)))
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(rgb(drag_over)))
                .on_drag_move::<DragItem>(cx.listener(
                    move |this, event: &gpui::DragMoveEvent<DragItem>, _window, cx| {
                        let pos = event.event.position;
                        let bounds = event.bounds;
                        if pos.x < bounds.origin.x
                            || pos.x > bounds.origin.x + bounds.size.width
                            || pos.y < bounds.origin.y
                            || pos.y > bounds.origin.y + bounds.size.height
                        {
                            return;
                        }
                        // The drag preview is the same size as a tile and is
                        // centred on the cursor, so the tile under the cursor
                        // has the largest overlap. Drop on that tile directly
                        // (same-page drops swap the two tiles).
                        let slot = index;
                        let new_target = Some((this.page, slot));
                        if this.item_drop != new_target {
                            this.item_drop = new_target;
                            cx.notify();
                        }
                    },
                ))
                .on_drop(cx.listener(move |this, drag: &DragItem, _window, cx| {
                    // Prefer the slot previewed in the destination group.
                    let target = this
                        .item_drop
                        .filter(|(page, _)| *page == this.page)
                        .map(|(_, slot)| slot)
                        .unwrap_or(index);
                    this.drop_item(drag, target, cx);
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    this.add_external_items(page, index, paths.paths(), window, cx);
                }));
            tile = tile.hover(|style| style.bg(rgb(hover)));
            grid = grid.child(tile);
        }

        let insert_dialog = self.insert_page.map(|_| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                // The dialog is a transparent overlay above the grid. Without
                // this shield a click on the input can fall through to the tile
                // underneath, launching it and hiding the panel.
                .on_any_mouse_down(cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .w(px(280.))
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(grid_bg))
                        .border_1()
                        .border_color(rgb(header_border))
                        .shadow_md()
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(text_color))
                                .child("插入分组"),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(text_muted))
                                .child("在所选分组之前插入一个新分组"),
                        )
                        .child(
                            div()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(4.))
                                .bg(rgb(header_bg))
                                .border_1()
                                .border_color(rgb(header_border))
                                .child(self.insert_page_name.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id("insert-page-cancel")
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(4.))
                                        .bg(rgb(header_bg))
                                        .border_1()
                                        .border_color(rgb(header_border))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(rgb(text_color))
                                        .on_click(cx.listener(
                                            |this, _event, _window, cx| {
                                                this.insert_page = None;
                                                cx.notify();
                                            },
                                        ))
                                        .child("取消"),
                                )
                                .child(
                                    div()
                                        .id("insert-page-confirm")
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(4.))
                                        .bg(rgb(tab_active))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(rgb(tab_active_text))
                                        .on_click(cx.listener(
                                            |this, _event, window, cx| {
                                                let name = this
                                                    .insert_page_name
                                                    .read(cx)
                                                    .text()
                                                    .trim()
                                                    .to_string();
                                                let Some(index) = this.insert_page.take() else {
                                                    return;
                                                };
                                                this.insert_page_named(index, name, window, cx);
                                            },
                                        ))
                                        .child("插入"),
                                ),
                        ),
                )
        });

        let rename_dialog = self.rename_page.map(|_| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                // Stop dialog clicks from reaching the grid tiles underneath.
                // Otherwise focusing the rename input launches a program and
                // hides the popup.
                .on_any_mouse_down(cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .w(px(280.))
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .rounded(px(8.))
                        .bg(rgb(grid_bg))
                        .border_1()
                        .border_color(rgb(header_border))
                        .shadow_md()
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(text_color))
                                .child("重命名分组"),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(text_muted))
                                .child("修改所选分组的名称"),
                        )
                        .child(
                            div()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(4.))
                                .bg(rgb(header_bg))
                                .border_1()
                                .border_color(rgb(header_border))
                                .child(self.rename_page_name.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id("rename-page-cancel")
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(4.))
                                        .bg(rgb(header_bg))
                                        .border_1()
                                        .border_color(rgb(header_border))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(rgb(text_color))
                                        .on_click(cx.listener(|this, _event, _window, cx| {
                                            this.rename_page = None;
                                            cx.notify();
                                        }))
                                        .child("取消"),
                                )
                                .child(
                                    div()
                                        .id("rename-page-confirm")
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(4.))
                                        .bg(rgb(tab_active))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(rgb(tab_active_text))
                                        .on_click(cx.listener(|this, _event, _window, cx| {
                                            let name = this
                                                .rename_page_name
                                                .read(cx)
                                                .text()
                                                .trim()
                                                .to_string();
                                            let Some(index) = this.rename_page.take() else {
                                                return;
                                            };
                                            this.rename_page_named(index, name, cx);
                                        }))
                                        .child("重命名"),
                                ),
                        ),
                )
        });

        let tab_menu = self.render_tab_menu(cx);
        let mut root = div()
            .size_full()
            .p(px(PADDING))
            .flex()
            .flex_col()
            .bg(rgb(panel_bg))
            .rounded_lg()
            .overflow_hidden()
            .font_family("Segoe UI Variable")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.tab_menu.is_some() {
                        this.tab_menu = None;
                        cx.notify();
                    } else if this.insert_page.is_some() {
                        this.insert_page = None;
                        cx.notify();
                    } else if this.rename_page.is_some() {
                        this.rename_page = None;
                        cx.notify();
                    } else {
                        platform::log::write("escape pressed; hiding");
                        this.hide_popup(window, cx);
                    }
                }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _window, cx| {
                let delta = match &event.delta {
                    ScrollDelta::Lines(point) => point.y,
                    ScrollDelta::Pixels(point) => point.y / px(40.0),
                };
                if delta > 0.1 {
                    this.switch_page(-1, cx);
                } else if delta < -0.1 {
                    this.switch_page(1, cx);
                }
            }))
            .on_mouse_cancel(cx.listener(|this, _event, window, cx| {
                cx.stop_active_drag(window);
                this.tab_insert = None;
                this.tab_drag_index.set(None);
                this.item_drop = None;
                cx.notify();
            }))
            .child(header)
            .child(tab_row)
            .child(grid);
        if let Some(dialog) = insert_dialog {
            root = root.child(dialog);
        }
        if let Some(dialog) = rename_dialog {
            root = root.child(dialog);
        }
        if let Some(menu) = tab_menu {
            // Clicking anywhere outside the menu closes it: the menu captures
            // its own clicks, so any click reaching this full-size layer must
            // have landed elsewhere.
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, cx.listener(
                        |this, _event, _window, cx| {
                            this.tab_menu = None;
                            cx.notify();
                        },
                    ))
                    .child(menu),
            );
        }
        root
    }
}
