/// An sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    #[must_use]
    pub const fn hex(rgb: u32) -> Self {
        let [_, r, g, b] = rgb.to_be_bytes();
        Self { r, g, b }
    }

    /// This color with `percent` of `other` over it.
    #[must_use]
    pub const fn mix(self, other: Self, percent: u8) -> Self {
        let over = if percent > 100 { 100 } else { percent } as u32;
        Self {
            r: mix_channel(self.r, other.r, over),
            g: mix_channel(self.g, other.g, over),
            b: mix_channel(self.b, other.b, over),
        }
    }
}

const fn mix_channel(from: u8, to: u8, over: u32) -> u8 {
    let sum = (from as u32) * (100 - over) + (to as u32) * over;
    ((sum + 50) / 100) as u8
}

const WHITE: Rgb = Rgb::hex(0xff_ff_ff);
const BLACK: Rgb = Rgb::hex(0x00_00_00);

/// WCAG 2.1's relative luminance, from 0 for black to 1 for white.
#[must_use]
pub fn relative_luminance(color: Rgb) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// WCAG 2.1's contrast ratio, from 1 to 21, whichever of the two is lighter.
#[must_use]
pub fn contrast_ratio(fg: Rgb, bg: Rgb) -> f64 {
    let (a, b) = (relative_luminance(fg), relative_luminance(bg));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The least contrast of normal text.
pub const TEXT_CONTRAST: f64 = 4.5;
/// The least contrast of large text, control borders and focus rings.
pub const NON_TEXT_CONTRAST: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Polarity {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Primitives {
    pub base: Rgb,
    /// The layers over it, each further from `base` in luminance.
    pub surface: Rgb,
    pub chrome: Rgb,
    pub elevated: Rgb,
    pub text: Rgb,
    pub subtext: Rgb,
    pub faint: Rgb,
    pub accent: Rgb,
    pub red: Rgb,
    pub yellow: Rgb,
    pub green: Rgb,
}

/// WinUI 3's neutral fills, text, accent and status colors.
pub const STANDARD_LIGHT: Primitives = Primitives {
    base: Rgb::hex(0xff_ff_ff),
    surface: Rgb::hex(0xf9_f9_f9),
    chrome: Rgb::hex(0xf3_f3_f3),
    elevated: Rgb::hex(0xea_ea_ea),
    text: Rgb::hex(0x1b_1b_1b),
    subtext: Rgb::hex(0x5d_5d_5d),
    faint: Rgb::hex(0x86_86_86),
    accent: Rgb::hex(0x00_5f_b8),
    red: Rgb::hex(0xc4_2b_1c),
    yellow: Rgb::hex(0x9d_5d_00),
    green: Rgb::hex(0x0f_7b_0f),
};

/// WinUI 3's neutral fills, text, accent and status colors.
pub const STANDARD_DARK: Primitives = Primitives {
    base: Rgb::hex(0x20_20_20),
    surface: Rgb::hex(0x28_28_28),
    chrome: Rgb::hex(0x2c_2c_2c),
    elevated: Rgb::hex(0x38_38_38),
    text: Rgb::hex(0xff_ff_ff),
    subtext: Rgb::hex(0xcf_cf_cf),
    faint: Rgb::hex(0x9a_9a_9a),
    accent: Rgb::hex(0x60_cd_ff),
    red: Rgb::hex(0xff_99_a4),
    yellow: Rgb::hex(0xfc_e1_00),
    green: Rgb::hex(0x6c_cb_5f),
};

/// Base, Mantle, Crust, Surface 0, Text, Subtext 0, Overlay 1, Mauve, Red,
/// Yellow and Green.
pub const CATPPUCCIN_LATTE: Primitives = Primitives {
    base: Rgb::hex(0xef_f1_f5),
    surface: Rgb::hex(0xe6_e9_ef),
    chrome: Rgb::hex(0xdc_e0_e8),
    elevated: Rgb::hex(0xcc_d0_da),
    text: Rgb::hex(0x4c_4f_69),
    subtext: Rgb::hex(0x6c_6f_85),
    faint: Rgb::hex(0x8c_8f_a1),
    accent: Rgb::hex(0x88_39_ef),
    red: Rgb::hex(0xd2_0f_39),
    yellow: Rgb::hex(0xdf_8e_1d),
    green: Rgb::hex(0x40_a0_2b),
};

const CATPPUCCIN_MOCHA_BASE: Rgb = Rgb::hex(0x1e_1e_2e);
const CATPPUCCIN_MOCHA_SURFACE_0: Rgb = Rgb::hex(0x31_32_44);
const CATPPUCCIN_MOCHA_SURFACE_1: Rgb = Rgb::hex(0x45_47_5a);

/// Base, halfway to Surface 0, Surface 0, Surface 1, Text, Subtext 0, Overlay 1,
/// Mauve, Red, Yellow and Green. Mocha's Mantle and Crust are darker than its
/// Base, so its raised layers are the Surface colors.
pub const CATPPUCCIN_MOCHA: Primitives = Primitives {
    base: CATPPUCCIN_MOCHA_BASE,
    surface: CATPPUCCIN_MOCHA_BASE.mix(CATPPUCCIN_MOCHA_SURFACE_0, 50),
    chrome: CATPPUCCIN_MOCHA_SURFACE_0,
    elevated: CATPPUCCIN_MOCHA_SURFACE_1,
    text: Rgb::hex(0xcd_d6_f4),
    subtext: Rgb::hex(0xa6_ad_c8),
    faint: Rgb::hex(0x7f_84_9c),
    accent: Rgb::hex(0xcb_a6_f7),
    red: Rgb::hex(0xf3_8b_a8),
    yellow: Rgb::hex(0xf9_e2_af),
    green: Rgb::hex(0xa6_e3_a1),
};

const ROSE_PINE_DAWN_BASE: Rgb = Rgb::hex(0xfa_f4_ed);
const ROSE_PINE_DAWN_OVERLAY: Rgb = Rgb::hex(0xf2_e9_e1);
const ROSE_PINE_DAWN_HIGHLIGHT_MED: Rgb = Rgb::hex(0xdf_da_d9);

/// Base, halfway to Overlay, Overlay, Highlight Med, Text, Subtle, Muted, Pine,
/// Love, Gold and Foam. Dawn's Surface is lighter than its Base, so it cannot
/// be a step in this order.
pub const ROSE_PINE_DAWN: Primitives = Primitives {
    base: ROSE_PINE_DAWN_BASE,
    surface: ROSE_PINE_DAWN_BASE.mix(ROSE_PINE_DAWN_OVERLAY, 50),
    chrome: ROSE_PINE_DAWN_OVERLAY,
    elevated: ROSE_PINE_DAWN_HIGHLIGHT_MED,
    text: Rgb::hex(0x46_42_61),
    subtext: Rgb::hex(0x79_75_93),
    faint: Rgb::hex(0x98_93_a5),
    accent: Rgb::hex(0x28_69_83),
    red: Rgb::hex(0xb4_63_7a),
    yellow: Rgb::hex(0xea_9d_34),
    green: Rgb::hex(0x56_94_9f),
};

/// Base, Surface, Overlay, Highlight Med, Text, Subtle, Muted, Iris, Love, Gold
/// and Foam. Main's Pine is too dark to act as an accent on Base.
pub const ROSE_PINE_MAIN: Primitives = Primitives {
    base: Rgb::hex(0x19_17_24),
    surface: Rgb::hex(0x1f_1d_2e),
    chrome: Rgb::hex(0x26_23_3a),
    elevated: Rgb::hex(0x40_3d_52),
    text: Rgb::hex(0xe0_de_f4),
    subtext: Rgb::hex(0x90_8c_aa),
    faint: Rgb::hex(0x6e_6a_86),
    accent: Rgb::hex(0xc4_a7_e7),
    red: Rgb::hex(0xeb_6f_92),
    yellow: Rgb::hex(0xf6_c1_77),
    green: Rgb::hex(0x9c_cf_d8),
};

const DRACULA_BACKGROUND: Rgb = Rgb::hex(0x28_2a_36);
const DRACULA_LIGHTER: Rgb = Rgb::hex(0x34_37_46);
const DRACULA_SELECTION: Rgb = Rgb::hex(0x44_47_5a);

/// Background, halfway to its Lighter variant, Lighter, Selection, Foreground,
/// Comment, Purple, Red, Yellow and Green. Dracula has one gray, so `subtext` and
/// `faint` both start from Comment.
pub const DRACULA: Primitives = Primitives {
    base: DRACULA_BACKGROUND,
    surface: DRACULA_BACKGROUND.mix(DRACULA_LIGHTER, 50),
    chrome: DRACULA_LIGHTER,
    elevated: DRACULA_SELECTION,
    text: Rgb::hex(0xf8_f8_f2),
    subtext: Rgb::hex(0x62_72_a4),
    faint: Rgb::hex(0x62_72_a4),
    accent: Rgb::hex(0xbd_93_f9),
    red: Rgb::hex(0xff_55_55),
    yellow: Rgb::hex(0xf1_fa_8c),
    green: Rgb::hex(0x50_fa_7b),
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PaletteId {
    #[default]
    Standard,
    Catppuccin,
    RosePine,
    Dracula,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variants {
    LightAndDark {
        light: &'static Primitives,
        dark: &'static Primitives,
    },
    DarkOnly(&'static Primitives),
}

impl PaletteId {
    pub const ALL: [Self; 4] = [
        Self::Standard,
        Self::Catppuccin,
        Self::RosePine,
        Self::Dracula,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Catppuccin => "Catppuccin",
            Self::RosePine => "Rosé Pine",
            Self::Dracula => "Dracula",
        }
    }

    #[must_use]
    pub const fn variants(self) -> Variants {
        match self {
            Self::Standard => Variants::LightAndDark {
                light: &STANDARD_LIGHT,
                dark: &STANDARD_DARK,
            },
            Self::Catppuccin => Variants::LightAndDark {
                light: &CATPPUCCIN_LATTE,
                dark: &CATPPUCCIN_MOCHA,
            },
            Self::RosePine => Variants::LightAndDark {
                light: &ROSE_PINE_DAWN,
                dark: &ROSE_PINE_MAIN,
            },
            Self::Dracula => Variants::DarkOnly(&DRACULA),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ThemeSelection {
    pub mode: ThemeMode,
    pub palette: PaletteId,
}

impl ThemeSelection {
    #[must_use]
    pub const fn is_forced_dark(self) -> bool {
        matches!(self.palette.variants(), Variants::DarkOnly(_))
    }

    #[must_use]
    pub fn resolve(self, system_dark: bool) -> ResolvedTheme {
        let wanted = match self.mode {
            ThemeMode::Light => Polarity::Light,
            ThemeMode::System if !system_dark => Polarity::Light,
            ThemeMode::System | ThemeMode::Dark => Polarity::Dark,
        };
        let (polarity, primitives) = match (self.palette.variants(), wanted) {
            (Variants::LightAndDark { light, .. }, Polarity::Light) => (Polarity::Light, light),
            (Variants::LightAndDark { dark, .. }, Polarity::Dark)
            | (Variants::DarkOnly(dark), _) => (Polarity::Dark, dark),
        };
        ResolvedTheme {
            palette: self.palette,
            polarity,
            tokens: SemanticTokens::new(primitives, polarity),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scrim {
    pub color: Rgb,
    pub opacity_percent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticTokens {
    pub bg_base: Rgb,
    pub bg_surface: Rgb,
    pub bg_chrome: Rgb,
    /// Popups, menus and dialogs, which also take a `border_strong` edge.
    pub bg_elevated: Rgb,
    pub bg_scrim: Scrim,

    pub ink_primary: Rgb,
    pub ink_secondary: Rgb,
    /// Timestamps and repeated names, on `bg_base`, `bg_surface`, a selected
    /// row and hovered or pressed flat rows. Elsewhere only for large text.
    pub ink_muted: Rgb,
    pub border_subtle: Rgb,
    pub border_strong: Rgb,
    pub speaker_lane: Rgb,

    pub accent_primary: Rgb,
    pub accent_on_primary: Rgb,
    pub accent_surface: Rgb,
    pub focus_ring: Rgb,

    pub danger: Rgb,
    pub danger_surface: Rgb,
    pub warning: Rgb,
    pub success: Rgb,
}

impl SemanticTokens {
    fn new(primitives: &Primitives, polarity: Polarity) -> Self {
        let p = primitives;
        let quiet = [p.base, p.surface];
        let layers = [p.base, p.surface, p.chrome, p.elevated];
        let pole = match polarity {
            Polarity::Light => BLACK,
            Polarity::Dark => WHITE,
        };
        let ink = |color, on: &[Rgb], least| readable(color, p.text, on, least);
        let hue = |color, on: &[Rgb], least| readable(color, pole, on, least);

        let accent = hue(p.accent, &layers, NON_TEXT_CONTRAST);
        let danger_surface = p.base.mix(p.red, 12);
        let accent_surface = p.base.mix(accent, 14);
        let [hover, active] = FLAT_FILL_PERCENT;
        let flat_fills = [
            p.base.mix(p.text, hover),
            p.base.mix(p.text, active),
            p.surface.mix(p.text, hover),
            p.surface.mix(p.text, active),
            p.chrome.mix(p.text, hover),
            p.chrome.mix(p.text, active),
        ];
        let quiet_surfaces = [
            accent_surface,
            p.base.mix(p.text, hover),
            p.base.mix(p.text, active),
            p.surface.mix(p.text, hover),
            p.surface.mix(p.text, active),
        ];
        Self {
            bg_base: p.base,
            bg_surface: p.surface,
            bg_chrome: p.chrome,
            bg_elevated: p.elevated,
            bg_scrim: match polarity {
                Polarity::Light => Scrim {
                    color: p.text,
                    opacity_percent: 40,
                },
                Polarity::Dark => Scrim {
                    color: BLACK,
                    opacity_percent: 60,
                },
            },
            ink_primary: p.text,
            ink_secondary: ink(p.subtext, &layers, TEXT_CONTRAST),
            ink_muted: ink(
                ink(
                    ink(p.faint, &quiet, TEXT_CONTRAST),
                    &quiet_surfaces,
                    TEXT_CONTRAST,
                ),
                &layers,
                NON_TEXT_CONTRAST,
            ),
            border_subtle: p.base.mix(p.text, 12),
            border_strong: ink(p.faint, &layers, NON_TEXT_CONTRAST),
            speaker_lane: p.base.mix(p.text, 30),
            accent_primary: accent,
            accent_on_primary: clearer_on(accent, p.base, p.text),
            accent_surface,
            focus_ring: accent,
            danger: hue(
                p.red,
                &[
                    p.base,
                    p.surface,
                    p.chrome,
                    danger_surface,
                    flat_fills[0],
                    flat_fills[1],
                    flat_fills[2],
                    flat_fills[3],
                    flat_fills[4],
                    flat_fills[5],
                ],
                TEXT_CONTRAST,
            ),
            danger_surface,
            warning: hue(
                p.yellow,
                &[
                    p.base,
                    p.surface,
                    p.chrome,
                    flat_fills[0],
                    flat_fills[1],
                    flat_fills[2],
                    flat_fills[3],
                    flat_fills[4],
                    flat_fills[5],
                ],
                TEXT_CONTRAST,
            ),
            success: hue(
                p.green,
                &[
                    p.base,
                    p.surface,
                    p.chrome,
                    flat_fills[0],
                    flat_fills[1],
                    flat_fills[2],
                    flat_fills[3],
                    flat_fills[4],
                    flat_fills[5],
                ],
                TEXT_CONTRAST,
            ),
        }
    }
}

const FLAT_FILL_PERCENT: [u8; 2] = [5, 9];

fn readable(color: Rgb, pole: Rgb, on: &[Rgb], least: f64) -> Rgb {
    (0..100)
        .map(|percent| color.mix(pole, percent))
        .find(|mixed| on.iter().all(|bg| contrast_ratio(*mixed, *bg) >= least))
        .unwrap_or(pole)
}

fn clearer_on(bg: Rgb, a: Rgb, b: Rgb) -> Rgb {
    if contrast_ratio(a, bg) >= contrast_ratio(b, bg) {
        a
    } else {
        b
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Interaction {
    #[default]
    Rest,
    Hover,
    Active,
    Focus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlColors {
    pub fill: Rgb,
    pub ink: Rgb,
    pub ring: Option<Rgb>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub palette: PaletteId,
    pub polarity: Polarity,
    pub tokens: SemanticTokens,
}

impl ResolvedTheme {
    /// A filled button, such as the main action with `accent_on_primary` on
    /// `accent_primary`. Its fill moves away from its ink, so the text only
    /// gets clearer.
    #[must_use]
    pub fn filled(&self, fill: Rgb, ink: Rgb, state: Interaction) -> ControlColors {
        let away = clearer_on(ink, WHITE, BLACK);
        self.control(fill, away, ink, state, [10, 20])
    }

    /// A row, menu item or flat button in `ink_primary` on one of the
    /// surfaces. Its fill moves toward the ink: lighter in a dark theme and
    /// darker in a light one.
    #[must_use]
    pub fn flat(&self, surface: Rgb, state: Interaction) -> ControlColors {
        let ink = self.tokens.ink_primary;
        self.control(surface, ink, ink, state, FLAT_FILL_PERCENT)
    }

    fn control(
        &self,
        fill: Rgb,
        toward: Rgb,
        ink: Rgb,
        state: Interaction,
        [hover, active]: [u8; 2],
    ) -> ControlColors {
        let percent = match state {
            Interaction::Rest | Interaction::Focus => 0,
            Interaction::Hover => hover,
            Interaction::Active => active,
        };
        ControlColors {
            fill: fill.mix(toward, percent),
            ink,
            ring: (state == Interaction::Focus).then_some(self.tokens.focus_ring),
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn a_mixed_channel_lies_between_the_two_it_mixes() {
        let (from, to): (u8, u8) = (kani::any(), kani::any());
        let gray = |v| Rgb { r: v, g: v, b: v };
        let mixed = gray(from).mix(gray(to), kani::any());
        assert!(from.min(to) <= mixed.r && mixed.r <= from.max(to));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn themes() -> Vec<ResolvedTheme> {
        PaletteId::ALL
            .into_iter()
            .flat_map(|palette| {
                [ThemeMode::Light, ThemeMode::Dark]
                    .map(|mode| ThemeSelection { mode, palette }.resolve(false))
            })
            .collect()
    }

    fn layers(tokens: &SemanticTokens) -> [Rgb; 4] {
        [
            tokens.bg_base,
            tokens.bg_surface,
            tokens.bg_chrome,
            tokens.bg_elevated,
        ]
    }

    #[track_caller]
    fn clear(theme: &ResolvedTheme, what: &str, fg: Rgb, bg: Rgb, least: f64) {
        let ratio = contrast_ratio(fg, bg);
        assert!(
            ratio >= least,
            "{:?} {:?} {what}: {ratio:.2} for {fg:x?} on {bg:x?}",
            theme.palette,
            theme.polarity
        );
    }

    #[test]
    fn contrast_follows_wcag() {
        assert!((contrast_ratio(BLACK, WHITE) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(WHITE, WHITE) - 1.0).abs() < 1e-9);
        let gray = Rgb::hex(0x76_76_76);
        assert!((contrast_ratio(gray, WHITE) - 4.54).abs() < 0.01);
        assert!((contrast_ratio(WHITE, gray) - 4.54).abs() < 0.01);
        assert!((relative_luminance(Rgb::hex(0xff_00_00)) - 0.2126).abs() < 1e-9);
        assert!((relative_luminance(Rgb::hex(0x0a_0a_0a)) - 0.003_035).abs() < 1e-6);
    }

    #[test]
    fn all_text_is_readable_on_every_surface_it_lies_on() {
        use Interaction::{Active, Hover};
        for theme in themes() {
            let t = theme.tokens;
            for bg in layers(&t) {
                clear(&theme, "primary", t.ink_primary, bg, TEXT_CONTRAST);
                clear(&theme, "secondary", t.ink_secondary, bg, TEXT_CONTRAST);
                clear(&theme, "muted", t.ink_muted, bg, NON_TEXT_CONTRAST);
            }
            let flat = |surface, state| theme.flat(surface, state).fill;
            for bg in [
                t.bg_base,
                t.bg_surface,
                t.accent_surface,
                flat(t.bg_base, Hover),
                flat(t.bg_base, Active),
                flat(t.bg_surface, Hover),
                flat(t.bg_surface, Active),
            ] {
                clear(&theme, "timestamp", t.ink_muted, bg, TEXT_CONTRAST);
            }
            for bg in [t.bg_base, t.bg_surface, t.bg_chrome] {
                clear(&theme, "danger", t.danger, bg, TEXT_CONTRAST);
                clear(&theme, "warning", t.warning, bg, TEXT_CONTRAST);
                clear(&theme, "success", t.success, bg, TEXT_CONTRAST);
            }
            clear(&theme, "banner", t.danger, t.danger_surface, TEXT_CONTRAST);
            clear(
                &theme,
                "selected row",
                t.ink_primary,
                t.accent_surface,
                TEXT_CONTRAST,
            );
        }
    }

    #[test]
    fn status_ink_is_readable_on_every_flat_control_state() {
        for theme in themes() {
            let t = theme.tokens;
            for surface in [t.bg_base, t.bg_surface, t.bg_chrome] {
                for state in [
                    Interaction::Rest,
                    Interaction::Hover,
                    Interaction::Active,
                    Interaction::Focus,
                ] {
                    let fill = theme.flat(surface, state).fill;
                    clear(&theme, "danger flat", t.danger, fill, TEXT_CONTRAST);
                    clear(&theme, "warning flat", t.warning, fill, TEXT_CONTRAST);
                    clear(&theme, "success flat", t.success, fill, TEXT_CONTRAST);
                }
            }
        }
    }

    #[test]
    fn controls_and_focus_stand_out_from_every_surface() {
        for theme in themes() {
            let t = theme.tokens;
            for bg in layers(&t) {
                clear(&theme, "ring", t.focus_ring, bg, NON_TEXT_CONTRAST);
                clear(&theme, "accent", t.accent_primary, bg, NON_TEXT_CONTRAST);
                clear(&theme, "border", t.border_strong, bg, NON_TEXT_CONTRAST);
            }
        }
    }

    #[test]
    fn every_state_of_a_control_is_readable_and_tells_itself_apart() {
        use Interaction::{Active, Focus, Hover, Rest};
        for theme in themes() {
            let t = theme.tokens;
            let button = |state| theme.filled(t.accent_primary, t.accent_on_primary, state);
            for state in [Rest, Hover, Active, Focus] {
                let ControlColors { fill, ink, ring } = button(state);
                clear(&theme, "button", ink, fill, TEXT_CONTRAST);
                assert_eq!(ring.is_some(), state == Focus);
                for surface in layers(&t) {
                    let row = theme.flat(surface, state);
                    clear(&theme, "row", row.ink, row.fill, TEXT_CONTRAST);
                }
            }
            let fills = [Rest, Hover, Active].map(|state| button(state).fill);
            assert!(fills[0] != fills[1] && fills[1] != fills[2]);
            let fills = [Rest, Hover, Active].map(|state| theme.flat(t.bg_base, state).fill);
            assert!(fills[0] != fills[1] && fills[1] != fills[2]);
        }
    }

    #[test]
    fn each_layer_steps_further_from_the_base() {
        for theme in themes() {
            for pair in layers(&theme.tokens).windows(2) {
                let (below, above) = (relative_luminance(pair[0]), relative_luminance(pair[1]));
                let rises = match theme.polarity {
                    Polarity::Light => above < below,
                    Polarity::Dark => above > below,
                };
                assert!(rises, "{:?} {:?}", theme.palette, pair);
                clear(&theme, "step", pair[1], pair[0], 1.04);
            }
        }
    }

    #[test]
    fn ink_fades_from_primary_to_muted() {
        for theme in themes() {
            let t = theme.tokens;
            let on_base = |ink| contrast_ratio(ink, t.bg_base);
            assert!(
                on_base(t.ink_primary) > on_base(t.ink_secondary)
                    && on_base(t.ink_secondary) > on_base(t.ink_muted),
                "{:?} {:?}",
                theme.palette,
                theme.polarity
            );
        }
    }

    #[test]
    fn a_published_color_that_is_already_clear_is_kept() {
        let theme = |palette| {
            let mode = ThemeMode::Dark;
            ThemeSelection { mode, palette }.resolve(false).tokens
        };
        let standard = theme(PaletteId::Standard);
        assert_eq!(standard.ink_secondary, STANDARD_DARK.subtext);
        assert_eq!(standard.danger, STANDARD_DARK.red);
        let dracula = theme(PaletteId::Dracula);
        assert_eq!(dracula.accent_primary, DRACULA.accent);
        assert_ne!(dracula.ink_secondary, DRACULA.subtext);
    }

    #[test]
    fn the_mode_the_system_and_the_palette_decide_the_polarity() {
        let polarity = |mode, palette, system_dark| {
            let theme = ThemeSelection { mode, palette }.resolve(system_dark);
            assert_eq!(theme.palette, palette);
            theme.polarity
        };
        for palette in PaletteId::ALL {
            let forced = palette == PaletteId::Dracula;
            let light = if forced {
                Polarity::Dark
            } else {
                Polarity::Light
            };
            for system_dark in [false, true] {
                assert_eq!(polarity(ThemeMode::Light, palette, system_dark), light);
                assert_eq!(
                    polarity(ThemeMode::Dark, palette, system_dark),
                    Polarity::Dark
                );
            }
            assert_eq!(polarity(ThemeMode::System, palette, false), light);
            assert_eq!(polarity(ThemeMode::System, palette, true), Polarity::Dark);
            let mode = ThemeMode::System;
            assert_eq!(ThemeSelection { mode, palette }.is_forced_dark(), forced);
        }
    }

    #[test]
    fn mixing_starts_at_one_color_and_ends_at_the_other() {
        let (a, b) = (Rgb::hex(0x10_20_30), Rgb::hex(0xf0_00_31));
        assert_eq!(a.mix(b, 0), a);
        assert_eq!(a.mix(b, 100), b);
        assert_eq!(a.mix(b, 255), b);
        assert_eq!(BLACK.mix(WHITE, 50), Rgb::hex(0x80_80_80));
    }
}
