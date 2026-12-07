pub mod clipboard;
pub mod flyout;
pub mod item_dialog;
pub mod settings;
pub mod text_input;

pub use flyout::Flyout;

/// Tile metrics shared by the flyout and the settings preview.
pub const TILE_MIN_HEIGHT: f32 = 56.0;
/// GPUI's default line height is 1.618em, which is far too tall for a 12px
/// SimSun label in a 56px tile. Use ~1.3em so the glyph box is not clipped.
pub fn label_line_height(label_size: f32) -> f32 {
    (label_size * 1.3).round().max(12.0)
}

pub fn tile_height(icon_size: f32, label_size: f32, show_labels: bool) -> f32 {
    const VERTICAL_PADDING: f32 = 6.0;
    if show_labels {
        (icon_size + 2.0 + label_line_height(label_size) + VERTICAL_PADDING)
            .max(TILE_MIN_HEIGHT)
    } else {
        (icon_size + VERTICAL_PADDING).max(TILE_MIN_HEIGHT)
    }
}
