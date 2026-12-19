//! How the one window is laid out: a toolbar, a thin timeline strip and one
//! virtualized list of rows. A preset changes how rows look and nothing else.

use crate::projection::RowSpeaker;

pub const TOOLBAR_HEIGHT_PX: u32 = 48;
/// The timeline strip. The refusal banner takes its place at the same height,
/// so the list below never jumps.
pub const STRIP_HEIGHT_PX: u32 = 26;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewPreset {
    /// 卓: a dense studio table.
    #[default]
    Taku,
    /// 標準: names stand out where the speaker changes.
    Standard,
    /// 対談: a narrow column to read.
    Taidan,
}

impl ViewPreset {
    pub const ALL: [Self; 3] = [Self::Taku, Self::Standard, Self::Taidan];

    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::Taku => "卓",
            Self::Standard => "標準",
            Self::Taidan => "対談",
        }
    }

    #[must_use]
    pub const fn style(self) -> &'static RowStyle {
        match self {
            Self::Taku => &TAKU,
            Self::Standard => &STANDARD,
            Self::Taidan => &TAIDAN,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    RowNumber,
    Timestamp,
    /// A neutral hairline that shows where turns change, without hues.
    SpeakerLane,
    Speaker,
    Body,
}

/// How a row names a speaker who also said the row above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatedSpeaker {
    Shown,
    Muted,
    Omitted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyWidth {
    Full,
    /// At most this many full-width characters, from the left.
    Left(u16),
    /// At most this many full-width characters, in the middle.
    Centered(u16),
}

/// What a preset fixes whatever the font is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowStyle {
    pub columns: &'static [Column],
    pub repeated_speaker: RepeatedSpeaker,
    pub body_width: BodyWidth,
    /// Space above and below the text, in percent of the font size.
    pub row_padding_percent: u16,
    /// Space above a row that opens a turn, in percent of the font size.
    pub turn_gap_percent: u16,
    /// Added to the line height the user chose.
    pub extra_line_height_percent: u16,
    pub divider_px: u32,
}

const TAKU: RowStyle = RowStyle {
    columns: &[
        Column::RowNumber,
        Column::Timestamp,
        Column::SpeakerLane,
        Column::Speaker,
        Column::Body,
    ],
    repeated_speaker: RepeatedSpeaker::Shown,
    body_width: BodyWidth::Full,
    row_padding_percent: 25,
    turn_gap_percent: 0,
    extra_line_height_percent: 0,
    divider_px: 1,
};

const STANDARD: RowStyle = RowStyle {
    columns: &[Column::Timestamp, Column::Speaker, Column::Body],
    repeated_speaker: RepeatedSpeaker::Muted,
    body_width: BodyWidth::Left(50),
    row_padding_percent: 40,
    turn_gap_percent: 50,
    extra_line_height_percent: 0,
    divider_px: 0,
};

const TAIDAN: RowStyle = RowStyle {
    columns: &[Column::Speaker, Column::Body],
    repeated_speaker: RepeatedSpeaker::Omitted,
    body_width: BodyWidth::Centered(40),
    row_padding_percent: 30,
    turn_gap_percent: 150,
    extra_line_height_percent: 20,
    divider_px: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelStyle {
    Strong,
    Muted,
    Hidden,
}

/// How one row is drawn under the row above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLook {
    pub label: LabelStyle,
    /// The row starts a turn, so it gets [`LayoutMetrics::turn_gap_px`].
    pub opens_turn: bool,
}

impl RowLook {
    /// Only one named person who goes on talking repeats: two overlapping or
    /// unknown rows can be different people.
    #[must_use]
    pub fn new(preset: ViewPreset, above: Option<&RowSpeaker>, speaker: &RowSpeaker) -> Self {
        let repeated = above == Some(speaker);
        let label = match speaker {
            RowSpeaker::Plain => LabelStyle::Hidden,
            RowSpeaker::Pending => LabelStyle::Muted,
            RowSpeaker::Single(_) if repeated => match preset.style().repeated_speaker {
                RepeatedSpeaker::Shown => LabelStyle::Strong,
                RepeatedSpeaker::Muted => LabelStyle::Muted,
                RepeatedSpeaker::Omitted => LabelStyle::Hidden,
            },
            RowSpeaker::Single(_) | RowSpeaker::Overlap(_) | RowSpeaker::Unknown => {
                LabelStyle::Strong
            }
        };
        Self {
            label,
            opens_turn: above.is_some() && !repeated,
        }
    }
}

/// The font the user reads in. Timestamps and row numbers stay in a monospace
/// font whatever this says, so their digits line up.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontConfig {
    body_family: Option<String>,
    size_px: u16,
    line_height_percent: u16,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self::new(None, 15, 160)
    }
}

impl FontConfig {
    pub const MIN_SIZE_PX: u16 = 12;
    pub const MAX_SIZE_PX: u16 = 28;
    pub const MIN_LINE_HEIGHT_PERCENT: u16 = 120;
    pub const MAX_LINE_HEIGHT_PERCENT: u16 = 200;

    /// Moves a size or line height outside its range to the nearest end, and
    /// takes a blank family as the default font.
    #[must_use]
    pub fn new(body_family: Option<String>, size_px: u16, line_height_percent: u16) -> Self {
        Self {
            body_family: body_family
                .map(|family| family.trim().to_owned())
                .filter(|family| !family.is_empty()),
            size_px: size_px.clamp(Self::MIN_SIZE_PX, Self::MAX_SIZE_PX),
            line_height_percent: line_height_percent
                .clamp(Self::MIN_LINE_HEIGHT_PERCENT, Self::MAX_LINE_HEIGHT_PERCENT),
        }
    }

    /// The system font to use, or `None` for the default Japanese font.
    #[must_use]
    pub fn body_family(&self) -> Option<&str> {
        self.body_family.as_deref()
    }

    #[must_use]
    pub const fn size_px(&self) -> u16 {
        self.size_px
    }

    #[must_use]
    pub const fn line_height_percent(&self) -> u16 {
        self.line_height_percent
    }
}

/// Everything that a row's height depends on besides its text, its
/// [`RowLook`] and the width of the list. Cached heights are good while this
/// and the width stay equal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontMetricsKey {
    preset: ViewPreset,
    font: FontConfig,
}

/// Sizes in logical pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutMetrics {
    pub key: FontMetricsKey,
    pub body_size_px: u32,
    pub line_height_px: u32,
    /// `None` when the body takes the width the other columns leave.
    pub body_max_width_px: Option<u32>,
    pub timestamp_size_px: u32,
    pub row_padding_px: u32,
    pub turn_gap_px: u32,
    pub divider_px: u32,
}

impl LayoutMetrics {
    #[must_use]
    pub fn new(preset: ViewPreset, font: &FontConfig) -> Self {
        let style = preset.style();
        let size = u32::from(font.size_px);
        let of_size = |percent: u16| (size * u32::from(percent)).div_ceil(100);
        Self {
            key: FontMetricsKey {
                preset,
                font: font.clone(),
            },
            body_size_px: size,
            line_height_px: of_size(font.line_height_percent + style.extra_line_height_percent),
            body_max_width_px: match style.body_width {
                BodyWidth::Full => None,
                BodyWidth::Left(characters) | BodyWidth::Centered(characters) => {
                    Some(u32::from(characters) * size)
                }
            },
            timestamp_size_px: of_size(85),
            row_padding_px: of_size(style.row_padding_percent),
            turn_gap_px: of_size(style.turn_gap_percent),
            divider_px: style.divider_px,
        }
    }

    /// The height of a row whose body wraps into `body_lines` lines.
    #[must_use]
    pub fn row_height_px(&self, body_lines: u32, look: RowLook) -> u32 {
        let gap = if look.opens_turn { self.turn_gap_px } else { 0 };
        self.line_height_px
            .saturating_mul(body_lines.max(1))
            .saturating_add(2 * self.row_padding_px + gap + self.divider_px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(preset: ViewPreset, size: u16, line_height: u16) -> LayoutMetrics {
        LayoutMetrics::new(preset, &FontConfig::new(None, size, line_height))
    }

    #[test]
    fn a_font_setting_stays_in_its_range() {
        let small = FontConfig::new(Some("  ".to_owned()), 0, 0);
        assert_eq!((small.size_px(), small.line_height_percent()), (12, 120));
        assert_eq!(small.body_family(), None);
        let large = FontConfig::new(Some(" 游明朝 ".to_owned()), u16::MAX, u16::MAX);
        assert_eq!((large.size_px(), large.line_height_percent()), (28, 200));
        assert_eq!(large.body_family(), Some("游明朝"));
    }

    #[test]
    fn each_preset_keeps_its_own_body_column() {
        let width = |preset| metrics(preset, 16, 150).body_max_width_px;
        assert_eq!(width(ViewPreset::Taku), None);
        assert_eq!(width(ViewPreset::Standard), Some(800));
        assert_eq!(width(ViewPreset::Taidan), Some(640));
        assert_eq!(ViewPreset::default(), ViewPreset::Taku);
    }

    #[test]
    fn a_conversation_is_set_more_openly_than_the_table() {
        let table = metrics(ViewPreset::Taku, 16, 150);
        let talk = metrics(ViewPreset::Taidan, 16, 150);
        assert_eq!((table.line_height_px, talk.line_height_px), (24, 28));
        assert_eq!((table.turn_gap_px, talk.turn_gap_px), (0, 24));
        assert_eq!((table.divider_px, talk.divider_px), (1, 0));
    }

    #[test]
    fn a_row_grows_by_its_lines_and_by_the_gap_of_a_new_turn() {
        let talk = metrics(ViewPreset::Taidan, 20, 150);
        let look = |opens_turn| RowLook {
            label: LabelStyle::Strong,
            opens_turn,
        };
        assert_eq!(talk.row_height_px(1, look(false)), 34 + 12);
        assert_eq!(talk.row_height_px(0, look(false)), 34 + 12);
        assert_eq!(talk.row_height_px(3, look(true)), 3 * 34 + 12 + 30);
        let table = metrics(ViewPreset::Taku, 20, 150);
        assert_eq!(table.row_height_px(1, look(true)), 30 + 10 + 1);
    }

    #[test]
    fn every_change_of_preset_or_font_discards_cached_heights() {
        let font = |family: Option<&str>, size, line| {
            FontConfig::new(family.map(str::to_owned), size, line)
        };
        let keys = [
            (ViewPreset::Taku, font(None, 15, 160)),
            (ViewPreset::Standard, font(None, 15, 160)),
            (ViewPreset::Taidan, font(None, 15, 160)),
            (ViewPreset::Taku, font(Some("メイリオ"), 15, 160)),
            (ViewPreset::Taku, font(None, 16, 160)),
            (ViewPreset::Taku, font(None, 15, 161)),
        ]
        .map(|(preset, font)| LayoutMetrics::new(preset, &font).key);
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(keys.iter().position(|other| other == key), Some(index));
        }
        let again = LayoutMetrics::new(ViewPreset::Taku, &FontConfig::default());
        assert_eq!(again.key, keys[0]);
    }

    #[test]
    fn a_speaker_who_goes_on_is_shown_muted_or_omitted() {
        use LabelStyle::{Hidden, Muted, Strong};
        let labels = |above: Option<&RowSpeaker>, speaker: &RowSpeaker| {
            ViewPreset::ALL.map(|preset| RowLook::new(preset, above, speaker).label)
        };
        let one = RowSpeaker::Single(1);
        assert_eq!(labels(Some(&one), &one), [Strong, Muted, Hidden]);
        assert_eq!(labels(None, &one), [Strong; 3]);
        assert_eq!(labels(Some(&RowSpeaker::Single(2)), &one), [Strong; 3]);
        for unsure in [RowSpeaker::Unknown, RowSpeaker::Overlap(vec![1, 2])] {
            assert_eq!(labels(Some(&unsure), &unsure), [Strong; 3]);
        }
        let pending = RowSpeaker::Pending;
        assert_eq!(labels(Some(&pending), &pending), [Muted; 3]);
        assert_eq!(labels(None, &RowSpeaker::Plain), [Hidden; 3]);
    }

    #[test]
    fn a_turn_opens_under_another_speaker_and_not_at_the_top() {
        let opens = |above: Option<&RowSpeaker>, speaker| {
            RowLook::new(ViewPreset::Taidan, above, &speaker).opens_turn
        };
        let one = RowSpeaker::Single(1);
        assert!(!opens(None, RowSpeaker::Single(1)));
        assert!(!opens(Some(&one), RowSpeaker::Single(1)));
        assert!(opens(Some(&one), RowSpeaker::Single(2)));
        assert!(opens(Some(&one), RowSpeaker::Unknown));
        assert!(!opens(Some(&RowSpeaker::Plain), RowSpeaker::Plain));
    }

    #[test]
    fn the_table_shows_every_column_and_the_others_fewer() {
        let columns = |preset: ViewPreset| preset.style().columns;
        assert_eq!(columns(ViewPreset::Taku).len(), 5);
        assert!(!columns(ViewPreset::Standard).contains(&Column::RowNumber));
        for preset in ViewPreset::ALL {
            assert_eq!(columns(preset).last(), Some(&Column::Body), "{preset:?}");
        }
    }
}
