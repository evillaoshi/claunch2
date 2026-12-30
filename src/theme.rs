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

/// Controls how the native window shell (DWM backdrop, frame, corner,
/// caption) follows the selected theme and Windows appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellMode {
    /// Taskbar-style panel: Acrylic/Transient backdrop, no activation, rounded.
    Flyout,
    /// Clipboard history: Acrylic/Transient backdrop, light-tinted cards.
    Clipboard,
    /// Settings dialog: Mica/Mica Alt backdrop with standard caption buttons.
    Settings,
    /// Small dialog: Mica backdrop with standard caption buttons.
    Dialog,
    /// Borderless always-on-top pinned image.
    Pin,
    /// Fullscreen capture overlay (transparent, non-rude).
    Overlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemAppearance {
    Light,
    Dark,
    HighContrast,
}

/// Native Win11 backdrop kind. Values match `DWMWA_SYSTEMBACKDROP_TYPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellBackdrop {
    /// No system backdrop; use opaque/solid themed background.
    None = 1,
    /// Transient Acrylic blur (best for flyouts/popups).
    Transient = 2,
    /// Desktop + wallpaper blur (Mica).
    Mica = 3,
    /// Mica Alt (stronger tinted Mica, suitable for settings/tabbed sheets).
    MicaAlt = 4,
}

impl ShellMode {
    pub fn backdrop(self, appearance: SystemAppearance) -> ShellBackdrop {
        if appearance == SystemAppearance::HighContrast {
            return ShellBackdrop::None;
        }
        match self {
            ShellMode::Flyout | ShellMode::Clipboard => ShellBackdrop::Transient,
            ShellMode::Settings | ShellMode::Dialog => ShellBackdrop::MicaAlt,
            ShellMode::Pin | ShellMode::Overlay => ShellBackdrop::None,
        }
    }

    /// Whether the native caption/frame should be dark-mode themed.
    pub fn use_dark_frame(self, appearance: SystemAppearance, theme: &Theme) -> bool {
        match appearance {
            SystemAppearance::HighContrast => true,
            SystemAppearance::Dark => true,
            SystemAppearance::Light => theme.dark,
        }
    }

    /// Translucent container background over the system backdrop, in 0xRRGGBBAA.
    /// Fully opaque for high contrast so text stays readable.
    pub fn container_bg(self, theme: &Theme, appearance: SystemAppearance) -> u32 {
        if appearance == SystemAppearance::HighContrast {
            return (theme.frame << 8) | 0xFF;
        }
        let base = if self == ShellMode::Clipboard { theme.popup } else { theme.frame };
        let alpha: u32 = match self {
            ShellMode::Flyout | ShellMode::Clipboard => 0xE6,
            ShellMode::Settings | ShellMode::Dialog => 0xD9,
            ShellMode::Pin | ShellMode::Overlay => 0x00,
        };
        (base << 8) | alpha
    }
}

/// Convert a GPUI `WindowAppearance` into our shell appearance.
pub fn system_appearance_from(appearance: gpui::WindowAppearance) -> SystemAppearance {
    use gpui::WindowAppearance;
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => SystemAppearance::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => SystemAppearance::Light,
    }
}

/// Complete UI color token set for light / dark / high-contrast system modes.
#[derive(Clone, Copy, Debug)]
pub struct UiTokens {
    pub bg: u32,
    pub card: u32,
    pub sidebar: u32,
    pub border: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_light: u32,
    pub hover: u32,
    pub danger: u32,
}

pub fn ui_tokens(appearance: SystemAppearance) -> UiTokens {
    match appearance {
        SystemAppearance::Light => UiTokens {
            bg: 0xF3F3F3,
            card: 0xFFFFFF,
            sidebar: 0xF8F8F8,
            border: 0xE2E2E2,
            text: 0x1B1B1B,
            muted: 0x616161,
            accent: 0x005FB8,
            accent_light: 0xE8F1FB,
            hover: 0xEDEDED,
            danger: 0xC42B1C,
        },
        SystemAppearance::Dark => UiTokens {
            bg: 0x202020,
            card: 0x2B2B2B,
            sidebar: 0x252525,
            border: 0x3B3B3B,
            text: 0xF3F3F3,
            muted: 0xA6A6A6,
            accent: 0x60CDFF,
            accent_light: 0x2B3D4A,
            hover: 0x333333,
            danger: 0xFF6B5C,
        },
        SystemAppearance::HighContrast => UiTokens {
            bg: 0x000000,
            card: 0x000000,
            sidebar: 0x000000,
            border: 0xFFFFFF,
            text: 0xFFFFFF,
            muted: 0xE0E0E0,
            accent: 0xFFFF00,
            accent_light: 0x202000,
            hover: 0x333333,
            danger: 0xFF5C5C,
        },
    }
}
