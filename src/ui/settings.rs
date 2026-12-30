use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, Div, ElementId, Entity, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, Render, SharedString, Stateful,
    Window, div,
    prelude::*, px, rgb, rgba,
};

use crate::config::{self, AppConfig, ItemConfig, PageConfig};
use crate::platform;
use crate::platform::monitor::MonitorEvent;
use crate::ui::text_input::TextInput;
use crate::ui::tile_height;

// Win11 palette: light values retained for readability; dark/high-contrast
// values follow the Windows system appearance on the settings window.
#[allow(dead_code)]
const BG: u32 = 0xF3F3F3;
#[allow(dead_code)]
const CARD: u32 = 0xFFFFFF;
#[allow(dead_code)]
const SIDEBAR: u32 = 0xF8F8F8;
#[allow(dead_code)]
const BORDER: u32 = 0xE2E2E2;
#[allow(dead_code)]
const TEXT: u32 = 0x1B1B1B;
#[allow(dead_code)]
const MUTED: u32 = 0x616161;
#[allow(dead_code)]
const ACCENT: u32 = 0x005FB8;
#[allow(dead_code)]
const ACCENT_LIGHT: u32 = 0xE8F1FB;
#[allow(dead_code)]
const HOVER: u32 = 0xEDEDED;
#[allow(dead_code)]
const DANGER: u32 = 0xC42B1C;
const BG_DARK: u32 = 0x202020;
const CARD_DARK: u32 = 0x2B2B2B;
const SIDEBAR_DARK: u32 = 0x252525;
const BORDER_DARK: u32 = 0x3B3B3B;
const TEXT_DARK: u32 = 0xF3F3F3;
const MUTED_DARK: u32 = 0xA6A6A6;
const ACCENT_DARK: u32 = 0x60CDFF;
const ACCENT_LIGHT_DARK: u32 = 0x2B3D4A;
const HOVER_DARK: u32 = 0x333333;
const DANGER_DARK: u32 = 0xFF6B5C;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Clicks,
    Edges,
    Circles,
    Keyboard,
    Mouse,
    Folders,
    Menus,
    Events,
    Disabling,
    Plugins,
    Display,
    Appearance,
    Design1,
    Design2,
    Pages,
    Clipboard,
    Screenshot,
    Other,
}

impl SettingsTab {
    const ALL: [SettingsTab; 18] = [
        SettingsTab::Display,
        SettingsTab::Appearance,
        SettingsTab::Pages,
        SettingsTab::Clipboard,
        SettingsTab::Screenshot,
        SettingsTab::Clicks,
        SettingsTab::Edges,
        SettingsTab::Circles,
        SettingsTab::Keyboard,
        SettingsTab::Mouse,
        SettingsTab::Folders,
        SettingsTab::Menus,
        SettingsTab::Events,
        SettingsTab::Disabling,
        SettingsTab::Plugins,
        SettingsTab::Design1,
        SettingsTab::Design2,
        SettingsTab::Other,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Clicks => "点击",
            SettingsTab::Edges => "边缘",
            SettingsTab::Circles => "画圈",
            SettingsTab::Keyboard => "键盘",
            SettingsTab::Mouse => "鼠标",
            SettingsTab::Folders => "文件夹",
            SettingsTab::Menus => "菜单",
            SettingsTab::Events => "事件",
            SettingsTab::Disabling => "禁用",
            SettingsTab::Plugins => "插件",
            SettingsTab::Display => "显示",
            SettingsTab::Appearance => "外观",
            SettingsTab::Design1 => "设计 1",
            SettingsTab::Design2 => "设计 2",
            SettingsTab::Pages => "分组和程序",
            SettingsTab::Clipboard => "剪贴板",
            SettingsTab::Screenshot => "截图",
            SettingsTab::Other => "其他",
        }
    }

    fn description(self) -> &'static str {
        match self {
            SettingsTab::Pages => "分组相当于面板上的一个标签页；程序是分组里的图标。右键新增或删除，拖动调整顺序。",
            SettingsTab::Circles => "鼠标画圈手势，可分别配置顺时针和逆时针动作。",
            SettingsTab::Keyboard => "显示/隐藏热键、基本操作快捷键和程序快捷键。",
            SettingsTab::Mouse => "鼠标按键功能分配、按住延迟和拖放行为。",
            SettingsTab::Folders => "注册文件夹时的默认打开方式和拖放动作。",
            SettingsTab::Menus => "子菜单/文件夹内容菜单的行列数、宽度和自动打开延迟。",
            SettingsTab::Events => "启动、退出、睡眠和恢复时自动启动指定程序。",
            SettingsTab::Disabling => "全屏程序、受限模式下禁用点击/热键等功能。",
            SettingsTab::Appearance => "参考 Winc 的内置配色主题，为面板选择浅色或深色外观。",
            SettingsTab::Screenshot => "截图编辑器：全局快捷键（默认 Ctrl+F1，可自定义）、框选与标注、复制/保存行为。",
            SettingsTab::Plugins => "加载 CLaunch 兼容插件（需要稳定的插件 ABI）。",
            _ => "",
        }
    }
}

/// Which text field a "浏览..." button writes into.
#[derive(Clone, Copy)]
enum BrowseTarget {
    Command,
    Icon,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum StepperField {
    Cols,
    Rows,
    HideDelay,
    IconSize,
    LabelSize,
    ClipboardMaxEntries,
    ClipboardDisplayCount,
    ClipboardFontSize,
    ClipboardBurnMinutes,
}

impl StepperField {
    const ALL: [Self; 9] = [
        Self::Cols,
        Self::Rows,
        Self::HideDelay,
        Self::IconSize,
        Self::LabelSize,
        Self::ClipboardMaxEntries,
        Self::ClipboardDisplayCount,
        Self::ClipboardFontSize,
        Self::ClipboardBurnMinutes,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Cols => "cols",
            Self::Rows => "rows",
            Self::HideDelay => "hide-delay",
            Self::IconSize => "icon-size",
            Self::LabelSize => "label-size",
            Self::ClipboardMaxEntries => "clipboard-max",
            Self::ClipboardDisplayCount => "clipboard-display-count",
            Self::ClipboardFontSize => "clipboard-font",
            Self::ClipboardBurnMinutes => "clipboard-burn",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cols => "列数",
            Self::Rows => "行数",
            Self::HideDelay => "隐藏延迟（ms）",
            Self::IconSize => "图标大小（px）",
            Self::LabelSize => "标签字号（px）",
            Self::ClipboardMaxEntries => "最多保留（存储）",
            Self::ClipboardDisplayCount => "可见条数（滚动查看更多）",
            Self::ClipboardFontSize => "历史文字大小（px）",
            Self::ClipboardBurnMinutes => "敏感信息阅后即焚（分钟，0=关闭）",
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::HideDelay => " ms",
            Self::IconSize | Self::LabelSize | Self::ClipboardFontSize => " px",
            _ => "",
        }
    }

    fn min(self) -> u64 {
        match self {
            Self::Cols => 1,
            Self::Rows => 1,
            Self::HideDelay => 50,
            Self::IconSize => 16,
            Self::LabelSize => 8,
            Self::ClipboardMaxEntries => 10,
            Self::ClipboardDisplayCount => 1,
            Self::ClipboardFontSize => 8,
            Self::ClipboardBurnMinutes => 0,
        }
    }

    fn max(self) -> u64 {
        match self {
            Self::Cols => 20,
            Self::Rows => 10,
            Self::HideDelay => 10_000,
            Self::IconSize => 48,
            Self::LabelSize => 18,
            Self::ClipboardMaxEntries => 1_000,
            Self::ClipboardDisplayCount => 1_000,
            Self::ClipboardFontSize => 32,
            Self::ClipboardBurnMinutes => 1440,
        }
    }

    fn options(self) -> &'static [u64] {
        match self {
            Self::Cols => &[1, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20],
            Self::Rows => &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            Self::HideDelay => &[100, 200, 300, 500, 800, 1000, 1500, 2000, 2500, 3000],
            Self::IconSize => &[16, 20, 24, 28, 32, 36, 40, 44, 48],
            Self::LabelSize => &[8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18],
            Self::ClipboardMaxEntries => &[20, 50, 100, 150, 200, 300, 500],
            Self::ClipboardDisplayCount => &[5, 10, 15, 20, 30, 50],
            Self::ClipboardFontSize => &[8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 28, 32],
            Self::ClipboardBurnMinutes => &[0, 1, 5, 10, 15, 30, 60, 120],
        }
    }

    fn value(self, config: &AppConfig) -> u64 {
        match self {
            Self::Cols => config.cols as u64,
            Self::Rows => config.rows as u64,
            Self::HideDelay => config.hide_delay_ms,
            Self::IconSize => config.icon_size as u64,
            Self::LabelSize => config.label_size as u64,
            Self::ClipboardMaxEntries => config.clipboard_max_entries as u64,
            Self::ClipboardDisplayCount => config.clipboard_display_count as u64,
            Self::ClipboardFontSize => config.clipboard_item_font_size as u64,
            Self::ClipboardBurnMinutes => config.clipboard_burn_minutes as u64,
        }
    }

    fn assign(self, config: &mut AppConfig, value: u64) {
        let value = value.clamp(self.min(), self.max());
        match self {
            Self::Cols => config.cols = value as usize,
            Self::Rows => config.rows = value as usize,
            Self::HideDelay => config.hide_delay_ms = value,
            Self::IconSize => config.icon_size = value as u32,
            Self::LabelSize => config.label_size = value as u32,
            Self::ClipboardMaxEntries => config.clipboard_max_entries = value as usize,
            Self::ClipboardDisplayCount => config.clipboard_display_count = value as usize,
            Self::ClipboardFontSize => config.clipboard_item_font_size = value as u32,
            Self::ClipboardBurnMinutes => config.clipboard_burn_minutes = value as u32,
        }
    }
}

/// One measured row of the settings tree, in render order.
#[derive(Clone)]
struct TreeRow {
    /// Page (group) index this row belongs to.
    page: usize,
    /// `None` for the group header row, `Some(index)` for a program row.
    item: Option<usize>,
    bounds: Bounds<Pixels>,
}

#[derive(Clone)]
struct TreeItemDrag {
    page: usize,
    index: usize,
    label: String,
}

#[derive(Clone)]
struct TreeGroupDrag {
    index: usize,
    name: String,
}

struct TreeDragPreview {
    label: String,
    position: Point<Pixels>,
    accent: u32,
    text: u32,
    card: u32,
}

impl Render for TreeDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.position.x - px(40.))
            .pt(self.position.y - px(10.))
            .child(
                div()
                    .h(px(20.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(rgb(self.card))
                    .border_1()
                    .border_color(rgb(self.accent))
                    .text_size(px(11.))
                    .text_color(rgb(self.text))
                    .opacity(0.6)
                    .child(SharedString::from(self.label.clone())),
            )
    }
}

pub struct SettingsView {
    config: AppConfig,
    tab: SettingsTab,
    selected_page: usize,
    selected_item: Option<usize>,
    expanded_pages: Vec<bool>,
    page_name: Entity<TextInput>,
    item_label: Entity<TextInput>,
    item_command: Entity<TextInput>,
    item_args: Entity<TextInput>,
    item_workdir: Entity<TextInput>,
    item_icon: Entity<TextInput>,
    numeric_inputs: HashMap<StepperField, Entity<TextInput>>,
    numeric_combo_bounds: Rc<RefCell<Vec<(StepperField, Bounds<Pixels>)>>>,
    open_numeric_combo: Option<StepperField>,
    caption_input: Entity<TextInput>,
    hotkey_input: Entity<TextInput>,
    clipboard_blacklist_input: Entity<TextInput>,
    /// Whether we are capturing a new screenshot hotkey from key presses.
    capturing_hotkey: bool,
    focus_handle: FocusHandle,
    sender: async_channel::Sender<MonitorEvent>,
    status: SharedString,
    status_error: bool,
    dirty: bool,
    /// Item being dragged in the tree: (page index, item index).
    drag_item: Option<(usize, usize)>,
    /// Group being dragged in the tree (page index).
    drag_group: Option<usize>,
    /// Insertion indicator while dragging: (page index, insert row) where the
    /// row is an item index inside the page, or `None` for the page boundary.
    tree_drop: Option<(usize, Option<usize>)>,
    /// Measured tree row geometry so drops can be resolved from the cursor.
    tree_rows: Rc<RefCell<Vec<TreeRow>>>,
    /// Cached system appearance for DWM chrome and theme tokens.
    system_appearance: crate::theme::SystemAppearance,
    _appearance_sub: gpui::Subscription,
}

impl SettingsView {
    fn tokens(&self) -> crate::theme::UiTokens {
        crate::theme::ui_tokens(self.system_appearance)
    }

    pub fn new(
        config: AppConfig,
        initial_item: Option<(usize, usize)>,
        sender: async_channel::Sender<MonitorEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first_page_name = config
            .pages
            .first()
            .map(|page| page.name.clone())
            .unwrap_or_default();
        let caption = config.caption.clone();
        let mut expanded_pages = vec![false; config.pages.len()];
        if let Some(first) = expanded_pages.first_mut() {
            *first = true;
        }

        let page_name = cx.new(|cx| TextInput::new("分组名称", first_page_name, cx));
        let item_label = cx.new(|cx| TextInput::new("程序名称", "", cx));
        let item_command = cx.new(|cx| TextInput::new("notepad.exe 或 C:\\Path\\App.exe", "", cx));
        let item_args = cx.new(|cx| TextInput::new("参数（可选），例如 --foo bar", "", cx));
        let item_workdir = cx.new(|cx| TextInput::new("工作目录（可选）", "", cx));
        let item_icon = cx.new(|cx| {
            TextInput::new("留空=使用命令；可填绝对路径或 System32 文件名", "", cx)
        });
        let numeric_inputs = StepperField::ALL
            .into_iter()
            .map(|field| {
                let value = field.value(&config).to_string();
                let placeholder = format!("{}..{}", field.min(), field.max());
                (field, cx.new(|cx| TextInput::new(placeholder, value, cx)))
            })
            .collect();
        let caption_input = cx.new(|cx| TextInput::new("claunch2", caption, cx));
        let hotkey_text = config.screenshot_hotkey.clone();
        let hotkey_input = cx.new(|cx| TextInput::new("Ctrl+F1", hotkey_text, cx));
        let clipboard_blacklist_input = cx.new(|cx| {
            TextInput::new(
                "例如 keepass.exe, banking.exe（逗号或换行分隔）",
                config.clipboard_blacklist.clone(),
                cx,
            )
        });

        let system_appearance = platform::win::system_appearance();
        let _appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.system_appearance = platform::win::system_appearance();
                        cx.notify();
        });
        let mut view = Self {
            config,
            tab: SettingsTab::Pages,
            selected_page: 0,
            selected_item: None,
            expanded_pages,
            page_name,
            item_label,
            item_command,
            item_args,
            item_workdir,
            item_icon,
            numeric_inputs,
            numeric_combo_bounds: Rc::new(RefCell::new(Vec::new())),
            open_numeric_combo: None,
            caption_input,
            hotkey_input,
            clipboard_blacklist_input,
            capturing_hotkey: false,
            focus_handle: cx.focus_handle(),
            sender,
            status: "就绪".into(),
            status_error: false,
            dirty: false,
            drag_item: None,
            drag_group: None,
            tree_drop: None,
            tree_rows: Rc::new(RefCell::new(Vec::new())),
            system_appearance,
            _appearance_sub,
        };
                view.sync_numeric_inputs(cx);
        if let Some((page, index)) = initial_item
            && page < view.config.pages.len()
            && index < view.config.pages[page].items.len()
        {
            view.selected_page = page;
            view.selected_item = Some(index);
            view.expanded_pages.resize(view.config.pages.len(), false);
            view.expanded_pages[page] = true;
            view.sync_page_input(cx);
            view.sync_item_inputs(cx);
        }
        view
    }

    /// Focus the item editor on a specific page/item, used by the panel's
    /// context-menu "Properties" command.
    pub fn open_item(&mut self, page: usize, index: usize, cx: &mut Context<Self>) {
        if page >= self.config.pages.len() || index >= self.config.pages[page].items.len() {
            return;
        }
        self.commit_editors(cx);
        self.tab = SettingsTab::Pages;
        self.selected_page = page;
        self.selected_item = Some(index);
        self.expanded_pages.resize(self.config.pages.len(), false);
        self.expanded_pages[page] = true;
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        self.set_status("已打开程序属性", false, cx);
    }

    fn handle_tree_menu(
        &mut self,
        kind: platform::menu::TreeMenuKind,
        target: Option<(usize, Option<usize>)>,
        action: platform::menu::TreeMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use platform::menu::TreeMenuAction as A;
        platform::log::write(&format!(
            "tree menu: kind {kind:?} target {target:?} action {action:?}"
        ));
        match action {
            A::AddGroup => self.add_group(cx),
            A::AddProgram => {
                let page = target
                    .map(|(page, _)| page)
                    .unwrap_or(self.selected_page);
                self.add_program(page, cx);
            }
            A::DeleteGroup => {
                if let Some((page, _)) = target {
                    self.confirm_delete_group(page, window, cx);
                }
            }
            A::DeleteProgram => {
                if let Some((page, Some(index))) = target {
                    self.delete_program(page, index, window, cx);
                }
            }
        }
    }

    /// Creates a new empty group at the end of the tree.
    fn add_group(&mut self, cx: &mut Context<Self>) {
        self.commit_editors(cx);
        let name = format!("分组 {}", self.config.pages.len() + 1);
        self.config.pages.push(PageConfig {
            name: name.clone(),
            items: Vec::new(),
        });
        self.expanded_pages.push(true);
        self.selected_page = self.config.pages.len() - 1;
        self.selected_item = None;
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        platform::log::write(&format!("tree: created group {name:?}"));
        self.set_status(format!("已新建分组 {name}"), false, cx);
        self.dirty = true;
        cx.notify();
    }

    /// Appends a program to the end of the given group.
    fn add_program(&mut self, page: usize, cx: &mut Context<Self>) {
        self.commit_editors(cx);
        if page >= self.config.pages.len() {
            return;
        }
        let new_item = ItemConfig {
            label: "新程序".to_string(),
            command: String::new(),
            icon: None,
            tint: None,
            args: None,
            working_dir: None,
            enabled: true,
        };
        // Append after the last enabled program so newly added entries queue up
        // at the end of the group, exactly like the original CLaunch menu.
        let group = &mut self.config.pages[page];
        let index = match group.items.iter().rposition(|item| item.enabled) {
            Some(last) => {
                group.items.insert(last + 1, new_item);
                last + 1
            }
            None => match group.items.iter().position(|item| !item.enabled) {
                Some(free) => {
                    group.items[free] = new_item;
                    free
                }
                None => {
                    group.items.push(new_item);
                    group.items.len() - 1
                }
            },
        };
        self.expanded_pages.resize(self.config.pages.len(), false);
        if let Some(expanded) = self.expanded_pages.get_mut(page) {
            *expanded = true;
        }
        self.selected_page = page;
        self.selected_item = Some(index);
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        platform::log::write(&format!(
            "tree: added program to group {page} at index {index}"
        ));
        self.set_status("已在该分组末尾新建程序", false, cx);
        self.dirty = true;
        cx.notify();
    }

    fn delete_program(
        &mut self,
        page: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = self
            .config
            .pages
            .get(page)
            .and_then(|group| group.items.get(index))
            .map(|item| item.label.clone())
            .unwrap_or_default();
        if index >= self.config.pages.get(page).map(|g| g.items.len()).unwrap_or(0) {
            return;
        }
        if !platform::dialog::confirm_delete_program(window, &label) {
            platform::log::write("tree: delete program cancelled");
            return;
        }
        let group = &mut self.config.pages[page];
        group.items.remove(index);
        if self.selected_page == page {
            self.selected_item = match self.selected_item {
                Some(selected) if selected == index => None,
                Some(selected) if selected > index => Some(selected - 1),
                other => other,
            };
        }
        self.sync_item_inputs(cx);
        platform::log::write(&format!(
            "tree: deleted program {label:?} at group {page} index {index}"
        ));
        self.set_status(format!("已删除程序 {label}"), false, cx);
        self.dirty = true;
        cx.notify();
    }

    fn confirm_delete_group(
        &mut self,
        page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.config.pages.len() <= 1 {
            self.set_status("至少要保留一个分组", true, cx);
            platform::dialog::info(window, "无法删除", "至少要保留一个分组。");
            return;
        }
        let Some(group) = self.config.pages.get(page) else {
            return;
        };
        let name = group.name.clone();
        let count = group.items.iter().filter(|item| item.enabled).count();
        if !platform::dialog::confirm_delete_group(window, &name, count) {
            platform::log::write("tree: delete group cancelled");
            return;
        }
        self.config.pages.remove(page);
        if page < self.expanded_pages.len() {
            self.expanded_pages.remove(page);
        }
        self.selected_page = self
            .selected_page
            .min(self.config.pages.len().saturating_sub(1));
        self.selected_item = None;
        self.expanded_pages.resize(self.config.pages.len(), false);
        if let Some(expanded) = self.expanded_pages.get_mut(self.selected_page) {
            *expanded = true;
        }
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        platform::log::write(&format!(
            "tree: deleted group {name:?} ({count} programs)"
        ));
        self.set_status(format!("已删除分组 {name}"), false, cx);
        self.dirty = true;
        cx.notify();
    }

    /// Moves a program inside its own group or into another group.
    fn move_item_to(
        &mut self,
        from_page: usize,
        from_index: usize,
        to_page: usize,
        to_index: usize,
        cx: &mut Context<Self>,
    ) {
        if from_page >= self.config.pages.len() || to_page >= self.config.pages.len() {
            return;
        }
        if from_page == to_page && (from_index == to_index) {
            cx.notify();
            return;
        }
        if from_index >= self.config.pages[from_page].items.len() {
            return;
        }
        let item = self.config.pages[from_page].items.remove(from_index);
        let target_len = self.config.pages[to_page].items.len();
        let mut at = to_index.min(target_len);
        if from_page == to_page && from_index < at {
            at -= 1;
        }
        at = at.min(self.config.pages[to_page].items.len());
        self.config.pages[to_page].items.insert(at, item);
        self.expanded_pages.resize(self.config.pages.len(), false);
        if let Some(expanded) = self.expanded_pages.get_mut(to_page) {
            *expanded = true;
        }
        self.selected_page = to_page;
        self.selected_item = Some(at);
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        platform::log::write(&format!(
            "tree: moved program {from_page}:{from_index} -> {to_page}:{at}"
        ));
        self.set_status("已调整程序位置", false, cx);
        self.dirty = true;
        cx.notify();
    }

    fn move_group_to(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.config.pages.len() || to > self.config.pages.len() {
            return;
        }
        if from == to || from + 1 == to {
            cx.notify();
            return;
        }
        let group = self.config.pages.remove(from);
        let expanded = self
            .expanded_pages
            .get(from)
            .copied()
            .unwrap_or(false);
        if from < self.expanded_pages.len() {
            self.expanded_pages.remove(from);
        }
        let at = if from < to { to - 1 } else { to };
        let at = at.min(self.config.pages.len());
        self.config.pages.insert(at, group);
        let at_expanded = at.min(self.expanded_pages.len());
        self.expanded_pages.insert(at_expanded, expanded);
        self.selected_page = at;
        self.selected_item = None;
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        platform::log::write(&format!("tree: moved group {from} -> {at}"));
        self.set_status("已调整分组位置", false, cx);
        self.dirty = true;
        cx.notify();
    }

    fn set_status(&mut self, message: impl Into<SharedString>, error: bool, cx: &mut Context<Self>) {
        self.status = message.into();
        self.status_error = error;
        cx.notify();
    }

    fn toggle_pinned(&mut self, cx: &mut Context<Self>) {
        self.commit_editors(cx);
        let previous = self.config.pinned;
        let pinned = !previous;
        self.config.pinned = pinned;
        match config::save(&self.config) {
            Ok(()) => {
                self.dirty = false;
                platform::log::write(&format!(
                    "settings: pinned={pinned}; reloading panel"
                ));
                if self.sender.try_send(MonitorEvent::ReloadConfig).is_err() {
                    platform::log::write("settings: failed to send ReloadConfig after pin");
                    self.set_status("固定状态已保存，但面板刷新失败", true, cx);
                    return;
                }
                self.set_status(
                    if pinned {
                        "面板已固定：超时后不会自动隐藏"
                    } else {
                        "已取消固定：恢复自动隐藏"
                    },
                    false,
                    cx,
                );
            }
            Err(err) => {
                self.config.pinned = previous;
                self.set_status(format!("固定状态保存失败：{err}"), true, cx);
            }
        }
    }

    fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.status = "有未保存的更改".into();
        self.status_error = false;
        cx.notify();
    }

    fn page(&self) -> Option<&PageConfig> {
        self.config.pages.get(self.selected_page)
    }

    fn page_mut(&mut self) -> Option<&mut PageConfig> {
        self.config.pages.get_mut(self.selected_page)
    }

    fn sync_page_input(&self, cx: &mut Context<Self>) {
        let name = self
            .page()
            .map(|page| page.name.clone())
            .unwrap_or_default();
        self.page_name
            .update(cx, |input, cx| input.set_text(name, cx));
    }

    fn sync_item_inputs(&self, cx: &mut Context<Self>) {
        let item = self
            .page()
            .and_then(|page| self.selected_item.and_then(|index| page.items.get(index)))
            .cloned();
        let (label, command, args, workdir, icon) = item
            .map(|item| {
                (
                    item.label,
                    item.command,
                    item.args.unwrap_or_default(),
                    item.working_dir.unwrap_or_default(),
                    item.icon.unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        self.item_label
            .update(cx, |input, cx| input.set_text(label, cx));
        self.item_command
            .update(cx, |input, cx| input.set_text(command, cx));
        self.item_args
            .update(cx, |input, cx| input.set_text(args, cx));
        self.item_workdir
            .update(cx, |input, cx| input.set_text(workdir, cx));
        self.item_icon
            .update(cx, |input, cx| input.set_text(icon, cx));
    }

    fn commit_page_name(&mut self, cx: &mut Context<Self>) {
        let name = self.page_name.read(cx).text().trim().to_string();
        if name.is_empty() {
            return;
        }
        if let Some(page) = self.page_mut()
            && page.name != name
        {
            page.name = name;
            self.dirty = true;
        }
    }

    fn commit_item(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected_item else {
            return;
        };
        let label = self.item_label.read(cx).text().trim().to_string();
        let command = self.item_command.read(cx).text().trim().to_string();
        let args = self.item_args.read(cx).text().trim().to_string();
        let workdir = self.item_workdir.read(cx).text().trim().to_string();
        let icon = self.item_icon.read(cx).text().trim().to_string();

        if let Some(page) = self.page_mut()
            && let Some(item) = page.items.get_mut(index)
        {
            let new_args = if args.is_empty() { None } else { Some(args) };
            let new_workdir = if workdir.is_empty() {
                None
            } else {
                Some(workdir)
            };
            let new_icon = if icon.is_empty() { None } else { Some(icon) };
            let has_content = !label.is_empty()
                || !command.is_empty()
                || new_args.is_some()
                || new_workdir.is_some()
                || new_icon.is_some();
            if item.label != label
                || item.command != command
                || item.args != new_args
                || item.working_dir != new_workdir
                || item.icon != new_icon
                || (!item.enabled && has_content)
            {
                item.label = label;
                item.command = command;
                item.args = new_args;
                item.working_dir = new_workdir;
                item.icon = new_icon;
                if has_content {
                    item.enabled = true;
                }
                self.dirty = true;
            }
        }
    }

    fn commit_editors(&mut self, cx: &mut Context<Self>) {
        self.commit_page_name(cx);
        self.commit_item(cx);
    }

    fn select_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.commit_editors(cx);
        self.tab = tab;
        cx.notify();
    }

    fn select_page(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.config.pages.len() || index == self.selected_page {
            return;
        }
        self.commit_editors(cx);
        self.selected_page = index;
        self.selected_item = None;
        self.expanded_pages.resize(self.config.pages.len(), false);
        self.expanded_pages[index] = true;
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        cx.notify();
    }

    fn toggle_tree_page(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.config.pages.len() {
            return;
        }
        self.expanded_pages.resize(self.config.pages.len(), false);
        if self.selected_page != index {
            self.select_page(index, cx);
            self.expanded_pages[index] = true;
        } else {
            self.expanded_pages[index] = !self.expanded_pages[index];
            if !self.expanded_pages[index] {
                self.selected_item = None;
                self.sync_item_inputs(cx);
            }
        }
        cx.notify();
    }

    fn select_tree_item(&mut self, page: usize, index: usize, cx: &mut Context<Self>) {
        if page >= self.config.pages.len()
            || index >= self.config.pages[page].items.len()
        {
            return;
        }
        if page != self.selected_page {
            self.select_page(page, cx);
        }
        self.expanded_pages.resize(self.config.pages.len(), false);
        self.expanded_pages[page] = true;
        self.select_item(index, cx);
    }

    fn select_item(&mut self, index: usize, cx: &mut Context<Self>) {
        self.commit_item(cx);
        self.selected_item = Some(index);
        self.sync_item_inputs(cx);
        cx.notify();
    }







    fn save_item(&mut self, cx: &mut Context<Self>) {
        self.commit_item(cx);
        self.set_status("程序已写入草稿；点击“保存并应用”后生效", false, cx);
    }

    fn reset_item(&mut self, cx: &mut Context<Self>) {
        self.sync_item_inputs(cx);
        self.set_status("已还原程序编辑框", false, cx);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_page_name(cx);
        self.commit_item(cx);

        self.config.clipboard_blacklist = self
            .clipboard_blacklist_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        self.config.caption = {
            let caption = self.caption_input.read(cx).text().trim().to_string();
            if caption.is_empty() {
                "claunch2".to_string()
            } else {
                caption
            }
        };
        // Hotkey is set via the "remap" capture control; just validate it.
        if crate::platform::hotkey::parse_binding(&self.config.screenshot_hotkey).is_none() {
            self.config.screenshot_hotkey = crate::platform::hotkey::format_binding(&crate::platform::hotkey::default_binding());
        }
        let old_rows = self.config.rows;
        let old_cols = self.config.cols;
        self.apply_numeric_inputs(cx);
        self.config.rows = self.config.rows.clamp(1, 10);
        self.config.cols = self.config.cols.clamp(1, 20);
        let new_rows = self.config.rows;
        let new_cols = self.config.cols;
        self.config.hide_delay_ms = self.config.hide_delay_ms.clamp(50, 10_000);
        self.sync_numeric_inputs(cx);

        // Safety net: the numeric combobox already refuses any grid change that would
        // hide a visible program. This check is kept as a final guard.
        if let Some((page, index)) =
            self.first_newly_hidden_program(new_rows, new_cols)
        {
            let name = self
                .config
                .pages
                .get(page)
                .map(|group| group.name.clone())
                .unwrap_or_default();
            let message = format!(
                "当前网格只有 {} 格，但分组“{}”的第 {} 格仍有程序。\n\n请先增大网格，或移动/删除该程序后再保存。",
                new_rows * new_cols,
                name,
                index + 1,
            );
            platform::dialog::warn(window, "无法保存", &message);
            self.set_status(
                format!("无法保存：网格 {} 格不足以容纳分组“{}”第 {} 格的程序", new_rows * new_cols, name, index + 1),
                true,
                cx,
            );
            self.config.rows = old_rows;
            self.config.cols = old_cols;
            self.sync_numeric_inputs(cx);
            return;
        }

        for (index, page) in self.config.pages.iter_mut().enumerate() {
            if page.name.trim().is_empty() {
                page.name = format!("分组 {}", index + 1);
            }
            for item in page.items.iter_mut() {
                if item.label.trim().is_empty() {
                    item.label = "未命名".to_string();
                }
            }
        }

        if let Err(err) = config::save(&self.config) {
            self.set_status(format!("保存失败：{err}"), true, cx);
            return;
        }
        // Apply the new global screenshot hotkey immediately, or unregister it
        // when the toggle is off.
        if self.config.screenshot_hotkey_enabled {
            if let Some(binding) = crate::platform::hotkey::parse_binding(&self.config.screenshot_hotkey) {
                if !crate::platform::hotkey::apply(&[Some(binding), None, None, None]) {
                    self.set_status("截图快捷键已保存，但注册失败（可能被其它程序占用）", true, cx);
                } else {
                    crate::platform::log::write(&format!("hotkey: applied {}", crate::platform::hotkey::format_binding(&binding)));
                }
            }
        } else {
            crate::platform::hotkey::apply(&[None, None, None, None]);
            crate::platform::log::write("hotkey: screenshot hotkey disabled by settings");
        }
        platform::log::write(&format!(
            "settings saved: {} pages, {}x{}, theme={}, edge_click={}, auto_hide={}, pinned={}, clipboard={}, clipboard_persist={}, clipboard_limit={}, clipboard_display={}, clipboard_font={}, hide_delay={}ms, topmost={}",
            self.config.pages.len(),
            self.config.cols,
            self.config.rows,
            self.config.theme,
            self.config.edge_click,
            self.config.auto_hide,
            self.config.pinned,
            self.config.clipboard_enabled,
            self.config.clipboard_persist,
            self.config.clipboard_max_entries,
            self.config.clipboard_display_count,
            self.config.clipboard_item_font_size,
            self.config.hide_delay_ms,
            self.config.always_on_top
        ));

        if self.sender.try_send(MonitorEvent::ReloadConfig).is_err() {
            platform::log::write("settings: failed to send ReloadConfig");
        }
        self.dirty = false;
        self.set_status("已保存并应用", false, cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.config = config::load_or_create();
        self.selected_page = 0;
        self.selected_item = None;
        self.expanded_pages = vec![false; self.config.pages.len()];
        if let Some(first) = self.expanded_pages.first_mut() {
            *first = true;
        }
        self.sync_page_input(cx);
        self.sync_item_inputs(cx);
        self.caption_input
            .update(cx, |input, cx| input.set_text(self.config.caption.clone(), cx));
        self.sync_numeric_inputs(cx);
        self.open_numeric_combo = None;
        self.dirty = false;
        if self.sender.try_send(MonitorEvent::ReloadConfig).is_err() {
            platform::log::write("settings: failed to send ReloadConfig after reload");
            self.set_status("已重新加载，但通知面板刷新失败", true, cx);
        } else {
            platform::log::write("settings: reloaded config and notified panel");
            self.set_status("已从磁盘重新加载配置并刷新面板", false, cx);
        }
    }

    fn import_claunch_ini(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = platform::dialog::pick_file(window, "选择 CLaunch.ini") else {
            return;
        };
        match crate::claunch_ini::import(&path, &self.config) {
            Ok(config) => {
                self.config = config;
                self.selected_page = 0;
                self.selected_item = None;
                self.expanded_pages = vec![false; self.config.pages.len()];
                if let Some(first) = self.expanded_pages.first_mut() {
                    *first = true;
                }
                self.sync_page_input(cx);
                self.sync_item_inputs(cx);
                if let Err(err) = config::save(&self.config) {
                    self.set_status(format!("导入后保存失败：{err}"), true, cx);
                    return;
                }
                if self.sender.try_send(MonitorEvent::ReloadConfig).is_err() {
                    platform::log::write("settings: failed to send ReloadConfig after ini import");
                }
                self.dirty = false;
                platform::log::write(&format!(
                    "imported CLaunch.ini: {} pages from {}",
                    self.config.pages.len(),
                    path.display()
                ));
                self.set_status(
                    format!("已导入 {} 个分组（其他设置保留）", self.config.pages.len()),
                    false,
                    cx,
                );
            }
            Err(err) => {
                self.set_status(format!("导入失败：{err}"), true, cx);
            }
        }
    }

    fn backup(&mut self, cx: &mut Context<Self>) {
        self.commit_editors(cx);
        let source = config::config_path();
        let target = config::config_dir().join("config.backup.json");
        match std::fs::copy(&source, &target) {
            Ok(_) => self.set_status(
                format!("已备份到 {}", target.display()),
                false,
                cx,
            ),
            Err(err) => self.set_status(format!("备份失败：{err}"), true, cx),
        }
    }

    fn open_config_folder(&self) {
        platform::shell::launch(&config::config_dir().to_string_lossy());
    }

    fn open_log(&self) {
        platform::shell::launch(&platform::log::log_path().to_string_lossy());
    }

    /// Returns the first enabled program that is inside the current grid but
    /// would fall outside a grid of `rows x cols`.
    ///
    /// Programs that were already outside the current grid are intentionally
    /// ignored: enlarging the grid must always be allowed even if some old
    /// configuration still has more programs than slots.
    fn first_newly_hidden_program(
        &self,
        rows: usize,
        cols: usize,
    ) -> Option<(usize, usize)> {
        let old_capacity = self.config.rows * self.config.cols;
        let new_capacity = rows * cols;
        if new_capacity >= old_capacity {
            return None;
        }
        self.config.pages.iter().enumerate().find_map(|(page, group)| {
            group
                .items
                .iter()
                .enumerate()
                .find(|(index, item)| {
                    item.enabled && *index >= new_capacity && *index < old_capacity
                })
                .map(|(index, _)| (page, index))
        })
    }

    fn numeric_value(&self, field: StepperField) -> u64 {
        field.value(&self.config)
    }

    fn sync_numeric_field(&self, field: StepperField, cx: &mut Context<Self>) {
        let value = self.numeric_value(field).to_string();
        if let Some(input) = self.numeric_inputs.get(&field) {
            input.update(cx, |input, cx| {
                if input.text() != value {
                    input.set_text(value, cx);
                }
            });
        }
    }

    fn sync_numeric_inputs(&self, cx: &mut Context<Self>) {
        for field in StepperField::ALL {
            self.sync_numeric_field(field, cx);
        }
    }

    fn apply_numeric_inputs(&mut self, cx: &mut Context<Self>) {
        for field in StepperField::ALL {
            let Some(input) = self.numeric_inputs.get(&field) else {
                continue;
            };
            let text = input.read(cx).text().trim().to_string();
            if let Ok(value) = text.parse::<u64>() {
                field.assign(&mut self.config, value);
            }
        }
        self.sync_numeric_inputs(cx);
    }

    fn set_numeric(
        &mut self,
        field: StepperField,
        value: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let value = value.clamp(field.min(), field.max());
        if matches!(field, StepperField::Cols | StepperField::Rows) {
            let rows = if field == StepperField::Rows {
                value as usize
            } else {
                self.config.rows
            };
            let cols = if field == StepperField::Cols {
                value as usize
            } else {
                self.config.cols
            };
            if let Some((page, index)) = self.first_newly_hidden_program(rows, cols) {
                let name = self
                    .config
                    .pages
                    .get(page)
                    .map(|group| group.name.clone())
                    .unwrap_or_default();
                let message = format!(
                    "当前网格为 {} 行 x {} 列（{} 格）。\n\n分组“{}”的第 {} 格仍有程序，缩小到 {} 行 x {} 列（{} 格）后该程序将无处显示。\n\n请先移动或删除该程序，再缩小网格。",
                    self.config.rows,
                    self.config.cols,
                    self.config.rows * self.config.cols,
                    name,
                    index + 1,
                    rows,
                    cols,
                    rows * cols,
                );
                platform::log::write(&format!(
                    "grid resize refused: {}x{} -> {}x{}, group {page} slot {index}",
                    self.config.rows, self.config.cols, rows, cols
                ));
                platform::dialog::warn(window, "无法缩小网格", &message);
                self.set_status(
                    format!(
                        "无法缩小网格：分组“{}”第 {} 格仍有程序（需要至少 {} 格）",
                        name,
                        index + 1,
                        index + 1
                    ),
                    true,
                    cx,
                );
                self.sync_numeric_field(field, cx);
                self.open_numeric_combo = None;
                cx.notify();
                return false;
            }
            self.config.rows = rows;
            self.config.cols = cols;
        } else {
            field.assign(&mut self.config, value);
        }
        self.open_numeric_combo = None;
        self.sync_numeric_field(field, cx);
        self.mark_dirty(cx);
        true
    }

    fn numeric_combo(&self, field: StepperField, cx: &mut Context<Self>) -> gpui::AnyElement {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (bg, card_bg, sidebar, border, text, muted, accent, accent_light, hover) = (t.bg, t.card, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover);
        let input = self
            .numeric_inputs
            .get(&field)
            .expect("numeric input exists")
            .clone();
        let open = self.open_numeric_combo == Some(field);
        let bounds_sink = self.numeric_combo_bounds.clone();
        let toggle_id = SharedString::from(format!("numeric-{}-toggle", field.id()));
        let control = div()
            .relative()
            .w(px(150.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(div().flex_1().child(input))
            .child(
                div()
                    .id(toggle_id)
                    .w(px(24.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(if open { ACCENT } else { BORDER }))
                    .bg(rgb(if open { ACCENT_LIGHT } else { CARD }))
                    .text_size(px(11.))
                    .text_color(rgb(TEXT))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.open_numeric_combo = if this.open_numeric_combo == Some(field) {
                            None
                        } else {
                            Some(field)
                        };
                        cx.notify();
                    }))
                    .child("▾"),
            );
        let measured = div()
            .on_children_prepainted(move |bounds, _window, _cx| {
                let Some(bounds) = bounds.first().copied() else {
                    return;
                };
                let mut items = bounds_sink.borrow_mut();
                if let Some(entry) = items.iter_mut().find(|(candidate, _)| *candidate == field) {
                    entry.1 = bounds;
                } else {
                    items.push((field, bounds));
                }
            })
            .child(control)
            .into_any_element();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .min_h(px(34.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .text_color(rgb(TEXT))
                    .child(field.label()),
            )
            .child(measured)
            .into_any_element()
    }

    fn render_numeric_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (bg, card_bg, sidebar, border, text, muted, accent, accent_light, hover) = (t.bg, t.card, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover);
        let field = self.open_numeric_combo?;
        let bounds = self
            .numeric_combo_bounds
            .borrow()
            .iter()
            .find(|(candidate, _)| *candidate == field)
            .map(|(_, bounds)| *bounds)?;
        const MENU_W: f32 = 150.0;
        let left = bounds.origin.x + bounds.size.width - px(MENU_W);
        let top = bounds.origin.y + bounds.size.height + px(2.);
        let mut menu = div()
            .id("numeric-combo-menu")
            .absolute()
            .left(left)
            .top(top)
            .w(px(MENU_W))
            .max_h(px(220.))
            .p(px(3.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .overflow_y_scroll()
            .rounded(px(6.))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, cx.listener(|_this, _event, _window, cx| {
                cx.stop_propagation();
            }));
        for option in field.options() {
            let option = *option;
            let id = SharedString::from(format!("numeric-{}-{}", field.id(), option));
            menu = menu.child(
                div()
                    .id(id)
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(px(4.))
                    .text_size(px(11.))
                    .text_color(rgb(TEXT))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(HOVER)))
                    .child(SharedString::from(format!("{option}{}", field.suffix())))
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        this.set_numeric(field, option, window, cx);
                    })),
            );
        }
        Some(menu.into_any_element())
    }
}

/// Attaches a prepaint listener that records this row's bounds, then erases
/// the element type so rows of different kinds share one queue.
fn measure_row(
    row: Stateful<Div>,
    page: usize,
    item: Option<usize>,
    sink: Rc<RefCell<Vec<TreeRow>>>,
) -> gpui::AnyElement {
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (bg, card_bg, sidebar, border, text, muted, accent, accent_light, hover) = (t.bg, t.card, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover);
    // `on_children_prepainted` only exists on plain `Div`, so wrap the
    // interactive row: the single child's bounds are the row's bounds.
    div()
        .on_children_prepainted(move |bounds, _window, _cx| {
            let Some(bounds) = bounds.first().copied() else {
                return;
            };
            let mut rows = sink.borrow_mut();
            if rows.iter().any(|row| row.page == page && row.item == item) {
                return;
            }
            rows.push(TreeRow {
                page,
                item,
                bounds,
            });
        })
        .child(row)
        .into_any_element()
}

/// Insertion indicator drawn between rows while dragging. Three pixels tall so
/// it reads as a real drop target rather than a stray divider.
fn insertion_bar(accent: u32) -> Div {
    div()
        .h(px(3.))
        .mx(px(3.))
        .flex_shrink_0()
        .rounded(px(1.5))
        .bg(rgb(accent))
}

/// Rows in visual order. Prepaint listeners fire in tree order, which is not
/// necessarily top-to-bottom, so every lookup sorts by Y first.
fn rows_in_visual_order(rows: &[TreeRow]) -> Vec<TreeRow> {
    let mut sorted = rows.to_vec();
    sorted.sort_by(|a, b| {
        a.bounds
            .origin
            .y
            .partial_cmp(&b.bounds.origin.y)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    sorted
}

/// Finds the tree row under a window-space cursor position.
fn hit_test_tree_row(rows: &[TreeRow], position: Point<Pixels>) -> Option<TreeRow> {
    rows.iter()
        .find(|row| {
            position.y >= row.bounds.origin.y
                && position.y <= row.bounds.origin.y + row.bounds.size.height
        })
        .cloned()
}

/// Resolves the drop slot for a dragged program: `(group, Some(item_index))`,
/// where `item_index == group.items.len()` means "after the last program".
fn resolve_item_drop(
    rows: &[TreeRow],
    position: Point<Pixels>,
    _drag: &TreeItemDrag,
) -> Option<(usize, Option<usize>)> {
    let rows = rows_in_visual_order(rows);
    if rows.is_empty() {
        return None;
    }

    // Below every row: append to the last group.
    let last_y = rows
        .last()
        .map(|row| row.bounds.origin.y + row.bounds.size.height)
        .unwrap_or_default();
    if position.y > last_y {
        let page = rows
            .iter()
            .rev()
            .find(|row| row.item.is_none())
            .map(|row| row.page)?;
        return Some((page, Some(usize::MAX)));
    }

    let target = rows.iter().find(|row| {
        position.y >= row.bounds.origin.y
            && position.y <= row.bounds.origin.y + row.bounds.size.height
    })?;

    match target.item {
        // Inside a program row: top half inserts before, bottom half after.
        Some(index) => {
            let middle = target.bounds.origin.y + target.bounds.size.height / 2.0;
            let slot = if position.y < middle { index } else { index + 1 };
            Some((target.page, Some(slot)))
        }
        // On a group header: insert as its first program.
        None => Some((target.page, Some(0))),
    }
}

/// Resolves the drop slot for a dragged group: `(insert_slot, None)`.
fn resolve_group_drop(
    rows: &[TreeRow],
    position: Point<Pixels>,
    _drag: &TreeGroupDrag,
) -> Option<(usize, Option<usize>)> {
    let headers: Vec<TreeRow> = rows_in_visual_order(rows)
        .into_iter()
        .filter(|row| row.item.is_none())
        .collect();
    if headers.is_empty() {
        return None;
    }
    // Compare against each header's midpoint: above the first midpoint means
    // "insert at the very top", past the last one means "append".
    let mut slot = headers.len();
    for (index, row) in headers.iter().enumerate() {
        let middle = row.bounds.origin.y + row.bounds.size.height / 2.0;
        if position.y < middle {
            slot = index;
            break;
        }
    }
    Some((slot, None))
}

fn card() -> Div {
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (card_bg, border) = (t.card, t.border);
    div()
        .w_full()
        .min_w(px(0.))
        .max_w_full()
        .flex()
        .flex_col()
        .bg(rgb(card_bg))
        .border_1()
        .border_color(rgb(border))
        .rounded(px(8.))
        .p(px(10.))
}

fn pill(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    primary: bool,
) -> Stateful<Div> {
    let text: SharedString = text.into();
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (card_bg, border, accent, text_col, hover) = (t.card, t.border, t.accent, t.text, t.hover);
    let accent_pressed = if t.accent == 0x60CDFF { 0x4AB5E8 } else { 0x0A6CCB };
    div()
        .id(id)
        .min_h(px(26.))
        .py(px(3.))
        .px(px(9.))
        .max_w_full()
        .flex()
        .items_center()
        .justify_center()
        .text_center()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(if primary { accent } else { border }))
        .bg(rgb(if primary { accent } else { card_bg }))
        .text_size(px(11.))
        .text_color(rgb(if primary { 0xFFFFFF } else { text_col }))
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(if primary { accent_pressed } else { hover })))
        .child(text)
}

fn section_title(title: &'static str) -> Div {
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (bg, card_bg, sidebar, border, text, muted, accent, accent_light, hover) = (t.bg, t.card, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover);
    div()
        .text_size(px(15.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(text))
        .child(title)
}

fn hint(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    let muted = crate::theme::ui_tokens(platform::win::system_appearance()).muted;
    div()
        .min_w(px(0.))
        .text_size(px(11.))
        .line_height(px(17.))
        .text_color(rgb(muted))
        .child(text)
}

fn field(label: &'static str, input: Entity<TextInput>) -> Div {
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (text, muted) = (t.text, t.muted);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .mb(px(3.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(muted))
                .child(label),
        )
        .child(input)
}

fn check_row(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    checked: bool,
) -> Stateful<Div> {
    let text: SharedString = text.into();
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (text_color, hover, accent, card_bg) = (t.text, t.hover, t.accent, t.card);
    div()
        .id(id)
        .min_h(px(32.))
        .py(px(3.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(hover)))
        .child(
            div()
                .size(px(16.))
                .rounded(px(3.))
                .border_1()
                .border_color(rgb(if checked { accent } else { 0x8A8A8A }))
                .bg(rgb(if checked { accent } else { card_bg }))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .text_color(rgb(0xFFFFFF))
                .child(if checked { "✓" } else { "" }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(12.))
                .text_color(rgb(text_color))
                .child(text),
        )
}

fn switch_row(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    checked: bool,
) -> Stateful<Div> {
    let text: SharedString = text.into();
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (text_color, hover, accent) = (t.text, t.hover, t.accent);
    div()
        .id(id)
        .min_h(px(32.))
        .py(px(3.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(hover)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(12.))
                .text_color(rgb(text_color))
                .child(text),
        )
        .child(
            div()
                .flex_none()
                .w(px(40.))
                .h(px(22.))
                .rounded(px(11.))
                .bg(rgb(if checked { accent } else { 0x9AA0A6 }))
                .flex()
                .items_center()
                .when(checked, |d| d.justify_end())
                .when(!checked, |d| d.justify_start())
                .child(
                    div()
                        .size(px(18.))
                        .rounded(px(9.))
                        .bg(rgb(0xFFFFFF))
                        .m(px(2.)),
                ),
        )
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Clear drag state that survived a cancelled drag (e.g. Esc or a drop
        // outside the tree) so no stale indicator stays on screen.
        if !cx.has_active_drag()
            && (self.drag_item.is_some() || self.drag_group.is_some() || self.tree_drop.is_some())
        {
            self.drag_item = None;
            self.drag_group = None;
            self.tree_drop = None;
        }
        // Row geometry is rebuilt below; prepaint listeners run *after* the
        // parent's, so the parent must not clear the list itself.
        self.tree_rows.borrow_mut().clear();
        let sidebar = self.render_sidebar(cx);
        let content = match self.tab {
            SettingsTab::Pages => self.render_pages(cx),
            SettingsTab::Clipboard => self.render_clipboard(cx),
            SettingsTab::Screenshot => self.render_screenshot(cx),
            SettingsTab::Clicks => self.render_clicks(cx),
            SettingsTab::Edges => self.render_edges(cx),
            SettingsTab::Display => self.render_display(cx),
            SettingsTab::Appearance => self.render_appearance(cx),
            SettingsTab::Design1 => self.render_design1(cx),
            SettingsTab::Design2 => self.render_design2(cx),
            SettingsTab::Other => self.render_other(cx),
            other => self.render_placeholder(other),
        };
        let numeric_menu = self.render_numeric_menu(cx);


        let t = self.tokens();
        let bg = t.bg;
        let card_bg = t.card;
        let sidebar_bg = t.sidebar;
        let border = t.border;
        let text = t.text;
        let muted = t.muted;
        let accent = t.accent;
        let accent_light = t.accent_light;
        let hover = t.hover;
        let danger = t.danger;
        let status_color = if self.status_error { danger } else { muted };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(bg))
            .text_color(rgb(text))
            .font_family("Segoe UI Variable")
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    let inside_combo = this
                        .numeric_combo_bounds
                        .borrow()
                        .iter()
                        .any(|(_, bounds)| bounds.contains(&event.position));
                    if !inside_combo && this.open_numeric_combo.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_cancel(cx.listener(|this, _event, window, cx| {
                cx.stop_active_drag(window);
                this.drag_item = None;
                this.drag_group = None;
                this.tree_drop = None;
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.capturing_hotkey {
                    let key = event.keystroke.key.as_str();
                    // Ignore bare modifiers while waiting for the actual key.
                    if matches!(key, "control" | "alt" | "shift" | "meta" | "win") {
                        return;
                    }
                    let m = &event.keystroke.modifiers;
                    let mut parts = Vec::new();
                    if m.control { parts.push("Ctrl"); }
                    if m.alt { parts.push("Alt"); }
                    if m.shift { parts.push("Shift"); }
                    if m.platform { parts.push("Win"); }
                    // Canonicalise the key name (F1, A, digits, etc.).
                    let key_name = if key.starts_with('f') && key.len() > 1 {
                        key.to_ascii_uppercase()
                    } else if key.len() == 1 {
                        key.to_ascii_uppercase()
                    } else {
                        key.to_string()
                    };
                    parts.push(&key_name);
                    let binding_text = parts.join("+");
                    if crate::platform::hotkey::parse_binding(&binding_text).is_some() {
                        this.config.screenshot_hotkey = binding_text.clone();
                        this.capturing_hotkey = false;
                        if let Some(binding) = crate::platform::hotkey::parse_binding(&binding_text) {
                            crate::platform::hotkey::apply(&[Some(binding), None, None, None]);
                            crate::platform::log::write(&format!("hotkey: remapped to {}", crate::platform::hotkey::format_binding(&binding)));
                        }
                        this.set_status(format!("截图快捷键已设为 {}", binding_text), false, cx);
                        cx.notify();
                    }
                    return;
                }
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            }))
            .child(
                div()
                    .h(px(56.))
                    .px(px(20.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(border))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(text))
                                    .child("claunch2 选项"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(muted))
                                    .child("分组、程序、外观与窗口行为；保存后立即刷新面板"),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(muted))
                            .child("v0.19.58"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(sidebar)
                    .child(
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .overflow_y_scroll()
                            .overflow_x_hidden()
                            .p(px(10.))
                            .child(content),
                    ),
            )
            .child(
                div()
                    .h(px(54.))
                    .px(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_t_1()
                    .border_color(rgb(border))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(status_color))
                            .child(self.status.clone()),
                    )
                    .child(
                        pill("settings-reload", "重新加载", false)
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.reload(cx);
                            })),
                    )
                    .child(
                        pill("settings-close", "关闭", false)
                            .on_click(cx.listener(|_this, _event, window, _cx| {
                                window.remove_window();
                            })),
                    )
                    .child(
                        pill("settings-save", "保存并应用", true)
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            )
            .when_some(numeric_menu, |root, menu| root.child(menu))
    }
}

/// Estimated rendered width of a short label at `font_size`, counting CJK
/// glyphs as full-width and everything else as roughly half-width.
fn text_width(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|ch| {
            let wide = !ch.is_ascii();
            if wide { font_size } else { font_size * 0.55 }
        })
        .sum()
}

/// Sidebar width derived from the longest category name: text plus the active
/// marker, the gap after it, and the row's margins and padding.
fn sidebar_width() -> f32 {
    const FONT: f32 = 12.0;
    const MARKER: f32 = 3.0;
    const GAP: f32 = 7.0;
    const ROW_PADDING: f32 = 7.0 * 2.0;
    const ROW_MARGIN: f32 = 8.0 * 2.0;
    // A couple of pixels of slack so a glyph is never clipped.
    const SLACK: f32 = 6.0;
    let widest = SettingsTab::ALL
        .iter()
        .map(|tab| text_width(tab.label(), FONT))
        .fold(0.0_f32, f32::max);
    (widest + MARKER + GAP + ROW_PADDING + ROW_MARGIN + SLACK).ceil()
}

impl SettingsView {
    fn render_sidebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (bg, card_bg, sidebar, border, text, muted, accent, accent_light, hover) = (t.bg, t.card, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover);
        // No section heading: the list is self-explanatory. The column is only
        // as wide as the longest category name needs.
        let mut column = div()
            .id("settings-sidebar")
            .w(px(sidebar_width()))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(sidebar))
            .border_r_1()
            .border_color(rgb(border))
            .py(px(8.))
            .overflow_y_scroll();

        for tab in SettingsTab::ALL {
            let active = tab == self.tab;
            column = column.child(
                div()
                    .id(SharedString::from(format!("settings-tab-{}", tab.label())))
                    .h(px(28.))
                    .mx(px(8.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(4.))
                    .bg(rgb(if active { accent_light } else { sidebar }))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(hover)))
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(15.))
                            .rounded(px(2.))
                            .bg(rgb(if active { accent } else { sidebar })),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(if active { accent } else { text }))
                            .child(tab.label()),
                    )
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.select_tab(tab, cx);
                    })),
            );
        }
        column
    }

    /// Label above an input, plus a "浏览..." button that writes the picked
    /// path into `target`.
    fn browse_field(
        &self,
        label: &'static str,
        input: Entity<TextInput>,
        id: &'static str,
        dialog_title: &'static str,
        target: BrowseTarget,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = crate::theme::ui_tokens(platform::win::system_appearance()).muted;
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .mb(px(3.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(muted))
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().child(input))
                    .child(
                        pill(id, "浏览...", false).on_click(cx.listener(
                            move |this, _event, window, cx| {
                                let Some(path) =
                                    platform::dialog::pick_file(window, dialog_title)
                                else {
                                    return;
                                };
                                let text = path.to_string_lossy().to_string();
                                let field = match target {
                                    BrowseTarget::Command => &this.item_command,
                                    BrowseTarget::Icon => &this.item_icon,
                                };
                                field.update(cx, |input, cx| input.set_text(text, cx));
                            },
                        )),
                    ),
            )
    }

    fn render_clipboard(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        let db_path = platform::clipboard::db_path_for_ui();
        card()
            .gap(px(3.))
            .child(section_title("剪贴板历史"))
            .child(hint(
                "参考 LumaShot 的历史剪贴板功能：记录复制到剪贴板的文本和文件列表，按 Windows 原生习惯从新到旧显示。",
            ))
            .child(div().h(px(3.)))
            .child(
                check_row(
                    "clipboard-enabled",
                    "启用剪贴板历史并接管 Win+V",
                    self.config.clipboard_enabled,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.clipboard_enabled = !this.config.clipboard_enabled;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                check_row(
                    "clipboard-persist",
                    "退出后保留历史（SQLite）",
                    self.config.clipboard_persist,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.clipboard_persist = !this.config.clipboard_persist;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                switch_row(
                    "clipboard-paused",
                    "暂停记录剪贴板（保留已有历史）",
                    self.config.clipboard_paused,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.clipboard_paused = !this.config.clipboard_paused;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                switch_row(
                    "clipboard-ignore-password-managers",
                    "忽略密码管理器（1Password / Bitwarden / KeePass 等）",
                    self.config.clipboard_ignore_password_managers,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.clipboard_ignore_password_managers =
                        !this.config.clipboard_ignore_password_managers;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                switch_row(
                    "clipboard-sensitive-mask",
                    "遮罩敏感信息（API Key / 密码 / 身份证 / 银行卡 / 手机号）",
                    self.config.clipboard_sensitive_mask,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.clipboard_sensitive_mask = !this.config.clipboard_sensitive_mask;
                    this.mark_dirty(cx);
                })),
            )
            .child(div().h(px(3.)))
            .child(section_title("敏感信息阅后即焚（分钟，0=关闭）"))
            .child(self.numeric_combo(StepperField::ClipboardBurnMinutes, cx))
            .child(div().h(px(3.)))
            .child(section_title("文件条目粘贴方式"))
            .child(hint("复制历史里的文件条目时写入剪贴板的内容。文件+路径同时写入兼容资源管理器和文本编辑器。"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        pill(
                            "clipboard-file-mode",
                            match self.config.clipboard_file_output_mode {
                                0 => "仅文件（CF_HDROP）",
                                1 => "仅路径文本",
                                _ => "文件 + 路径文本（推荐）",
                            },
                            false,
                        )
                        .on_click(cx.listener(|this, _event, _window, cx| {
                            this.config.clipboard_file_output_mode =
                                (this.config.clipboard_file_output_mode + 1) % 3;
                            this.mark_dirty(cx);
                        })),
                    ),
            )
            .child(div().h(px(3.)))
            .child(section_title("隐私进程黑名单"))
            .child(hint("这些进程复制的内容不会写入剪贴板历史；逗号、分号或换行分隔，可省略 .exe。"))
            .child(field("进程名", self.clipboard_blacklist_input.clone()))
            .child(div().h(px(3.)))
            .child(section_title("最多保留（存储）"))
            .child(self.numeric_combo(StepperField::ClipboardMaxEntries, cx))
            .child(div().h(px(3.)))
            .child(section_title("显示条数"))
            .child(self.numeric_combo(StepperField::ClipboardDisplayCount, cx))
            .child(div().h(px(3.)))
            .child(section_title("历史文字大小"))
            .child(self.numeric_combo(StepperField::ClipboardFontSize, cx))
            .child(div().h(px(3.)))
            .child(hint(format!(
                "按 Win+V 打开历史面板；↑↓ 选择、Enter 粘贴、Shift+Enter 仅路径/纯文本、Alt/1-9 快贴、Del 删除、Ctrl+Z 撤销、F2 编辑备注。未开启“退出后保留历史”时历史仅保存在内存，不写磁盘。当前数据库：{}",
                db_path.display()
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        pill("clipboard-clear", "清空剪贴板历史", false)
                            .text_color(rgb(danger))
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                platform::clipboard::clear();
                                this.set_status("剪贴板历史已清空", false, cx);
                            })),
                    ),
            )
    }

    fn render_screenshot(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        card()
            .gap(px(3.))
            .child(switch_row(
                "screenshot-hotkey-enabled",
                "启用截图快捷键",
                self.config.screenshot_hotkey_enabled,
            ).on_click(cx.listener(|this, _event, _window, cx| {
                this.config.screenshot_hotkey_enabled = !this.config.screenshot_hotkey_enabled;
                this.mark_dirty(cx);
            })))
            .child(div().h(px(3.)))
            .child(switch_row(
                "screenshot-pin-auto-ocr",
                "钉图后自动识别文字",
                self.config.screenshot_pin_auto_ocr,
            ).on_click(cx.listener(|this, _event, _window, cx| {
                this.config.screenshot_pin_auto_ocr = !this.config.screenshot_pin_auto_ocr;
                this.mark_dirty(cx);
            })))
            .child(section_title("截图"))
            .child(hint(
                "全局快捷键启动截图，也可从托盘菜单「截图」启动。框选后 Enter/Ctrl+C 复制，Ctrl+S 保存，Esc 取消；工具快捷键 V/R/O/A/P/H/N/M。",
            ))
            .child(div().h(px(3.)))
            .child(section_title("截图快捷键"))
            .child(hint(format!(
                "当前截图快捷键：{}",
                self.config.screenshot_hotkey
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        pill("screenshot-remap",
                             if self.capturing_hotkey { "请按下快捷键…" } else { "点击重新映射快捷键" },
                             self.capturing_hotkey)
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.capturing_hotkey = true;
                                this.set_status("请按下新的截图快捷键（Ctrl/Alt/Shift/Win + 键）", false, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(hint(
                "点击上方按钮后直接按下组合键即可重新映射，例如 Ctrl+F1、Ctrl+E。原版默认 Ctrl+F1。",
            ))
            .child(div().h(px(3.)))
            .child(check_row(
                "screenshot-paste-as-file",
                "复制时同时提供临时图片文件",
                self.config.screenshot_paste_as_file,
            ).on_click(cx.listener(|this, _event, _window, cx| {
                this.config.screenshot_paste_as_file = !this.config.screenshot_paste_as_file;
                this.mark_dirty(cx);
            })))
            .child(div().h(px(3.)))
            .child(section_title("临时文件格式"))
            .child(hint(format!(
                "当前：{}. 0=PNG，1=JPEG，2=BMP。设置后保存生效。",
                self.config.screenshot_file_format
            )))
    }

    fn render_clicks(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        card()
            .gap(px(3.))
            .child(section_title("点击功能"))
            .child(hint(
                "对应原版 Clicks。当前版本只保留实用的底边点击和离开隐藏；悬停不会自动弹出。",
            ))
            .child(div().h(px(3.)))
            .child(
                check_row(
                    "click-edge",
                    "屏幕底边左键点击显示面板",
                    self.config.edge_click,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.edge_click = !this.config.edge_click;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                check_row(
                    "click-autohide",
                    "鼠标离开面板后自动隐藏",
                    self.config.auto_hide,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.auto_hide = !this.config.auto_hide;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                self.numeric_combo(StepperField::HideDelay, cx),
            )
            .child(
                check_row(
                    "click-pinned",
                    "固定面板（超时后不自动隐藏）",
                    self.config.pinned,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.toggle_pinned(cx);
                })),
            )
            .child(hint(
                "勾选固定后，鼠标离开或等待超时都不会自动隐藏；Esc 和标题栏 × 仍可关闭。",
            ))
            .child(div().h(px(3.)))
            .child(hint(
                "托盘“显示面板”、再次运行 exe、标题栏“设置”仍然可用；关闭底边点击不会影响它们。",
            ))
    }

    fn render_edges(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        card()
            .gap(px(3.))
            .child(section_title("屏幕边缘"))
            .child(hint(
                "原版支持四边、四角以及按住鼠标键触发。当前版本先实现最常用的屏幕底边。",
            ))
            .child(div().h(px(3.)))
            .child(
                check_row(
                    "edge-enabled",
                    "启用屏幕底边点击",
                    self.config.edge_click,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.edge_click = !this.config.edge_click;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                check_row(
                    "edge-autohide",
                    "鼠标离开后隐藏",
                    self.config.auto_hide,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.auto_hide = !this.config.auto_hide;
                    this.mark_dirty(cx);
                })),
            )
            .child(
                self.numeric_combo(StepperField::HideDelay, cx),
            )
            .child(div().h(px(3.)))
            .child(hint(
                "触发区域：屏幕最底部 3px。弹出位置：紧贴屏幕底部（覆盖任务栏区域），并跟随鼠标水平居中。",
            ))
            .child(hint(
                "底边点击目前仍会传给任务栏；请点击底边空白处，避免点中任务栏按钮。面板显示后会覆盖任务栏底部区域。",
            ))
    }

    fn render_display(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        let width = self.config.cols.max(1) as f32 * 48.0 + 3.0;
        let icon = self.config.icon_size.clamp(16, 48) as f32;
        let label = self.config.label_size.clamp(8, 18) as f32;
        let tile_h = tile_height(icon, label, self.config.show_labels);
        let height = 18.0 + 25.0 + self.config.rows.max(1) as f32 * tile_h + 3.0;
        card()
            .gap(px(3.))
            .child(section_title("显示与尺寸"))
            .child(hint("对应原版 Display / Design 2 的核心部分。"))
            .child(div().h(px(3.)))
            .child(field("面板标题", self.caption_input.clone()))
            .child(
                check_row(
                    "display-topmost",
                    "始终置顶",
                    self.config.always_on_top,
                )
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.config.always_on_top = !this.config.always_on_top;
                    this.mark_dirty(cx);
                })),
            )
            .child(div().h(px(3.)))
            .child(section_title("网格"))
            .child(
                self.numeric_combo(StepperField::Cols, cx),
            )
            .child(
                self.numeric_combo(StepperField::Rows, cx),
            )
            .child(div().h(px(3.)))
            .child(hint(format!(
                "当前窗口约 {width:.0} × {height:.0} 逻辑像素（100% DPI）。"
            )))
            .child(hint(
                "按钮宽度固定 48px；按钮高度会随图标/标签尺寸自动调整。尺寸在“设计 2”中修改。",
            ))
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        let current = self.config.theme.clone();
        let selected_theme = crate::theme::by_id(&current);
        let mut light = div().flex().flex_wrap().gap(px(3.));
        let mut dark = div().flex().flex_wrap().gap(px(3.));

        for t in crate::theme::ALL {
            let selected = t.id == current;
            let chip = div()
                .id(SharedString::from(format!("theme-{}", t.id)))
                .w(px(166.))
                .h(px(62.))
                .p(px(7.))
                .flex()
                .items_center()
                .gap(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(if selected { accent } else { border }))
                .bg(rgb(if selected { accent_light } else { card_bg }))
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(if selected { accent_light } else { hover })))
                .child(
                    div()
                        .w(px(42.))
                        .h(px(42.))
                        .rounded(px(4.))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .bg(rgb(t.frame))
                        .border_1()
                        .border_color(rgb(t.border()))
                        .child(div().h(px(9.)).bg(rgb(t.popup)))
                        .child(div().flex_1().bg(rgb(t.card)))
                        .child(div().h(px(5.)).bg(rgb(t.accent))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(text))
                                .child(t.name),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(muted))
                                .child(if t.dark { "深色" } else { "浅色" }),
                        ),
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    if this.config.theme == t.id {
                        return;
                    }
                    this.config.theme = t.id.to_string();
                    this.dirty = true;
                    this.set_status(
                        format!("已选择主题：{}；保存并应用后生效", t.name),
                        false,
                        cx,
                    );
                }));

            if t.dark {
                dark = dark.child(chip);
            } else {
                light = light.child(chip);
            }
        }

        card()
            .gap(px(3.))
            .child(section_title("外观主题"))
            .child(hint(
                "参考 Winc 的 8 套内置配色。主题会应用到面板的背景、标签、文字、悬停和拖放高亮；设置窗口保持浅色，便于编辑。",
            ))
            .child(div().h(px(2.)))
            .child(section_title("浅色主题"))
            .child(light)
            .child(div().h(px(3.)))
            .child(section_title("深色主题"))
            .child(dark)
            .child(div().h(px(3.)))
            .child(hint(format!(
                "当前主题：{}（{}）。选择后点击底部“保存并应用”生效。",
                selected_theme.name, selected_theme.id
            )))
            .child(div().h(px(3.)))
            .child(section_title("皮肤文件"))
            .child(hint(
                "原“皮肤”页已合并到这里：当前版本不加载原版 CLaunch 的 skin.xml，内置配色主题就是当前唯一的皮肤来源。",
            ))
            .child(hint(
                "skin.xml / PNG 九宫格、透明度、经典/现代皮肤解析将在后续版本扩展到此页。",
            ))
    }

    fn render_design1(&self, _cx: &mut Context<Self>) -> Div {
        card()
            .gap(px(3.))
            .child(section_title("窗口框架"))
            .child(hint("对应原版 Design 1。当前使用固定值，后续由皮肤系统接管。"))
            .child(div().h(px(3.)))
            .child(info_row("标题栏高度", "18 px"))
            .child(info_row("标签栏高度", "22 px"))
            .child(info_row("面板背景", "#F3F3F3"))
            .child(info_row("圆角", "Windows 11 DWM 圆角"))
            .child(info_row("边框", "1 px #E2E2E2"))
            .child(div().h(px(3.)))
            .child(hint(
                "标题栏文字、字体、阴影、透明度和渐变背景将在皮肤/设计页面完整实现。",
            ))
    }

    fn render_design2(&self, cx: &mut Context<Self>) -> Div {
        let icon = self.config.icon_size.clamp(16, 48);
        let label = self.config.label_size.clamp(8, 18);
        let tile_h = tile_height(icon as f32, label as f32, self.config.show_labels);
        card()
            .gap(px(3.))
            .child(section_title("标签与按钮"))
            .child(hint(
                "对应原版 Design 2。按钮宽度固定为 48px，高度随图标和标签尺寸自动调整。",
            ))
            .child(div().h(px(3.)))
            .child(
                self.numeric_combo(StepperField::Cols, cx),
            )
            .child(
                self.numeric_combo(StepperField::Rows, cx),
            )
            .child(
                self.numeric_combo(StepperField::IconSize, cx),
            )
            .child(
                self.numeric_combo(StepperField::LabelSize, cx),
            )
            .child(
                check_row("design-labels", "显示程序文字", self.config.show_labels)
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.config.show_labels = !this.config.show_labels;
                        this.mark_dirty(cx);
                    })),
            )
            .child(div().h(px(3.)))
            .child(info_row("按钮尺寸", format!("48 × {tile_h:.0}")))
            .child(info_row(
                "图标尺寸",
                format!("{icon} px（64px Shell 源图）"),
            ))
            .child(info_row(
                "标签字体",
                if self.config.show_labels {
                    format!("SimSun {label} px")
                } else {
                    "隐藏".to_string()
                },
            ))
            .child(info_row("标签行数", "单行，居中，超长截断"))
            .child(div().h(px(3.)))
            .child(hint(
                "修改后点“保存并应用”，面板会重新计算窗口高度。",
            ))
    }

    fn render_pages(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        let pages = self.config.pages.clone();
        let selected_page = self.selected_page.min(pages.len().saturating_sub(1));
        let page = pages.get(selected_page).cloned();
        let items = page
            .as_ref()
            .map(|page| page.items.clone())
            .unwrap_or_default();
        let selected_item = self.selected_item.filter(|index| *index < items.len());
        let item = selected_item.and_then(|index| items.get(index).cloned());

        // Group drag collapses every expansion so only group-level rows are
        // visible while reordering groups.
        let group_dragging = self.drag_group.is_some();
        let drop_slot = self.tree_drop;
        let rows_sink = self.tree_rows.clone();
        let settings_weak = cx.weak_entity();

        let mut tree = div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(1.))
            .p(px(2.))
            .id("page-item-tree")
            .overflow_y_scroll()
            .on_mouse_up(MouseButton::Right, cx.listener(
                |this, event: &gpui::MouseUpEvent, window, cx| {
                    let rows = this.tree_rows.borrow().clone();
                    let target = hit_test_tree_row(&rows, event.position)
                        .map(|row| (row.page, row.item));
                    // A right click on a group header row also selects it, so
                    // "新建程序" and "删除分组" act on what the user pointed at.
                    match target {
                        Some((page, Some(index))) => {
                            if page < this.config.pages.len() {
                                this.selected_page = page;
                                this.selected_item = Some(index);
                            }
                        }
                        Some((page, None)) => {
                            if page < this.config.pages.len() {
                                this.selected_page = page;
                                this.selected_item = None;
                            }
                        }
                        None => {}
                    }
                    let kind = match target {
                        Some((_, Some(_))) => platform::menu::TreeMenuKind::Program,
                        Some((_, None)) => platform::menu::TreeMenuKind::Group,
                        None => platform::menu::TreeMenuKind::Empty,
                    };
                    let Some(action) = platform::menu::show_tree_menu(window, kind) else {
                        return;
                    };
                    this.handle_tree_menu(kind, target, action, window, cx);
                },
            ));

        // Rows in visual order. Each real row carries a prepaint listener that
        // records its bounds, so drops can be resolved from the cursor.
        let mut row_specs: Vec<gpui::AnyElement> = Vec::new();

        for (page_index, page_cfg) in pages.iter().enumerate() {
            let expanded = !group_dragging
                && self
                    .expanded_pages
                    .get(page_index)
                    .copied()
                    .unwrap_or(false);
            let active_page = page_index == selected_page;
            let page_name = page_cfg.name.clone();
            let active_count = page_cfg.items.iter().filter(|item| item.enabled).count();
            let group_drag_name = page_name.clone();
            let group_weak = settings_weak.clone();

            // Destination group gets a visible box so the drop target is
            // obvious even before the insertion bar is read.
            let is_drop_target = drop_slot.is_some_and(|(slot_page, _)| slot_page == page_index)
                && (self.drag_item.is_some() || self.drag_group.is_some());
            let mut group_row = div()
                .id(SharedString::from(format!("group-{page_index}")))
                .h(px(28.))
                .px(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .rounded(px(4.))
                .bg(rgb(if is_drop_target {
                    accent_light
                } else if active_page && !group_dragging {
                    accent_light
                } else {
                    card_bg
                }))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(hover)));
            if is_drop_target {
                group_row = group_row.border_1().border_color(rgb(accent));
            }
            if self.drag_group == Some(page_index) {
                group_row = group_row.opacity(0.5);
            }
            group_row = group_row
                .child(
                    div()
                        .w(px(12.))
                        .flex_shrink_0()
                        .text_size(px(10.))
                        .text_color(rgb(muted))
                        .child(if group_dragging {
                            "≡"
                        } else if expanded {
                            "▾"
                        } else {
                            "▸"
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(if active_page { accent } else { text }))
                        .child(SharedString::from(page_name)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(9.))
                        .text_color(rgb(muted))
                        .child(SharedString::from(format!("{active_count}"))),
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.toggle_tree_page(page_index, cx);
                }))
                .on_drag(
                    TreeGroupDrag {
                        index: page_index,
                        name: group_drag_name.clone(),
                    },
                    move |drag, position, _window, cx| {
                        let index = drag.index;
                        let name = drag.name.clone();
                        group_weak
                            .update(cx, |this, cx| {
                                this.commit_editors(cx);
                                this.drag_group = Some(index);
                                this.drag_item = None;
                                this.tree_drop = Some((index, None));
                                cx.notify();
                            })
                            .ok();
                        cx.new(|_| TreeDragPreview {
                            label: name,
                            position,
                            accent: accent,
                            text: text,
                            card: card_bg,
                        })
                    },
                );
            row_specs.push(measure_row(group_row, page_index, None, rows_sink.clone()));

            // Insertion bar above this group.
            if let Some((slot_page, None)) = drop_slot
                && slot_page == page_index
            {
                row_specs.push(insertion_bar(accent).into_any_element());
            }

            if expanded {
                let mut visible = 0;
                let last_visible = page_cfg
                    .items
                    .iter()
                    .rposition(|item| item.enabled)
                    .unwrap_or(0);
                for (item_index, item_cfg) in page_cfg.items.iter().enumerate() {
                    if !item_cfg.enabled {
                        continue;
                    }
                    visible += 1;
                    let active_item = active_page && selected_item == Some(item_index);
                    let is_dragged = self.drag_item == Some((page_index, item_index));
                    let drag_label = item_cfg.label.clone();
                    let item_weak = settings_weak.clone();
                    if let Some((slot_page, Some(slot_item))) = drop_slot
                        && slot_page == page_index
                        && slot_item == item_index
                    {
                        row_specs.push(insertion_bar(accent).into_any_element());
                    }
                    let mut item_row = div()
                        .id(SharedString::from(format!(
                            "item-{page_index}-{item_index}"
                        )))
                        .h(px(32.))
                        .pl(px(24.))
                        .pr(px(6.))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(1.))
                        .rounded(px(4.))
                        .bg(rgb(if active_item { accent_light } else { card_bg }))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(hover)));
                    if is_dragged {
                        item_row = item_row.opacity(0.5);
                    }
                    item_row = item_row
                        .child(
                            div()
                                .min_w(px(0.))
                                .max_w_full()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(if active_item { accent } else { text }))
                                .child(SharedString::from(item_cfg.label.clone())),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .max_w_full()
                                .truncate()
                                .text_size(px(9.))
                                .text_color(rgb(muted))
                                .child(SharedString::from(if item_cfg.command.is_empty() {
                                    "（未设置命令）".to_string()
                                } else {
                                    item_cfg.command.clone()
                                })),
                        )
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.select_tree_item(page_index, item_index, cx);
                        }))
                        .on_drag(
                            TreeItemDrag {
                                page: page_index,
                                index: item_index,
                                label: drag_label,
                            },
                            move |drag, position, _window, cx| {
                                let page = drag.page;
                                let index = drag.index;
                                let label = drag.label.clone();
                                item_weak
                                    .update(cx, |this, cx| {
                                        this.commit_editors(cx);
                                        this.drag_item = Some((page, index));
                                        this.drag_group = None;
                                        this.tree_drop = Some((page, Some(index)));
                                        cx.notify();
                                    })
                                    .ok();
                                cx.new(|_| TreeDragPreview {
                                    label,
                                    position,
                                    accent: accent,
                                    text: text,
                                    card: card_bg,
                                })
                            },
                        );
                    row_specs.push(measure_row(
                        item_row,
                        page_index,
                        Some(item_index),
                        rows_sink.clone(),
                    ));
                }
                if visible == 0 && !group_dragging {
                    row_specs.push(
                        div()
                            .h(px(20.))
                            .pl(px(24.))
                            .text_size(px(10.))
                            .text_color(rgb(muted))
                            .child("（空分组）")
                            .into_any_element(),
                    );
                }
                // Trailing insertion slot after the last program.
                if let Some((slot_page, Some(slot_item))) = drop_slot
                    && slot_page == page_index
                    && slot_item > last_visible
                {
                    row_specs.push(insertion_bar(accent).into_any_element());
                }
            }
        }

        for row in row_specs {
            tree = tree.child(row);
        }

        // Trailing insertion slot for "drop after the last group".
        if drop_slot.is_some_and(|(slot, item)| item.is_none() && slot >= pages.len()) {
            tree = tree.child(insertion_bar(accent));
        }

        // Empty area below the tree: right click creates a group.
        tree = tree.child(div().id("tree-blank").flex_1().min_h(px(24.)));

        tree = tree
            .can_drop(|value, _, _| {
                value.downcast_ref::<TreeItemDrag>().is_some()
                    || value.downcast_ref::<TreeGroupDrag>().is_some()
            })
            .on_drag_move::<TreeItemDrag>(cx.listener(
                |this, event: &gpui::DragMoveEvent<TreeItemDrag>, _window, cx| {
                    let Some(drag) = event.dragged_item().downcast_ref::<TreeItemDrag>() else {
                        return;
                    };
                    // Hovering a collapsed group expands it, so a program can
                    // be dropped at any position inside that group.
                    let rows = this.tree_rows.borrow().clone();
                    let hovered_group = hit_test_tree_row(&rows, event.event.position)
                        .filter(|row| row.item.is_none())
                        .map(|row| row.page);
                    if let Some(page) = hovered_group
                        && this.expanded_pages.get(page).copied() != Some(true)
                    {
                        // Reveal the hovered group so its programs become drop
                        // targets, without collapsing the others.
                        this.expanded_pages.resize(this.config.pages.len(), false);
                        if let Some(slot) = this.expanded_pages.get_mut(page) {
                            *slot = true;
                        }
                        platform::log::write(&format!(
                            "tree drag: revealed group {page} while dragging program"
                        ));
                        cx.notify();
                    }
                    let slot = resolve_item_drop(&rows, event.event.position, drag);
                    if this.tree_drop != slot {
                        platform::log::write(&format!(
                            "tree drag: program {}:{} -> slot {slot:?}",
                            drag.page, drag.index
                        ));
                        this.tree_drop = slot;
                        cx.notify();
                    }
                },
            ))
            .on_drag_move::<TreeGroupDrag>(cx.listener(
                |this, event: &gpui::DragMoveEvent<TreeGroupDrag>, _window, cx| {
                    let Some(drag) = event.dragged_item().downcast_ref::<TreeGroupDrag>() else {
                        return;
                    };
                    let rows = this.tree_rows.borrow().clone();
                    let slot = resolve_group_drop(&rows, event.event.position, drag);
                    if this.tree_drop != slot {
                        platform::log::write(&format!(
                            "tree drag: group {} -> slot {slot:?}",
                            drag.index
                        ));
                        this.tree_drop = slot;
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(|this, drag: &TreeItemDrag, window, cx| {
                // Prefer the slot resolved during the drag; fall back to the
                // drop position so a release without a final move still works.
                let slot = this.tree_drop.or_else(|| {
                    let rows = this.tree_rows.borrow().clone();
                    resolve_item_drop(&rows, window.mouse_position(), drag)
                });
                platform::log::write(&format!(
                    "tree drop: program {}:{} at slot {slot:?}",
                    drag.page, drag.index
                ));
                this.drag_item = None;
                this.drag_group = None;
                this.tree_drop = None;
                let Some((page, Some(item))) = slot else {
                    cx.notify();
                    return;
                };
                let item = if item == usize::MAX {
                    this.config.pages.get(page).map(|g| g.items.len()).unwrap_or(0)
                } else {
                    item
                };
                this.move_item_to(drag.page, drag.index, page, item, cx);
            }))
            .on_drop(cx.listener(|this, drag: &TreeGroupDrag, window, cx| {
                let slot = this.tree_drop.or_else(|| {
                    let rows = this.tree_rows.borrow().clone();
                    resolve_group_drop(&rows, window.mouse_position(), drag)
                });
                platform::log::write(&format!(
                    "tree drop: group {} at slot {slot:?}",
                    drag.index
                ));
                this.drag_item = None;
                this.drag_group = None;
                this.tree_drop = None;
                let Some((page, None)) = slot else {
                    cx.notify();
                    return;
                };
                this.move_group_to(drag.index, page, cx);
            }));

        let tree_card = card()
            .w(px(286.))
            // `flex_shrink_0` alone is not enough: a flex item's automatic
            // minimum width is its min-content width, so a long path or label
            // would stretch the tree and shift everything to its right.
            // Clamp all three sizes and clip instead.
            .min_w(px(286.))
            .max_w(px(286.))
            .flex_shrink_0()
            .overflow_hidden()
            .h_full()
            .gap(px(3.))
            .child(section_title("分组和程序"))
            .child(tree)
            .child(hint(format!(
                "右键空白处新建分组；右键分组可新建/删除程序或删除分组；拖动可调整位置。面板每组显示前 {} 个程序。",
                self.config.cols * self.config.rows
            )));

        let editor = if selected_item.is_none() {
            card()
                .id("group-editor")
                .flex_1()
                .gap(px(3.))
                .overflow_y_scroll()
                .child(section_title("分组属性"))
                .child(hint(
                    "分组对应面板上的一个标签页。右键左侧分组可新建程序；拖动分组或程序可调整顺序。",
                ))
                .child(div().h(px(3.)))
                .child(field("分组名称", self.page_name.clone()))
                .child(hint(format!(
                    "当前分组包含 {} 个程序。",
                    page.as_ref()
                        .map(|page| page.items.iter().filter(|item| item.enabled).count())
                        .unwrap_or(0)
                )))
        } else if let Some(item) = item {
            card()
                .id("program-editor")
                .flex_1()
                .gap(px(3.))
                .overflow_y_scroll()
                .child(section_title("程序属性"))
                .child(hint("修改后点“保存程序”写入草稿，再点底部“保存并应用”。"))
                .child(div().h(px(3.)))
                .child(field("名称", self.item_label.clone()))
                .child(
                    self.browse_field(
                        "命令 / 路径",
                        self.item_command.clone(),
                        "item-browse-command",
                        "选择程序文件",
                        BrowseTarget::Command,
                        cx,
                    )
                )
                .child(field("参数", self.item_args.clone()))
                .child(field("工作目录", self.item_workdir.clone()))
                .child(self.browse_field(
                    "图标",
                    self.item_icon.clone(),
                    "item-browse-icon",
                    "选择图标文件",
                    BrowseTarget::Icon,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            pill("item-save", "保存程序", true)
                                .on_click(cx.listener(|this, _event, _window, cx| {
                                    this.save_item(cx);
                                })),
                        )
                        .child(
                            pill("item-reset", "还原", false)
                                .on_click(cx.listener(|this, _event, _window, cx| {
                                    this.reset_item(cx);
                                })),
                        ),
                )
                .child(div().h(px(3.)))
                .child(hint(format!(
                    "当前命令：{}",
                    if item.command.is_empty() {
                        "（空）"
                    } else {
                        item.command.as_str()
                    }
                )))
        } else {
            card()
                .id("item-empty")
                .flex_1()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(muted))
                        .child("从左侧分组/程序树选择一个程序，或右键分组新建程序。"),
                )
        };

        div()
            .size_full()
            .flex()
            .flex_row()
            .gap(px(3.))
            .child(tree_card)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(editor),
            )
    }

    fn render_other(&self, cx: &mut Context<Self>) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        let config_path = config::config_path().display().to_string();
        let log_path = platform::log::log_path().display().to_string();
        card()
            .gap(px(3.))
            .child(section_title("配置文件"))
            .child(hint(
                "配置文件为 JSON，位于程序所在目录（claunch2.exe 旁边）。首次启动会从 %APPDATA%\\CLaunchClone 迁移旧配置；保存后会自动通知面板重新加载。",
            ))
            .child(div().h(px(3.)))
            .child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(4.))
                    .bg(rgb(0xF7F7F7))
                    .border_1()
                    .border_color(rgb(border))
                    .text_size(px(11.))
                    .text_color(rgb(text))
                    .child(SharedString::from(config_path)),
            )
            .child(div().h(px(3.)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(3.))
                    .child(
                        pill("other-open", "打开配置文件夹", false)
                            .on_click(cx.listener(|this, _event, _window, _cx| {
                                this.open_config_folder();
                            })),
                    )
                    .child(
                        pill("other-import", "导入 CLaunch.ini", false)
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.import_claunch_ini(window, cx);
                            })),
                    )
                    .child(
                        pill("other-backup", "备份配置", false)
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.backup(cx);
                            })),
                    )
                    .child(
                        pill("other-reload", "重新加载", false)
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.reload(cx);
                            })),
                    )
                    .child(
                        pill("other-log", "打开日志", false)
                            .on_click(cx.listener(|this, _event, _window, _cx| {
                                this.open_log();
                            })),
                    ),
            )
            .child(div().h(px(3.)))
            .child(section_title("关于"))
            .child(info_row("程序", "claunch2 v0.19.58"))
            .child(info_row("参考", "CLaunch 4.2.6.0 (Pyonkichi)"))
            .child(info_row("UI", "Rust + GPUI / DirectComposition"))
            .child(info_row("日志", log_path))
            .child(div().h(px(3.)))
            .child(hint(
                "当前已实现：分组/程序树与拖动排序、程序参数与路径浏览、显示行列与置顶、外观主题、图标右键菜单、底边点击、自动隐藏、配置热重载。",
            ))
    }

    fn render_placeholder(&self, tab: SettingsTab) -> Div {
    let t = self.tokens();
    let (bg, sidebar_bg, border, text, muted, accent, accent_light, hover, danger, card_bg) =
        (t.bg, t.sidebar, t.border, t.text, t.muted, t.accent, t.accent_light, t.hover, t.danger, t.card);

        card()
            .gap(px(3.))
            .child(section_title(tab.label()))
            .child(hint(tab.description()))
            .child(div().h(px(3.)))
            .child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(4.))
                    .bg(rgb(0xFFF8E7))
                    .border_1()
                    .border_color(rgb(0xF0D9A8))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0x6B4E00))
                            .child("此页尚未实现。"),
                    ),
            )
            .child(div().h(px(3.)))
            .child(hint(
                "已实现的核心配置在“分组和程序”“显示”“外观”“点击”“边缘”“其他”中。",
            ))
    }
}

fn info_row(label: &'static str, value: impl Into<SharedString>) -> Div {
    let t = crate::theme::ui_tokens(platform::win::system_appearance());
    let (text, muted) = (t.text, t.muted);
    let value: SharedString = value.into();
    div()
        .h(px(26.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(3.))
        .border_b_1()
        .border_color(rgb(0xF0F0F0))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(muted))
                .child(label),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.))
                .text_color(rgb(text))
                .child(value),
        )
}
