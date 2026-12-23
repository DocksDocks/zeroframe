use rune::tok::{Family, TextStyle};
use rune::{Color, hex};
use std::sync::OnceLock;

/// User-selected theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn resolve_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Dark => true,
            Self::Light => false,
        }
    }
}

pub const TITLEBAR_HEIGHT: f32 = 44.0;
pub const SIDEBAR_WIDTH: f32 = 224.0;

/// Claude warm-neutral design tokens for Zeroframe.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color,
    pub sidebar_bg: Color,
    pub surface: Color,
    pub surface_raised: Color,
    pub well: Color,
    pub control_bg: Color,
    pub hover: Color,
    pub press: Color,
    pub border: Color,
    pub border_strong: Color,
    pub hair: f32,
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub text_on_accent: Color,
    pub accent: Color,
    pub accent_hi: Color,
    pub accent_soft: Color,
    pub emerald: Color,
    pub emerald_hi: Color,
    pub amber: Color,
    pub amber_hi: Color,
    pub crimson: Color,
    pub crimson_hi: Color,
    pub info: Color,
    pub shadow: Color,
}

impl Palette {
    /// Returns a copy of this palette with `hair` tuned to 1 physical pixel at `scale`.
    #[inline]
    pub fn with_scale(mut self, scale: f32) -> Self {
        self.hair = 1.0 / scale.max(1.0);
        self
    }
}

#[inline]
fn must_hex(code: &str) -> Color {
    hex(code).unwrap_or(Color::WHITE)
}

/// Returns the Claude warm-neutral palette for dark or light mode.
pub fn palette(dark: bool) -> Palette {
    static PALETTES: OnceLock<[Palette; 2]> = OnceLock::new();
    let arr = PALETTES.get_or_init(|| {
        let light_accent = must_hex("#C6613F");
        let light = Palette {
            bg: must_hex("#FAF9F5"),
            sidebar_bg: must_hex("#F2F0EA"),
            surface: must_hex("#FFFFFF"),
            surface_raised: must_hex("#F7F5F0"),
            well: must_hex("#EFECE5"),
            control_bg: must_hex("#EAE6DD"),
            hover: Color::BLACK.alpha(0.045),
            press: Color::BLACK.alpha(0.085),
            border: Color::BLACK.alpha(0.085),
            border_strong: Color::BLACK.alpha(0.15),
            hair: 1.0,
            text: must_hex("#1A1918"),
            text_secondary: must_hex("#5C5852"),
            text_muted: must_hex("#6B665E"),
            text_on_accent: Color::WHITE,
            accent: light_accent,
            accent_hi: must_hex("#B55434"),
            accent_soft: light_accent.alpha(0.13),
            emerald: must_hex("#059669"),
            emerald_hi: must_hex("#10B981"),
            amber: must_hex("#B45309"),
            amber_hi: must_hex("#D97706"),
            crimson: must_hex("#DC2626"),
            crimson_hi: must_hex("#EF4444"),
            info: must_hex("#2563EB"),
            shadow: Color::BLACK.alpha(0.12),
        };

        let dark_accent = must_hex("#D97757");
        let dark_p = Palette {
            bg: must_hex("#141413"),
            sidebar_bg: must_hex("#191817"),
            surface: must_hex("#1F1E1C"),
            surface_raised: must_hex("#262522"),
            well: must_hex("#171614"),
            control_bg: must_hex("#2B2A27"),
            hover: Color::WHITE.alpha(0.055),
            press: Color::WHITE.alpha(0.095),
            border: Color::WHITE.alpha(0.085),
            border_strong: Color::WHITE.alpha(0.15),
            hair: 1.0,
            text: must_hex("#FAF9F5"),
            text_secondary: must_hex("#B8B4AC"),
            text_muted: must_hex("#8A857C"),
            text_on_accent: must_hex("#141413"),
            accent: dark_accent,
            accent_hi: must_hex("#E38A6B"),
            accent_soft: dark_accent.alpha(0.16),
            emerald: must_hex("#34D399"),
            emerald_hi: must_hex("#4ADEA8"),
            amber: must_hex("#FBBF24"),
            amber_hi: must_hex("#FCD34D"),
            crimson: must_hex("#F87171"),
            crimson_hi: must_hex("#FCA5A5"),
            info: must_hex("#60A5FA"),
            shadow: Color::BLACK.alpha(0.45),
        };

        [light, dark_p]
    });
    arr[usize::from(dark)]
}

#[inline]
pub fn color_key(c: Color) -> [u32; 4] {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

pub const T_BRAND: TextStyle = TextStyle::new(14.5, 650.0).tracking(-0.2);
pub const T_PAGE_TITLE: TextStyle = TextStyle::new(22.0, 650.0).tracking(-0.4);
pub const T_SECTION: TextStyle = TextStyle::new(14.0, 620.0).tracking(-0.15);
pub const T_CARD_TITLE: TextStyle = TextStyle::new(14.5, 600.0).tracking(-0.15);
pub const T_BODY: TextStyle = TextStyle::new(13.5, 420.0).lh(19.5);
pub const T_BODY_MEDIUM: TextStyle = TextStyle::new(13.5, 540.0).lh(19.5);
pub const T_ROW: TextStyle = TextStyle::new(13.0, 520.0);
pub const T_LABEL: TextStyle = TextStyle::new(12.5, 540.0);
pub const T_BTN: TextStyle = TextStyle::new(13.0, 600.0);
pub const T_CAPTION: TextStyle = TextStyle::new(12.0, 440.0).lh(17.0);
pub const T_MICRO: TextStyle = TextStyle::new(11.0, 520.0);
pub const T_MONO: TextStyle = TextStyle::new(11.5, 450.0).family(Family::Mono);
