use std::cell::{Cell, RefCell};
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, DispatchPhase, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    WrappedLineLayout, actions, div, fill, hsla, point, prelude::*, px, relative, rgb, rgba, size,
};
use unicode_segmentation::*;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
    ]
);

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Horizontal scroll offset so the caret/selection tail stays visible.
    scroll_x: Cell<Pixels>,
    /// Real painted line height (window.line_height()) used for mouse mapping.
    last_line_height: Cell<Pixels>,
    /// Byte offsets where each visual (wrapped) line starts.
    wrap_line_starts: RefCell<Vec<usize>>,
    /// Width of each visual wrap line for click mapping.
    wrap_line_widths: RefCell<Vec<Pixels>>,
    /// Grapheme boundary stops for single-line layout: (byte offset, x).
    line_stops: RefCell<Vec<(usize, Pixels)>>,
    /// Visible height of the box. Default one line; callers may request more.
    height: Pixels,
    /// When true the text wraps at the box width instead of scrolling
    /// horizontally. Used by the multi-line arguments field.
    wrap: bool,
    is_selecting: bool,
    /// Last (content len, ptr, selection, marked range) reported to the IME.
    ime_state: Cell<Option<(usize, usize, usize, usize, usize, usize)>>,
}

impl TextInput {
    pub fn new(
        placeholder: impl Into<SharedString>,
        content: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        let content = content.into();
        let len = content.len();
        Self {
            focus_handle: cx.focus_handle(),
            content,
            placeholder: placeholder.into(),
            selected_range: len..len,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: Cell::new(px(0.)),
            last_line_height: Cell::new(px(20.)),
            wrap_line_starts: RefCell::new(Vec::new()),
            wrap_line_widths: RefCell::new(Vec::new()),
            line_stops: RefCell::new(Vec::new()),
            height: px(22.),
            wrap: false,
            is_selecting: false,
            ime_state: Cell::new(None),
        }
    }

    pub fn with_height(mut self, height: Pixels) -> Self {
        self.height = height;
        self.wrap = true;
        self
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn apply_search_command(
        &mut self,
        command: crate::platform::clipboard::SearchCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::platform::clipboard::SearchCommand;
        match command {
            SearchCommand::Insert(text) => {
                self.replace_text_in_range(None, &text, window, cx);
            }
            SearchCommand::Backspace => {
                if self.selected_range.is_empty() {
                    let previous = self.previous_boundary(self.cursor_offset());
                    self.select_to(previous, cx);
                }
                self.replace_text_in_range(None, "", window, cx);
            }
            SearchCommand::Delete => {
                if self.selected_range.is_empty() {
                    let next = self.next_boundary(self.cursor_offset());
                    self.select_to(next, cx);
                }
                self.replace_text_in_range(None, "", window, cx);
            }
            SearchCommand::Left => {
                if self.selected_range.is_empty() {
                    self.move_to(self.previous_boundary(self.cursor_offset()), cx);
                } else {
                    self.move_to(self.selected_range.start, cx);
                }
            }
            SearchCommand::Right => {
                if self.selected_range.is_empty() {
                    self.move_to(self.next_boundary(self.selected_range.end), cx);
                } else {
                    self.move_to(self.selected_range.end, cx);
                }
            }
            SearchCommand::Home => self.move_to(0, cx),
            SearchCommand::End => self.move_to(self.content.len(), cx),
            SearchCommand::SelectAll => {
                self.move_to(0, cx);
                self.select_to(self.content.len(), cx);
            }
            SearchCommand::Escape
            | SearchCommand::Up
            | SearchCommand::Down
            | SearchCommand::Enter
            | SearchCommand::ShiftEnter
            | SearchCommand::Undo
            | SearchCommand::EditNote
            | SearchCommand::QuickPaste(_) => {}
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        // A custom input can sit above clickable tiles in an in-panel dialog.
        // Stop the mouse-down from reaching those tiles: otherwise clicking the
        // rename input launches the program underneath and hides the popup.
        cx.stop_propagation();
        self.is_selecting = true;

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = false;
        cx.stop_propagation();
    }

    /// Mouse-up outside the input must not stop propagation: dialog buttons
    /// rely on that same mouse-up to generate their click event.
    fn on_mouse_up_out(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\n", " "), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn wrapped_index_for_point(&self, local: Point<Pixels>, bounds: &Bounds<Pixels>) -> usize {
        let starts = self.wrap_line_starts.borrow();
        let widths = self.wrap_line_widths.borrow();
        let lines = starts.len().max(1);
        let line_height = self.last_line_height.get();
        let visual_line = (local.y / line_height) as usize;
        let visual_line = visual_line.min(lines - 1);
        let start_byte = starts.get(visual_line).copied().unwrap_or(0);
        let _ = widths; // kept for compatibility; real x comes from the layout below
        let real_line_start_x = self
            .last_layout
            .as_ref()
            .map(|line| line.x_for_index(start_byte))
            .unwrap_or(px(0.));
        let x_in_line = local.x + real_line_start_x;
        let idx = self
            .last_layout
            .as_ref()
            .map(|line| line.closest_index_for_x(x_in_line))
            .unwrap_or(start_byte);
        idx.max(start_byte).min(self.content.len())
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };
        let local = point(position.x - bounds.left(), position.y - bounds.top());
        if self.wrap {
            if !self.wrap_line_starts.borrow().is_empty() {
                let idx = self.wrapped_index_for_point(local, bounds);
                return idx.min(self.content.len());
            }
        }
        // Single-line fields map only by x (same as Winc
        // FieldView::position_at_point): dragging above/below the short box must
        // not collapse the selection to 0 or jump it to the end.
        let x = position.x - bounds.left() + self.scroll_x.get();
        let stops = self.line_stops.borrow();
        if !stops.is_empty() {
            let idx = stops
                .iter()
                .min_by_key(|(_, sx)| (*sx - x).abs())
                .map(|(pos, _)| *pos)
                .unwrap_or(0);
            return idx.min(self.content.len());
        }
        self.last_layout
            .as_ref()
            .map(|line| line.closest_index_for_x(x))
            .unwrap_or(0)
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
        window.invalidate_character_coordinates();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new_range| new_range.start + range.start..new_range.end + range.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let line_point = bounds.localize(&point)?;
        if self.wrap {
            if !self.wrap_line_starts.borrow().is_empty() {
                let idx = self.wrapped_index_for_point(line_point, &bounds);
                return Some(self.offset_to_utf16(idx.min(self.content.len())));
            }
        }
        let last_layout = self.last_layout.as_ref()?;
        let utf8_index = last_layout.index_for_x(line_point.x + self.scroll_x.get())?;
        Some(self.offset_to_utf16(utf8_index))
    }
}

/// Returns the caret position (x, y) for a byte index inside a wrapped line.
fn wrapped_caret_point(
    layout: &WrappedLineLayout,
    unwrapped: &ShapedLine,
    index: usize,
    line_height: Pixels,
) -> Point<Pixels> {
    // Which visual (wrapped) line does this caret index fall on?
    let boundaries = layout.wrap_boundaries();
    let mut wrap_line = 0usize;
    for boundary in boundaries {
        let run = &layout.runs()[boundary.run_ix];
        let glyph = &run.glyphs[boundary.glyph_ix];
        if glyph.index <= index {
            wrap_line += 1;
        } else {
            break;
        }
    }
    // Absolute x in the unwrapped line: GPUI's x_for_index returns the glyph's
    // left edge for an index inside the text, and the line's right edge when
    // the index is at the end. That is exactly the caret semantics we need.
    let absolute_x = unwrapped.x_for_index(index);
    // The first glyph of a visual line starts at this absolute x; subtract it
    // so the caret is positioned relative to the visual line's left edge.
    let line_start_x = if wrap_line > 0 {
        let boundary = &boundaries[wrap_line - 1];
        let run = &layout.runs()[boundary.run_ix];
        run.glyphs[boundary.glyph_ix].position.x
    } else {
        px(0.)
    };
    point(absolute_x - line_start_x, line_height * wrap_line as f32)
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    wrapped_lines: Option<smallvec::SmallVec<[WrappedLine; 1]>>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    selection_rects: Vec<Bounds<Pixels>>,
    scroll_x: Pixels,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = self.input.read(cx).height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), hsla(0., 0., 0.2, 0.45))
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = input.marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let max_lines = (input.height / window.line_height()).max(1.0) as usize;
        let wrap_width = if input.wrap {
            Some((bounds.size.width - px(2.)).max(px(1.)))
        } else {
            None
        };
        let wrapped_lines = if input.wrap {
            window
                .text_system()
                .shape_text(
                    display_text.clone(),
                    font_size,
                    &runs,
                    wrap_width,
                    Some(max_lines),
                )
                .ok()
        } else {
            None
        };
        if let Some(ref lines) = wrapped_lines {
            let layout = &**&lines[0];
            let mut starts = vec![0usize];
            let mut widths = vec![layout.width()];
            for boundary in layout.wrap_boundaries() {
                let run = &layout.runs()[boundary.run_ix];
                let glyph = &run.glyphs[boundary.glyph_ix];
                starts.push(glyph.index);
                widths.push(layout.width());
            }
            *input.wrap_line_starts.borrow_mut() = starts;
            *input.wrap_line_widths.borrow_mut() = widths;
        } else {
            input.wrap_line_starts.borrow_mut().clear();
            input.wrap_line_widths.borrow_mut().clear();
        }
        // Caret math uses the unwrapped line so offsets map 1:1 to content.
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        if !input.wrap {
            let mut stops = input.line_stops.borrow_mut();
            stops.clear();
            if !input.content.is_empty() {
                stops.push((0, px(0.)));
                let mut glyphs = line
                    .runs
                    .iter()
                    .flat_map(|run| run.glyphs.iter())
                    .peekable();
                for (start, grapheme) in input.content.grapheme_indices(true) {
                    let end = start + grapheme.len();
                    while let Some(glyph) = glyphs.peek() {
                        if glyph.index < end {
                            glyphs.next();
                        } else {
                            break;
                        }
                    }
                    let x = glyphs.peek().map(|glyph| glyph.position.x).unwrap_or(line.width);
                    stops.push((end, x));
                }
            }
        } else {
            input.line_stops.borrow_mut().clear();
        }

        let wrapped_layout = wrapped_lines
            .as_ref()
            .and_then(|lines| lines.first())
            .map(|line| &**line);
        let line_height = window.line_height();
        input.last_line_height.set(line_height);
        let cursor_point = if let Some(layout) = wrapped_layout {
            wrapped_caret_point(layout, &line, cursor, line_height)
        } else {
            point(line.x_for_index(cursor), px(0.))
        };
        let cursor_pos = cursor_point.x;
        let visible_width = bounds.size.width;
        // Wrapped text is painted at bounds.origin without any horizontal scroll.
        // Keep selection/caret coordinates in the same space by forcing scroll_x=0
        // in wrap mode; otherwise long (more than two visual lines) content gets
        // shifted/clipped selections and visually misses tail characters.
        let mut scroll_x = px(0.);
        if !input.wrap && visible_width > px(0.) {
            scroll_x = input.scroll_x.get();
            if cursor_pos + px(4.) > visible_width + scroll_x {
                scroll_x = cursor_pos + px(4.) - visible_width;
            }
            if cursor_pos < scroll_x + px(4.) {
                scroll_x = (cursor_pos - px(4.)).max(px(0.));
            }
        }
        if !input.wrap {
            let max_scroll = (line.width + px(4.) - visible_width).max(px(0.));
            if scroll_x > max_scroll {
                scroll_x = max_scroll;
            }
        }
        input.scroll_x.set(scroll_x);
        let mut selection_rects: Vec<Bounds<Pixels>> = Vec::new();
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(
                            bounds.left() + cursor_point.x - scroll_x,
                            bounds.top() + cursor_point.y,
                        ),
                        size(px(1.), line_height),
                    ),
                    gpui::blue(),
                )),
            )
        } else {
            if let Some(layout) = wrapped_layout {
                let boundaries = layout.wrap_boundaries();
                let mut line_starts: Vec<usize> = vec![0];
                for boundary in boundaries {
                    let run = &layout.runs()[boundary.run_ix];
                    let glyph = &run.glyphs[boundary.glyph_ix];
                    line_starts.push(glyph.index);
                }
                line_starts.push(layout.len());
                let line_count = line_starts.len() - 1;
                let text_end_x = line.x_for_index(layout.len());
                for visual in 0..line_count {
                    let ls = line_starts[visual];
                    let le = line_starts[visual + 1];
                    if selected_range.end <= ls || selected_range.start >= le {
                        continue;
                    }
                    let from_idx = selected_range.start.max(ls);
                    let to_idx = if selected_range.end < le { selected_range.end } else { le };
                    let from_abs = line.x_for_index(from_idx);
                    let to_abs = if to_idx >= layout.len() { text_end_x.max(from_abs) } else { line.x_for_index(to_idx) };
                    let line_start_x = if visual > 0 {
                        let boundary = &boundaries[visual - 1];
                        let run = &layout.runs()[boundary.run_ix];
                        run.glyphs[boundary.glyph_ix].position.x
                    } else {
                        px(0.)
                    };
                    selection_rects.push(Bounds::from_corners(
                        point(bounds.left() + from_abs - line_start_x - scroll_x, bounds.top() + line_height * visual as f32),
                        point(bounds.left() + to_abs - line_start_x - scroll_x, bounds.top() + line_height * (visual + 1) as f32),
                    ));
                }
            } else {
                let stops = input.line_stops.borrow();
                let x_at = |pos: usize| {
                    stops
                        .iter()
                        .find(|(p, _)| *p >= pos)
                        .map(|(_, x)| *x)
                        .unwrap_or_else(|| line.x_for_index(pos))
                };
                let start = x_at(selected_range.start);
                let end = x_at(selected_range.end);
                selection_rects.push(Bounds::from_corners(
                    point(bounds.left() + start - scroll_x, bounds.top()),
                    point(bounds.left() + end - scroll_x, bounds.bottom()),
                ));
            }
            (None, None)
        };
        PrepaintState {
            line: Some(line),
            wrapped_lines,
            cursor,
            selection,
            selection_rects,
            scroll_x,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        // Track an active drag at window level, like Winc's global Drag::Field.
        // The element's own on_mouse_move only fires while the pointer is hovered;
        // the single-line box is only ~22px tall, so leaving it would freeze the
        // selection at the last inside position and show an incomplete selection.
        let drag_move_input = self.input.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            if !drag_move_input.read(cx).is_selecting {
                return;
            }
            drag_move_input.update(cx, |input, cx| {
                if input.is_selecting {
                    let index = input.index_for_mouse_position(event.position);
                    input.select_to(index, cx);
                }
            });
        });
        let drag_up_input = self.input.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            if !drag_up_input.read(cx).is_selecting {
                return;
            }
            drag_up_input.update(cx, |input, cx| {
                if input.is_selecting {
                    let index = input.index_for_mouse_position(event.position);
                    input.select_to(index, cx);
                    input.is_selecting = false;
                    cx.notify();
                }
            });
        });
        let focused = focus_handle.is_focused(window);
        for rect in prepaint.selection_rects.drain(..) {
            if focused {
                window.paint_quad(fill(rect, rgba(0x3311ff30)))
            }
        }
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection)
        }
        let line = prepaint.line.take().unwrap();
        let wrapped_lines = prepaint.wrapped_lines.take();
        let scroll_x = prepaint.scroll_x;
        if let Some(lines) = wrapped_lines {
            let line_height = window.line_height();
            for wrapped in lines.iter() {
                wrapped
                    .paint(
                        bounds.origin,
                        line_height,
                        gpui::TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    )
                    .unwrap();
            }
        } else {
            line.paint(
                point(bounds.origin.x - scroll_x, bounds.origin.y),
                window.line_height(),
                window,
                cx,
            )
            .unwrap();
        }

        if focused
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        if focused {
            let (marked_start, marked_end) = self
                .marked_range
                .as_ref()
                .map(|range| (range.start, range.end))
                .unwrap_or((usize::MAX, usize::MAX));
            let key = (
                self.content.len(),
                self.content.as_ptr() as usize,
                self.selected_range.start,
                self.selected_range.end,
                marked_start,
                marked_end,
            );
            if self.ime_state.get() != Some(key) {
                self.ime_state.set(Some(key));
                window.invalidate_character_coordinates();
            }
        } else if self.ime_state.take().is_some() {
            self.ime_state.set(None);
        }
        div()
            .flex()
            .w_full()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_cancel(cx.listener(|this, _event, _window, _cx| {
                this.is_selecting = false;
            }))
            .bg(rgb(0xFFFFFF))
            .border_1()
            .border_color(rgb(0xD6D6D6))
            .rounded(px(4.))
            .line_height(px(20.))
            .text_size(px(12.))
            .child(
                div()
                    .h(self.height)
                    .w_full()
                    .px(px(6.))
                    .overflow_hidden()
                    .child(TextElement { input: cx.entity() }),
            )
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
