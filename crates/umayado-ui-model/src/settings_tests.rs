use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;
use crate::layout::ViewPreset;
use crate::shortcuts::{
    EditPlaybackAction, EditPlaybackKeys, EditShortcut, ShortcutKey, validate_edit_shortcut,
};
use crate::theme::{PaletteId, ThemeMode, ThemeSelection};

fn installed(asr: &[&str], vad: &[&str], diarizer: &[&str]) -> InstalledModels {
    let list = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    InstalledModels {
        asr: list(asr),
        vad: list(vad),
        diarizer: list(diarizer),
    }
}

fn ready(asr: &str, vad: &str, diarization: Option<&str>) -> ModelPlan {
    ModelPlan::Ready(RunModels {
        asr: asr.to_owned(),
        vad: vad.to_owned(),
        diarization: diarization.map(str::to_owned),
    })
}

fn clean_text() -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 1..16).prop_filter_map(
        "a value without a line break",
        |chars| {
            let value: String = chars.into_iter().collect();
            if value.is_empty() || value.contains('\n') || value.contains('\r') {
                None
            } else {
                Some(value)
            }
        },
    )
}

fn clean_key() -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 1..12).prop_filter_map(
        "an unknown key without control characters or =",
        |chars| {
            let key: String = chars.into_iter().collect();
            if valid_key(&key) && !is_known_key(&key) {
                Some(key)
            } else {
                None
            }
        },
    )
}

fn extra_entries() -> impl Strategy<Value = BTreeMap<String, String>> {
    proptest::collection::btree_map(clean_key(), clean_text(), 0..8)
}

const EDIT_KEY_TOKENS: &[&str] = &[
    "alt+p",
    "alt+up",
    "alt+left",
    "alt+right",
    "ctrl+p",
    "shift+enter",
    "f5",
    "ctrl+alt+p",
    "shift+f1",
    "ctrl+shift+enter",
];

fn edit_keys() -> impl Strategy<Value = EditPlaybackKeys> {
    proptest::array::uniform4(proptest::sample::select(EDIT_KEY_TOKENS.to_vec()))
        .prop_map(|slots| EditPlaybackKeys::decode_fields(slots.map(Some)))
}

fn settings() -> impl Strategy<Value = Settings> {
    let sidebar =
        (
            proptest::option::of(any::<u16>().prop_map(|width| {
                width.clamp(SidebarSettings::MIN_WIDTH, SidebarSettings::MAX_WIDTH)
            })),
            any::<bool>(),
        )
            .prop_map(|(width, folded)| SidebarSettings { width, folded });
    let font = (
        proptest::option::of(clean_text()),
        any::<u16>(),
        any::<u16>(),
    )
        .prop_map(|(family, size, line_height)| FontConfig::new(family, size, line_height));
    (
        proptest::option::of(clean_text()),
        proptest::option::of(clean_text()),
        any::<bool>(),
        proptest::option::of(clean_text()),
        (1_u8..=8).prop_map(|value| Limit::new(value).unwrap_or_default()),
        proptest::sample::select(ViewPreset::ALL.to_vec()),
        proptest::sample::select([ThemeMode::System, ThemeMode::Light, ThemeMode::Dark].to_vec()),
        proptest::sample::select(PaletteId::ALL.to_vec()),
        proptest::sample::select([JkDirection::JUpKDown, JkDirection::JDownKUp].to_vec()),
        font,
        proptest::option::of(clean_text()),
        (sidebar, edit_keys(), any::<bool>(), extra_entries()),
    )
        .prop_map(
            |(
                asr,
                vad,
                diarize,
                diarizer,
                at_once,
                preset,
                mode,
                palette,
                jk_direction,
                font,
                models_folder,
                (sidebar, edit_keys, check_updates_on_startup, extra),
            )| {
                Settings {
                    job: JobSettings {
                        asr,
                        vad,
                        diarize,
                        diarizer,
                        at_once,
                    },
                    view: ViewSettings {
                        preset,
                        theme: ThemeSelection { mode, palette },
                        font,
                    },
                    jk_direction,
                    models_folder,
                    sidebar,
                    edit_keys,
                    check_updates_on_startup,
                    extra,
                }
            },
        )
}

#[test]
fn defaults_are_taku_system_standard_and_diarize_on() {
    let settings = Settings::default();
    assert_eq!(settings.job.asr, None);
    assert_eq!(settings.job.vad, None);
    assert!(settings.job.diarize);
    assert_eq!(settings.job.diarizer, None);
    assert_eq!(settings.job.at_once.get(), 1);
    assert_eq!(settings.view.preset, ViewPreset::Taku);
    assert_eq!(settings.view.theme.mode, ThemeMode::System);
    assert_eq!(settings.view.theme.palette, PaletteId::Standard);
    assert_eq!(settings.jk_direction, JkDirection::JUpKDown);
    assert_eq!(settings.view.font.body_family(), None);
    assert_eq!(settings.view.font.size_px(), 15);
    assert_eq!(settings.view.font.line_height_percent(), 160);
    assert_eq!(settings.models_folder, None);
    assert_eq!(settings.sidebar, SidebarSettings::default());
    assert!(settings.check_updates_on_startup);
    assert!(settings.extra.is_empty());
    assert_eq!(Settings::decode(""), settings);
}

#[test]
fn check_updates_on_startup_round_trips_and_defaults_to_true() {
    assert!(Settings::decode("").check_updates_on_startup);
    assert!(!Settings::decode("check_updates_on_startup=false\n").check_updates_on_startup);
    assert!(Settings::decode("check_updates_on_startup=no\n").check_updates_on_startup);
    let off = Settings {
        check_updates_on_startup: false,
        ..Settings::default()
    };
    assert!(off.encode().contains("check_updates_on_startup=false\n"));
    assert_eq!(Settings::decode(&off.encode()), off);
    assert!(
        Settings::default()
            .encode()
            .contains("check_updates_on_startup=true\n")
    );
}

#[test]
fn unknown_keys_round_trip_and_known_or_malformed_entries_stay_out() {
    let decoded = Settings::decode(
        "future_key=first\nfuture_key=second\nwith=equals=inside\n\
         asr=model\n=empty key\nno equals\nbad\rkey=value\nempty_value=\n\
         control\x01key=value\nbad\rvalue\n",
    );
    assert_eq!(decoded.extra.len(), 2, "{:?}", decoded.extra);
    assert_eq!(
        decoded.extra.get("future_key").map(String::as_str),
        Some("second")
    );
    assert_eq!(
        decoded.extra.get("with").map(String::as_str),
        Some("equals=inside")
    );
    assert!(!decoded.extra.contains_key("asr"));
    let encoded = decoded.encode();
    assert!(encoded.contains("future_key=second\n"));
    assert!(encoded.contains("with=equals=inside\n"));
    assert_eq!(encoded.matches("future_key=").count(), 1);
    assert_eq!(Settings::decode(&encoded), decoded);

    let mut extra = BTreeMap::new();
    extra.insert("zeta".to_owned(), "last".to_owned());
    extra.insert("alpha".to_owned(), "first".to_owned());
    extra.insert("asr".to_owned(), "known".to_owned());
    extra.insert("bad=key".to_owned(), "value".to_owned());
    extra.insert("bad_value".to_owned(), "line\nbreak".to_owned());
    let settings = Settings {
        job: JobSettings {
            asr: Some("real".to_owned()),
            ..JobSettings::default()
        },
        check_updates_on_startup: true,
        extra,
        ..Settings::default()
    };
    let encoded = settings.encode();
    let alpha = encoded.find("alpha=first\n").expect("alpha key");
    let zeta = encoded.find("zeta=last\n").expect("zeta key");
    assert!(alpha < zeta, "unknown keys are not sorted: {encoded}");
    assert!(encoded.contains("asr=real\n"));
    assert_eq!(encoded.matches("asr=").count(), 1);
    assert!(!encoded.contains("bad=key="));
    assert!(!encoded.contains("line\nbreak"));
}

#[test]
fn every_option_word_reads_back_from_its_own_text() {
    let cases = [
        (ViewPreset::Taku, "taku"),
        (ViewPreset::Standard, "standard"),
        (ViewPreset::Taidan, "taidan"),
    ];
    for (preset, word) in cases {
        let mut settings = Settings::default();
        settings.view.preset = preset;
        assert!(Settings::decode(&format!("preset={word}\n")).view.preset == preset);
        assert!(settings.encode().contains(&format!("preset={word}\n")));
    }
    let modes = [
        (ThemeMode::System, "system"),
        (ThemeMode::Light, "light"),
        (ThemeMode::Dark, "dark"),
    ];
    for (mode, word) in modes {
        let mut settings = Settings::default();
        settings.view.theme.mode = mode;
        assert!(Settings::decode(&format!("mode={word}\n")).view.theme.mode == mode);
        assert!(settings.encode().contains(&format!("mode={word}\n")));
    }
    let palettes = [
        (PaletteId::Standard, "standard"),
        (PaletteId::Catppuccin, "catppuccin"),
        (PaletteId::RosePine, "rosepine"),
        (PaletteId::Dracula, "dracula"),
    ];
    for (palette, word) in palettes {
        let mut settings = Settings::default();
        settings.view.theme.palette = palette;
        assert!(
            Settings::decode(&format!("palette={word}\n"))
                .view
                .theme
                .palette
                == palette
        );
        assert!(settings.encode().contains(&format!("palette={word}\n")));
    }
    let directions = [
        (JkDirection::JUpKDown, "j-up"),
        (JkDirection::JDownKUp, "j-down"),
    ];
    for (direction, word) in directions {
        let settings = Settings {
            jk_direction: direction,
            ..Settings::default()
        };
        assert_eq!(
            Settings::decode(&format!("jk_direction={word}\n")).jk_direction,
            direction
        );
        assert!(
            settings
                .encode()
                .contains(&format!("jk_direction={word}\n"))
        );
    }
}

#[test]
fn jk_direction_gives_the_step_for_j_and_defaults_to_j_up() {
    assert_eq!(JkDirection::default(), JkDirection::JUpKDown);
    assert_eq!(JkDirection::JUpKDown.j_step(), -1);
    assert_eq!(JkDirection::JDownKUp.j_step(), 1);
}

#[test]
fn an_unknown_key_an_unknown_word_and_bad_values_give_defaults() {
    let decoded = Settings::decode(
        "unknown=value\nno equals sign\n=empty key\npreset=standard\ndiarize=false\n\
         mode=light\npalette=dracula\nfont_family=Yu Mincho\nfont_size=20\nline_height=180\n",
    );
    assert_eq!(decoded.view.preset, ViewPreset::Standard);
    assert!(!decoded.job.diarize);
    assert_eq!(decoded.view.theme.mode, ThemeMode::Light);
    assert_eq!(decoded.view.theme.palette, PaletteId::Dracula);
    assert_eq!(decoded.view.font.body_family(), Some("Yu Mincho"));
    assert_eq!(decoded.view.font.size_px(), 20);
    assert_eq!(decoded.view.font.line_height_percent(), 180);

    let bad = Settings::decode(
        "preset=標準\nmode=bright\npalette=unknown\njk_direction=sideways\ndiarize=yes\n\
         at_once=0\nfont_size=11\nline_height=201\nasr=\nvad=\ndiarizer=\nfont_family=\n",
    );
    assert_eq!(bad, Settings::default());
    for text in [
        "",
        "at_once=\n",
        "at_once=0\n",
        "at_once=9\n",
        "at_once=256\n",
        "at_once=2.0\n",
        "at_once=+2\n",
        "at_once=02\n",
        "at_once= 2\n",
        "at_once=二\n",
    ] {
        assert_eq!(Settings::decode(text).job.at_once.get(), 1, "{text:?}");
    }
    for value in 1..=8_u8 {
        let text = format!("at_once={value}\n");
        let decoded = Settings::decode(&text);
        assert_eq!(decoded.job.at_once.get(), usize::from(value), "{text:?}");
        let settings = Settings {
            job: JobSettings {
                at_once: Limit::new(value).expect("limit"),
                ..JobSettings::default()
            },
            ..Settings::default()
        };
        assert!(settings.encode().contains(&text));
        assert_eq!(Settings::decode(&settings.encode()), settings);
    }
    assert_eq!(
        Settings::decode("preset=taidan\n").jk_direction,
        JkDirection::JUpKDown
    );
    assert_eq!(
        Settings::decode("jk_direction=j-down\n").jk_direction,
        JkDirection::JDownKUp
    );

    for text in ["font_size=abc\n", "font_size=29\n", "font_size=0\n"] {
        assert_eq!(Settings::decode(text).view.font.size_px(), 15);
    }
    for text in [
        "line_height=abc\n",
        "line_height=119\n",
        "line_height=201\n",
    ] {
        assert_eq!(Settings::decode(text).view.font.line_height_percent(), 160);
    }
    assert_eq!(
        Settings::decode("preset=taidan\n").view.preset,
        ViewPreset::Taidan
    );
    assert_eq!(
        Settings::decode("mode=dark\n").view.theme.mode,
        ThemeMode::Dark
    );
    assert_eq!(
        Settings::decode("palette=rosepine\n").view.theme.palette,
        PaletteId::RosePine
    );
    assert!(Settings::decode("diarize=true\n").job.diarize);
    assert_eq!(
        Settings::decode("font_size=12\nline_height=200\n")
            .view
            .font
            .size_px(),
        12
    );
    assert_eq!(
        Settings::decode("font_size=28\nline_height=120\n")
            .view
            .font
            .line_height_percent(),
        120
    );
}

#[test]
fn a_value_is_split_at_the_first_equals_sign() {
    let decoded = Settings::decode("asr=team/model@v1:Q8_0=a=b\nvad=detector\nfont_family=A=B\n");
    assert_eq!(decoded.job.asr.as_deref(), Some("team/model@v1:Q8_0=a=b"));
    assert_eq!(decoded.job.vad.as_deref(), Some("detector"));
    assert_eq!(decoded.view.font.body_family(), Some("A=B"));
}

#[test]
fn empty_values_are_not_written_and_read_as_missing() {
    let settings = Settings {
        job: JobSettings {
            asr: Some(String::new()),
            vad: None,
            diarize: true,
            diarizer: Some(String::new()),
            at_once: Limit::default(),
        },
        view: ViewSettings::default(),
        jk_direction: JkDirection::default(),
        models_folder: Some(String::new()),
        sidebar: SidebarSettings::default(),
        edit_keys: EditPlaybackKeys::default(),
        check_updates_on_startup: true,
        extra: BTreeMap::new(),
    };
    let encoded = settings.encode();
    assert!(!encoded.contains("asr="));
    assert!(!encoded.contains("diarizer="));
    assert!(!encoded.contains("models_folder="));
    let decoded = Settings::decode(&encoded);
    assert_eq!(decoded.job.asr, None);
    assert_eq!(decoded.job.diarizer, None);
    assert_eq!(decoded.models_folder, None);
}

#[test]
fn a_models_folder_round_trips_and_bad_values_are_dropped() {
    let settings = Settings {
        models_folder: Some("D:\\models\\gguf".to_owned()),
        ..Settings::default()
    };
    let encoded = settings.encode();
    assert!(encoded.contains("models_folder=D:\\models\\gguf\n"));
    assert_eq!(
        Settings::decode(&encoded).models_folder.as_deref(),
        Some("D:\\models\\gguf")
    );
    assert_eq!(
        Settings::decode("models_folder=a=b\n")
            .models_folder
            .as_deref(),
        Some("a=b")
    );
    for text in [
        "models_folder=\n",
        "models_folder=bad\rvalue\n",
        "models_folder=bad\rcarriage\r\n",
    ] {
        assert_eq!(Settings::decode(text).models_folder, None, "{text:?}");
    }
}

#[test]
fn windows_line_endings_and_a_lone_carriage_return_are_handled() {
    let decoded = Settings::decode("asr=model\r\npreset=taidan\r\nvad=a\rb\r\n");
    assert_eq!(decoded.job.asr.as_deref(), Some("model"));
    assert_eq!(decoded.view.preset, ViewPreset::Taidan);
    assert_eq!(
        decoded.job.vad, None,
        "a value with a carriage return is invalid"
    );
}

#[test]
fn values_with_a_line_break_are_not_written() {
    let settings = Settings {
        job: JobSettings {
            asr: Some("line\nbreak".to_owned()),
            vad: Some("vad".to_owned()),
            diarize: false,
            diarizer: Some("carriage\rreturn".to_owned()),
            at_once: Limit::default(),
        },
        view: ViewSettings {
            preset: ViewPreset::Taidan,
            theme: ThemeSelection::default(),
            font: FontConfig::new(Some("Fam\nily".to_owned()), 18, 170),
        },
        jk_direction: JkDirection::default(),
        models_folder: Some("folder\nbreak".to_owned()),
        sidebar: SidebarSettings::default(),
        edit_keys: EditPlaybackKeys::default(),
        check_updates_on_startup: true,
        extra: BTreeMap::new(),
    };
    let encoded = settings.encode();
    assert!(!encoded.contains("break"));
    assert!(!encoded.contains("return"));
    assert!(!encoded.contains("Fam"));
    assert!(encoded.contains("vad=vad\n"));
    assert!(encoded.contains("diarize=false\n"));
    assert!(encoded.contains("preset=taidan\n"));
    assert!(encoded.contains("font_size=18\n"));
    let decoded = Settings::decode(&encoded);
    assert_eq!(decoded.job.asr, None);
    assert_eq!(decoded.job.vad.as_deref(), Some("vad"));
    assert!(!decoded.job.diarize);
    assert_eq!(decoded.job.diarizer, None);
    assert_eq!(decoded.view.preset, ViewPreset::Taidan);
    assert_eq!(decoded.view.font.body_family(), None);
    assert_eq!(decoded.models_folder, None);
}

#[test]
fn a_diarizer_survives_an_off_and_on_round_trip() {
    let job = JobSettings {
        asr: Some("asr".to_owned()),
        vad: Some("vad".to_owned()),
        diarize: false,
        diarizer: Some("speaker-model".to_owned()),
        at_once: Limit::default(),
    };
    let settings = Settings {
        job: job.clone(),
        view: ViewSettings::default(),
        jk_direction: JkDirection::default(),
        models_folder: None,
        sidebar: SidebarSettings::default(),
        edit_keys: EditPlaybackKeys::default(),
        check_updates_on_startup: true,
        extra: BTreeMap::new(),
    };
    let encoded = settings.encode();
    assert!(encoded.contains("diarize=false\n"));
    assert!(encoded.contains("diarizer=speaker-model\n"));
    let mut restored = Settings::decode(&encoded).job;
    assert_eq!(restored, job);
    restored.diarize = true;
    let installed = installed(&["asr"], &["vad"], &["speaker-model"]);
    assert_eq!(
        restored.settle(&installed),
        ready("asr", "vad", Some("speaker-model"))
    );
}

#[test]
fn a_remembered_model_stays_when_it_is_installed() {
    let job = JobSettings {
        asr: Some("b".to_owned()),
        vad: Some("v".to_owned()),
        diarize: true,
        diarizer: Some("d2".to_owned()),
        at_once: Limit::default(),
    };
    let installed = installed(&["a", "b", "c"], &["v", "w"], &["d1", "d2"]);
    assert_eq!(job.settled(Slot::Asr, &installed), Some("b"));
    assert_eq!(job.settled(Slot::Vad, &installed), Some("v"));
    assert_eq!(job.settled(Slot::Diarizer, &installed), Some("d2"));
    assert_eq!(job.settle(&installed), ready("b", "v", Some("d2")));
}

#[test]
fn without_a_remembered_model_only_a_single_installed_one_is_taken() {
    let job = JobSettings::default();
    let one = installed(&["only-asr"], &["only-vad"], &["only-diarizer"]);
    assert_eq!(
        job.settle(&one),
        ready("only-asr", "only-vad", Some("only-diarizer"))
    );
    let many = installed(&["a", "b"], &["v", "w"], &["d1", "d2"]);
    assert_eq!(job.settle(&many), ModelPlan::Missing(Slot::Asr));
    let many_vad = installed(&["only-asr"], &["v", "w"], &["only-diarizer"]);
    assert_eq!(job.settle(&many_vad), ModelPlan::Missing(Slot::Vad));
    let stale = JobSettings {
        asr: Some("gone".to_owned()),
        vad: Some("gone".to_owned()),
        diarize: true,
        diarizer: Some("gone".to_owned()),
        at_once: Limit::default(),
    };
    assert_eq!(stale.settle(&many), ModelPlan::Missing(Slot::Asr));
    assert_eq!(stale.settle(&many_vad), ModelPlan::Missing(Slot::Vad));
}

#[test]
fn missing_slots_are_reported_in_order_and_missing_models_are_none() {
    let job = JobSettings::default();
    let empty = InstalledModels::default();
    assert_eq!(job.settle(&empty), ModelPlan::Missing(Slot::Asr));
    let only_vad = installed(&[], &["v"], &["d"]);
    assert_eq!(job.settle(&only_vad), ModelPlan::Missing(Slot::Asr));
    let only_asr = installed(&["a"], &[], &["d"]);
    assert_eq!(job.settle(&only_asr), ModelPlan::Missing(Slot::Vad));
    let asr_vad_many_diar = installed(&["a"], &["v"], &["d1", "d2"]);
    assert_eq!(
        job.settle(&asr_vad_many_diar),
        ModelPlan::Missing(Slot::Diarizer)
    );
    assert_eq!(job.settled(Slot::Asr, &empty), None);
    assert_eq!(job.settled(Slot::Vad, &empty), None);
    assert_eq!(job.settled(Slot::Diarizer, &empty), None);
}

#[test]
fn diarization_is_off_when_turned_off_or_when_no_diarizer_is_installed() {
    let off = JobSettings {
        diarize: false,
        diarizer: Some("d".to_owned()),
        ..JobSettings::default()
    };
    let one = installed(&["a"], &["v"], &["d"]);
    assert_eq!(off.settle(&one), ready("a", "v", None));
    assert_eq!(off.settled(Slot::Diarizer, &one), Some("d"));

    let on = JobSettings::default();
    let none = installed(&["a"], &["v"], &[]);
    assert_eq!(on.settle(&none), ready("a", "v", None));
    assert!(on.diarize, "settling leaves the remembered choice alone");
    assert_eq!(on.settled(Slot::Diarizer, &none), None);

    let many = installed(&["a"], &["v"], &["d1", "d2"]);
    assert_eq!(on.settle(&many), ModelPlan::Missing(Slot::Diarizer));
}

#[test]
fn sidebar_width_and_folded_round_trip_and_bad_values_give_defaults() {
    let settings = Settings {
        sidebar: SidebarSettings {
            width: Some(347),
            folded: true,
        },
        ..Settings::default()
    };
    let encoded = settings.encode();
    assert!(encoded.contains("sidebar_width=347\n"));
    assert!(encoded.contains("sidebar_folded=true\n"));
    assert_eq!(Settings::decode(&encoded).sidebar, settings.sidebar);
    assert!(!Settings::decode("").sidebar.folded);
    assert_eq!(Settings::decode("").sidebar.width, None);
    for text in [
        "sidebar_width=219\n",
        "sidebar_width=461\n",
        "sidebar_width=abc\n",
        "sidebar_folded=yes\n",
    ] {
        let decoded = Settings::decode(text);
        assert_eq!(decoded.sidebar.width, None, "{text:?}");
        assert!(!decoded.sidebar.folded, "{text:?}");
    }
}

#[test]
fn edit_keys_round_trip_and_bad_values_are_normalized() {
    let settings = Settings {
        edit_keys: EditPlaybackKeys::default()
            .set(
                EditPlaybackAction::Toggle,
                EditShortcut::ctrl(ShortcutKey::Letter('P')),
            )
            .unwrap()
            .set(
                EditPlaybackAction::PlayRowStart,
                EditShortcut::shift(ShortcutKey::Enter),
            )
            .unwrap(),
        ..Settings::default()
    };
    let encoded = settings.encode();
    assert!(encoded.contains("edit_key_toggle=ctrl+p\n"));
    assert!(encoded.contains("edit_key_play_row_start=shift+enter\n"));
    assert!(encoded.contains("edit_key_skip_back=alt+left\n"));
    assert!(encoded.contains("edit_key_skip_forward=alt+right\n"));
    assert_eq!(Settings::decode(&encoded), settings);
    assert_eq!(
        Settings::decode("edit_key_play_row_start=shift+enter\n").edit_keys,
        EditPlaybackKeys::default()
            .set(
                EditPlaybackAction::PlayRowStart,
                EditShortcut::shift(ShortcutKey::Enter)
            )
            .unwrap()
    );
    assert_eq!(
        Settings::decode(
            "edit_key_toggle=p\nedit_key_play_row_start=ctrl+a\n\
             edit_key_skip_back=alt+left\nedit_key_skip_forward=alt+right\n"
        )
        .edit_keys,
        EditPlaybackKeys::default()
    );
    assert_eq!(
        Settings::decode(
            "edit_key_toggle=alt+p\nedit_key_play_row_start=alt+p\n\
             edit_key_skip_back=alt+left\nedit_key_skip_forward=alt+right\n"
        )
        .edit_keys,
        EditPlaybackKeys::default()
    );
    for text in [
        "edit_key_toggle=\n",
        "edit_key_toggle=ctrl+\n",
        "edit_key_toggle=ctrl+ctrl+p\n",
        "edit_key_toggle=shift+ctrl+p\n",
        "edit_key_play_row_start=f13\n",
    ] {
        assert_eq!(
            Settings::decode(text).edit_keys,
            EditPlaybackKeys::default(),
            "{text:?}"
        );
    }
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn written_settings_read_back(settings in settings()) {
        prop_assert_eq!(Settings::decode(&settings.encode()), settings);
    }

    #[test]
    fn any_text_reads_as_a_limit_and_only_plain_digits_change_it(text in any::<String>()) {
        let limit = Limit::parse(&text);
        prop_assert!((1..=8).contains(&limit.get()));
        let plain = text.len() == 1 && text.as_bytes()[0].is_ascii_digit();
        if !plain || text == "0" || text == "9" {
            prop_assert_eq!(limit.get(), 1, "{:?}", text);
        } else {
            prop_assert_eq!(limit.get(), usize::from(text.as_bytes()[0] - b'0'));
        }
        prop_assert_eq!(limit.step(1).get(), (limit.get() + 1).min(8));
        prop_assert_eq!(limit.step(-1).get(), limit.get().saturating_sub(1).max(1));
        prop_assert_eq!(limit.step(i8::MAX).get(), 8);
        prop_assert_eq!(limit.step(i8::MIN).get(), 1);
    }

    #[test]
    fn garbage_reads_as_usable_settings(text in proptest::collection::vec(any::<char>(), 0..80).prop_map(|chars| chars.into_iter().collect::<String>())) {
        let decoded = Settings::decode(&text);
        prop_assert!((1..=8).contains(&decoded.job.at_once.get()));
        prop_assert!(decoded.view.font.size_px() >= FontConfig::MIN_SIZE_PX);
        prop_assert!(decoded.view.font.size_px() <= FontConfig::MAX_SIZE_PX);
        prop_assert!(decoded.view.font.line_height_percent() >= FontConfig::MIN_LINE_HEIGHT_PERCENT);
        prop_assert!(decoded.view.font.line_height_percent() <= FontConfig::MAX_LINE_HEIGHT_PERCENT);
        let one = installed(&["a"], &["v"], &["d"]);
        prop_assert!(matches!(decoded.job.settle(&one), ModelPlan::Ready(_)));
        let keys = EditPlaybackAction::ALL.map(|action| decoded.edit_keys.get(action));
        for shortcut in keys {
            prop_assert!(validate_edit_shortcut(shortcut).is_ok());
        }
        for index in 0..keys.len() {
            for other in index + 1..keys.len() {
                prop_assert_ne!(keys[index], keys[other]);
            }
        }
        prop_assert_eq!(Settings::decode(&decoded.encode()), decoded);
    }
}
