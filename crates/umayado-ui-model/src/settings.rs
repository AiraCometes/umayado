use std::collections::BTreeMap;

use crate::layout::{FontConfig, ViewPreset};
use crate::shortcuts::EditPlaybackKeys;
use crate::theme::{PaletteId, ThemeMode, ThemeSelection};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JkDirection {
    #[default]
    JUpKDown,
    JDownKUp,
}

impl JkDirection {
    #[must_use]
    pub const fn j_step(self) -> i32 {
        match self {
            Self::JUpKDown => -1,
            Self::JDownKUp => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Limit(u8);

impl Limit {
    pub const MIN: u8 = 1;
    pub const MAX: u8 = 8;

    #[must_use]
    pub fn new(value: u8) -> Option<Self> {
        (Self::MIN..=Self::MAX)
            .contains(&value)
            .then_some(Self(value))
    }

    #[must_use]
    pub fn parse(text: &str) -> Self {
        let bytes = text.as_bytes();
        if bytes.len() == 1 && (b'1'..=b'8').contains(&bytes[0]) {
            Self(bytes[0] - b'0')
        } else {
            Self::default()
        }
    }

    #[must_use]
    pub fn get(self) -> usize {
        usize::from(self.0)
    }

    #[must_use]
    pub fn step(self, by: i8) -> Self {
        let min = i16::from(Self::MIN);
        let max = i16::from(Self::MAX);
        let next = (i16::from(self.0) + i16::from(by)).clamp(min, max);
        Self(u8::try_from(next).unwrap_or(Self::MIN))
    }
}

impl Default for Limit {
    fn default() -> Self {
        Self(Self::MIN)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub job: JobSettings,
    pub view: ViewSettings,
    pub jk_direction: JkDirection,
    pub models_folder: Option<String>,
    pub sidebar: SidebarSettings,
    pub edit_keys: EditPlaybackKeys,
    pub check_updates_on_startup: bool,
    /// Unknown persisted `key=value` entries, kept so future keys survive a
    /// round trip through this version.
    pub extra: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            job: JobSettings::default(),
            view: ViewSettings::default(),
            jk_direction: JkDirection::default(),
            models_folder: None,
            sidebar: SidebarSettings::default(),
            edit_keys: EditPlaybackKeys::default(),
            check_updates_on_startup: true,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarSettings {
    pub width: Option<u16>,
    pub folded: bool,
}

impl SidebarSettings {
    pub const MIN_WIDTH: u16 = 220;
    pub const MAX_WIDTH: u16 = 460;

    #[must_use]
    pub fn width_px(&self) -> Option<f32> {
        self.width.map(f32::from)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewSettings {
    pub preset: ViewPreset,
    pub theme: ThemeSelection,
    pub font: FontConfig,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            preset: ViewPreset::Taku,
            theme: ThemeSelection::default(),
            font: FontConfig::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSettings {
    pub asr: Option<String>,
    pub vad: Option<String>,
    pub diarize: bool,
    pub diarizer: Option<String>,
    pub at_once: Limit,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self {
            asr: None,
            vad: None,
            diarize: true,
            diarizer: None,
            at_once: Limit::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledModels {
    pub asr: Vec<String>,
    pub vad: Vec<String>,
    pub diarizer: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Asr,
    Vad,
    Diarizer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunModels {
    pub asr: String,
    pub vad: String,
    pub diarization: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelPlan {
    Ready(RunModels),
    Missing(Slot),
}

impl JobSettings {
    /// The model a slot settles on: the remembered ID when it is installed,
    /// else the only installed one when there is exactly one, else `None`.
    #[must_use]
    pub fn settled<'a>(&self, slot: Slot, installed: &'a InstalledModels) -> Option<&'a str> {
        let (remembered, available) = match slot {
            Slot::Asr => (self.asr.as_deref(), &installed.asr),
            Slot::Vad => (self.vad.as_deref(), &installed.vad),
            Slot::Diarizer => (self.diarizer.as_deref(), &installed.diarizer),
        };
        if let Some(id) = remembered
            && let Some(found) = available.iter().find(|candidate| candidate.as_str() == id)
        {
            return Some(found.as_str());
        }
        match available.as_slice() {
            [only] => Some(only.as_str()),
            _ => None,
        }
    }

    /// Settles every slot against `installed` and says what to run, or the
    /// first slot missing a model. With no diarizer installed, diarization is
    /// effectively off; the remembered `diarize` and `diarizer` are untouched.
    #[must_use]
    pub fn settle(&self, installed: &InstalledModels) -> ModelPlan {
        let Some(asr) = self.settled(Slot::Asr, installed) else {
            return ModelPlan::Missing(Slot::Asr);
        };
        let Some(vad) = self.settled(Slot::Vad, installed) else {
            return ModelPlan::Missing(Slot::Vad);
        };
        let diarization = if self.diarize {
            match self.settled(Slot::Diarizer, installed) {
                Some(id) => Some(id.to_owned()),
                None if installed.diarizer.is_empty() => None,
                None => return ModelPlan::Missing(Slot::Diarizer),
            }
        } else {
            None
        };
        ModelPlan::Ready(RunModels {
            asr: asr.to_owned(),
            vad: vad.to_owned(),
            diarization,
        })
    }
}

impl Settings {
    /// One `key=value` per line, UTF-8. A value that is empty or contains a
    /// line break is left out so it reads back as that field's default.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut out = String::new();
        if let Some(asr) = &self.job.asr {
            push_line(&mut out, "asr", asr);
        }
        if let Some(vad) = &self.job.vad {
            push_line(&mut out, "vad", vad);
        }
        push_line(
            &mut out,
            "diarize",
            if self.job.diarize { "true" } else { "false" },
        );
        if let Some(diarizer) = &self.job.diarizer {
            push_line(&mut out, "diarizer", diarizer);
        }
        push_line(&mut out, "at_once", &self.job.at_once.get().to_string());
        push_line(&mut out, "preset", preset_word(self.view.preset));
        push_line(&mut out, "mode", mode_word(self.view.theme.mode));
        push_line(&mut out, "jk_direction", jk_word(self.jk_direction));
        push_line(&mut out, "palette", palette_word(self.view.theme.palette));
        if let Some(family) = self.view.font.body_family() {
            push_line(&mut out, "font_family", family);
        }
        push_line(&mut out, "font_size", &self.view.font.size_px().to_string());
        push_line(
            &mut out,
            "line_height",
            &self.view.font.line_height_percent().to_string(),
        );
        if let Some(folder) = &self.models_folder {
            push_line(&mut out, "models_folder", folder);
        }
        if let Some(width) = self.sidebar.width {
            push_line(&mut out, "sidebar_width", &width.to_string());
        }
        push_line(
            &mut out,
            "sidebar_folded",
            if self.sidebar.folded { "true" } else { "false" },
        );
        push_line(
            &mut out,
            "edit_key_toggle",
            &self.edit_keys.toggle().encode(),
        );
        push_line(
            &mut out,
            "edit_key_play_row_start",
            &self.edit_keys.play_row_start().encode(),
        );
        push_line(
            &mut out,
            "edit_key_skip_back",
            &self.edit_keys.skip_back().encode(),
        );
        push_line(
            &mut out,
            "edit_key_skip_forward",
            &self.edit_keys.skip_forward().encode(),
        );
        push_line(
            &mut out,
            "check_updates_on_startup",
            if self.check_updates_on_startup {
                "true"
            } else {
                "false"
            },
        );
        for (key, value) in &self.extra {
            if !is_known_key(key) && valid_key(key) {
                push_line(&mut out, key, value);
            }
        }
        out
    }

    /// Reads text written by [`Self::encode`]. Never fails: a missing or
    /// invalid value gives that field's default, and valid unknown keys are
    /// kept in [`Self::extra`].
    #[must_use]
    pub fn decode(text: &str) -> Self {
        let defaults = FontConfig::default();
        let mut settings = Self::default();
        let mut family: Option<String> = None;
        let mut size = defaults.size_px();
        let mut line_height = defaults.line_height_percent();
        let mut toggle = None;
        let mut play_row_start = None;
        let mut skip_back = None;
        let mut skip_forward = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key {
                "asr" => settings.job.asr = parse_value(value),
                "vad" => settings.job.vad = parse_value(value),
                "diarize" => settings.job.diarize = value != "false",
                "diarizer" => settings.job.diarizer = parse_value(value),
                "at_once" => settings.job.at_once = Limit::parse(value),
                "preset" => settings.view.preset = parse_preset(value),
                "mode" => settings.view.theme.mode = parse_mode(value),
                "jk_direction" => settings.jk_direction = parse_jk(value),
                "palette" => settings.view.theme.palette = parse_palette(value),
                "font_family" => family = parse_value(value),
                "font_size" => size = parse_size(value).unwrap_or(defaults.size_px()),
                "line_height" => {
                    line_height =
                        parse_line_height(value).unwrap_or(defaults.line_height_percent());
                }
                "models_folder" => settings.models_folder = parse_value(value),
                "sidebar_width" => {
                    settings.sidebar.width = value.parse::<u16>().ok().filter(|width| {
                        (SidebarSettings::MIN_WIDTH..=SidebarSettings::MAX_WIDTH).contains(width)
                    });
                }
                "sidebar_folded" => settings.sidebar.folded = value == "true",
                "edit_key_toggle" => toggle = parse_value(value),
                "edit_key_play_row_start" => play_row_start = parse_value(value),
                "edit_key_skip_back" => skip_back = parse_value(value),
                "edit_key_skip_forward" => skip_forward = parse_value(value),
                "check_updates_on_startup" => {
                    settings.check_updates_on_startup = value != "false";
                }
                _ => {
                    if valid_key(key) && valid_value(value) {
                        settings.extra.insert(key.to_owned(), value.to_owned());
                    }
                }
            }
        }
        settings.view.font = FontConfig::new(family, size, line_height);
        settings.edit_keys = EditPlaybackKeys::decode_fields([
            toggle.as_deref(),
            play_row_start.as_deref(),
            skip_back.as_deref(),
            skip_forward.as_deref(),
        ]);
        settings
    }
}

fn is_known_key(key: &str) -> bool {
    matches!(
        key,
        "asr"
            | "vad"
            | "diarize"
            | "diarizer"
            | "at_once"
            | "preset"
            | "mode"
            | "jk_direction"
            | "palette"
            | "font_family"
            | "font_size"
            | "line_height"
            | "models_folder"
            | "sidebar_width"
            | "sidebar_folded"
            | "edit_key_toggle"
            | "edit_key_play_row_start"
            | "edit_key_skip_back"
            | "edit_key_skip_forward"
            | "check_updates_on_startup"
    )
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && !key.chars().any(|ch| ch.is_control() || ch == '=')
}

fn valid_value(value: &str) -> bool {
    !value.is_empty() && !value.contains('\r') && !value.contains('\n')
}

fn push_line(out: &mut String, key: &str, value: &str) {
    if !valid_key(key) || !valid_value(value) {
        return;
    }
    out.push_str(key);
    out.push('=');
    out.push_str(value);
    out.push('\n');
}

fn parse_value(value: &str) -> Option<String> {
    if value.is_empty() || value.contains('\r') {
        None
    } else {
        Some(value.to_owned())
    }
}

fn preset_word(preset: ViewPreset) -> &'static str {
    match preset {
        ViewPreset::Taku => "taku",
        ViewPreset::Standard => "standard",
        ViewPreset::Taidan => "taidan",
    }
}

fn parse_preset(word: &str) -> ViewPreset {
    match word {
        "standard" => ViewPreset::Standard,
        "taidan" => ViewPreset::Taidan,
        _ => ViewPreset::Taku,
    }
}

fn mode_word(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::System => "system",
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    }
}

fn parse_mode(word: &str) -> ThemeMode {
    match word {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        _ => ThemeMode::System,
    }
}

fn jk_word(direction: JkDirection) -> &'static str {
    match direction {
        JkDirection::JUpKDown => "j-up",
        JkDirection::JDownKUp => "j-down",
    }
}

fn parse_jk(word: &str) -> JkDirection {
    match word {
        "j-down" => JkDirection::JDownKUp,
        _ => JkDirection::JUpKDown,
    }
}

fn palette_word(palette: PaletteId) -> &'static str {
    match palette {
        PaletteId::Standard => "standard",
        PaletteId::Catppuccin => "catppuccin",
        PaletteId::RosePine => "rosepine",
        PaletteId::Dracula => "dracula",
    }
}

fn parse_palette(word: &str) -> PaletteId {
    match word {
        "catppuccin" => PaletteId::Catppuccin,
        "rosepine" => PaletteId::RosePine,
        "dracula" => PaletteId::Dracula,
        _ => PaletteId::Standard,
    }
}

fn parse_size(value: &str) -> Option<u16> {
    value
        .parse::<u16>()
        .ok()
        .filter(|size| (FontConfig::MIN_SIZE_PX..=FontConfig::MAX_SIZE_PX).contains(size))
}

fn parse_line_height(value: &str) -> Option<u16> {
    value.parse::<u16>().ok().filter(|percent| {
        (FontConfig::MIN_LINE_HEIGHT_PERCENT..=FontConfig::MAX_LINE_HEIGHT_PERCENT)
            .contains(percent)
    })
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn a_short_text_gives_the_limit_only_when_it_is_one_digit_from_one_to_eight() {
        assert_eq!(Limit::parse("").get(), 1);
        let ch: char = kani::any();
        let mut buf = [0_u8; 4];
        let text = ch.encode_utf8(&mut buf);
        let expected = if ('1'..='8').contains(&ch) {
            usize::from((ch as u8) - b'0')
        } else {
            1
        };
        assert_eq!(Limit::parse(text).get(), expected);
        let raw: u8 = kani::any();
        assert_eq!(Limit::new(raw).is_some(), (1..=8).contains(&raw));
        if let Some(limit) = Limit::new(raw) {
            let stepped = limit.step(kani::any());
            assert!((1..=8).contains(&stepped.get()));
        }
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
