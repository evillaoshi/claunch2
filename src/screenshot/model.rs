//! Annotation document model for the screenshot editor.
//!
//! Marks are stored in virtual-desktop physical pixel coordinates. The same
//! document is used by the overlay preview, the CPU renderer and the undo
//! stack, so what you see is what gets exported.

use serde::{Deserialize, Serialize};

pub type Pt = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tool {
    Select,
    Rectangle,
    Ellipse,
    Arrow,
    Pen,
    Highlighter,
    Text,
    Number,
    Mosaic,
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "选择",
            Tool::Rectangle => "矩形",
            Tool::Ellipse => "椭圆",
            Tool::Arrow => "箭头",
            Tool::Pen => "画笔",
            Tool::Highlighter => "荧光笔",
            Tool::Text => "文字",
            Tool::Number => "序号",
            Tool::Mosaic => "马赛克",
        }
    }
}

/// Single unified colour palette shared by EVERY screenshot tool
/// (rectangle/ellipse/line/pen/text/number/...). 0xAARRGGBB.
/// Based on the number-label palette: purple -> the frame pink, green ->
/// the frame green, plus white. One template so all tools pick the same
/// colours instead of each having its own private arrangement.
pub const PALETTE: &[(u32, &str)] = &[
    (0xFFF44336, "红"),
    (0xFF2196F3, "蓝"),
    (0xFF6ABE39, "绿"),   // frame/draw green
    (0xFFFFEB3B, "黄"),
    (0xFFFF9800, "橙"),
    (0xFFE0529C, "粉"),   // frame pink (was purple)
    (0xFF00BCD4, "青"),
    (0xFFFFFFFF, "白"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineStyle {
    Solid,
    Dash,
    Dot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArrowHead {
    Filled,
    Open,
    Diamond,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextBackground {
    None,
    White,
    Black,
    Yellow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MosaicMode {
    Pixel,
    Blur,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MosaicMethod {
    Brush,
    Rectangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumberShape {
    Circle,
    Square,
    Rounded,
    Capsule,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarkProperties {
    /// 0xAARRGGBB
    pub color: u32,
    pub width: f32,
    pub font_size: f32,
    pub opacity: f32,
    pub line_style: LineStyle,
    /// Optional fill colour (0xAARRGGBB) for rectangle/ellipse.
    pub fill_color: Option<u32>,
    pub fill_opacity: f32,
    pub corner_radius: f32,
    pub arrow_head: ArrowHead,
    pub arrow_size: f32,
    pub text_background: TextBackground,
    pub text_bold: bool,
    pub mosaic_mode: MosaicMode,
    pub mosaic_method: MosaicMethod,
    pub mosaic_block: u32,
    pub number_shape: NumberShape,
    pub number_size: f32,
}

impl Default for MarkProperties {
    fn default() -> Self {
        Self {
            color: 0xFFF44336,
            width: 3.0,
            font_size: 24.0,
            opacity: 1.0,
            line_style: LineStyle::Solid,
            fill_color: None,
            fill_opacity: 0.3,
            corner_radius: 0.0,
            arrow_head: ArrowHead::Filled,
            arrow_size: 12.0,
            text_background: TextBackground::None,
            text_bold: false,
            mosaic_mode: MosaicMode::Pixel,
            mosaic_method: MosaicMethod::Brush,
            mosaic_block: 12,
            number_shape: NumberShape::Circle,
            number_size: 32.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum MarkKind {
    Rectangle,
    Ellipse,
    Arrow { freehand: bool },
    Pen { highlighter: bool },
    Text { text: String },
    Number { value: u32 },
    Mosaic { blocks: Vec<(i32, i32)> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mark {
    pub id: u64,
    pub kind: MarkKind,
    pub a: Pt,
    pub b: Pt,
    pub props: MarkProperties,
}

impl Mark {
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        let x = self.a.0.min(self.b.0);
        let y = self.a.1.min(self.b.1);
        let r = self.a.0.max(self.b.0);
        let btm = self.a.1.max(self.b.1);
        (x, y, r, btm)
    }

    pub fn hit_test(&self, p: Pt, tolerance: f32) -> bool {
        let (l, t, r, b) = self.bounds();
        match self.kind {
            MarkKind::Pen { .. } | MarkKind::Arrow { .. } => {
                let (dx, dy) = (self.b.0 - self.a.0, self.b.1 - self.a.1);
                let len2 = dx * dx + dy * dy;
                if len2 <= 0.0001 {
                    return dist(p, self.a) <= tolerance;
                }
                let t2 = (((p.0 - self.a.0) * dx + (p.1 - self.a.1) * dy) / len2).clamp(0.0, 1.0);
                dist(p, (self.a.0 + dx * t2, self.a.1 + dy * t2)) <= tolerance
            }
            _ => {
                p.0 >= l - tolerance && p.0 <= r + tolerance && p.1 >= t - tolerance && p.1 <= b + tolerance
            }
        }
    }
}

fn dist(a: Pt, b: Pt) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

#[derive(Default, Clone, Debug)]
pub struct Document {
    marks: Vec<Mark>,
    undo_stack: Vec<Vec<Mark>>,
    redo_stack: Vec<Vec<Mark>>,
    next_id: u64,
}

impl Document {
    pub fn marks(&self) -> &[Mark] { &self.marks }
    pub fn marks_mut(&mut self) -> &mut Vec<Mark> { &mut self.marks }

    fn checkpoint(&mut self) {
        self.undo_stack.push(self.marks.clone());
        if self.undo_stack.len() > 64 { self.undo_stack.remove(0); }
        self.redo_stack.clear();
    }

    pub fn push(&mut self, mark: Mark) {
        self.checkpoint();
        self.marks.push(mark);
    }

    pub fn remove(&mut self, id: u64) -> bool {
        if let Some(pos) = self.marks.iter().position(|m| m.id == id) {
            self.checkpoint();
            self.marks.remove(pos);
            true
        } else { false }
    }

    pub fn clear(&mut self) {
        if !self.marks.is_empty() {
            self.checkpoint();
            self.marks.clear();
        }
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.marks.clone());
            self.marks = prev;
            true
        } else { false }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.marks.clone());
            self.marks = next;
            true
        } else { false }
    }

    pub fn can_undo(&self) -> bool { !self.undo_stack.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo_stack.is_empty() }

    pub fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Return the next visible serial number after current marks.
    pub fn next_number(&self) -> u32 {
        self.marks.iter().filter_map(|mark| match &mark.kind {
            MarkKind::Number { value } => Some(*value),
            _ => None,
        }).max().unwrap_or(0).saturating_add(1)
    }

    pub fn top_at(&self, p: Pt, tolerance: f32) -> Option<&Mark> {
        self.marks.iter().rev().find(|m| m.hit_test(p, tolerance))
    }
}
