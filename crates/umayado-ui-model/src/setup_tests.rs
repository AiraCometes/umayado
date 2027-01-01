use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use proptest::prelude::*;

use super::*;
use crate::protocol::{ModelChoice, ModelSelection};
use crate::session::{LabelId, Session, SessionStatus};
use crate::settings::RunModels;

fn path(name: &str) -> JobPath {
    JobPath::from(name.to_owned())
}

fn models() -> ModelSelection {
    ModelSelection {
        asr: ModelChoice::File(path("asr.gguf")),
        vad: ModelChoice::File(path("vad.gguf")),
        diarization: None,
    }
}

fn spec() -> JobSpec {
    JobSpec {
        input: path("会議.wav"),
        output: path("会議.txt"),
        models: models(),
        threads: NonZeroU32::MIN,
        journal: crate::protocol::JournalPlace::BesideOutput,
        vocabulary: crate::vocabulary::Vocabulary::new(),
    }
}

#[cfg(windows)]
fn non_unicode_path() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(&[0xd800, 0x2e]).into()
}

#[cfg(unix)]
fn non_unicode_path() -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(vec![0xff]).into()
}

fn bounded_taken(contains: impl Fn(&Path) -> bool) -> impl Fn(&Path) -> bool {
    let calls = std::cell::Cell::new(0_usize);
    move |path| {
        let count = calls.get() + 1;
        calls.set(count);
        assert!(count < 100, "the search never stopped");
        contains(path)
    }
}

#[test]
fn output_names_are_trimmed_and_joined_under_the_folder() {
    let dir = Path::new("保存先");
    assert_eq!(
        compose_output_path(dir, "会議.txt"),
        Ok(dir.join("会議.txt"))
    );
    assert_eq!(
        compose_output_path(dir, "  会議.txt"),
        Ok(dir.join("会議.txt"))
    );
    assert_eq!(
        compose_output_path(dir, "\u{3000}会議.txt"),
        Ok(dir.join("会議.txt"))
    );
    assert_eq!(
        compose_output_path(dir, "a b(1).txt"),
        Ok(dir.join("a b(1).txt"))
    );
    assert_eq!(compose_output_path(dir, ".hidden"), Ok(dir.join(".hidden")));
    for name in [
        "console.txt",
        "com0.txt",
        "com10.txt",
        "lpt0.txt",
        "lpt10.txt",
        "aux_notes.txt",
        "prn2.txt",
        "COM¹0.txt",
    ] {
        assert_eq!(
            compose_output_path(dir, name),
            Ok(dir.join(name)),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_empty_or_reserved_words_are_refused() {
    let dir = Path::new("出力");
    for name in ["", "   "] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::Empty),
            "{name:?}"
        );
    }
    for name in [".", "..", " . ", " .. "] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::ReservedName),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_reserved_windows_device_names_are_refused() {
    let dir = Path::new("出力");
    let mut reserved: Vec<String> = [
        "CON",
        "con",
        "Con.txt",
        "PRN",
        "prn.log",
        "AUX",
        "aux.txt",
        "NUL",
        "nul.txt",
        "CoM¹.log",
        "com²",
        "COM³.txt",
        "lpt³",
        "LPT¹.txt",
        "LPT²",
        "CON .txt",
        "nul .log",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for digit in 1..=9 {
        reserved.push(format!("COM{digit}"));
        reserved.push(format!("com{digit}.txt"));
        reserved.push(format!("LPT{digit}"));
        reserved.push(format!("lpt{digit}.log"));
    }
    for name in &reserved {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::ReservedName),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_path_separators_or_windows_forbidden_characters_are_refused() {
    let dir = Path::new("出力");
    for name in [
        "a/b.txt",
        "a\\b.txt",
        "/",
        "\\",
        "a\0b",
        "a<b",
        "a>b",
        "a:b",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "a\tb.txt",
        "\tfoo.txt",
        "a\nb.txt",
        "a\rb.txt",
        "\u{001F}",
        "a\u{001F}b",
    ] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::ForbiddenChar),
            "{name:?}"
        );
    }
}

#[test]
fn output_names_with_a_trailing_dot_or_space_are_refused() {
    let dir = Path::new("出力");
    for name in [
        "foo.",
        "foo. ",
        "foo .",
        "...",
        "foo ",
        " foo ",
        "foo.\u{3000}",
        "\u{3000}foo ",
    ] {
        assert_eq!(
            compose_output_path(dir, name),
            Err(OutputNameError::TrailingDot),
            "{name:?}"
        );
    }
}

#[test]
fn output_name_errors_explain_themselves_in_japanese() {
    assert_eq!(
        OutputNameError::Empty.japanese(),
        "出力ファイル名を入力してください。"
    );
    assert_eq!(
        OutputNameError::ReservedName.japanese(),
        "出力ファイル名に \".\" や \"..\"、Windows の予約名は使用できません。"
    );
    assert_eq!(
        OutputNameError::ForbiddenChar.japanese(),
        "ファイル名に使用できない文字が含まれています。"
    );
    assert_eq!(
        OutputNameError::TrailingDot.japanese(),
        "ファイル名の末尾にピリオド（.）や空白は使用できません。"
    );
}

#[test]
fn output_names_longer_than_250_utf16_units_are_refused() {
    let dir = Path::new("保存先");
    let at_limit = format!("{}.txt", "a".repeat(246));
    assert_eq!(at_limit.encode_utf16().count(), 250);
    assert_eq!(compose_output_path(dir, &at_limit), Ok(dir.join(&at_limit)));

    let over_limit = format!("{}.txt", "a".repeat(247));
    assert_eq!(over_limit.encode_utf16().count(), 251);
    assert_eq!(
        compose_output_path(dir, &over_limit),
        Err(OutputNameError::TooLong)
    );

    let win_sidecar_overflow = format!("{}.txt", "a".repeat(248));
    assert_eq!(win_sidecar_overflow.encode_utf16().count(), 252);
    assert_eq!(
        compose_output_path(dir, &win_sidecar_overflow),
        Err(OutputNameError::TooLong)
    );
    assert!(!OutputNameError::TooLong.japanese().is_empty());

    let surrogate_at_limit = format!("{}.txt", "\u{1F600}".repeat(123));
    assert_eq!(surrogate_at_limit.encode_utf16().count(), 250);
    assert_eq!(
        compose_output_path(dir, &surrogate_at_limit),
        Ok(dir.join(&surrogate_at_limit))
    );
    let surrogate_over = format!("{}a.txt", "\u{1F600}".repeat(123));
    assert_eq!(surrogate_over.encode_utf16().count(), 251);
    assert_eq!(
        compose_output_path(dir, &surrogate_over),
        Err(OutputNameError::TooLong)
    );
}

#[test]
fn a_new_input_resets_the_output_to_its_default() {
    let mut draft = Draft::new();
    assert_eq!(draft.output(), None);
    assert!(draft.drop_files(vec![PathBuf::from("会議.wav")]));
    assert_eq!(draft.output(), Some(&path("会議.txt")));
    draft.set_output(PathBuf::from("別名.txt"));
    assert_eq!(draft.output(), Some(&path("別名.txt")));
    assert_eq!(draft.input(), Some(&path("会議.wav")));
    assert!(draft.choose(PathBuf::from("次.m4a")));
    assert_eq!(draft.input(), Some(&path("次.m4a")));
    assert_eq!(draft.output(), Some(&path("次.txt")));
}

#[test]
fn setting_the_output_without_an_input_changes_nothing() {
    let mut draft = Draft::new();
    draft.set_output(PathBuf::from("別名.txt"));
    assert_eq!(draft.output(), None);
    assert_eq!(draft.problem(), None);
}

#[test]
fn setting_the_output_clears_output_notices_and_leaves_other_notices() {
    let mut draft = Draft::new();
    draft.drop_files(vec![PathBuf::from("会議.wav")]);
    draft.drop_files(vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")]);
    assert_eq!(draft.problem(), Some(Problem::ManyFiles));
    draft.set_output(PathBuf::from("別名.txt"));
    assert_eq!(draft.problem(), Some(Problem::ManyFiles));
    assert_eq!(draft.output(), Some(&path("別名.txt")));

    let mut no_input = Draft {
        chosen: Some(ChosenPaths {
            input: path("会議.wav"),
            output: path("会議.txt"),
        }),
        redo: None,
        problem: Some(Problem::NoInput),
    };
    no_input.set_output(PathBuf::from("別名.txt"));
    assert_eq!(no_input.problem(), None);
}

#[cfg(any(windows, unix))]
#[test]
fn setting_the_output_to_a_non_unicode_path_is_refused_until_a_valid_one_is_set() {
    let mut draft = Draft::new();
    draft.drop_files(vec![PathBuf::from("会議.wav")]);
    draft.set_output(non_unicode_path());
    assert_eq!(draft.problem(), Some(Problem::PathNotUnicode));
    assert_eq!(draft.output(), Some(&path("会議.txt")));
    assert_eq!(draft.input(), Some(&path("会議.wav")));
    draft.set_output(PathBuf::from("別名.txt"));
    assert_eq!(draft.problem(), None);
    assert_eq!(draft.output(), Some(&path("別名.txt")));
}

#[test]
fn many_files_at_once_are_refused_and_the_choice_stays() {
    let mut draft = Draft::new();
    draft.drop_files(vec![PathBuf::from("会議.wav")]);
    draft.drop_files(vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")]);
    assert_eq!(draft.problem(), Some(Problem::ManyFiles));
    assert_eq!(draft.input(), Some(&path("会議.wav")));
    let before = draft.clone();
    assert!(!draft.drop_files(Vec::new()));
    assert_eq!(draft, before);
}

#[cfg(any(windows, unix))]
#[test]
fn a_name_that_unicode_cannot_spell_is_refused() {
    let mut draft = Draft::new();
    assert!(!draft.choose(non_unicode_path()));
    assert_eq!(draft.problem(), Some(Problem::PathNotUnicode));
    assert_eq!(draft.input(), None);
    assert_eq!(draft.output(), None);
}

#[test]
fn a_draft_copies_a_failed_job_and_keeps_its_redo_session() {
    let redo = SessionId::parse("0123456789abcdef0123456789abcdef").unwrap();
    let draft = Draft::from_job(&spec(), Some(redo.clone()));
    assert_eq!(draft.input(), Some(&path("会議.wav")));
    assert_eq!(draft.output(), Some(&path("会議.txt")));
    assert_eq!(draft.redo(), Some(&redo));
    assert_eq!(draft.problem(), None);
}

#[test]
fn problems_explain_themselves_in_japanese() {
    for (problem, expected) in [
        (Problem::ManyFiles, "ファイルは 1 つずつ指定してください。"),
        (
            Problem::PathNotUnicode,
            "ファイル名に使用できない文字が含まれています。名前を変更してからもう一度指定してください。",
        ),
        (Problem::NoInput, "音声ファイルを指定してください。"),
        (Problem::NoModels, "モデルを選んでください。"),
    ] {
        assert_eq!(problem.japanese(), expected);
    }
}

#[test]
fn setting_and_clearing_the_redo_session_is_remembered() {
    let mut draft = Draft::new();
    let redo = SessionId::parse("0123456789abcdef0123456789abcdef").unwrap();
    assert_eq!(draft.redo(), None);
    draft.set_redo(Some(redo.clone()));
    assert_eq!(draft.redo(), Some(&redo));
    draft.set_redo(None);
    assert_eq!(draft.redo(), None);
    assert!(!draft.drop_files(vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")]));
    assert_eq!(draft.problem(), Some(Problem::ManyFiles));
    draft.dismiss();
    assert_eq!(draft.problem(), None);
}

#[test]
fn a_job_spec_comes_from_the_saved_session_and_its_journal() {
    let session = Session::new(
        "保存.wav",
        "保存.txt",
        models(),
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        0,
    );
    assert_eq!(
        session.status,
        SessionStatus::Interrupted {
            reached: umayado_core::SamplePos::ZERO,
            settled: umayado_core::SamplePos::ZERO,
        }
    );
    let journal = path("records/saved/recognition.rsm");
    let four = NonZeroU32::new(4).unwrap();
    assert_eq!(
        job_spec(&session, journal.clone(), four),
        JobSpec {
            input: path("保存.wav"),
            output: path("保存.txt"),
            models: models(),
            threads: four,
            journal: JournalPlace::KeptUnpublished(journal),
            vocabulary: crate::vocabulary::Vocabulary::new(),
        }
    );
}

#[test]
fn free_session_names_number_taken_names_and_reuse_gaps() {
    let free =
        |wanted: &str, taken: &[&str]| free_session_name(wanted, |name| taken.contains(&name));
    assert_eq!(free("会議", &[]), "会議");
    assert_eq!(free("会議", &["会議 (2)"]), "会議");
    assert_eq!(free("会議", &["会議", "会議 (3)"]), "会議 (2)");
    assert_eq!(free("会議 (2)", &["会議", "会議 (2)"]), "会議 (3)");
    assert_eq!(free("第1.5回", &["第1.5回"]), "第1.5回 (2)");
}

#[test]
fn session_names_that_only_look_numbered_keep_their_text() {
    let free =
        |wanted: &str, taken: &[&str]| free_session_name(wanted, |name| taken.contains(&name));
    assert_eq!(free("会議 (x)", &["会議 (x)"]), "会議 (x) (2)");
    assert_eq!(free("会議 (2x)", &["会議 (2x)"]), "会議 (2x) (2)");
    assert_eq!(free("会議 (2", &["会議 (2"]), "会議 (2 (2)");
    assert_eq!(free("会議 ()", &["会議 ()"]), "会議 () (2)");
    assert_eq!(free(" (2)", &[" (2)"]), " (2) (2)");
    assert_eq!(free("会議 (0)", &["会議 (0)"]), "会議 (0) (2)");
    assert_eq!(free("会議 (1)", &["会議 (1)"]), "会議 (1) (2)");
}

#[test]
fn free_output_names_number_taken_names_and_reuse_gaps() {
    let dir = Path::new("保存先");
    let wanted = dir.join("会議.txt");
    assert_eq!(free_output_name(&wanted, |_| false), wanted);

    let taken: BTreeSet<PathBuf> = [
        wanted.clone(),
        dir.join("会議 (2).txt"),
        dir.join("会議 (4).txt"),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        free_output_name(&wanted, bounded_taken(|path| taken.contains(path))),
        dir.join("会議 (3).txt")
    );

    let numbered = dir.join("会議 (2).txt");
    let taken: BTreeSet<PathBuf> = [numbered.clone(), dir.join("会議 (3).txt")]
        .into_iter()
        .collect();
    assert_eq!(
        free_output_name(&numbered, bounded_taken(|path| taken.contains(path))),
        dir.join("会議 (4).txt")
    );

    let later = dir.join("会議 (5).txt");
    let taken: BTreeSet<PathBuf> = [later.clone()].into_iter().collect();
    assert_eq!(
        free_output_name(&later, bounded_taken(|path| taken.contains(path))),
        dir.join("会議 (2).txt")
    );
}

#[test]
fn free_output_name_shortens_the_stem_never_the_number_at_the_limit() {
    let dir = Path::new("保存先");
    let wanted = dir.join(format!("{}.txt", "a".repeat(246)));
    assert_eq!(
        compose_output_path(
            dir,
            wanted.file_name().and_then(|name| name.to_str()).unwrap()
        ),
        Ok(wanted.clone())
    );
    let taken = wanted.clone();
    let result = free_output_name(&wanted, bounded_taken(|path| path == taken));
    let name = result.file_name().and_then(|name| name.to_str()).unwrap();
    assert_eq!(name.encode_utf16().count(), 250);
    assert!(name.ends_with(" (2).txt"));
    assert_eq!(compose_output_path(dir, name), Ok(result.clone()));
    assert_eq!(result.parent(), wanted.parent());
}

#[test]
fn free_output_name_stops_at_the_first_free_name() {
    let wanted = Path::new("保存先").join("会議.txt");
    let result = free_output_name(&wanted, bounded_taken(|path| path == wanted));
    assert_eq!(result, Path::new("保存先").join("会議 (2).txt"));
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn free_output_name_is_free_valid_and_keeps_folder_and_extension(
        stem in proptest::collection::vec(proptest::char::range('a', 'z'), 1..16)
            .prop_map(|chars| chars.into_iter().collect::<String>())
            .prop_filter("unreserved device name", |stem| !is_reserved_device_name(stem)),
        extension in prop_oneof![Just("txt"), Just("log"), Just("md")],
        wanted_taken in any::<bool>(),
        blocked in proptest::collection::vec(2_u64..=7, 0..6),
    ) {
        let dir = Path::new("保存先");
        let wanted = dir.join(format!("{stem}.{extension}"));
        let mut taken: BTreeSet<PathBuf> = BTreeSet::new();
        if wanted_taken {
            taken.insert(wanted.clone());
            for number in &blocked {
                taken.insert(dir.join(format!("{stem} ({number}).{extension}")));
            }
        }
        let result = free_output_name(&wanted, bounded_taken(|path| taken.contains(path)));
        prop_assert!(!taken.contains(&result));
        prop_assert_eq!(result.parent(), wanted.parent());
        prop_assert_eq!(result.extension(), wanted.extension());
        let name = result.file_name().and_then(|name| name.to_str()).unwrap();
        prop_assert_eq!(compose_output_path(dir, name), Ok(result.clone()));
        if !wanted_taken {
            prop_assert_eq!(result, wanted);
        } else {
            let mut number = 2_u64;
            while blocked.contains(&number) {
                number += 1;
            }
            prop_assert_eq!(
                result,
                dir.join(format!("{stem} ({number}).{extension}"))
            );
        }
    }

    #[test]
    fn any_output_name_is_either_refused_or_a_plain_child_name(
        name in proptest::collection::vec(any::<char>(), 0..24)
            .prop_map(|chars| chars.into_iter().collect::<String>()),
    ) {
        let dir = Path::new("保存先");
        match compose_output_path(dir, &name) {
            Ok(path) => {
                let trimmed = name.trim();
                prop_assert_eq!(path.parent(), Some(dir));
                prop_assert_eq!(path.file_name().and_then(|name| name.to_str()), Some(trimmed));
                prop_assert!(!trimmed.is_empty());
                prop_assert!(trimmed.encode_utf16().count() <= 250);
                prop_assert!(trimmed != "." && trimmed != "..");
                prop_assert!(!trimmed.ends_with('.'));
                let has_control = name.chars().any(|ch| ch <= '\u{001F}');
                prop_assert!(!has_control);
                let has_trailing_space = name.trim_end() != name;
                prop_assert!(!has_trailing_space);
                prop_assert!(!is_reserved_device_name(trimmed));
                prop_assert!(
                    !trimmed.chars().any(|ch| matches!(
                        ch,
                        '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
                    ))
                );
            }
            Err(error) => prop_assert!(!error.japanese().is_empty()),
        }
    }

    #[test]
    fn plain_names_join_under_the_chosen_folder(
        stem in proptest::collection::vec(proptest::char::range('a', 'z'), 1..12)
            .prop_map(|chars| chars.into_iter().collect::<String>())
            .prop_filter(
                "unreserved device name",
                |stem| !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul"),
            ),
        ext in proptest::collection::vec(proptest::char::range('a', 'z'), 1..5),
    ) {
        let ext: String = ext.into_iter().collect();
        let name = format!(" {stem}.{ext}");
        let dir = Path::new("保存先");
        prop_assert_eq!(
            compose_output_path(dir, &name),
            Ok(dir.join(format!("{stem}.{ext}")))
        );
    }

    #[test]
    fn free_session_name_is_free_and_reuses_the_lowest_gap(
        base in proptest::collection::vec(proptest::char::range('a', 'z'), 1..12)
            .prop_map(|chars| chars.into_iter().collect::<String>()),
        suffix in proptest::option::of(2_u64..=7),
        wanted_taken in any::<bool>(),
        blocked in proptest::collection::vec(2_u64..=7, 0..6),
    ) {
        let wanted = match suffix {
            Some(number) => format!("{base} ({number})"),
            None => base.clone(),
        };
        let mut taken = BTreeSet::new();
        let mut used = BTreeSet::new();
        if wanted_taken {
            taken.insert(wanted.clone());
            used.extend(blocked.iter().copied());
            if let Some(number) = suffix {
                used.insert(number);
            }
            for number in &blocked {
                taken.insert(format!("{base} ({number})"));
            }
        }
        let result = free_session_name(&wanted, |name| taken.contains(name));
        prop_assert!(!taken.contains(&result));
        if !wanted_taken {
            prop_assert_eq!(result, wanted);
        } else {
            let mut number = 2_u64;
            while used.contains(&number) {
                number += 1;
            }
            prop_assert_eq!(result, format!("{base} ({number})"));
        }
    }
}

#[test]
fn a_session_keeps_the_thread_count_it_was_saved_with() {
    let mut session = Session::new(
        "会議.wav".to_owned(),
        "会議.txt".to_owned(),
        spec().models,
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        LabelId::new(1),
        0,
    );
    let two = NonZeroU32::new(2).unwrap();
    let four = NonZeroU32::new(4).unwrap();
    let journal = JobPath::from("recognition.rsm".to_owned());
    assert_eq!(job_spec(&session, journal.clone(), four).threads, four);
    session.threads = Some(two);
    assert_eq!(job_spec(&session, journal, four).threads, two);
}

#[test]
fn job_spec_carries_the_session_vocabulary_snapshot() {
    let vocabulary = crate::vocabulary::Vocabulary::decode("Wi-Fi").expect("vocabulary");
    let session = Session::new_with_vocabulary(
        "保存.wav",
        "保存.txt",
        models(),
        RunModels {
            asr: "asr".to_owned(),
            vad: "vad".to_owned(),
            diarization: None,
        },
        vocabulary.clone(),
        LabelId::new(1),
        1,
    );
    let journal = path("records/saved/recognition.rsm");
    let spec = job_spec(&session, journal, NonZeroU32::new(4).unwrap());
    assert_eq!(spec.vocabulary, vocabulary);
}
