#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use proptest::prelude::*;
use tempfile::TempDir;

use super::*;

struct Gguf {
    organization: &'static str,
    name: &'static str,
    version: &'static str,
    file_type: u32,
    task: &'static str,
    license: &'static str,
    source_url: &'static str,
    repo_url: &'static str,
    weights: [u8; 64],
}

const A: Gguf = Gguf {
    organization: "org",
    name: "asr",
    version: "v1",
    file_type: 7,
    task: "recognition",
    license: "MIT",
    source_url: "https://example.test/asr",
    repo_url: "https://example.test/asr-repo",
    weights: [1; 64],
};
const VAD: Gguf = Gguf {
    name: "vad",
    file_type: 0,
    task: "detection",
    ..A
};
const CC_BY: Gguf = Gguf {
    name: "cc-by",
    license: "CC-BY-4.0",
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
            ("general.license", self.license),
            ("general.source.url", self.source_url),
            ("general.source.repo_url", self.repo_url),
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
fn attribution_comes_from_the_gguf_header_and_defaults_to_gguf() {
    let folder = folder();
    A.put(&folder, "a.gguf");
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license.as_deref(), Some("MIT"));
    assert_eq!(
        attribution.source_url.as_deref(),
        Some("https://example.test/asr")
    );
    assert_eq!(
        attribution.repo_url.as_deref(),
        Some("https://example.test/asr-repo")
    );
    assert_eq!(attribution.runtime, "speech-cpp");
    assert_eq!(attribution.format, "gguf");
}

#[test]
fn missing_metadata_stays_empty_for_the_ui_to_show_unknown() {
    let folder = folder();
    Gguf {
        license: "",
        source_url: "",
        repo_url: "",
        ..A
    }
    .put(&folder, "a.gguf");
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license, None);
    assert_eq!(attribution.source_url, None);
    assert_eq!(attribution.repo_url, None);
    assert_eq!(attribution.runtime, "speech-cpp");
    assert_eq!(attribution.format, "gguf");
}

#[test]
fn a_sidecar_beside_the_model_overrides_the_gguf_header() {
    let folder = folder();
    A.put(&folder, "a.gguf");
    fs::write(
        folder.path().join("a.gguf.meta.json"),
        r#"{"schema":1,"id":"org/asr@v1:Q8_0","runtime":"speech-cpp-next","format":"onnx","source":"https://example.test/sidecar","license":"Apache-2.0","provenance":{"note":"kept"}}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        attribution.source_url.as_deref(),
        Some("https://example.test/sidecar")
    );
    assert_eq!(
        attribution.repo_url.as_deref(),
        Some("https://example.test/asr-repo")
    );
    assert_eq!(attribution.runtime, "speech-cpp-next");
    assert_eq!(attribution.format, "onnx");
}

#[test]
fn a_sha256_sidecar_beside_the_model_is_found_without_hashing_the_weights() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let dir = folder.path().join(&hash);
    fs::create_dir_all(&dir).unwrap();
    A.put(&folder, &format!("{hash}/a.gguf"));
    fs::write(
        dir.join(format!("{hash}.json")),
        r#"{"schema":1,"runtime":"speech-cpp","format":"gguf","source":"https://example.test/hashed","license":"MIT"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(
        attribution.source_url.as_deref(),
        Some("https://example.test/hashed")
    );

    let flat = tempfile::tempdir().unwrap();
    A.put(&flat, &format!("{hash}.gguf"));
    fs::write(
        flat.path().join(format!("{hash}.json")),
        r#"{"schema":1,"license":"ISC"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(flat.path()).unwrap();
    assert_eq!(
        catalog.models[0].attribution().license.as_deref(),
        Some("MIT")
    );

    fs::write(
        flat.path().join(format!("{hash}.json")),
        format!(r#"{{"schema":1,"license":"ISC","file":{{"name":"{hash}.gguf"}}}}"#),
    )
    .unwrap();
    let catalog = Catalog::scan(flat.path()).unwrap();
    assert_eq!(
        catalog.models[0].attribution().license.as_deref(),
        Some("ISC")
    );
}

#[test]
fn an_unrelated_sha256_sidecar_does_not_leak_into_sibling_models() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let mit = A.put(&folder, "mit.gguf");
    let cc_by = CC_BY.put(&folder, "cc-by.gguf");
    fs::write(
        folder.path().join(format!("{hash}.json")),
        r#"{"schema":1,"license":"BSD-3-Clause","source":"https://example.test/unrelated"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    assert_eq!(catalog.models.len(), 2);
    for (path, license) in [(&mit, "MIT"), (&cc_by, "CC-BY-4.0")] {
        let entry = catalog
            .models
            .iter()
            .find(|entry| entry.path() == path)
            .unwrap();
        assert_eq!(entry.attribution().license.as_deref(), Some(license));
        assert_eq!(
            entry.attribution().source_url.as_deref(),
            Some("https://example.test/asr")
        );
    }

    fs::write(
        folder.path().join(format!("{hash}.json")),
        r#"{"schema":1,"license":"BSD-3-Clause","file":{"name":"mit.gguf"}}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let mit_entry = catalog
        .models
        .iter()
        .find(|entry| entry.path() == mit)
        .unwrap();
    let cc_by_entry = catalog
        .models
        .iter()
        .find(|entry| entry.path() == cc_by)
        .unwrap();
    assert_eq!(
        mit_entry.attribution().license.as_deref(),
        Some("BSD-3-Clause")
    );
    assert_eq!(
        cc_by_entry.attribution().license.as_deref(),
        Some("CC-BY-4.0")
    );
}

#[test]
fn an_id_only_sha256_sidecar_does_not_overwrite_matching_model_ids_in_a_shared_folder() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let first = A.put(&folder, "first.gguf");
    let second = A.put(&folder, "second.gguf");
    fs::write(
        folder.path().join(format!("{hash}.json")),
        r#"{"schema":1,"id":"org/asr@v1:Q8_0","license":"BSD-3-Clause","source":"https://example.test/leak"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    assert_eq!(catalog.models.len(), 2);
    for path in [&first, &second] {
        let entry = catalog
            .models
            .iter()
            .find(|entry| entry.path() == path)
            .unwrap();
        assert_eq!(entry.id(), "org/asr@v1:Q8_0");
        assert_eq!(entry.attribution().license.as_deref(), Some("MIT"));
        assert_eq!(
            entry.attribution().source_url.as_deref(),
            Some("https://example.test/asr")
        );
    }
}

#[test]
fn a_sha256_folder_sidecar_without_a_filename_does_not_apply_to_two_ggufs() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let dir = folder.path().join(&hash);
    fs::create_dir_all(&dir).unwrap();
    let first = A.put(&folder, &format!("{hash}/first.gguf"));
    let second = A.put(&folder, &format!("{hash}/second.gguf"));
    fs::write(
        dir.join(format!("{hash}.json")),
        r#"{"schema":1,"license":"BSD-3-Clause","source":"https://example.test/leak"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    assert_eq!(catalog.models.len(), 2);
    for path in [&first, &second] {
        let entry = catalog
            .models
            .iter()
            .find(|entry| entry.path() == path)
            .unwrap();
        assert_eq!(entry.attribution().license.as_deref(), Some("MIT"));
        assert_eq!(
            entry.attribution().source_url.as_deref(),
            Some("https://example.test/asr")
        );
    }
}

#[test]
fn a_sha256_folder_sidecar_binds_by_provenance_file_to_one_of_two_ggufs() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let dir = folder.path().join(&hash);
    fs::create_dir_all(&dir).unwrap();
    let first = A.put(&folder, &format!("{hash}/first.gguf"));
    let second = CC_BY.put(&folder, &format!("{hash}/second.gguf"));
    fs::write(
        dir.join(format!("{hash}.json")),
        r#"{"schema":1,"license":"BSD-3-Clause","provenance":{"file":"first.gguf"}}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let first_entry = catalog
        .models
        .iter()
        .find(|entry| entry.path() == first)
        .unwrap();
    let second_entry = catalog
        .models
        .iter()
        .find(|entry| entry.path() == second)
        .unwrap();
    assert_eq!(
        first_entry.attribution().license.as_deref(),
        Some("BSD-3-Clause")
    );
    assert_eq!(
        second_entry.attribution().license.as_deref(),
        Some("CC-BY-4.0")
    );
}

#[test]
fn a_sha256_folder_sidecar_binds_by_file_name_to_one_of_two_ggufs() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let dir = folder.path().join(&hash);
    fs::create_dir_all(&dir).unwrap();
    let first = A.put(&folder, &format!("{hash}/first.gguf"));
    let second = CC_BY.put(&folder, &format!("{hash}/second.gguf"));
    fs::write(
        dir.join(format!("{hash}.json")),
        r#"{"schema":1,"license":"BSD-3-Clause","file":{"name":"second.gguf"}}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let first_entry = catalog
        .models
        .iter()
        .find(|entry| entry.path() == first)
        .unwrap();
    let second_entry = catalog
        .models
        .iter()
        .find(|entry| entry.path() == second)
        .unwrap();
    assert_eq!(first_entry.attribution().license.as_deref(), Some("MIT"));
    assert_eq!(
        second_entry.attribution().license.as_deref(),
        Some("BSD-3-Clause")
    );
}

#[test]
fn a_sha256_folder_sidecar_without_a_filename_applies_to_a_sole_gguf() {
    let folder = folder();
    let hash = "0123456789abcdef".repeat(4);
    let dir = folder.path().join(&hash);
    fs::create_dir_all(&dir).unwrap();
    A.put(&folder, &format!("{hash}/a.gguf"));
    fs::write(
        dir.join(format!("{hash}.json")),
        r#"{"schema":1,"license":"ISC","source":"https://example.test/hashed"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license.as_deref(), Some("ISC"));
    assert_eq!(
        attribution.source_url.as_deref(),
        Some("https://example.test/hashed")
    );
}

#[test]
fn a_sidecar_whose_file_name_and_provenance_file_disagree_is_rejected() {
    let folder = folder();
    A.put(&folder, "a.gguf");
    fs::write(
        folder.path().join("a.gguf.meta.json"),
        r#"{"schema":1,"license":"ISC","file":{"name":"a.gguf"},"provenance":{"file":"b.gguf"}}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license.as_deref(), Some("MIT"));
    assert_eq!(
        attribution.source_url.as_deref(),
        Some("https://example.test/asr")
    );
    assert_eq!(attribution.runtime, "speech-cpp");
    assert_eq!(attribution.format, "gguf");
}

#[test]
fn a_sidecar_over_the_read_limit_is_ignored() {
    let folder = folder();
    A.put(&folder, "a.gguf");
    let mut text = String::from(r#"{"schema":1,"license":"ISC","source":""#);
    text.push_str(&"a".repeat(256 * 1024));
    text.push_str(r#""}"#);
    fs::write(folder.path().join("a.gguf.meta.json"), text).unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license.as_deref(), Some("MIT"));
    assert_eq!(
        attribution.source_url.as_deref(),
        Some("https://example.test/asr")
    );
}

#[test]
fn a_malformed_sidecar_falls_back_to_the_gguf_header() {
    let folder = folder();
    A.put(&folder, "a.gguf");
    let sidecar = folder.path().join("a.gguf.meta.json");
    for text in [
        "not json",
        r#"{"schema":2,"license":"MIT"}"#,
        r#"{"schema":1,"license":42}"#,
        r#"{"schema":1,"license":"bad\nlicense"}"#,
        r#"{"schema":1,"license":"MIT""#,
    ] {
        fs::write(&sidecar, text).unwrap();
        let catalog = Catalog::scan(folder.path()).unwrap();
        assert_eq!(catalog.models.len(), 1, "{text}");
        let attribution = catalog.models[0].attribution();
        assert_eq!(attribution.license.as_deref(), Some("MIT"), "{text}");
        assert_eq!(
            attribution.source_url.as_deref(),
            Some("https://example.test/asr"),
            "{text}"
        );
        assert_eq!(attribution.runtime, "speech-cpp", "{text}");
        assert_eq!(attribution.format, "gguf", "{text}");
    }
}

#[test]
fn a_sidecar_with_missing_fields_keeps_the_rest_from_the_header() {
    let folder = folder();
    A.put(&folder, "a.gguf");
    fs::write(
        folder.path().join("a.gguf.meta.json"),
        r#"{"schema":1,"runtime":"speech-cpp-next"}"#,
    )
    .unwrap();
    let catalog = Catalog::scan(folder.path()).unwrap();
    let attribution = catalog.models[0].attribution();
    assert_eq!(attribution.license.as_deref(), Some("MIT"));
    assert_eq!(attribution.runtime, "speech-cpp-next");
    assert_eq!(attribution.format, "gguf");
}

proptest! {
    #[test]
    fn arbitrary_sidecar_text_never_panics(
        chars in proptest::collection::vec(any::<char>(), 0..256),
    ) {
        let text: String = chars.into_iter().collect();
        if let Some(sidecar) = crate::gguf::parse_sidecar_str(&text) {
            for value in [
                sidecar.license,
                sidecar.source_url,
                sidecar.runtime,
                sidecar.format,
            ]
            .into_iter()
            .flatten()
            {
                prop_assert!(!value.trim().is_empty());
                prop_assert!(value.len() <= 1024);
                prop_assert!(!value.chars().any(char::is_control));
            }
        }
    }

    #[test]
    fn a_clean_sidecar_round_trips_strings(
        license in "[A-Za-z0-9.+-]{1,40}",
        source in "https://[a-z]{1,20}[.][a-z]{2,5}/[A-Za-z0-9._/-]{1,40}",
        runtime in "[a-z0-9-]{1,20}",
    ) {
        let text = format!(
            r#"{{"schema":1,"license":"{license}","source":"{source}","runtime":"{runtime}"}}"#
        );
        let sidecar = crate::gguf::parse_sidecar_str(&text).unwrap();
        prop_assert_eq!(sidecar.license.as_deref(), Some(license.as_str()));
        prop_assert_eq!(sidecar.source_url.as_deref(), Some(source.as_str()));
        prop_assert_eq!(sidecar.runtime.as_deref(), Some(runtime.as_str()));
        prop_assert_eq!(sidecar.format, None);
    }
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
    let mut model_cases = 0_u32;
    for a in &models {
        for b in &models {
            for c in &models {
                promises::of_best_fit([*a, *b, *c]);
                model_cases += 1;
            }
        }
    }
    assert_eq!(model_cases, 216);
    let candidates = [None, Some(0), Some(1), Some(2)];
    let wanted_values = [None, Some(0), Some(1), Some(2), Some(3)];
    let mut content_cases = 0_u32;
    for a in candidates {
        for b in candidates {
            for c in candidates {
                for wanted in wanted_values {
                    promises::of_one_content(wanted, [a, b, c]);
                    content_cases += 1;
                }
            }
        }
    }
    assert_eq!(content_cases, 320);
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
