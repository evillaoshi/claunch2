//! Built-in appearance themes, ported from Winc's theme palettes.
//!
//! Only the colours CLaunch actually draws are kept here: the window frame,
//! the grid card, text and the accent colour. Border and hover
//! shades are derived from the card colour with the same idea Winc uses:
//! light themes mix black into the card, dark themes mix white into it.
//!
//! Theme ids match Winc's config ids so a theme can be referred to in
//! `config.json` without a separate mapping table.

#[derive(Clone, Copy)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    /// Window frame / panel background.
    pub frame: u32,
    /// Grid card / tile background.
    pub card: u32,
    /// Floating/header layer. Winc uses a separate, usually lighter, shade.
    pub popup: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
}

impl Theme {
    pub fn panel_bg(&self) -> u32 {
        self.frame
    }

    pub fn header_bg(&self) -> u32 {
        self.popup
    }

    pub fn grid_bg(&self) -> u32 {
        self.card
    }

    /// The active tab uses the theme's bright accent colour so it stands out
    /// from the panel instead of blending into the grid card.
    pub fn tab_active(&self) -> u32 {
        self.accent
    }

    /// The strip that holds the page tabs. In dark themes this is a fourth
    /// black layer between the header and the grid, which is how Winc keeps
    /// large dark surfaces from looking like one flat block.
    pub fn tab_bar_bg(&self) -> u32 {
        if self.dark {
            mix(self.popup, self.frame, 0.55)
        } else {
            self.frame
        }
    }

    pub fn header_border(&self) -> u32 {
        if self.dark {
            mix(0xFFFFFF, self.popup, 0.14)
        } else {
            self.border()
        }
    }

    /// Readable text colour for the accent-filled active tab. Pick whichever
    /// of near-black or white has the higher WCAG contrast against the accent.
    pub fn tab_active_text(&self) -> u32 {
        let channel = |shift: u32| {
            let value = ((self.accent >> shift) & 0xFF) as f32 / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let luminance = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
        // Contrast against white is 1.05 / (L + 0.05); against black it is
        // (L + 0.05) / 0.05. Black wins once L > sqrt(0.0525) - 0.05.
        if luminance > 0.179 {
            0x000000
        } else {
            0xFFFFFF
        }
    }

    pub fn tab_inactive(&self) -> u32 {
        if self.dark {
            // Darker than the tab strip, but not the same as the grid card.
            mix(self.card, self.frame, 0.55)
        } else {
            self.frame
        }
    }

    /// Border inside cards: 9% black on light cards, 7% white on dark cards.
    pub fn border(&self) -> u32 {
        let ink = if self.dark { 0xFFFFFF } else { 0x000000 };
        mix(ink, self.card, if self.dark { 0.12 } else { 0.09 })
    }

    /// Hover fill for tiles and tabs.
    pub fn hover(&self) -> u32 {
        let ink = if self.dark { 0xFFFFFF } else { 0x000000 };
        mix(ink, self.card, if self.dark { 0.10 } else { 0.045 })
    }

    /// Hover fill for the small header buttons, which sit on the frame.
    pub fn header_hover(&self) -> u32 {
        let ink = if self.dark { 0xFFFFFF } else { 0x000000 };
        mix(ink, self.popup, if self.dark { 0.16 } else { 0.07 })
    }

    /// Drop-target tint. Kept opaque so GPUI can draw it without blending a
    /// translucent colour over the tile.
    pub fn drag_over(&self) -> u32 {
        mix(self.accent, self.card, if self.dark { 0.28 } else { 0.12 })
    }
}

/// Blends `fg` into `bg` by `amount` (0..=1), returning an opaque 0xRRGGBB.
fn mix(fg: u32, bg: u32, amount: f32) -> u32 {
    let blend = |shift: u32| {
        let f = ((fg >> shift) & 0xFF) as f32;
        let b = ((bg >> shift) & 0xFF) as f32;
        ((b + (f - b) * amount).round() as u32).min(255)
    };
    (blend(16) << 16) | (blend(8) << 8) | blend(0)
}

pub const DEFAULT_ID: &str = "winc-paper";

/// All built-in themes, light first, in Winc's order.
pub static ALL: &[Theme] = &[
    Theme {
        id: "winc-day",
        name: "Winc 晴昼",
        dark: false,
        frame: 0xE9EBEF,
        card: 0xFBFBFC,
        popup: 0xFFFFFF,
        text: 0x24272E,
        muted: 0x5C6370,
        accent: 0x2B66D2,
    },
    Theme {
        id: "winc-paper",
        name: "Winc 宣纸",
        dark: false,
        frame: 0xEAE6DE,
        card: 0xF7F4EE,
        popup: 0xFCFAF6,
        text: 0x2A2824,
        muted: 0x5F5A52,
        accent: 0x2A62C8,
    },
    Theme {
        id: "mist",
        name: "晨雾",
        dark: false,
        frame: 0xE8E8E9,
        card: 0xFAFAFA,
        popup: 0xFFFFFF,
        text: 0x383A42,
        muted: 0x696C77,
        accent: 0x4078F2,
    },
    Theme {
        id: "veil-linen",
        name: "纱幕",
        dark: false,
        frame: 0xF0ECE4,
        card: 0xFDFBF7,
        popup: 0xFFFFFF,
        text: 0x1C1814,
        muted: 0x574E42,
        accent: 0x7C4307,
    },
    Theme {
        id: "winc-night",
        name: "Winc 夜航",
        dark: true,
        frame: 0x15171C,
        card: 0x1B1E24,
        popup: 0x23272E,
        text: 0xD4D8DF,
        muted: 0x959CA8,
        accent: 0x78AEF2,
    },
    Theme {
        id: "winc-slate",
        name: "Winc 远山",
        dark: true,
        frame: 0x1E2127,
        card: 0x252930,
        popup: 0x2C3038,
        text: 0xCED3DB,
        muted: 0x99A0AC,
        accent: 0x7DB2F2,
    },
    Theme {
        id: "dusk",
        name: "暮紫",
        dark: true,
        frame: 0x1E2227,
        card: 0x282C34,
        popup: 0x2F343E,
        text: 0xABB2BF,
        muted: 0x929BAB,
        accent: 0x61AFEF,
    },
    Theme {
        id: "veil-umber",
        name: "檀幕",
        dark: true,
        frame: 0x0D0B09,
        card: 0x14110E,
        popup: 0x221D18,
        text: 0xF8F5EF,
        muted: 0xB8AD9E,
        accent: 0xF0B463,
    },
];

pub fn by_id(id: &str) -> &'static Theme {
    ALL.iter()
        .find(|theme| theme.id == id)
        .unwrap_or_else(|| by_id(DEFAULT_ID))
}

pub fn exists(id: &str) -> bool {
    ALL.iter().any(|theme| theme.id == id)
}
