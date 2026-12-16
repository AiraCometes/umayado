#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use tempfile::TempDir;

use super::*;
use crate::resume::{Journal, StateError};

struct Gguf {
    organization: &'static str,
    name: &'static str,
    version: &'static str,
    file_type: u32,
    task: &'static str,
    weights: [u8; 64],
}

const A: Gguf = Gguf {
    organization: "org",
    name: "asr",
    version: "v1",
    file_type: 7,
    task: "recognition",
    weights: [1; 64],
};
const VAD: Gguf = Gguf {
    name: "vad",
    file_type: 0,
    task: "detection",
    ..A
};

const SCALARS: [(u32, usize); 11] = [
    (0, 1),
    (1, 1),
    (2, 2),
    (3, 2),
    (4, 4),
    (5, 4),
    (6, 4),
    (7, 1),
    (10, 8),
    (11, 8),
    (12, 8),
];
const ALIGNMENT: usize = 1024;

fn text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend((text.len() as u64).to_le_bytes());
    bytes.extend(text.as_bytes());
}

impl Gguf {
    fn bytes(&self) -> Vec<u8> {
        let texts = [
            ("general.organization", self.organization),
            ("general.name", self.name),
            ("general.version", self.version),
            ("speech.task", self.task),
        ];
        let texts = texts.iter().filter(|(_, value)| !value.is_empty());
        let mut bytes = b"GGUF\x03\0\0\0".to_vec();
        bytes.extend(1_u64.to_le_bytes());
        let keys = texts.clone().count() + SCALARS.len() + 4;
        bytes.extend((keys as u64).to_le_bytes());
        for (kind, size) in SCALARS {
            text(&mut bytes, "scalar");
            bytes.extend(kind.to_le_bytes());
            bytes.resize(bytes.len() + size, 0xff);
        }
        for (key, value) in texts {
            text(&mut bytes, key);
            bytes.extend(8_u32.to_le_bytes());
            text(&mut bytes, value);
        }
        text(&mut bytes, "general.file_type");
        bytes.extend(4_u32.to_le_bytes());
        bytes.extend(self.file_type.to_le_bytes());
        text(&mut bytes, "general.alignment");
        bytes.extend([4, ALIGNMENT as u32].map(u32::to_le_bytes).concat());
        text(&mut bytes, "tokens");
        bytes.extend([9_u32, 8, 2, 0].map(u32::to_le_bytes).concat());
        text(&mut bytes, "あ");
        text(&mut bytes, "");
        text(&mut bytes, "scores");
        bytes.extend([9_u32, 6, 2, 0, 0, 0].map(u32::to_le_bytes).concat());
        text(&mut bytes, "tensor");
        bytes.extend(2_u32.to_le_bytes());
        bytes.extend([8_u64, 8].map(u64::to_le_bytes).concat());
        bytes.extend(24_u32.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        bytes.resize(bytes.len().next_multiple_of(ALIGNMENT), 0);
        bytes.extend(self.weights);
        bytes
    }

    fn put(&self, folder: &TempDir, file: &str) -> PathBuf {
        let path = folder.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, self.bytes()).unwrap();
        path
    }
}

fn folder() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn pin(folder: &TempDir, selector: &str, task: Task) -> Result<PinnedModel, SelectError> {
    Catalog::scan(folder.path())?.pin(&Selector::parse(selector).unwrap(), task)
}

#[test]
fn a_failed_entry_ends_only_its_folder_and_keeps_the_siblings() {
    let folder = folder();
    let root = folder.path();
    let good = A.put(&folder, "good.gguf");
    let kept = VAD.put(&folder, "other/keep.gguf");
    let only = VAD.put(&folder, "sub/only.gguf");
    let after = A.put(&folder, "sub/after.gguf");
    let sub = root.join("sub");
    let other = root.join("other");
    let mut listings: BTreeMap<PathBuf, Vec<Listed>> = BTreeMap::new();
    listings.insert(
        root.to_path_buf(),
        vec![
            Ok((good.clone(), Ok(false))),
            Ok((other.clone(), Ok(true))),
            Ok((sub.clone(), Ok(true))),
        ],
    );
    listings.insert(other, vec![Ok((kept.clone(), Ok(false)))]);
    listings.insert(
        sub.clone(),
        vec![
            Ok((only.clone(), Ok(false))),
            Err(io::Error::other(
                "injected I/O failure (directory entry retrieval)",
            )),
            Ok((after.clone(), Ok(false))),
        ],
    );
    let catalog = Catalog::scan_listed(root, |folder| {
        Ok(listings.remove(folder).unwrap_or_default().into_iter())
    })
    .unwrap();
    let paths: Vec<_> = catalog
        .models
        .iter()
        .map(|entry| entry.path().to_path_buf())
        .collect();
    assert_eq!(paths, [good, kept, only]);
    assert_eq!(catalog.unusable.len(), 1);
    assert_eq!(catalog.unusable[0].path, sub);
    assert_eq!(
        catalog.unusable[0].reason,
        "injected I/O failure (directory entry retrieval)"
    );
}

#[test]
fn a_failed_file_type_skips_only_that_file() {
    let folder = folder();
    let root = folder.path();
    let good = A.put(&folder, "good.gguf");
    let before = VAD.put(&folder, "sub/aa.gguf");
    let bad = VAD.put(&folder, "sub/bad.gguf");
    let after = VAD.put(&folder, "sub/zz.gguf");
    let sub = root.join("sub");
    let mut listings: BTreeMap<PathBuf, Vec<Listed>> = BTreeMap::new();
    listings.insert(
        root.to_path_buf(),
        vec![Ok((good.clone(), Ok(false))), Ok((sub.clone(), Ok(true)))],
    );
    listings.insert(
        sub,
        vec![
            Ok((before.clone(), Ok(false))),
            Ok((
                bad.clone(),
                Err(io::Error::other(
                    "injected I/O failure (directory entry file type retrieval)",
                )),
            )),
            Ok((after.clone(), Ok(false))),
        ],
    );
    let catalog = Catalog::scan_listed(root, |folder| {
        Ok(listings.remove(folder).unwrap_or_default().into_iter())
    })
    .unwrap();
    let paths: Vec<_> = catalog
        .models
        .iter()
        .map(|entry| entry.path().to_path_buf())
        .collect();
    assert_eq!(paths, [good, before, after]);
    assert_eq!(catalog.unusable.len(), 1);
    assert_eq!(catalog.unusable[0].path, bad);
    assert_eq!(
        catalog.unusable[0].reason,
        "injected I/O failure (directory entry file type retrieval)"
    );
}

#[test]
fn listed_ids_round_trip_with_reserved_characters_and_content() {
    let root = folder();
    for (index, name) in ["foo#bar", "foo%23bar"].into_iter().enumerate() {
        Gguf { name, ..A }.put(&root, &format!("{index}.gguf"));
    }
    let catalog = Catalog::scan(root.path()).unwrap();
    assert_eq!(catalog.models.len(), 2);
    assert_ne!(catalog.models[0].id(), catalog.models[1].id());
    for entry in &catalog.models {
        for id in [entry.id(), entry.selector().unwrap().to_string()] {
            let choice = Selector::parse(&id).unwrap();
            let (path, _) = catalog.resolve(&choice, Task::Recognition).unwrap();
            assert_eq!(path, entry.path());
        }
    }
}

#[test]
fn the_decisions_keep_their_promises_for_every_three_models() {
    let models: Vec<_> = [Fit::No, Fit::Short, Fit::Whole]
        .into_iter()
        .flat_map(|fit| [(fit, false), (fit, true)])
        .collect();
    for a in &models {
        for b in &models {
            for c in &models {
                promises::of_best_fit([*a, *b, *c]);
            }
        }
    }
    for contents in 0..27_u8 {
        let values = [None, Some(0), Some(1)];
        let contents = [
            values[(contents / 9) as usize],
            values[(contents / 3 % 3) as usize],
            values[(contents % 3) as usize],
        ];
        for wanted in [None, Some(0), Some(1), Some(2)] {
            promises::of_one_content(wanted, contents);
        }
    }
}

#[test]
fn a_folder_lists_its_models_and_says_what_is_wrong_with_the_rest() {
    let folder = folder();
    VAD.put(&folder, "nested/v.GGUF");
    A.put(&folder, "a.gguf");
    Gguf {
        organization: "",
        version: "",
        file_type: 99,
        task: "synthesis",
        ..A
    }
    .put(&folder, "other.gguf");
    Gguf { name: "", ..A }.put(&folder, "nameless.gguf");
    Gguf {
        name: "a\u{1b}[2J",
        ..A
    }
    .put(&folder, "control.gguf");
    fs::write(folder.path().join("empty.gguf"), b"").unwrap();
    fs::write(folder.path().join("notes.txt"), b"GGUF").unwrap();

    let catalog = Catalog::scan(folder.path()).unwrap();
    let models: Vec<_> = catalog.models.iter().map(|m| (m.id(), m.task())).collect();
    assert_eq!(
        models,
        [
            ("asr:type99".into(), None),
            ("org/asr@v1:Q8_0".into(), Some(Task::Recognition)),
            ("org/vad@v1:F32".into(), Some(Task::Detection)),
        ]
    );
    let unusable: Vec<_> = catalog
        .unusable
        .iter()
        .map(|file| {
            let name = file.path.file_name().unwrap().to_str().unwrap();
            (name, file.reason.as_str())
        })
        .collect();
    assert_eq!(
        unusable,
        [
            ("control.gguf", "モデルの名前や版に制御文字があります"),
            ("empty.gguf", "GGUF ファイルではありません"),
            ("nameless.gguf", "モデルの名前（general.name）がありません"),
        ]
    );
}

#[test]
fn a_file_cut_before_its_last_tensor_is_unusable_at_every_length() {
    let folder = folder();
    let whole = A.bytes();
    let path = A.put(&folder, "a.gguf");
    for len in 0..=whole.len() - A.weights.len() {
        fs::write(&path, &whole[..len]).unwrap();
        let catalog = Catalog::scan(folder.path()).unwrap();
        assert!(catalog.models.is_empty(), "{len}");
        assert_eq!(catalog.unusable.len(), 1, "{len}");
    }
}

#[test]
fn lengths_no_file_could_hold_are_refused_without_allocating_them() {
    let folder = folder();
    let path = folder.path().join("a.gguf");
    for huge in [u64::MAX, i64::MAX as u64, 1 << 40] {
        for at in [8, 16, 24] {
            let mut bytes = A.bytes();
            bytes[at..at + 8].copy_from_slice(&huge.to_le_bytes());
            fs::write(&path, bytes).unwrap();
            assert_eq!(Catalog::scan(folder.path()).unwrap().unusable.len(), 1);
        }
    }
}

#[test]
fn an_empty_or_missing_folder_gives_no_model() {
    let folder = folder();
    assert!(matches!(
        pin(&folder, "asr", Task::Recognition),
        Err(SelectError::Unknown { .. })
    ));
    assert!(matches!(
        Catalog::scan(&folder.path().join("none")),
        Err(SelectError::Folder { .. })
    ));
}

#[test]
fn switching_back_gives_the_first_model_and_leaves_the_detector_alone() {
    let folder = folder();
    let a = A.put(&folder, "a.gguf");
    let b = Gguf { name: "asr2", ..A }.put(&folder, "b.gguf");
    let vad = VAD.put(&folder, "v.gguf");
    let mut contents = Vec::new();
    for (selector, path) in [("asr", &a), ("asr2", &b), ("asr", &a)] {
        let asr = pin(&folder, selector, Task::Recognition).unwrap();
        assert_eq!(asr.path(), path);
        assert_eq!(pin(&folder, "vad", Task::Detection).unwrap().path(), vad);
        contents.push(asr.content());
    }
    assert_eq!(contents[0], contents[2]);
    assert_ne!(contents[0], contents[1]);
}

#[test]
fn a_shortened_id_is_refused_when_it_fits_two_models() {
    let folder = folder();
    let q8 = A.put(&folder, "q8.gguf");
    Gguf { file_type: 1, ..A }.put(&folder, "f16.gguf");
    let Err(SelectError::Ambiguous { choices, .. }) = pin(&folder, "org/asr", Task::Recognition)
    else {
        panic!("曖昧な指定が通りました");
    };
    let ids: Vec<_> = choices.into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["org/asr@v1:F16", "org/asr@v1:Q8_0"]);
    let chosen = pin(&folder, "asr:Q8_0", Task::Recognition).unwrap();
    assert_eq!(chosen.path(), q8);
}

#[test]
fn a_whole_id_is_chosen_even_when_it_is_short_for_another() {
    let folder = folder();
    let plain = Gguf { version: "", ..A }.put(&folder, "plain.gguf");
    A.put(&folder, "v1.gguf");
    let chosen = pin(&folder, "org/asr:Q8_0", Task::Recognition).unwrap();
    assert_eq!(chosen.path(), plain);
}

#[test]
fn a_model_of_another_task_is_refused_by_its_task() {
    let folder = folder();
    VAD.put(&folder, "v.gguf");
    assert!(matches!(
        pin(&folder, "vad", Task::Recognition),
        Err(SelectError::WrongTask { .. })
    ));
    let recognizer = Gguf { name: "vad", ..A }.put(&folder, "a.gguf");
    let chosen = pin(&folder, "vad", Task::Recognition).unwrap();
    assert_eq!(chosen.path(), recognizer);
}

#[test]
fn a_short_id_offers_reselectable_choices_when_ids_and_contents_mix() {
    let folder = folder();
    let v1 = A.put(&folder, "v1.gguf");
    let mut other_bytes = A.bytes();
    other_bytes.push(b'x');
    let other = folder.path().join("other.gguf");
    fs::write(&other, other_bytes).unwrap();
    let v2 = Gguf {
        version: "v2",
        weights: [2; 64],
        ..A
    }
    .put(&folder, "v2.gguf");

    let catalog = Catalog::scan(folder.path()).unwrap();
    let selector = Selector::parse("org/asr").unwrap();
    let Err(SelectError::Ambiguous { choices, .. }) = catalog.pin(&selector, Task::Recognition)
    else {
        panic!("名前が複数の ID に当てはまりました");
    };
    let paths: Vec<_> = choices.iter().map(|(_, path)| path.clone()).collect();
    assert_eq!(paths, [other, v1, v2]);
    let texts: Vec<_> = choices.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_eq!(
        texts
            .iter()
            .filter(|id| id.starts_with("org/asr@v1:Q8_0#"))
            .count(),
        2,
        "{texts:?}"
    );
    assert!(
        texts.contains(&String::from("org/asr@v2:Q8_0")),
        "{texts:?}"
    );
    for (text, path) in &choices {
        let choice = Selector::parse(text).unwrap();
        let chosen = catalog.pin(&choice, Task::Recognition).unwrap();
        assert_eq!(chosen.path(), path);
    }
}

#[cfg(windows)]
fn hold_for_write(path: &Path) -> File {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap()
}

#[cfg(windows)]
#[test]
fn a_hashed_choice_uses_the_matching_file_while_a_sibling_is_locked() {
    for locked_first in [true, false] {
        let folder = folder();
        let one = A.put(&folder, if locked_first { "a.gguf" } else { "z.gguf" });
        let two = Gguf {
            weights: [2; 64],
            ..A
        }
        .put(&folder, if locked_first { "z.gguf" } else { "a.gguf" });
        let (locked, healthy) = if locked_first {
            (&one, &two)
        } else {
            (&two, &one)
        };
        let _lock = hold_for_write(locked);
        let catalog = Catalog::scan(folder.path()).unwrap();
        let hash = PinnedModel::open(healthy).unwrap().content();
        let selector = Selector::parse(&format!("org/asr@v1:Q8_0#{hash}")).unwrap();
        let chosen = catalog.pin(&selector, Task::Recognition).unwrap();
        assert_eq!(chosen.path(), healthy);
    }
}

#[cfg(windows)]
#[test]
fn a_hashed_choice_reports_an_unreadable_sibling_when_no_file_matches() {
    let folder = folder();
    let locked = A.put(&folder, "a.gguf");
    Gguf {
        weights: [2; 64],
        ..A
    }
    .put(&folder, "z.gguf");
    let scratch = tempfile::tempdir().unwrap();
    let absent = Gguf {
        weights: [3; 64],
        ..A
    }
    .put(&scratch, "absent.gguf");
    let hash = PinnedModel::open(&absent).unwrap().content();
    let _lock = hold_for_write(&locked);
    let catalog = Catalog::scan(folder.path()).unwrap();
    let selector = Selector::parse(&format!("org/asr@v1:Q8_0#{hash}")).unwrap();
    let Err(error) = catalog.pin(&selector, Task::Recognition) else {
        panic!("存在しない内容が選ばれました");
    };
    assert!(
        matches!(error, SelectError::Changed { ref path, .. } if path == &locked),
        "{error}"
    );
}

#[cfg(windows)]
#[test]
fn a_hashless_choice_does_not_pick_a_sibling_when_another_cannot_be_read() {
    let folder = folder();
    let locked = A.put(&folder, "a.gguf");
    Gguf {
        weights: [2; 64],
        ..A
    }
    .put(&folder, "z.gguf");
    let _lock = hold_for_write(&locked);
    let catalog = Catalog::scan(folder.path()).unwrap();
    for selector in ["asr", "org/asr@v1:Q8_0"] {
        let Err(error) = catalog.pin(&Selector::parse(selector).unwrap(), Task::Recognition) else {
            panic!("{selector}: 読めない候補があるのに選びました");
        };
        assert!(
            matches!(error, SelectError::Changed { ref path, .. } if path == &locked),
            "{selector}: {error}"
        );
    }
}

#[cfg(windows)]
#[test]
fn a_mixed_short_id_waits_for_an_unreadable_duplicate_to_be_readable() {
    let folder = folder();
    let locked = A.put(&folder, "a.gguf");
    let mut other_bytes = A.bytes();
    other_bytes.push(b'x');
    fs::write(folder.path().join("b.gguf"), other_bytes).unwrap();
    Gguf {
        version: "v2",
        weights: [2; 64],
        ..A
    }
    .put(&folder, "c.gguf");
    let _lock = hold_for_write(&locked);
    let catalog = Catalog::scan(folder.path()).unwrap();
    let Err(error) = catalog.pin(&Selector::parse("org/asr").unwrap(), Task::Recognition) else {
        panic!("読めない重複 ID があるのに選びました");
    };
    assert!(
        matches!(error, SelectError::Changed { ref path, .. } if path == &locked),
        "{error}"
    );
}

#[test]
fn files_sharing_an_id_are_told_apart_by_content() {
    let folder = folder();
    A.put(&folder, "1.gguf");
    A.put(&folder, "2.gguf");
    let copies = pin(&folder, "asr", Task::Recognition).unwrap();

    let other = Gguf {
        weights: [2; 64],
        ..A
    }
    .put(&folder, "3.gguf");
    let Err(SelectError::Ambiguous { choices, .. }) = pin(&folder, "asr", Task::Recognition) else {
        panic!("内容の違う同名モデルが通りました");
    };
    let (selector, path) = &choices[2];
    assert_eq!(path, &other);
    let chosen = pin(&folder, selector, Task::Recognition).unwrap();
    assert_eq!(chosen.path(), other);
    assert_ne!(chosen.content(), copies.content());
}

#[test]
fn a_hash_refuses_a_file_replaced_under_the_same_name() {
    let folder = folder();
    let path = A.put(&folder, "a.gguf");
    let content = pin(&folder, "asr", Task::Recognition).unwrap().content();
    let selector = format!("org/asr@v1:Q8_0#{content}");
    assert!(pin(&folder, &selector, Task::Recognition).is_ok());

    let mut bytes = A.bytes();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(path, bytes).unwrap();
    assert!(matches!(
        pin(&folder, &selector, Task::Recognition),
        Err(SelectError::OtherContent { .. })
    ));
}

#[test]
fn a_model_gone_or_replaced_after_the_listing_is_refused() {
    let folder = folder();
    let path = A.put(&folder, "a.gguf");
    let catalog = Catalog::scan(folder.path()).unwrap();
    let selector = Selector::parse("asr").unwrap();

    Gguf { name: "asr2", ..A }.put(&folder, "a.gguf");
    assert!(matches!(
        catalog.pin(&selector, Task::Recognition),
        Err(SelectError::Changed { .. })
    ));
    fs::remove_file(path).unwrap();
    assert!(matches!(
        catalog.pin(&selector, Task::Recognition),
        Err(SelectError::Changed { .. })
    ));
}

#[test]
fn a_fixed_model_is_not_replaced_unnoticed() {
    let folder = folder();
    let path = A.put(&folder, "a.gguf");
    let other = Gguf {
        weights: [2; 64],
        ..A
    }
    .put(&folder, "b.gguf");
    let pinned = PinnedModel::open(&path).unwrap();
    pinned.check().unwrap();

    let replaced = fs::rename(other, &path).is_ok();
    assert_eq!(replaced, cfg!(not(windows)));
    assert_eq!(pinned.check().is_err(), replaced);
    if !replaced {
        assert!(fs::write(&path, b"").is_err());
        assert_eq!(fs::read(&path).unwrap(), A.bytes());
    }
}

#[test]
fn an_unfinished_job_resumes_only_with_the_same_contents() {
    let models = folder();
    A.put(&models, "a.gguf");
    Gguf { name: "asr2", ..A }.put(&models, "b.gguf");
    VAD.put(&models, "v.gguf");
    Gguf {
        name: "vad2",
        ..VAD
    }
    .put(&models, "v2.gguf");
    let job = folder();
    let output = job.path().join("out.txt");
    let state = job.path().join("out.txt.rsm");
    let open = |asr: &str, vad: &str| {
        let asr = pin(&models, asr, Task::Recognition).unwrap().content();
        let vad = pin(&models, vad, Task::Detection).unwrap().content();
        let files = [[0; 32], asr.bytes(), vad.bytes(), [0; 32], [0; 32]];
        Journal::open(state.clone(), resume::identity(&output, files, 1).unwrap()).map(drop)
    };

    open("asr", "vad").unwrap();
    let saved = fs::read(&state).unwrap();
    for (asr, vad) in [("asr2", "vad"), ("asr", "vad2")] {
        assert!(matches!(open(asr, vad), Err(StateError::Unusable(_))));
        assert_eq!(fs::read(&state).unwrap(), saved);
    }
    fs::create_dir(models.path().join("moved")).unwrap();
    fs::rename(
        models.path().join("a.gguf"),
        models.path().join("moved/renamed.gguf"),
    )
    .unwrap();
    open("asr", "vad").unwrap();
    assert_eq!(fs::read(&state).unwrap(), saved);
}

#[test]
fn a_selector_is_a_name_and_an_optional_whole_hash() {
    let hash = "0123456789abcdef".repeat(4);
    let selector = Selector::parse(&format!("a#b#{}", hash.to_uppercase())).unwrap();
    assert_eq!(selector.to_string(), format!("a#b#{hash}"));
    for text in [
        "",
        "#",
        "a#",
        "a#12",
        &format!("#{hash}"),
        &format!("a#{hash}0"),
    ] {
        assert_eq!(Selector::parse(text), None, "{text}");
    }
}
