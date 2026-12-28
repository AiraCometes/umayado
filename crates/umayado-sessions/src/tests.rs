#![cfg(not(miri))]

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use proptest::prelude::*;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use umayado_core::SamplePos;
use umayado_core::Span;
use umayado_core::speakers::Recognition;
use umayado_ui_model::edit::{
    EditHistory, EditOp, EditedRow, EditedTranscript, InsertAnchor, InsertedRowId, RowId,
    SpeakerChoice,
};
use umayado_ui_model::jobs::Failure;
use umayado_ui_model::projection::{
    Fact, HeardRegion, Mode, RowKey, RowSpeaker, TranscriptProjection,
};
use umayado_ui_model::protocol::{JobPath, ModelChoice, ModelSelection, SkippedAudio};
use umayado_ui_model::review::{Decision, Diagnostic, Finding, ReviewStore, Suppression, Timing};
use umayado_ui_model::session::{
    LabelError, LabelId, Labels, Session, SessionError, SessionId, SessionIdError, SessionStatus,
};
use umayado_ui_model::settings::RunModels;
use umayado_ui_model::vocabulary::{Term, Vocabulary};

use crate::{
    EditsStatus, ExportOutcome, ExportPolicy, Library, LibraryError, LoadedReview, QueueRead,
    ReviewStatus, VocabularyStatus, data_root_from, sha256_hex,
};

const CHILD_MODE: &str = "UMAYADO_TEST_CHILD_MODE";
const CHILD_ROOT: &str = "UMAYADO_TEST_CHILD_ROOT";
const CHILD_ID: &str = "UMAYADO_TEST_CHILD_ID";
const CHILD_ACK: &str = "UMAYADO_TEST_CHILD_ACK";
const CHILD_READY: &str = "UMAYADO_TEST_CHILD_READY";
const CHILD_GO: &str = "UMAYADO_TEST_CHILD_GO";
const CHILD_DONE: &str = "UMAYADO_TEST_CHILD_DONE";
const CHILD_SIDE: &str = "UMAYADO_TEST_CHILD_SIDE";

fn path(text: &str) -> JobPath {
    JobPath::from(text.to_owned())
}

fn selection() -> ModelSelection {
    ModelSelection {
        asr: ModelChoice::Managed {
            folder: path("/models"),
            selector: "asr-id".to_owned(),
        },
        vad: ModelChoice::File(path("/models/vad.gguf")),
        diarization: Some(ModelChoice::File(path("/models/diar.gguf"))),
    }
}

fn run_models() -> RunModels {
    RunModels {
        asr: "asr-name".to_owned(),
        vad: "vad-name".to_owned(),
        diarization: Some("diar-name".to_owned()),
    }
}

fn sample_session(name: &str, label: LabelId) -> Session {
    let mut session = Session::new(
        format!("/audio/{name}.wav"),
        format!("/out/{name}.txt"),
        selection(),
        run_models(),
        label,
        1_700_000_000_000,
    );
    session.name = name.to_owned();
    session.edited = 1_700_000_000_001;
    session.length = Some(SamplePos::new(16_000));
    session.last_viewed_row = Some(RowKey { region: 2, line: 1 });
    session.archived = true;
    session.status = SessionStatus::Done {
        lines: 12,
        length: SamplePos::new(16_000),
        skipped: Some(SkippedAudio {
            count: 2,
            first_at: SamplePos::new(400),
        }),
    };
    session
}

fn open_temp() -> (TempDir, Library) {
    let temp = tempfile::tempdir().expect("temp dir");
    let library = Library::open(&temp.path().join("data")).expect("open library");
    (temp, library)
}

fn env_path(key: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(key).expect("child env path"))
}

fn env_text(key: &str) -> String {
    std::env::var(key).expect("child env text")
}

fn raw_session(library: &Library, id: &SessionId) -> Session {
    let path = library
        .root()
        .join("records")
        .join(id.as_str())
        .join("record");
    let text = fs::read_to_string(path).expect("raw session");
    Session::decode(&text).expect("raw session decodes")
}

fn term_lines(vocabulary: &Vocabulary) -> Vec<String> {
    vocabulary.terms().iter().map(Term::encode_line).collect()
}

fn temp_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return found;
    };
    for entry in entries {
        let entry = entry.expect("folder entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains(".tmp") {
            found.push(entry.path());
        }
    }
    found
}

fn damaged_label_files(root: &Path) -> Vec<PathBuf> {
    damaged_files(root, "labels.damaged-")
}

fn damaged_queue_files(root: &Path) -> Vec<PathBuf> {
    damaged_files(root, "queue.damaged-")
}

fn damaged_files(root: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(root)
        .expect("read data root")
        .map(|entry| entry.expect("data root entry"))
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

fn wait_for_path(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_for_path_with_text(path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && text.contains('\n')
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ack {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn data_root_prefers_override_then_local_app_data() {
    assert_eq!(
        data_root_from(
            Some(OsStr::new("C:\\override")),
            Some(OsStr::new("C:\\local"))
        )
        .ok(),
        Some(PathBuf::from("C:\\override"))
    );
    assert_eq!(
        data_root_from(None, Some(OsStr::new("C:\\local"))).ok(),
        Some(PathBuf::from("C:\\local").join("umayado"))
    );
    assert_eq!(
        data_root_from(Some(OsStr::new("")), Some(OsStr::new("C:\\local"))).ok(),
        Some(PathBuf::from("C:\\local").join("umayado"))
    );
    assert!(matches!(
        data_root_from(None, None),
        Err(LibraryError::MissingDataRoot)
    ));
    assert!(matches!(
        data_root_from(Some(OsStr::new("")), Some(OsStr::new(""))),
        Err(LibraryError::MissingDataRoot)
    ));
}

#[test]
fn create_load_update_and_list_round_trip() {
    let (temp, library) = open_temp();
    let first = library
        .create(sample_session("first", LabelId::new(2)))
        .expect("create first");
    let second = library
        .create(sample_session("second", LabelId::new(3)))
        .expect("create second");
    assert_ne!(first, second);

    let loaded = library.load(&first).expect("load first");
    assert_eq!(loaded.name, "first");
    assert_eq!(loaded.label, LabelId::new(2));
    assert_eq!(
        library.journal_path(&first),
        temp.path()
            .join("data")
            .join("records")
            .join(first.as_str())
            .join("recognition.rsm")
    );

    let updated = library
        .update(&second, |session| {
            session.name = "renamed".to_owned();
            session.archived = false;
            session.status = SessionStatus::Failed {
                failure: Failure::Refused("理由\n".to_owned()),
                reached: SamplePos::new(160),
                settled: SamplePos::new(80),
            };
            session.edited = 99;
        })
        .expect("update second");
    assert_eq!(updated.name, "renamed");
    assert!(!updated.archived);
    assert_eq!(updated.label, LabelId::new(3));
    assert_eq!(library.load(&second).expect("load updated"), updated);

    let listing = library.list().expect("list");
    assert!(listing.unreadable.is_empty());
    let mut names: Vec<&str> = listing
        .sessions
        .iter()
        .map(|item| item.session.name.as_str())
        .collect();
    names.sort();
    assert_eq!(names, ["first", "renamed"]);
    assert!(listing.sessions.iter().any(|item| item.id == first));
    assert!(listing.sessions.iter().any(|item| item.id == second));

    assert!(matches!(
        library.load(&SessionId::parse("00000000000000000000000000000000").expect("id")),
        Err(LibraryError::NotFound(_))
    ));
    assert!(matches!(
        library.update(
            &SessionId::parse("00000000000000000000000000000000").expect("id"),
            |_| {}
        ),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn list_ignores_damaged_sessions_and_reports_them_separately() {
    let (_temp, library) = open_temp();
    let good = library
        .create(sample_session("good", LabelId::new(1)))
        .expect("create good");
    let bad_id = SessionId::parse("ffffffffffffffffffffffffffffffff").expect("id");
    let bad_dir = library.root().join("records").join(bad_id.as_str());
    fs::create_dir_all(&bad_dir).expect("bad dir");
    fs::write(bad_dir.join("record"), b"not a session").expect("bad session");
    let invalid_dir = library.root().join("records").join("not-a-session-id");
    fs::create_dir_all(&invalid_dir).expect("invalid dir");
    fs::write(invalid_dir.join("record"), b"whatever").expect("invalid session");

    let listing = library.list().expect("list");
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].id, good);
    assert!(
        listing
            .unreadable
            .iter()
            .any(|item| item.folder == bad_id.as_str())
    );
    assert!(
        listing
            .unreadable
            .iter()
            .any(|item| item.folder == "not-a-session-id")
    );
    assert!(matches!(
        library.load(&bad_id),
        Err(LibraryError::Session(_))
    ));
    assert_eq!(library.load(&good).expect("good loads").name, "good");
}

#[test]
fn cut_or_altered_session_file_never_loads_a_wrong_session() {
    let (_temp, library) = open_temp();
    let session = sample_session("damaged", LabelId::new(1));
    let id = library.create(session.clone()).expect("create");
    let path = library
        .root()
        .join("records")
        .join(id.as_str())
        .join("record");
    let original = fs::read(&path).expect("original session");
    for cut in 0..original.len() {
        fs::write(&path, &original[..cut]).expect("cut session");
        if let Ok(decoded) = library.load(&id) {
            assert_eq!(decoded, session, "cut at {cut} loaded a different session");
        }
    }
    fs::write(&path, &original).expect("restore session");
    assert_eq!(library.load(&id).expect("load restored"), session);
    for index in 0..original.len() {
        let mut altered = original.clone();
        altered[index] ^= 0xff;
        fs::write(&path, &altered).expect("alter session");
        assert!(library.load(&id).is_err(), "altering byte {index} loaded");
    }
    fs::write(&path, &original).expect("restore original");
    assert_eq!(library.load(&id).expect("load original"), session);
}

#[test]
fn list_reads_only_the_small_session_file() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("only-session", LabelId::new(1)))
        .expect("create");
    let dir = library.root().join("records").join(id.as_str());
    fs::create_dir_all(dir.join("recognition.rsm")).expect("journal placeholder");
    fs::write(dir.join("recognition.rsm").join("junk"), vec![0_u8; 1024]).expect("junk");
    let listing = library.list().expect("list");
    assert_eq!(listing.sessions.len(), 1);
    assert!(listing.unreadable.is_empty());
    assert_eq!(listing.sessions[0].session.name, "only-session");
}

#[test]
fn unknown_label_ids_read_as_the_first_label() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("orphan", LabelId::new(999)))
        .expect("create");
    assert_eq!(library.load(&id).expect("load").label, LabelId::new(1));
    let listing = library.list().expect("list");
    assert_eq!(listing.sessions[0].session.label, LabelId::new(1));
    let updated = library
        .update(&id, |session| session.edited = 5)
        .expect("update");
    assert_eq!(updated.label, LabelId::new(1));
    assert_eq!(library.load(&id).expect("load").label, LabelId::new(1));
}

#[test]
fn labels_are_loaded_and_changed_atomically() {
    let (_temp, library) = open_temp();
    assert_eq!(library.labels().expect("labels"), Labels::default());
    let (added, labels) = library.add_label("  確認中 ").expect("add");
    assert_eq!(added, LabelId::new(4));
    assert_eq!(labels.name_of(&added), "確認中");
    assert_eq!(library.labels().expect("reload"), labels);

    let renamed = library.rename_label(&added, "校正中").expect("rename");
    assert_eq!(renamed.name_of(&added), "校正中");
    let moved = library.move_label(&added, 0).expect("move");
    assert_eq!(moved.entries()[0].id, added);
    assert_eq!(library.labels().expect("reload moved"), moved);

    let mut session = sample_session("labelled", added);
    session.name = "labelled".to_owned();
    let id = library.create(session).expect("create");
    let after_remove = library
        .remove_label(&added, &LabelId::new(1))
        .expect("remove");
    assert!(!after_remove.contains(&added));
    assert_eq!(after_remove.entries()[0].id, LabelId::new(1));
    assert_eq!(library.load(&id).expect("load").label, LabelId::new(1));
    assert!(matches!(
        library.remove_label(&added, &LabelId::new(1)),
        Err(LibraryError::Labels(LabelError::UnknownLabel))
    ));
}

#[test]
fn removing_the_second_label_moves_its_sessions_to_the_first() {
    let (_temp, library) = open_temp();
    let first = library
        .create(sample_session("one", LabelId::new(2)))
        .expect("create");
    let second = library
        .create(sample_session("two", LabelId::new(3)))
        .expect("create");
    let labels = library
        .remove_label(&LabelId::new(2), &LabelId::new(1))
        .expect("remove");
    assert_eq!(labels.first().id, LabelId::new(1));
    assert_eq!(library.load(&first).expect("load").label, LabelId::new(1));
    assert_eq!(library.load(&second).expect("load").label, LabelId::new(3));
}

#[test]
fn removing_a_label_uses_the_chosen_takeover_and_validates_first() {
    let (_temp, library) = open_temp();
    let moving = library
        .create(sample_session("moving", LabelId::new(2)))
        .expect("create moving");
    let other = library
        .create(sample_session("other", LabelId::new(3)))
        .expect("create other");
    let labels_before = library.labels().expect("labels before");
    let raw_before = raw_session(&library, &moving);

    assert!(matches!(
        library.remove_label(&LabelId::new(2), &LabelId::new(2)),
        Err(LibraryError::Labels(LabelError::SameLabel))
    ));
    assert!(matches!(
        library.remove_label(&LabelId::new(2), &LabelId::new(99)),
        Err(LibraryError::Labels(LabelError::UnknownLabel))
    ));
    assert_eq!(raw_session(&library, &moving), raw_before);
    assert_eq!(library.labels().expect("labels unchanged"), labels_before);

    let labels = library
        .remove_label(&LabelId::new(2), &LabelId::new(3))
        .expect("remove to chosen");
    assert!(!labels.contains(&LabelId::new(2)));
    assert_eq!(raw_session(&library, &moving).label, LabelId::new(3));
    assert_eq!(raw_session(&library, &other).label, LabelId::new(3));
}

#[test]
fn removing_the_last_label_is_refused_and_changes_nothing() {
    let (_temp, library) = open_temp();
    library
        .remove_label(&LabelId::new(2), &LabelId::new(1))
        .expect("remove 2");
    library
        .remove_label(&LabelId::new(3), &LabelId::new(1))
        .expect("remove 3");
    assert_eq!(library.labels().expect("labels").len(), 1);
    assert!(matches!(
        library.remove_label(&LabelId::new(1), &LabelId::new(1)),
        Err(LibraryError::Labels(LabelError::LastLabel))
    ));
    assert_eq!(library.labels().expect("labels").len(), 1);
}

#[test]
fn label_removal_recovers_from_every_interrupted_session_move() {
    for moved in 0..=3 {
        let (_temp, library) = open_temp();
        let moving: Vec<SessionId> = (0..3)
            .map(|index| {
                library
                    .create(sample_session(&format!("moving-{index}"), LabelId::new(2)))
                    .expect("create")
            })
            .collect();
        let kept = library
            .create(sample_session("kept", LabelId::new(3)))
            .expect("create kept");
        for id in moving.iter().take(moved) {
            library
                .update(id, |session| session.label = LabelId::new(1))
                .expect("simulate step");
        }
        let before = library.labels().expect("labels before");
        assert!(before.contains(&LabelId::new(2)));
        let listing = library.list().expect("list before");
        assert_eq!(listing.sessions.len(), 4);
        assert!(
            listing
                .sessions
                .iter()
                .all(|item| before.contains(&item.session.label))
        );

        let labels = library
            .remove_label(&LabelId::new(2), &LabelId::new(1))
            .expect("finish removal");
        assert!(!labels.contains(&LabelId::new(2)));
        for id in moving.iter().chain(std::iter::once(&kept)) {
            let session = library.load(id).expect("load");
            assert!(labels.contains(&session.label), "session lost its label");
        }
        for id in &moving {
            assert_eq!(raw_session(&library, id).label, LabelId::new(1));
        }
        assert_eq!(raw_session(&library, &kept).label, LabelId::new(3));
    }
}

#[test]
fn label_removal_finishes_with_another_takeover_after_interruption() {
    let (_temp, library) = open_temp();
    let moving: Vec<SessionId> = (0..3)
        .map(|index| {
            library
                .create(sample_session(&format!("moving-{index}"), LabelId::new(2)))
                .expect("create")
        })
        .collect();
    let kept = library
        .create(sample_session("kept", LabelId::new(3)))
        .expect("create kept");
    for id in moving.iter().take(2) {
        library
            .update(id, |session| session.label = LabelId::new(1))
            .expect("simulate step");
    }

    let labels = library
        .remove_label(&LabelId::new(2), &LabelId::new(3))
        .expect("finish with another takeover");
    assert!(!labels.contains(&LabelId::new(2)));
    for id in moving.iter().take(2) {
        assert_eq!(raw_session(&library, id).label, LabelId::new(1));
    }
    assert_eq!(raw_session(&library, &moving[2]).label, LabelId::new(3));
    assert_eq!(raw_session(&library, &kept).label, LabelId::new(3));
    for id in moving.iter().chain(std::iter::once(&kept)) {
        let session = library.load(id).expect("load");
        assert!(labels.contains(&session.label), "session lost its label");
    }
}

#[test]
fn label_ids_are_not_reused_after_removal_and_reopen() {
    let (temp, library) = open_temp();
    let (added, _) = library.add_label("一時").expect("add");
    assert_eq!(added, LabelId::new(4));
    library
        .remove_label(&added, &LabelId::new(1))
        .expect("remove added");
    let (next, _) = library.add_label("次").expect("add next");
    assert_eq!(next, LabelId::new(5));
    library
        .remove_label(&next, &LabelId::new(1))
        .expect("remove next");
    drop(library);

    let reopened = Library::open(&temp.path().join("data")).expect("reopen");
    let (after_reopen, _) = reopened.add_label("再").expect("add after reopen");
    assert_eq!(after_reopen, LabelId::new(6));
}

#[test]
fn damaged_labels_are_kept_and_rebuilt_from_readable_sessions() {
    let (_temp, library) = open_temp();
    let two = library
        .create(sample_session("two", LabelId::new(2)))
        .expect("create two");
    let four = library
        .create(sample_session("four", LabelId::new(4)))
        .expect("create four");
    let seven = library
        .create(sample_session("seven", LabelId::new(7)))
        .expect("create seven");
    let bad_id = SessionId::parse("ffffffffffffffffffffffffffffffff").expect("id");
    let bad_dir = library.root().join("records").join(bad_id.as_str());
    fs::create_dir_all(&bad_dir).expect("bad dir");
    fs::write(bad_dir.join("record"), b"not a session").expect("bad session");
    let damaged = b"labels damaged \xff".to_vec();
    let labels_path = library.root().join("labels");
    fs::write(&labels_path, &damaged).expect("damage labels");

    let listing = library.list().expect("list does not hide sessions");
    assert!(listing.labels_rebuilt);
    let names: Vec<(u64, &str)> = listing
        .labels
        .entries()
        .iter()
        .map(|label| (label.id.value(), label.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            (1, "未着手"),
            (2, "修正中"),
            (3, "仕上げ済み"),
            (4, "ラベル 4"),
            (7, "ラベル 7"),
        ]
    );
    assert_eq!(listing.sessions.len(), 3);
    assert!(
        listing
            .unreadable
            .iter()
            .any(|item| item.folder == bad_id.as_str())
    );
    for (id, expected) in [(&two, 2), (&four, 4), (&seven, 7)] {
        let item = listing
            .sessions
            .iter()
            .find(|item| item.id == *id)
            .expect("session listed");
        assert_eq!(item.session.label, LabelId::new(expected));
    }
    let kept = damaged_label_files(library.root());
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).expect("kept damaged"), damaged);
    assert_eq!(library.labels().expect("labels now valid"), listing.labels);

    assert_eq!(
        library.load(&four).expect("load after rebuild").label,
        LabelId::new(4)
    );
    let updated = library
        .update(&two, |session| session.name = "updated".to_owned())
        .expect("update after rebuild");
    assert_eq!(updated.name, "updated");
    assert_eq!(updated.label, LabelId::new(2));
    let moved = library
        .move_label(&LabelId::new(7), 0)
        .expect("move after rebuild");
    assert_eq!(moved.entries()[0].id, LabelId::new(7));
    let renamed = library
        .rename_label(&LabelId::new(4), "四")
        .expect("rename after rebuild");
    assert_eq!(renamed.name_of(&LabelId::new(4)), "四");
    let (added, labels) = library.add_label("追加").expect("add after rebuild");
    assert_eq!(added, LabelId::new(8));
    assert_eq!(labels.name_of(&added), "追加");
    let labels = library
        .remove_label(&added, &LabelId::new(1))
        .expect("remove after rebuild");
    assert!(!labels.contains(&added));

    let second = b"second damage".to_vec();
    fs::write(&labels_path, &second).expect("damage labels again");
    let second_listing = library.list().expect("list after second damage");
    assert!(second_listing.labels_rebuilt);
    let kept = damaged_label_files(library.root());
    assert_eq!(kept.len(), 2);
    let kept_bytes: Vec<Vec<u8>> = kept
        .iter()
        .map(|path| fs::read(path).expect("kept damaged labels"))
        .collect();
    assert!(kept_bytes.contains(&damaged));
    assert!(kept_bytes.contains(&second));
    let ids: Vec<u64> = second_listing
        .labels
        .entries()
        .iter()
        .map(|label| label.id.value())
        .collect();
    assert_eq!(ids, [1, 2, 3, 4, 7]);
}

#[test]
fn each_entry_point_recovers_damaged_labels() {
    for entry in ["list", "load", "update", "labels", "rename"] {
        let (_temp, library) = open_temp();
        let id = library
            .create(sample_session("entry", LabelId::new(2)))
            .expect("create");
        let labels_path = library.root().join("labels");
        fs::write(&labels_path, b"damaged labels").expect("damage labels");
        match entry {
            "list" => {
                let listing = library.list().expect("list recovers");
                assert!(listing.labels_rebuilt);
                assert_eq!(listing.sessions[0].session.label, LabelId::new(2));
            }
            "load" => {
                assert_eq!(
                    library.load(&id).expect("load recovers").label,
                    LabelId::new(2)
                );
            }
            "update" => {
                let updated = library
                    .update(&id, |session| session.edited = 99)
                    .expect("update recovers");
                assert_eq!(updated.label, LabelId::new(2));
            }
            "labels" => {
                let labels = library.labels().expect("labels recovers");
                assert!(labels.contains(&LabelId::new(2)));
            }
            _ => {
                let labels = library
                    .rename_label(&LabelId::new(2), "変更")
                    .expect("rename recovers");
                assert_eq!(labels.name_of(&LabelId::new(2)), "変更");
            }
        }
        let text = fs::read_to_string(&labels_path).expect("rebuilt labels file");
        assert!(Labels::decode(&text).is_ok(), "{entry}");
        assert_eq!(damaged_label_files(library.root()).len(), 1, "{entry}");
    }
}

#[test]
fn the_queue_file_saves_reads_and_replaces_the_whole_order() {
    let (temp, library) = open_temp();
    assert_eq!(library.queue(), QueueRead::Missing);
    let one = library
        .create(sample_session("one", LabelId::new(1)))
        .expect("create one");
    let two = library
        .create(sample_session("two", LabelId::new(1)))
        .expect("create two");
    let three = library
        .create(sample_session("three", LabelId::new(1)))
        .expect("create three");
    library
        .save_queue(&[two.clone(), one.clone(), three.clone()])
        .expect("save queue");
    assert_eq!(
        library.queue(),
        QueueRead::Order(vec![two.clone(), one.clone(), three.clone()])
    );
    let queue_path = library.root().join("queue");
    let saved = fs::read_to_string(&queue_path).expect("queue text");
    assert_eq!(
        umayado_ui_model::session::decode_queue(&saved).expect("queue decodes"),
        vec![two.clone(), one.clone(), three.clone()]
    );
    library
        .save_queue(&[three.clone(), two.clone()])
        .expect("replace queue");
    assert_eq!(
        library.queue(),
        QueueRead::Order(vec![three.clone(), two.clone()])
    );
    library.save_queue(&[]).expect("save empty queue");
    assert_eq!(library.queue(), QueueRead::Order(Vec::new()));
    let leftover = library.root().join("queue.tmp");
    fs::write(&leftover, b"leftover queue temp").expect("leftover queue temp");
    library
        .save_queue(std::slice::from_ref(&one))
        .expect("replace leftover");
    assert!(!leftover.exists());
    assert_eq!(library.queue(), QueueRead::Order(vec![one.clone()]));
    drop(library);
    let reopened = Library::open(&temp.path().join("data")).expect("reopen");
    assert_eq!(reopened.queue(), QueueRead::Order(vec![one]));
}

#[test]
fn a_damaged_or_unreadable_queue_is_kept_and_reported() {
    let (_temp, library) = open_temp();
    let queue_path = library.root().join("queue");
    let first = b"damaged queue \xff".to_vec();
    fs::write(&queue_path, &first).expect("damage queue");
    assert_eq!(library.queue(), QueueRead::Unreadable);
    let kept = damaged_queue_files(library.root());
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).expect("kept damaged queue"), first);
    assert!(!queue_path.exists(), "damaged queue stayed in place");
    assert_eq!(library.queue(), QueueRead::Missing);

    let second = b"newer queue version".to_vec();
    fs::write(&queue_path, &second).expect("damage queue again");
    assert_eq!(library.queue(), QueueRead::Unreadable);
    let kept = damaged_queue_files(library.root());
    assert_eq!(kept.len(), 2);
    let kept_bytes: Vec<Vec<u8>> = kept
        .iter()
        .map(|path| fs::read(path).expect("kept damaged queue"))
        .collect();
    assert!(kept_bytes.contains(&first));
    assert!(kept_bytes.contains(&second));

    let blocker = library.root().join("queue");
    fs::create_dir(&blocker).expect("directory blocks queue");
    assert_eq!(library.queue(), QueueRead::Unreadable);
    assert!(blocker.is_dir());
    assert!(library.save_queue(&[]).is_err());
    assert!(blocker.is_dir());
}

#[test]
fn writes_replace_a_leftover_temporary_file() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("temp", LabelId::new(1)))
        .expect("create");
    let dir = library.root().join("records").join(id.as_str());
    let session_temp = dir.join("record.tmp");
    fs::write(&session_temp, b"leftover session temp").expect("leftover session temp");
    let updated = library
        .update(&id, |session| session.edited = 42)
        .expect("update replaces temp");
    assert_eq!(updated.edited, 42);
    assert!(!session_temp.exists());
    assert!(temp_files(&dir).is_empty());

    let labels_temp = library.root().join("labels.tmp");
    fs::write(&labels_temp, b"leftover labels temp").expect("leftover labels temp");
    library.add_label("追加").expect("add replaces temp");
    assert!(!labels_temp.exists());
    assert!(temp_files(library.root()).is_empty());
}

#[test]
fn delete_refuses_while_the_journal_is_locked_and_leaves_the_session_usable() {
    let (temp, library) = open_temp();
    let media = temp.path().join("audio.wav");
    let output = temp.path().join("output.txt");
    fs::write(&media, b"audio bytes").expect("media");
    fs::write(&output, b"transcript bytes").expect("output");
    let mut session = sample_session("busy", LabelId::new(1));
    session.recording = media.to_string_lossy().into_owned();
    session.output = output.to_string_lossy().into_owned();
    let id = library.create(session).expect("create");
    let other = library
        .create(sample_session("other", LabelId::new(1)))
        .expect("create other");

    let journal_path = library.journal_path(&id);
    fs::write(&journal_path, b"journal").expect("journal");
    let journal = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&journal_path)
        .expect("open journal");
    fs2::FileExt::lock_exclusive(&journal).expect("lock journal");

    assert!(matches!(
        library.delete(&id),
        Err(LibraryError::JournalBusy)
    ));
    assert_eq!(
        library.load(&id).expect("session still usable").name,
        "busy"
    );
    assert_eq!(library.list().expect("list").sessions.len(), 2);

    fs2::FileExt::unlock(&journal).expect("unlock journal");
    drop(journal);
    library.delete(&id).expect("delete after unlock");
    assert!(!library.root().join("records").join(id.as_str()).exists());
    assert_eq!(fs::read(&media).expect("media intact"), b"audio bytes");
    assert_eq!(
        fs::read(&output).expect("output intact"),
        b"transcript bytes"
    );
    assert_eq!(library.load(&other).expect("other intact").name, "other");
    assert_eq!(library.list().expect("list").sessions.len(), 1);
    library.delete(&id).expect("delete is idempotent");
    assert!(matches!(library.load(&id), Err(LibraryError::NotFound(_))));
}

#[test]
fn delete_rejects_a_non_folder_at_the_session_path() {
    let (_temp, library) = open_temp();
    let id = SessionId::parse("0123456789abcdef0123456789abcdef").expect("id");
    let path = library.root().join("records").join(id.as_str());
    fs::write(&path, b"not a folder").expect("file");
    assert!(matches!(library.delete(&id), Err(LibraryError::UnsafePath)));
    assert!(path.exists());
}

#[test]
fn open_removes_leftover_tombstones_and_list_ignores_them() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let id = library
        .create(sample_session("kept", LabelId::new(1)))
        .expect("create");
    let leftover = root
        .join("records")
        .join(format!(".deleting-{}-0-0", id.as_str()));
    fs::create_dir_all(leftover.join("nested")).expect("leftover");
    fs::write(leftover.join("nested").join("file"), b"left").expect("leftover file");
    assert_eq!(library.list().expect("list").sessions.len(), 1);
    assert!(library.list().expect("list").unreadable.is_empty());
    drop(library);

    let reopened = Library::open(&root).expect("reopen");
    assert!(!leftover.exists());
    assert_eq!(reopened.list().expect("list").sessions.len(), 1);
}

#[cfg(unix)]
#[test]
fn delete_is_done_once_renamed_even_when_removal_fails() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let id = library
        .create(sample_session("locked", LabelId::new(1)))
        .expect("create");
    let dir = root.join("records").join(id.as_str());
    let nested = dir.join("nested");
    fs::create_dir(&nested).expect("nested");
    fs::write(nested.join("file"), b"held").expect("nested file");
    let mut permissions = fs::metadata(&nested).expect("meta").permissions();
    permissions.set_mode(0o500);
    fs::set_permissions(&nested, permissions).expect("lock nested");

    library.delete(&id).expect("delete returns after rename");
    assert!(!dir.exists());
    let mut leftovers: Vec<PathBuf> = fs::read_dir(root.join("records"))
        .expect("sessions root")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".deleting-"))
        })
        .collect();
    for leftover in &leftovers {
        let nested = leftover.join("nested");
        if nested.exists() {
            let mut permissions = fs::metadata(&nested).expect("meta").permissions();
            permissions.set_mode(0o700);
            fs::set_permissions(&nested, permissions).expect("unlock nested");
        }
    }
    let reopened = Library::open(&root).expect("reopen");
    for leftover in leftovers.drain(..) {
        assert!(!leftover.exists());
    }
    assert!(reopened.list().expect("list").sessions.is_empty());
}

#[test]
fn open_survives_a_leftover_it_cannot_remove_and_retries() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    library
        .create(sample_session("kept", LabelId::new(1)))
        .expect("create kept");
    let leftover = root.join("records").join(".deleting-leftover-held");
    let nested = leftover.join("nested");
    fs::create_dir_all(&nested).expect("leftover");
    let held_path = nested.join("held");
    fs::write(&held_path, b"held").expect("held file");
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let held = options.open(&held_path).expect("open held file");
    drop(library);

    let reopened = Library::open(&root).expect("open with held leftover");
    let listing = reopened.list().expect("list with held leftover");
    assert_eq!(listing.sessions.len(), 1);
    assert!(listing.unreadable.is_empty());
    #[cfg(windows)]
    assert!(leftover.exists());
    #[cfg(not(windows))]
    assert!(!leftover.exists());
    drop(held);

    let reopened_again = Library::open(&root).expect("open after release");
    assert!(!leftover.exists());
    assert_eq!(
        reopened_again
            .list()
            .expect("list after release")
            .sessions
            .len(),
        1
    );
}

#[test]
fn list_500_sessions_within_the_budget() {
    let (_temp, library) = open_temp();
    for index in 0..500 {
        let mut session = sample_session(&format!("session-{index:03}"), LabelId::new(1));
        session.created = index;
        library.create(session).expect("create session");
    }
    let mut times = Vec::new();
    let mut listing = None;
    for _ in 0..5 {
        let started = Instant::now();
        listing = Some(library.list().expect("list"));
        times.push(started.elapsed());
    }
    let listing = listing.expect("listed");
    assert_eq!(listing.sessions.len(), 500);
    assert!(listing.unreadable.is_empty());
    eprintln!(
        "listing 500 sessions took {:?} ms",
        times
            .iter()
            .map(|time| time.as_secs_f64() * 1000.0)
            .collect::<Vec<_>>()
    );
    times.sort();
    let elapsed = times[times.len() / 2];
    if !cfg!(debug_assertions) {
        assert!(
            elapsed < Duration::from_millis(200),
            "listing 500 sessions took {:?}",
            elapsed
        );
    }
}

#[test]
fn child_helper() {
    let Ok(mode) = std::env::var(CHILD_MODE) else {
        return;
    };
    match mode.as_str() {
        "update" => child_update(),
        "field" => child_field(&env_text(CHILD_SIDE)),
        "labels" => child_labels(&env_text(CHILD_SIDE)),
        "vocabulary" => child_vocabulary(&env_text(CHILD_SIDE)),
        "vocabulary_kill" => child_vocabulary_kill(),
        "root" => child_root(),
        "create_blocked" => child_create_blocked(),
        other => assert_eq!(other, "update", "unknown child mode"),
    }
}

fn child_root() {
    let ack = env_path(CHILD_ACK);
    let text = match crate::default_data_root() {
        Ok(path) => format!("ok:{}", path.display()),
        Err(LibraryError::MissingDataRoot) => "missing".to_owned(),
        Err(error) => format!("err:{error}"),
    };
    fs::write(ack, text).expect("write root ack");
}

fn child_create_blocked() {
    let root = env_path(CHILD_ROOT);
    let ack = env_path(CHILD_ACK);
    let result = Library::open(&root).and_then(|library| {
        let records = library.root().join("records");
        fs::remove_dir_all(&records)?;
        fs::write(&records, b"blocked")?;
        library.create(sample_session("blocked", LabelId::new(1)))
    });
    let text = match result {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("err:{error}"),
    };
    fs::write(ack, text).expect("write create ack");
}

fn child_update() {
    let root = env_path(CHILD_ROOT);
    let id = SessionId::parse(&env_text(CHILD_ID)).expect("id");
    let ack = env_path(CHILD_ACK);
    let library = Library::open(&root).expect("open");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ack)
        .expect("ack file");
    loop {
        let mut acked = 0_u64;
        library
            .update(&id, |session| {
                let next = session
                    .last_viewed_row
                    .map_or(1, |row| row.region.saturating_add(1));
                session.last_viewed_row = Some(RowKey {
                    region: next,
                    line: 0,
                });
                session.edited = session.edited.saturating_add(1);
                acked = u64::try_from(next).unwrap_or(u64::MAX);
            })
            .expect("update");
        writeln!(file, "{acked}").expect("write ack");
        file.flush().expect("flush ack");
    }
}

fn child_field(side: &str) {
    let root = env_path(CHILD_ROOT);
    let id = SessionId::parse(&env_text(CHILD_ID)).expect("id");
    let ready = env_path(CHILD_READY);
    let go = env_path(CHILD_GO);
    let done = env_path(CHILD_DONE);
    let library = Library::open(&root).expect("open");
    fs::write(&ready, b"ready").expect("ready");
    wait_for_path(&go, Duration::from_secs(5));
    for step in 1..=80_u64 {
        if side == "a" {
            library
                .update(&id, |session| {
                    session.edited = step;
                    session.name = format!("A-{step}");
                })
                .expect("field a");
        } else {
            library
                .update(&id, |session| {
                    session.length = Some(SamplePos::new(step));
                    session.archived = step & 1 == 0;
                })
                .expect("field b");
        }
    }
    fs::write(&done, b"done").expect("done");
}

fn child_labels(side: &str) {
    let root = env_path(CHILD_ROOT);
    let ready = env_path(CHILD_READY);
    let go = env_path(CHILD_GO);
    let done = env_path(CHILD_DONE);
    let library = Library::open(&root).expect("open");
    fs::write(&ready, b"ready").expect("ready");
    wait_for_path(&go, Duration::from_secs(5));
    for step in 1..=20_u64 {
        library
            .add_label(&format!("{side}-{step}"))
            .expect("add label");
    }
    fs::write(&done, b"done").expect("done");
}

fn child_vocabulary(side: &str) {
    let root = env_path(CHILD_ROOT);
    let ready = env_path(CHILD_READY);
    let go = env_path(CHILD_GO);
    let done = env_path(CHILD_DONE);
    let library = Library::open(&root).expect("open");
    fs::write(&ready, b"ready").expect("ready");
    wait_for_path(&go, Duration::from_secs(5));
    for step in 1..=20_u64 {
        let mut vocabulary = library
            .load_vocabulary()
            .expect("load vocabulary")
            .vocabulary;
        vocabulary
            .add(Term::parse(&format!("{side}-{step}")).expect("term"))
            .expect("add term");
        library
            .save_vocabulary(&vocabulary)
            .expect("save vocabulary");
    }
    fs::write(&done, b"done").expect("done");
}

fn child_vocabulary_kill() {
    let root = env_path(CHILD_ROOT);
    let ack = env_path(CHILD_ACK);
    let library = Library::open(&root).expect("open");
    let mut vocabulary = library
        .load_vocabulary()
        .expect("load vocabulary")
        .vocabulary;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ack)
        .expect("ack file");
    let mut step = 0_u64;
    loop {
        step += 1;
        vocabulary
            .add(Term::parse(&format!("語{step}")).expect("term"))
            .expect("add term");
        library
            .save_vocabulary(&vocabulary)
            .expect("save vocabulary");
        writeln!(file, "{step}").expect("write ack");
        file.flush().expect("flush ack");
    }
}

fn spawn_child(mode: &str, side: Option<&str>, env: &[(&str, String)]) -> std::process::Child {
    let mut command = Command::new(std::env::current_exe().expect("current exe"));
    command
        .args(["tests::child_helper", "--exact", "--nocapture"])
        .env(CHILD_MODE, mode)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(side) = side {
        command.env(CHILD_SIDE, side);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command.spawn().expect("spawn child")
}

#[test]
fn two_processes_update_different_fields_without_loss() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let mut session = sample_session("shared", LabelId::new(1));
    session.name = "start".to_owned();
    session.edited = 0;
    session.length = None;
    session.archived = false;
    session.last_viewed_row = None;
    let id = library.create(session).expect("create");
    let go = temp.path().join("go");
    let ready_a = temp.path().join("ready-a");
    let ready_b = temp.path().join("ready-b");
    let done_a = temp.path().join("done-a");
    let done_b = temp.path().join("done-b");
    let common = [
        (CHILD_ROOT, root.to_string_lossy().into_owned()),
        (CHILD_ID, id.to_string()),
        (CHILD_GO, go.to_string_lossy().into_owned()),
    ];
    let env_a: Vec<(&str, String)> = common
        .iter()
        .cloned()
        .chain([
            (CHILD_READY, ready_a.to_string_lossy().into_owned()),
            (CHILD_DONE, done_a.to_string_lossy().into_owned()),
        ])
        .collect();
    let env_b: Vec<(&str, String)> = common
        .iter()
        .cloned()
        .chain([
            (CHILD_READY, ready_b.to_string_lossy().into_owned()),
            (CHILD_DONE, done_b.to_string_lossy().into_owned()),
        ])
        .collect();
    let mut child_a = spawn_child("field", Some("a"), &env_a);
    let mut child_b = spawn_child("field", Some("b"), &env_b);
    wait_for_path(&ready_a, Duration::from_secs(5));
    wait_for_path(&ready_b, Duration::from_secs(5));
    fs::write(&go, b"go").expect("go");
    assert!(child_a.wait().expect("wait a").success());
    assert!(child_b.wait().expect("wait b").success());
    wait_for_path(&done_a, Duration::from_secs(5));
    wait_for_path(&done_b, Duration::from_secs(5));

    let stored = library.load(&id).expect("load");
    assert_eq!(stored.edited, 80);
    assert_eq!(stored.name, "A-80");
    assert_eq!(stored.length, Some(SamplePos::new(80)));
    assert!(stored.archived);
}

#[test]
fn two_processes_adding_labels_without_loss() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let _library = Library::open(&root).expect("open");
    let go = temp.path().join("go");
    let ready_a = temp.path().join("ready-a");
    let ready_b = temp.path().join("ready-b");
    let done_a = temp.path().join("done-a");
    let done_b = temp.path().join("done-b");
    let common = [
        (CHILD_ROOT, root.to_string_lossy().into_owned()),
        (CHILD_GO, go.to_string_lossy().into_owned()),
    ];
    let env_a: Vec<(&str, String)> = common
        .iter()
        .cloned()
        .chain([
            (CHILD_READY, ready_a.to_string_lossy().into_owned()),
            (CHILD_DONE, done_a.to_string_lossy().into_owned()),
        ])
        .collect();
    let env_b: Vec<(&str, String)> = common
        .iter()
        .cloned()
        .chain([
            (CHILD_READY, ready_b.to_string_lossy().into_owned()),
            (CHILD_DONE, done_b.to_string_lossy().into_owned()),
        ])
        .collect();
    let mut child_a = spawn_child("labels", Some("A"), &env_a);
    let mut child_b = spawn_child("labels", Some("B"), &env_b);
    wait_for_path(&ready_a, Duration::from_secs(5));
    wait_for_path(&ready_b, Duration::from_secs(5));
    fs::write(&go, b"go").expect("go");
    assert!(child_a.wait().expect("wait a").success());
    assert!(child_b.wait().expect("wait b").success());
    wait_for_path(&done_a, Duration::from_secs(5));
    wait_for_path(&done_b, Duration::from_secs(5));

    let library = Library::open(&root).expect("reopen");
    let labels = library.labels().expect("labels");
    assert_eq!(labels.len(), 43);
    let names: std::collections::BTreeSet<String> = labels
        .entries()
        .iter()
        .map(|label| label.name.clone())
        .collect();
    for step in 1..=20 {
        assert!(names.contains(&format!("A-{step}")));
        assert!(names.contains(&format!("B-{step}")));
    }
    let mut ids = std::collections::BTreeSet::new();
    for label in labels.entries() {
        assert!(ids.insert(label.id), "duplicate label id");
    }
}

#[test]
fn two_processes_adding_vocabulary_without_loss() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let _library = Library::open(&root).expect("open");
    let go = temp.path().join("go");
    let ready_a = temp.path().join("ready-a");
    let ready_b = temp.path().join("ready-b");
    let done_a = temp.path().join("done-a");
    let done_b = temp.path().join("done-b");
    let common = [
        (CHILD_ROOT, root.to_string_lossy().into_owned()),
        (CHILD_GO, go.to_string_lossy().into_owned()),
    ];
    let env_a: Vec<(&str, String)> = common
        .iter()
        .cloned()
        .chain([
            (CHILD_READY, ready_a.to_string_lossy().into_owned()),
            (CHILD_DONE, done_a.to_string_lossy().into_owned()),
        ])
        .collect();
    let env_b: Vec<(&str, String)> = common
        .iter()
        .cloned()
        .chain([
            (CHILD_READY, ready_b.to_string_lossy().into_owned()),
            (CHILD_DONE, done_b.to_string_lossy().into_owned()),
        ])
        .collect();
    let mut child_a = spawn_child("vocabulary", Some("A"), &env_a);
    let mut child_b = spawn_child("vocabulary", Some("B"), &env_b);
    wait_for_path(&ready_a, Duration::from_secs(5));
    wait_for_path(&ready_b, Duration::from_secs(5));
    fs::write(&go, b"go").expect("go");
    assert!(child_a.wait().expect("wait a").success());
    assert!(child_b.wait().expect("wait b").success());
    wait_for_path(&done_a, Duration::from_secs(5));
    wait_for_path(&done_b, Duration::from_secs(5));

    let library = Library::open(&root).expect("reopen");
    let loaded = library.load_vocabulary().expect("load vocabulary");
    assert_eq!(loaded.status, VocabularyStatus::Clean);
    assert_eq!(loaded.vocabulary.len(), 40);
    let lines = term_lines(&loaded.vocabulary);
    for step in 1..=20 {
        assert!(lines.contains(&format!("A-{step}")));
        assert!(lines.contains(&format!("B-{step}")));
    }
}

#[test]
fn killed_child_keeps_every_acknowledged_vocabulary_term() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let _library = Library::open(&root).expect("open");
    let ack = temp.path().join("acks");
    let mut seed = 0x5eed_1234_u64;

    for trial in 0..200 {
        let _ = fs::remove_file(&ack);
        let _ = fs::remove_file(root.join("vocabulary"));
        let _ = fs::remove_file(root.join("vocabulary.tmp"));
        let env = vec![
            (CHILD_ROOT, root.to_string_lossy().into_owned()),
            (CHILD_ACK, ack.to_string_lossy().into_owned()),
        ];
        let mut child = spawn_child("vocabulary_kill", None, &env);
        wait_for_path_with_text(&ack, Duration::from_secs(5));
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        std::thread::sleep(Duration::from_millis(seed % 4));
        let _ = child.kill();
        let _ = child.wait();

        let text = fs::read_to_string(&ack).unwrap_or_default();
        let last_ack = text
            .split_inclusive('\n')
            .filter_map(|line| line.strip_suffix('\n'))
            .filter_map(|line| line.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        assert!(
            last_ack > 0,
            "trial {trial}: no vocabulary save was acknowledged"
        );
        let library = Library::open(&root).expect("reopen");
        let loaded = library
            .load_vocabulary()
            .expect("stored vocabulary decodes");
        assert_eq!(loaded.status, VocabularyStatus::Clean, "trial {trial}");
        let lines = term_lines(&loaded.vocabulary);
        for step in 1..=last_ack {
            let expected = format!("語{step}");
            assert!(
                lines.contains(&expected),
                "trial {trial}: missing {expected}"
            );
        }
    }
}

#[test]
fn vocabulary_save_failure_leaves_file_unchanged_and_retry_keeps_old_terms() {
    let (_temp, library) = open_temp();
    let old = Vocabulary::decode("旧=フルイ").expect("old vocabulary");
    library.save_vocabulary(&old).expect("save old vocabulary");
    let path = library.vocabulary_path();
    let before = fs::read(&path).expect("read old file");
    let desired = Vocabulary::decode("旧=フルイ\n新=アタラシイ").expect("desired vocabulary");
    let blocker = library.root().join("vocabulary.tmp");
    fs::create_dir(&blocker).expect("block vocabulary temporary path");
    let result = library.save_vocabulary(&desired);
    assert!(matches!(&result, Err(LibraryError::Io(_))), "{result:?}");
    assert_eq!(fs::read(&path).expect("read after failure"), before);
    fs::remove_dir(&blocker).expect("remove blocker");
    library.save_vocabulary(&desired).expect("retry save");
    let reopened = Library::open(library.root()).expect("reopen");
    let loaded = reopened.load_vocabulary().expect("load after retry");
    assert_eq!(loaded.status, VocabularyStatus::Clean);
    assert_eq!(
        term_lines(&loaded.vocabulary),
        ["旧=フルイ", "新=アタラシイ"]
    );
}

#[test]
fn vocabulary_conflicts_leave_the_file_unchanged() {
    let cases = [
        ("A=エー\nB=ビー", "A=エー2\nB=ビー", "B=ビー"),
        ("A=エー\nB=ビー", "B=ビー", "A=エー2\nB=ビー"),
        ("用語=ヨウゴ", "用語甲=ヨウゴ", "用語乙=ヨウゴ"),
    ];
    for (initial, winner, loser) in cases {
        let (_temp, library) = open_temp();
        library
            .save_vocabulary(&Vocabulary::decode(initial).expect("initial vocabulary"))
            .expect("save initial vocabulary");
        let one = Library::open(library.root()).expect("open one");
        one.load_vocabulary().expect("load one");
        let two = Library::open(library.root()).expect("open two");
        two.load_vocabulary().expect("load two");
        one.save_vocabulary(&Vocabulary::decode(winner).expect("winning vocabulary"))
            .expect("first save");
        let path = library.vocabulary_path();
        let before_conflict = fs::read(&path).expect("read first save");
        let result = two.save_vocabulary(&Vocabulary::decode(loser).expect("losing vocabulary"));
        assert!(
            matches!(result, Err(LibraryError::VocabularyConflict)),
            "{winner:?} then {loser:?}: {result:?}"
        );
        assert_eq!(
            fs::read(&path).expect("read after conflict"),
            before_conflict
        );
    }
}

#[test]
fn killed_child_keeps_every_acknowledged_update() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let mut session = sample_session("killed", LabelId::new(1));
    session.edited = 0;
    session.last_viewed_row = None;
    session.status = SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    };
    let id = library.create(session).expect("create");
    let ack = temp.path().join("acks");
    let mut seed = 0x5eed_1234_u64;

    for trial in 0..200 {
        let _ = fs::remove_file(&ack);
        let env = vec![
            (CHILD_ROOT, root.to_string_lossy().into_owned()),
            (CHILD_ID, id.to_string()),
            (CHILD_ACK, ack.to_string_lossy().into_owned()),
        ];
        let mut child = spawn_child("update", None, &env);
        wait_for_path_with_text(&ack, Duration::from_secs(5));
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        std::thread::sleep(Duration::from_millis(seed % 4));
        let _ = child.kill();
        let _ = child.wait();

        let text = fs::read_to_string(&ack).unwrap_or_default();
        let last_ack = text
            .split_inclusive('\n')
            .filter_map(|line| line.strip_suffix('\n'))
            .filter_map(|line| line.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        let stored = library.load(&id).expect("stored session decodes");
        assert!(last_ack > 0, "trial {trial}: no update was acknowledged");
        let stored_region = stored
            .last_viewed_row
            .map_or(0, |row| u64::try_from(row.region).unwrap_or(u64::MAX));
        assert!(
            stored_region >= last_ack,
            "trial {trial}: acked {last_ack} but stored {stored_region}"
        );
        assert_eq!(
            stored.edited, stored_region,
            "trial {trial}: fields were not updated together"
        );
        let session_dir = root.join("records").join(id.as_str());
        assert!(
            temp_files(&session_dir).len() <= 1,
            "trial {trial}: more than one temporary file in the session folder"
        );
        assert!(
            temp_files(&root).len() <= 1,
            "trial {trial}: more than one temporary file in the data root"
        );
    }
}

#[test]
fn labels_io_error_still_lists_sessions_and_preserves_their_labels() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("kept", LabelId::new(2)))
        .expect("create");
    let labels_path = library.root().join("labels");
    fs::create_dir(&labels_path).expect("directory blocks labels");

    let listing = library.list().expect("list with unreadable labels");
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].session.label, LabelId::new(2));
    assert_eq!(
        library
            .load(&id)
            .expect("load with unreadable labels")
            .label,
        LabelId::new(2)
    );
    let updated = library
        .update(&id, |session| session.name = "changed".to_owned())
        .expect("update with unreadable labels");
    assert_eq!(updated.name, "changed");
    assert_eq!(updated.label, LabelId::new(2));
    let raw = raw_session(&library, &id);
    assert_eq!(raw.name, "changed");
    assert_eq!(raw.label, LabelId::new(2));
    library
        .create(sample_session("new", LabelId::new(1)))
        .expect("create with unreadable labels");
    assert!(matches!(
        library.remove_label(&LabelId::new(2), &LabelId::new(1)),
        Err(LibraryError::Io(_))
    ));
    assert!(damaged_label_files(library.root()).is_empty());
    assert!(labels_path.is_dir());

    fs::remove_dir(&labels_path).expect("remove blocker");
    let listing = library.list().expect("list after removing blocker");
    assert!(!listing.labels_rebuilt);
    assert_eq!(listing.sessions.len(), 2);
    assert_eq!(
        library.load(&id).expect("load after").label,
        LabelId::new(2)
    );
}

#[test]
#[cfg(windows)]
fn labels_held_by_another_process_do_not_hide_sessions_and_return_afterwards() {
    use std::os::windows::fs::OpenOptionsExt;

    let (_temp, library) = open_temp();
    let (added, labels) = library.add_label("確認中").expect("add label");
    let id = library
        .create(sample_session("kept", added))
        .expect("create session");
    let labels_path = library.root().join("labels");
    let before = fs::read(&labels_path).expect("labels before");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&labels_path)
        .expect("hold labels");
    let listing = library.list().expect("list while labels are held");
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].session.label, added);
    let updated = library
        .update(&id, |session| session.name = "changed".to_owned())
        .expect("update while labels are held");
    assert_eq!(updated.name, "changed");
    assert_eq!(raw_session(&library, &id).label, added);
    library
        .create(sample_session("new", LabelId::new(1)))
        .expect("create while labels are held");
    drop(held);

    let listing = library.list().expect("list after labels are released");
    assert_eq!(listing.sessions.len(), 2);
    assert_eq!(listing.labels, labels);
    assert_eq!(listing.labels.name_of(&added), "確認中");
    assert_eq!(fs::read(&labels_path).expect("labels unchanged"), before);
}

#[test]
#[cfg(windows)]
fn damaged_read_only_labels_are_not_overwritten_and_sessions_stay_visible() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("kept", LabelId::new(1)))
        .expect("create");
    let session_path = library
        .root()
        .join("records")
        .join(id.as_str())
        .join("record");
    let before_session = fs::read(&session_path).expect("session before");
    let labels = library.root().join("labels");
    fs::write(&labels, [0xff]).expect("damage labels");
    let permissions = fs::metadata(&labels)
        .expect("labels metadata")
        .permissions();
    let mut read_only = permissions.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&labels, read_only).expect("make labels read only");

    let result = library.list();
    let after_labels = fs::read(&labels).expect("labels after");
    fs::set_permissions(&labels, permissions).expect("restore labels permissions");
    assert_eq!(after_labels, [0xff]);
    assert_eq!(
        fs::read(&session_path).expect("session after"),
        before_session
    );
    let listing = result.expect("list with damaged read-only labels");
    assert_eq!(listing.sessions.len(), 1);
    assert!(!listing.labels_rebuilt);
    assert_eq!(listing.sessions[0].session.label, LabelId::new(1));
    let updated = library
        .update(&id, |session| session.name = "changed".to_owned())
        .expect("update with damaged read-only labels");
    assert_eq!(updated.name, "changed");
    assert_eq!(raw_session(&library, &id).label, LabelId::new(1));
    library
        .create(sample_session("new", LabelId::new(1)))
        .expect("create with damaged read-only labels");
}

#[test]
fn deleting_the_first_label_moves_sessions_with_unknown_labels_to_the_chosen_target() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("orphan", LabelId::new(999)))
        .expect("create");
    assert_eq!(
        library.list().expect("list before").sessions[0]
            .session
            .label,
        LabelId::new(1)
    );
    library
        .remove_label(&LabelId::new(1), &LabelId::new(3))
        .expect("remove first label");
    assert_eq!(raw_session(&library, &id).label, LabelId::new(3));
    assert_eq!(
        library.load(&id).expect("load after").label,
        LabelId::new(3)
    );
    assert_eq!(
        library.list().expect("list after").sessions[0]
            .session
            .label,
        LabelId::new(3)
    );
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create fixture copy");
    for entry in fs::read_dir(from).expect("read fixture source") {
        let entry = entry.expect("fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("fixture entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

#[test]
fn a_library_written_by_the_shipped_app_lists_and_opens_the_same_sessions() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("shipped-library");
    let temp = tempfile::tempdir().expect("temp dir");
    copy_tree(&fixture, temp.path());
    let library = Library::open(temp.path()).expect("open fixture");
    let listing = library.list().expect("list fixture");
    assert!(listing.unreadable.is_empty());
    assert_eq!(listing.sessions.len(), 4);
    assert_eq!(listing.labels.entries().len(), 5);
    assert_eq!(listing.labels.name_of(&LabelId::new(4)), "顧客");
    assert_eq!(listing.labels.name_of(&LabelId::new(5)), "復習");

    let mut sessions = listing.sessions.clone();
    sessions.sort_by(|left, right| left.session.name.cmp(&right.session.name));
    let names: Vec<&str> = sessions
        .iter()
        .map(|stored| stored.session.name.as_str())
        .collect();
    assert_eq!(names, ["会議A", "会議B", "会議C", "会議D"]);

    let done = &sessions[0].session;
    assert_eq!(done.label, LabelId::new(4));
    assert!(!done.archived);
    assert_eq!(
        done.status,
        SessionStatus::Done {
            lines: 3,
            length: SamplePos::new(192_000),
            skipped: Some(SkippedAudio {
                count: 1,
                first_at: SamplePos::new(400),
            }),
        }
    );
    assert_eq!(done.last_viewed_row, Some(RowKey { region: 2, line: 3 }));
    assert_eq!(done.last_top_row, Some(RowKey { region: 1, line: 1 }));

    let interrupted = &sessions[1].session;
    assert_eq!(interrupted.label, LabelId::new(5));
    assert!(!interrupted.archived);
    assert_eq!(
        interrupted.status,
        SessionStatus::Interrupted {
            reached: SamplePos::new(80_000),
            settled: SamplePos::new(64_000),
        }
    );
    assert_eq!(
        interrupted.last_viewed_row,
        Some(RowKey { region: 1, line: 2 })
    );
    assert_eq!(interrupted.last_top_row, None);

    let failed = &sessions[2].session;
    assert_eq!(failed.label, LabelId::new(2));
    assert!(!failed.archived);
    assert_eq!(
        failed.status,
        SessionStatus::Failed {
            failure: Failure::Refused("モデルのファイルが見つかりません".to_owned()),
            reached: SamplePos::new(32_000),
            settled: SamplePos::new(16_000),
        }
    );
    assert_eq!(failed.last_viewed_row, None);
    assert_eq!(failed.last_top_row, Some(RowKey { region: 0, line: 1 }));

    let archived = &sessions[3].session;
    assert_eq!(archived.label, LabelId::new(4));
    assert!(archived.archived);
    assert_eq!(
        archived.status,
        SessionStatus::Done {
            lines: 1,
            length: SamplePos::new(16_000),
            skipped: None,
        }
    );
    assert_eq!(
        archived.last_viewed_row,
        Some(RowKey { region: 0, line: 0 })
    );
    assert_eq!(archived.last_top_row, Some(RowKey { region: 0, line: 0 }));

    for stored in &listing.sessions {
        assert_eq!(stored.session.threads, None);
        assert!(!stored.session.unseen);
        assert!(stored.session.vocabulary.is_empty());
        assert_eq!(
            library.load(&stored.id).expect("open fixture"),
            stored.session
        );
    }
    let loaded = library.load_vocabulary().expect("load vocabulary");
    assert_eq!(loaded.status, VocabularyStatus::Clean);
    assert!(loaded.vocabulary.is_empty());
    assert_eq!(library.queue(), QueueRead::Missing);
}

#[test]
fn vocabulary_fixture_keeps_saved_terms_sessions_and_hand_edit() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("vocabulary-library");
    let temp = tempfile::tempdir().expect("temp dir");
    copy_tree(&fixture, temp.path());
    let library = Library::open(temp.path()).expect("open fixture");
    let loaded = library.load_vocabulary().expect("load vocabulary");
    assert_eq!(loaded.status, VocabularyStatus::Clean);
    assert_eq!(
        term_lines(&loaded.vocabulary),
        [
            "Wi-Fi=ワイファイ",
            "光の玉=ヒカリノタマ,ヒカリ",
            "API=エーピーアイ"
        ]
    );
    let done = SessionId::parse("c4ba2f0f35bf0e14613060f1b166fe0b").expect("done id");
    let paused = SessionId::parse("d301239a8601836ab97666f39d1d02bb").expect("paused id");
    for id in [&done, &paused] {
        let session = library.load(id).expect("load fixture session");
        assert_eq!(
            term_lines(&session.vocabulary),
            ["Wi-Fi=ワイファイ", "光の玉=ヒカリノタマ,ヒカリ"]
        );
    }
    let edits = library.load_edits(&done).expect("load hand edit");
    assert_eq!(edits.status, EditsStatus::Clean);
    assert_eq!(
        edits.history.active_ops(),
        [EditOp::SetRowText {
            row: RowId::Recognised(RowKey { region: 0, line: 0 }),
            text: "手で直した行です。ワイファイの確認です。".to_owned(),
        }]
    );
    let mut vocabulary = loaded.vocabulary;
    vocabulary
        .add(Term::parse("新語=シンゴ").expect("new term"))
        .expect("add term");
    library
        .save_vocabulary(&vocabulary)
        .expect("save vocabulary");
    let reopened = Library::open(temp.path()).expect("reopen fixture");
    let saved = reopened.load_vocabulary().expect("load saved vocabulary");
    assert_eq!(saved.status, VocabularyStatus::Clean);
    assert_eq!(
        term_lines(&saved.vocabulary),
        [
            "Wi-Fi=ワイファイ",
            "光の玉=ヒカリノタマ,ヒカリ",
            "API=エーピーアイ",
            "新語=シンゴ",
        ]
    );
}

fn storage_config() -> proptest::test_runner::Config {
    proptest::test_runner::Config {
        cases: 32,
        failure_persistence: None,
        ..Default::default()
    }
}

fn session_from_bytes(bytes: &[u8]) -> Session {
    let byte = |index: usize| bytes.get(index).copied().unwrap_or(0);
    let number = |start: usize| -> u64 {
        (0..8).fold(0_u64, |value, offset| {
            (value << 8) | u64::from(byte(start + offset))
        })
    };
    let text = String::from_utf8_lossy(bytes).into_owned();
    let special = format!("\n\r\t\\\"'=`%😀{text}");
    let model = |flag: u8, path: &str| {
        if flag & 1 == 0 {
            ModelChoice::File(JobPath::from(path.to_owned()))
        } else {
            ModelChoice::Managed {
                folder: JobPath::from(format!("{path}/folder")),
                selector: format!("sel-{text}"),
            }
        }
    };
    let failure = if byte(1) & 1 == 0 {
        Failure::Refused(special.clone())
    } else {
        Failure::Crashed {
            code: (byte(2) & 1 == 0).then(|| i32::from(byte(3)) - 128),
        }
    };
    let status = match byte(0) % 3 {
        0 => SessionStatus::Interrupted {
            reached: SamplePos::new(number(4)),
            settled: SamplePos::new(number(12)),
        },
        1 => SessionStatus::Failed {
            failure,
            reached: SamplePos::new(number(4)),
            settled: SamplePos::new(number(12)),
        },
        _ => SessionStatus::Done {
            lines: number(4),
            length: SamplePos::new(number(12)),
            skipped: (byte(7) & 1 == 1).then(|| SkippedAudio {
                count: number(8),
                first_at: SamplePos::new(number(16)),
            }),
        },
    };
    let threads = if byte(31) & 1 == 0 {
        std::num::NonZeroU32::new(u32::from(byte(32)) + 1)
    } else {
        None
    };
    Session {
        name: special.clone(),
        recording: format!("/missing/{text}"),
        output: format!("/missing/{text}"),
        models: ModelSelection {
            asr: model(byte(24), "/m/asr"),
            vad: model(byte(25), "/m/vad"),
            diarization: (byte(26) & 1 == 0).then(|| model(byte(27), "/m/diar")),
        },
        model_ids: RunModels {
            asr: special.clone(),
            vad: text.clone(),
            diarization: (byte(28) & 1 == 1).then(|| special.clone()),
        },
        created: number(33),
        edited: number(41),
        length: (byte(49) & 1 == 0).then(|| SamplePos::new(number(50))),
        label: LabelId::new(1 + u64::from(byte(58) % 3)),
        archived: byte(59) & 1 == 1,
        threads,
        unseen: byte(60) & 1 == 1,
        txt_sha256: None,
        txt_stale: false,
        last_viewed_row: (byte(61) & 1 == 0).then(|| RowKey {
            region: usize::from(byte(62)),
            line: usize::from(byte(63)),
        }),
        last_top_row: (byte(7) & 1 == 1).then(|| RowKey {
            region: usize::from(byte(5)),
            line: usize::from(byte(6)),
        }),
        status,
        vocabulary: umayado_ui_model::vocabulary::Vocabulary::new(),
    }
}

proptest! {
    #![proptest_config(storage_config())]

    #[test]
    fn any_saved_session_loads_back_unchanged(
        first_bytes in proptest::collection::vec(any::<u8>(), 0..64),
        second_bytes in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let first = session_from_bytes(&first_bytes);
        let second = session_from_bytes(&second_bytes);
        let temp = tempfile::tempdir().expect("temp dir");
        let library = Library::open(&temp.path().join("data")).expect("open library");
        let created = library.create(first.clone()).expect("create session");
        prop_assert_eq!(library.load(&created).expect("load created"), first);
        let updated = library
            .update(&created, |session| *session = second.clone())
            .expect("update session");
        prop_assert_eq!(&updated, &second);
        prop_assert_eq!(&library.load(&created).expect("load updated"), &second);
        let listing = library.list().expect("list sessions");
        prop_assert_eq!(listing.sessions.len(), 1);
        prop_assert!(listing.unreadable.is_empty());
        prop_assert_eq!(&listing.sessions[0].session, &second);
        prop_assert_eq!(&listing.sessions[0].id, &created);
    }

    #[test]
    fn any_bytes_in_the_queue_never_lose_a_session_and_keep_damage(
        bytes in proptest::collection::vec(any::<u8>(), 0..96),
    ) {
        let (_temp, library) = open_temp();
        let one = library
            .create(sample_session("one", LabelId::new(1)))
            .expect("create one");
        let two = library
            .create(sample_session("two", LabelId::new(2)))
            .expect("create two");
        let before = library.list().expect("list before");
        let queue_path = library.root().join("queue");
        fs::write(&queue_path, &bytes).expect("write queue bytes");
        let read = library.queue();
        if read == QueueRead::Unreadable {
            let kept = damaged_queue_files(library.root());
            prop_assert_eq!(kept.len(), 1);
            let kept_bytes = fs::read(&kept[0]).expect("kept damaged queue");
            prop_assert_eq!(kept_bytes.as_slice(), bytes.as_slice());
            prop_assert!(!queue_path.exists());
            prop_assert_eq!(library.queue(), QueueRead::Missing);
        } else {
            prop_assert!(matches!(read, QueueRead::Order(_)));
            prop_assert!(damaged_queue_files(library.root()).is_empty());
        }
        prop_assert_eq!(library.list().expect("list after"), before);
        prop_assert_eq!(library.load(&one).expect("load one").name, "one");
        prop_assert_eq!(library.load(&two).expect("load two").name, "two");
    }

    #[test]
    fn any_cut_or_changed_queue_file_is_kept_and_loses_no_session(
        picks in proptest::collection::vec(0_u8..4, 1..=4),
        cut_seed in any::<usize>(),
        flip_seed in any::<usize>(),
        xor in 1_u8..=255,
        cut_file in any::<bool>(),
    ) {
        let (_temp, library) = open_temp();
        let ids: Vec<SessionId> = (0..4_u8)
            .map(|index| {
                library
                    .create(sample_session(&format!("saved-{index}"), LabelId::new(1)))
                    .expect("create session")
            })
            .collect();
        let mut order: Vec<SessionId> = Vec::new();
        for pick in picks {
            let id = ids[usize::from(pick % 4)].clone();
            if !order.contains(&id) {
                order.push(id);
            }
        }
        library.save_queue(&order).expect("save queue");
        let before = library.list().expect("list before");
        let queue_path = library.root().join("queue");
        let original = fs::read(&queue_path).expect("saved queue bytes");
        let damaged = if cut_file {
            original[..cut_seed % original.len()].to_vec()
        } else {
            let mut changed = original.clone();
            let at = flip_seed % changed.len();
            changed[at] ^= xor;
            changed
        };
        fs::write(&queue_path, &damaged).expect("damage queue");
        match library.queue() {
            QueueRead::Order(read) => {
                prop_assert_eq!(read, order);
                prop_assert!(damaged_queue_files(library.root()).is_empty());
            }
            QueueRead::Unreadable => {
                let kept = damaged_queue_files(library.root());
                prop_assert_eq!(kept.len(), 1);
                prop_assert_eq!(fs::read(&kept[0]).expect("kept damaged queue"), damaged);
                prop_assert!(!queue_path.exists());
                prop_assert_eq!(library.queue(), QueueRead::Missing);
            }
            QueueRead::Missing => prop_assert!(false, "queue disappeared"),
        }
        prop_assert_eq!(library.list().expect("list after"), before);
        for id in &ids {
            prop_assert!(library.load(id).is_ok());
        }
    }
}

#[test]
fn library_errors_explain_themselves_and_keep_their_cause() {
    let id = SessionId::parse("0123456789abcdef0123456789abcdef").expect("id");
    let cases: Vec<(LibraryError, &str, bool)> = vec![
        (
            LibraryError::Io(std::io::Error::other("disk")),
            "ファイル操作に失敗しました",
            true,
        ),
        (LibraryError::MissingDataRoot, "保存先のフォルダー", false),
        (
            LibraryError::NotFound(id),
            "セッションが見つかりません",
            false,
        ),
        (
            LibraryError::JournalBusy,
            "処理中のセッションは削除できません",
            false,
        ),
        (LibraryError::UnsafePath, "パス", false),
        (
            LibraryError::SessionId(SessionIdError::Invalid),
            "セッション ID",
            true,
        ),
        (
            LibraryError::Session(SessionError::Damaged),
            "セッションファイル",
            true,
        ),
        (
            LibraryError::Labels(LabelError::Damaged),
            "ラベルファイル",
            true,
        ),
    ];
    for (error, expected, has_source) in cases {
        let message = error.japanese();
        assert!(message.contains(expected), "{message}");
        assert_eq!(error.to_string(), message);
        assert_eq!(
            std::error::Error::source(&error).is_some(),
            has_source,
            "{message}"
        );
    }
}

#[test]
fn default_data_root_uses_the_override_then_local_app_data() {
    let temp = tempfile::tempdir().expect("temp");
    let override_dir = temp.path().join("override");
    let local_dir = temp.path().join("local");
    let override_text = override_dir.to_string_lossy().into_owned();
    let local_text = local_dir.to_string_lossy().into_owned();
    let expected_override = format!("ok:{}", override_dir.display());
    let expected_local = format!("ok:{}", local_dir.join("umayado").display());
    for (index, (override_root, local, expected)) in [
        (
            override_text.as_str(),
            local_text.as_str(),
            expected_override.as_str(),
        ),
        ("", local_text.as_str(), expected_local.as_str()),
        ("", "", "missing"),
    ]
    .into_iter()
    .enumerate()
    {
        let ack = temp.path().join(format!("ack-{index}"));
        let env = [
            (CHILD_ACK, ack.to_string_lossy().into_owned()),
            ("UMAYADO_RECORDS", override_root.to_owned()),
            ("LOCALAPPDATA", local.to_owned()),
        ];
        let mut child = spawn_child("root", None, &env);
        assert!(child.wait().expect("wait root child").success());
        assert_eq!(
            fs::read_to_string(&ack).expect("read root child ack"),
            expected
        );
    }
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(unix)]
fn link_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[test]
fn open_leaves_a_session_symlink_alone() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let target = root.join("linked-target");
    fs::create_dir(&target).expect("target directory");
    fs::write(target.join("cancel"), b"1").expect("target cancel mark");
    let id = SessionId::parse("0123456789abcdef0123456789abcdef").expect("id");
    let link = root.join("records").join(id.as_str());
    if link_directory(&target, &link).is_err() {
        return;
    }
    drop(library);
    let reopened = Library::open(&root).expect("reopen");
    let metadata = fs::symlink_metadata(&link).expect("session symlink kept");
    assert!(metadata.file_type().is_symlink());
    assert_eq!(
        fs::read(target.join("cancel")).expect("target cancel mark kept"),
        b"1"
    );
    assert!(reopened.list().expect("list").sessions.is_empty());
}

#[test]
fn open_removes_leftover_tombstone_files_and_directories() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let kept = library
        .create(sample_session("kept", LabelId::new(1)))
        .expect("create");
    let leftover_file = root.join("records").join(".deleting-leftover-file-0");
    fs::write(&leftover_file, b"file tombstone").expect("file tombstone");
    drop(library);
    let reopened = Library::open(&root).expect("reopen");
    assert!(!leftover_file.exists());
    assert_eq!(reopened.load(&kept).expect("load kept").name, "kept");
}

#[test]
fn a_cancelled_session_leaves_the_list_and_clear_keeps_it() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let clear = library
        .create(sample_session("clear", LabelId::new(1)))
        .expect("create clear");
    library.mark_cancelled(&clear).expect("mark clear");
    library.clear_cancelled(&clear).expect("clear cancel");
    library
        .clear_cancelled(&clear)
        .expect("clear missing cancel");
    let cancelled = library
        .create(sample_session("cancelled", LabelId::new(1)))
        .expect("create cancelled");
    library.mark_cancelled(&cancelled).expect("mark cancelled");
    assert!(
        !library
            .list()
            .expect("list with cancel mark")
            .sessions
            .iter()
            .any(|stored| stored.id == cancelled)
    );
    let bad = SessionId::parse("ffffffffffffffffffffffffffffffff").expect("bad id");
    fs::write(root.join("records").join(bad.as_str()), b"not a folder").expect("bad path");
    assert!(matches!(
        library.mark_cancelled(&bad),
        Err(LibraryError::UnsafePath)
    ));
    let missing = SessionId::parse("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee").expect("missing id");
    library
        .mark_cancelled(&missing)
        .expect("marking a missing session is harmless");
    let blocked_clear = library
        .create(sample_session("blocked-clear", LabelId::new(1)))
        .expect("create blocked clear");
    fs::create_dir(
        root.join("records")
            .join(blocked_clear.as_str())
            .join("cancel"),
    )
    .expect("block cancel path");
    assert!(library.clear_cancelled(&blocked_clear).is_err());
    drop(library);
    let reopened = Library::open(&root).expect("reopen");
    assert!(!root.join("records").join(cancelled.as_str()).exists());
    assert!(
        !reopened
            .list()
            .expect("list after reopen")
            .sessions
            .iter()
            .any(|stored| stored.id == cancelled)
    );
    assert_eq!(reopened.load(&clear).expect("clear kept").name, "clear");
    assert!(matches!(
        reopened.load(&cancelled),
        Err(LibraryError::NotFound(_))
    ));
    assert!(matches!(
        reopened.load(&blocked_clear),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn damaged_labels_recover_only_when_the_sessions_folder_can_be_read() {
    for blocked in [false, true] {
        let (_temp, library) = open_temp();
        let records = library.root().join("records");
        fs::remove_dir_all(&records).expect("remove records");
        if blocked {
            fs::write(&records, b"blocked").expect("block records");
        }
        let damaged = b"damaged labels".to_vec();
        let labels_path = library.root().join("labels");
        fs::write(&labels_path, &damaged).expect("damage labels");
        let labels = library.labels().expect("labels");
        assert_eq!(labels, Labels::default());
        if blocked {
            assert!(damaged_label_files(library.root()).is_empty());
            assert_eq!(fs::read(&labels_path).expect("labels kept"), damaged);
        } else {
            assert_eq!(damaged_label_files(library.root()).len(), 1);
            let text = fs::read_to_string(&labels_path).expect("rebuilt labels");
            assert!(Labels::decode(&text).is_ok());
        }
    }
}

#[test]
fn removing_a_label_handles_a_missing_or_blocked_sessions_folder() {
    for blocked in [false, true] {
        let (_temp, library) = open_temp();
        let records = library.root().join("records");
        fs::remove_dir_all(&records).expect("remove records");
        if blocked {
            fs::write(&records, b"blocked").expect("block records");
        }
        let result = library.remove_label(&LabelId::new(2), &LabelId::new(1));
        if blocked {
            assert!(result.is_err());
            assert!(library.labels().expect("labels").contains(&LabelId::new(2)));
        } else {
            let labels = result.expect("remove with missing sessions folder");
            assert!(!labels.contains(&LabelId::new(2)));
            assert!(
                !library
                    .labels()
                    .expect("labels after removal")
                    .contains(&LabelId::new(2))
            );
        }
    }
}

#[test]
fn removing_a_label_reports_a_session_that_cannot_be_locked() {
    let (_temp, library) = open_temp();
    let moving = library
        .create(sample_session("moving", LabelId::new(2)))
        .expect("create moving");
    let dir = library.root().join("records").join(moving.as_str());
    fs::create_dir(dir.join("record.lock")).expect("block session lock");
    let result = library.remove_label(&LabelId::new(2), &LabelId::new(1));
    assert!(result.is_err());
    assert!(library.labels().expect("labels").contains(&LabelId::new(2)));
    assert_eq!(raw_session(&library, &moving).label, LabelId::new(2));
    let updated = library.update(&moving, |session| session.name = "changed".to_owned());
    assert!(matches!(updated, Err(LibraryError::Io(_))));
    assert_eq!(raw_session(&library, &moving).name, "moving");
}

#[test]
fn delete_succeeds_without_a_journal_and_reports_an_unopenable_journal() {
    let (_temp, library) = open_temp();
    let plain = library
        .create(sample_session("plain", LabelId::new(1)))
        .expect("create plain");
    library.delete(&plain).expect("delete without journal");
    assert!(matches!(
        library.load(&plain),
        Err(LibraryError::NotFound(_))
    ));

    let blocked = library
        .create(sample_session("blocked-journal", LabelId::new(1)))
        .expect("create blocked");
    fs::create_dir(library.journal_path(&blocked)).expect("block journal path");
    let result = library.delete(&blocked);
    assert!(matches!(result, Err(LibraryError::Io(_))), "{result:?}");
    assert_eq!(
        library.load(&blocked).expect("session kept").name,
        "blocked-journal"
    );

    let blocked_lock = library
        .create(sample_session("blocked-lock", LabelId::new(1)))
        .expect("create blocked lock");
    let dir = library.root().join("records").join(blocked_lock.as_str());
    fs::create_dir(dir.join("record.lock")).expect("block record lock");
    let result = library.delete(&blocked_lock);
    assert!(matches!(result, Err(LibraryError::Io(_))), "{result:?}");
    assert!(dir.exists());
}

#[test]
#[cfg(windows)]
fn delete_treats_a_held_journal_handle_as_busy() {
    use std::os::windows::fs::OpenOptionsExt;

    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("held-journal", LabelId::new(1)))
        .expect("create");
    let journal_path = library.journal_path(&id);
    fs::write(&journal_path, b"journal").expect("journal");
    let held = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&journal_path)
        .expect("hold journal");
    let result = library.delete(&id);
    drop(held);
    assert!(
        matches!(result, Err(LibraryError::JournalBusy)),
        "{result:?}"
    );
    assert!(library.root().join("records").join(id.as_str()).exists());
}

#[test]
fn list_ignores_regular_files_and_explains_unreadable_folders() {
    let (_temp, library) = open_temp();
    let good = library
        .create(sample_session("good", LabelId::new(1)))
        .expect("create good");
    let records = library.root().join("records");
    let regular = records.join("0123456789abcdef0123456789abcdef");
    fs::write(&regular, b"not a folder").expect("regular entry");
    let invalid = records.join("not-a-session-id");
    fs::create_dir_all(&invalid).expect("invalid folder");
    let missing_record = records.join("ffffffffffffffffffffffffffffffff");
    fs::create_dir_all(&missing_record).expect("missing record folder");
    let listing = library.list().expect("list");
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].id, good);
    let reasons: Vec<(&str, &str)> = listing
        .unreadable
        .iter()
        .map(|item| (item.folder.as_str(), item.reason.as_str()))
        .collect();
    let regular_file_reported = reasons
        .iter()
        .any(|(folder, _)| *folder == "0123456789abcdef0123456789abcdef");
    assert!(
        !regular_file_reported,
        "regular file was reported: {reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|(folder, reason)| *folder == "not-a-session-id"
                && reason.contains("セッション ID")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|(folder, reason)| {
            *folder == "ffffffffffffffffffffffffffffffff" && reason.contains("record")
        }),
        "{reasons:?}"
    );
}

#[test]
fn load_and_list_report_a_record_that_cannot_be_read() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("blocked-record", LabelId::new(1)))
        .expect("create");
    let record = library
        .root()
        .join("records")
        .join(id.as_str())
        .join("record");
    fs::remove_file(&record).expect("remove record");
    fs::create_dir(&record).expect("block record");
    assert!(matches!(library.load(&id), Err(LibraryError::Io(_))));
    let listing = library.list().expect("list");
    assert_eq!(listing.sessions.len(), 0);
    assert_eq!(listing.unreadable.len(), 1);
    assert!(!listing.unreadable[0].reason.is_empty());
    assert!(!listing.unreadable[0].reason.contains("xyzzy"));
}

#[test]
fn listing_handles_a_missing_or_blocked_sessions_folder() {
    for blocked in [false, true] {
        let (_temp, library) = open_temp();
        let records = library.root().join("records");
        fs::remove_dir_all(&records).expect("remove records");
        if blocked {
            fs::write(&records, b"blocked").expect("block records");
        }
        let result = library.list();
        if blocked {
            assert!(result.is_err());
        } else {
            let listing = result.expect("list with missing sessions folder");
            assert!(listing.sessions.is_empty());
            assert!(listing.unreadable.is_empty());
        }
    }
}

#[test]
fn labels_blocked_by_a_directory_are_reported_unreadable() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("kept", LabelId::new(2)))
        .expect("create");
    fs::create_dir(library.root().join("labels")).expect("block labels");
    let listing = library.list().expect("list with blocked labels");
    assert!(listing.labels_unreadable);
    assert!(!listing.labels_rebuilt);
    assert_eq!(listing.labels, Labels::default());
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].id, id);
}

#[test]
fn create_reports_a_blocked_records_folder_without_hanging() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let ack = temp.path().join("create-ack");
    let env = [
        (CHILD_ROOT, root.to_string_lossy().into_owned()),
        (CHILD_ACK, ack.to_string_lossy().into_owned()),
    ];
    let mut child = spawn_child("create_blocked", None, &env);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut timed_out = false;
    let mut success = false;
    loop {
        if let Some(status) = child.try_wait().expect("wait create child") {
            success = status.success();
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !timed_out,
        "create did not return when the records folder was blocked"
    );
    assert!(success, "create child failed");
    let text = fs::read_to_string(&ack).expect("create ack");
    assert!(text.starts_with("err:"), "{text}");
}

fn exportable_session(name: &str, output: &Path) -> Session {
    let mut session = sample_session(name, LabelId::new(1));
    session.output = output.to_string_lossy().into_owned();
    session.status = SessionStatus::Done {
        lines: 1,
        length: SamplePos::new(16_000),
        skipped: None,
    };
    session
}

fn span(start: u64, end: u64) -> Span {
    Span::new(SamplePos::new(start), SamplePos::new(end)).expect("valid span")
}

fn remembered_edit(text: &str) -> EditHistory {
    let mut history = EditHistory::new();
    history.push(EditOp::SetRowText {
        row: RowId::Recognised(RowKey { region: 0, line: 0 }),
        text: text.to_owned(),
    });
    history
}

fn review_suppressions(variant: u8) -> Vec<Suppression> {
    let region_small = variant % 4;
    let region = usize::from(region_small);
    let start = u64::from(region_small) * 32_000 + u64::from(variant) * 10;
    let anchor = span(start, start + 8_000);
    let row_key = RowKey { region, line: 0 };
    let row = EditedRow {
        id: RowId::Recognised(row_key),
        ordinal_index: 0,
        span: anchor,
        speaker: RowSpeaker::Unknown,
        text: format!("本文{variant}"),
        tokens: Vec::new(),
        provisional: false,
    };
    let unknown = Diagnostic::new(row_key, anchor, Finding::SpeakerUnknown, row.text.clone());
    let words = Diagnostic::new(
        row_key,
        anchor,
        Finding::SuspectWords(Timing {
            chars: 3,
            said: 16_000,
            gap: 1_600,
            tokens: 2,
            zero_length: 0,
        }),
        row.text.clone(),
    );
    vec![
        Suppression {
            key: unknown.key(&row),
            decision: Decision::Confirmed,
        },
        Suppression {
            key: words.key(&row),
            decision: if variant.is_multiple_of(2) {
                Decision::Dismissed
            } else {
                Decision::Confirmed
            },
        },
    ]
}

fn review_store(variant: u8) -> ReviewStore {
    let mut store = ReviewStore::default();
    for suppression in review_suppressions(variant) {
        store.decide(suppression);
    }
    store
}

#[test]
fn edits_round_trip_atomically_and_survive_reopening_the_library() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let id = library
        .create(sample_session("edited", LabelId::new(1)))
        .expect("create");
    let history = remembered_edit("直した文");
    let saved = library
        .save_edits(&id, &history, 555, true, false)
        .expect("save edits");
    assert_eq!(saved.edited, 555);
    assert!(saved.txt_stale);
    let session_dir = root.join("records").join(id.as_str());
    assert!(library.edits_path(&id).is_file());
    assert!(temp_files(&session_dir).is_empty());
    let loaded = library.load_edits(&id).expect("load edits");
    assert_eq!(loaded.status, EditsStatus::Clean);
    assert_eq!(loaded.history, history);
    assert_eq!(loaded.notice(), None);

    let reopened = Library::open(&root).expect("reopen");
    let again = reopened.load_edits(&id).expect("load edits after reopen");
    assert_eq!(again, loaded);
    let session = reopened.load(&id).expect("load session");
    assert_eq!(session.edited, 555);
    assert!(session.txt_stale);
}

#[test]
fn inserted_edits_round_trip_atomically_and_export_in_insertion_order() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let out = temp.path().join("out.txt");
    let library = Library::open(&root).expect("open");
    let mut session = sample_session("inserted", LabelId::new(1));
    session.output = out.to_string_lossy().into_owned();
    let id = library.create(session).expect("create");

    let mut projection = TranscriptProjection::new(Mode::Plain);
    projection.ingest([
        Fact::RegionHeard(HeardRegion {
            span: span(0, 16_000),
            heard: Recognition::from("最初".to_owned()),
        }),
        Fact::RegionHeard(HeardRegion {
            span: span(40_000, 56_000),
            heard: Recognition::from("次".to_owned()),
        }),
        Fact::Finished,
    ]);
    let inserted_id = InsertedRowId::new(1);
    let mut history = EditHistory::new();
    history.push(EditOp::InsertRow {
        id: inserted_id,
        after: InsertAnchor::AfterRow(RowId::Recognised(RowKey { region: 0, line: 0 })),
        span: span(20_000, 36_000),
        speaker: SpeakerChoice::Unknown,
        text: "挿入\n発言".to_owned(),
    });
    history.push(EditOp::SetRowSpan {
        row: RowId::Inserted(inserted_id),
        span: span(80_000, 96_000),
    });

    let saved = library
        .save_edits(&id, &history, 777, true, false)
        .expect("save edits");
    assert_eq!(saved.edited, 777);
    assert!(saved.txt_stale);
    assert!(library.edits_path(&id).is_file());
    let session_dir = root.join("records").join(id.as_str());
    assert!(temp_files(&session_dir).is_empty());
    let raw = fs::read_to_string(library.edits_path(&id)).expect("read edits");
    assert!(raw.contains("op|insert_row|"), "{raw}");
    assert!(raw.contains("op|set_span|i:1|80000|96000|crc="), "{raw}");

    let reopened = Library::open(&root).expect("reopen");
    let loaded = reopened.load_edits(&id).expect("load edits");
    assert_eq!(loaded.status, EditsStatus::Clean);
    assert_eq!(loaded.history, history);
    let reloaded_session = reopened.load(&id).expect("load session");
    assert_eq!(reloaded_session.edited, 777);
    assert!(reloaded_session.txt_stale);

    let transcript = EditedTranscript::build(&projection, &loaded.history);
    let ids: Vec<RowId> = transcript.rows().iter().map(|row| row.id).collect();
    assert_eq!(
        ids,
        vec![
            RowId::Recognised(RowKey { region: 0, line: 0 }),
            RowId::Inserted(inserted_id),
            RowId::Recognised(RowKey { region: 1, line: 0 }),
        ]
    );
    assert_eq!(transcript.rows()[1].span, span(80_000, 96_000));
    assert_eq!(transcript.rows()[1].text, "挿入 発言");
    let rendered = transcript.render_txt();
    assert_eq!(rendered, "最初\n[不明] 挿入 発言\n次\n");

    let outcome = reopened
        .export_txt(
            &id,
            None,
            &rendered,
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("export");
    assert!(matches!(outcome, ExportOutcome::Written { .. }));
    let ExportOutcome::Written {
        path,
        sha256,
        session,
    } = outcome
    else {
        return;
    };
    assert_eq!(path, out);
    assert_eq!(fs::read_to_string(&out).expect("read export"), rendered);
    let hash = sha256_hex(rendered.as_bytes());
    assert_eq!(sha256, hash);
    assert_eq!(session.txt_sha256.as_deref(), Some(hash.as_str()));
    assert!(!session.txt_stale);
    assert!(!reopened.load(&id).expect("load exported").txt_stale);
}

#[test]
fn damaged_edits_recover_valid_operations_and_quarantine_the_old_file() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("damaged", LabelId::new(1)))
        .expect("create");
    let history = remembered_edit("残す");
    let mut damaged = history.encode();
    damaged.push_str("壊れた行\n");
    fs::write(library.edits_path(&id), damaged.as_bytes()).expect("write damaged edits");
    let loaded = library.load_edits(&id).expect("load damaged edits");
    assert_eq!(
        loaded.status,
        EditsStatus::PartialDamage {
            damaged_lines: 1,
            cursor_damaged: false,
        }
    );
    assert_eq!(loaded.history, history);
    let notice = loaded.notice().expect("damage notice");
    assert!(notice.contains("1 件"), "{notice}");
    assert!(notice.contains("読めた分だけ"), "{notice}");

    library
        .save_edits(&id, &history, 1_000, false, true)
        .expect("save edits over damaged file");
    let session_dir = library.root().join("records").join(id.as_str());
    let quarantined = session_dir.join("edits.damaged-1");
    assert_eq!(
        fs::read(&quarantined).expect("quarantined edits"),
        damaged.as_bytes()
    );
    assert!(temp_files(&session_dir).is_empty());
    let repaired = library.load_edits(&id).expect("load repaired edits");
    assert_eq!(repaired.status, EditsStatus::Clean);
    assert_eq!(repaired.history, history);
}

#[test]
fn edits_with_only_a_damaged_cursor_apply_every_valid_operation() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("cursor", LabelId::new(1)))
        .expect("create");
    let history = remembered_edit("残す");
    let encoded = history.encode();
    let damaged = encoded.replacen("cursor=1", "cursor=bad", 1);
    assert_ne!(damaged, encoded);
    fs::write(library.edits_path(&id), damaged.as_bytes()).expect("write damaged cursor");
    let loaded = library.load_edits(&id).expect("load edits");
    assert_eq!(
        loaded.status,
        EditsStatus::PartialDamage {
            damaged_lines: 0,
            cursor_damaged: true,
        }
    );
    assert_eq!(loaded.history, history);
    assert_eq!(
        loaded.notice().as_deref(),
        Some("編集履歴の位置情報が壊れていたため、読めた修正をすべて適用しました。")
    );
}

#[test]
fn unreadable_edits_report_why_they_could_not_be_used() {
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![0xff, 0xfe], "文字コードが不正です。"),
        (
            b"version=2\n".to_vec(),
            "編集履歴ファイルの形式に対応していません。",
        ),
        (
            b"garbage\n".to_vec(),
            "編集履歴ファイルの内容を読み取れません。",
        ),
    ];
    for (index, (bytes, reason)) in cases.into_iter().enumerate() {
        let (_temp, library) = open_temp();
        let id = library
            .create(sample_session(&format!("bad-{index}"), LabelId::new(1)))
            .expect("create");
        fs::write(library.edits_path(&id), &bytes).expect("write bad edits");
        let loaded = library.load_edits(&id).expect("load bad edits");
        assert_eq!(
            loaded.status,
            EditsStatus::Unreadable(reason.to_owned()),
            "{reason}"
        );
        assert_eq!(loaded.history, EditHistory::new());
        let notice = loaded.notice().expect("unreadable notice");
        assert!(notice.contains(reason), "{notice}");
        assert!(
            notice.contains("壊れて読めない修正ファイルがありました"),
            "{notice}"
        );
    }
}

#[test]
fn renaming_a_session_validates_its_name_and_persists_it() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("before", LabelId::new(1)))
        .expect("create");
    let renamed = library
        .rename_session(&id, "  会議の記録  ", 777)
        .expect("rename");
    assert_eq!(renamed.name, "会議の記録");
    assert_eq!(renamed.edited, 777);
    assert_eq!(library.load(&id).expect("load").name, "会議の記録");
    assert_eq!(raw_session(&library, &id).name, "会議の記録");

    let refusal = library
        .rename_session(&id, "   ", 888)
        .expect_err("empty name accepted");
    assert!(
        matches!(refusal, LibraryError::SessionName(_)),
        "{refusal:?}"
    );
    assert_eq!(refusal.japanese(), "セッション名を入力してください。");
    let kept = library.load(&id).expect("load after refusal");
    assert_eq!(kept.name, "会議の記録");
    assert_eq!(kept.edited, 777);
}

#[test]
fn exporting_txt_writes_its_hash_and_clears_staleness() {
    let temp = tempfile::tempdir().expect("temp");
    let out = temp.path().join("out.txt");
    let (_guard, library) = open_temp();
    let id = library
        .create(exportable_session("export", &out))
        .expect("create");
    let content = "本文\n";
    let outcome = library
        .export_txt(
            &id,
            None,
            content,
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("export");
    let ExportOutcome::Written {
        path,
        sha256,
        session,
    } = outcome
    else {
        return;
    };
    assert_eq!(path, out);
    assert_eq!(sha256, sha256_hex(content.as_bytes()));
    assert_eq!(session.txt_sha256.as_deref(), Some(sha256.as_str()));
    assert!(!session.txt_stale);
    assert_eq!(fs::read_to_string(&out).expect("read export"), content);
    let stored = library.load(&id).expect("load after export");
    assert_eq!(stored.txt_sha256.as_deref(), Some(sha256.as_str()));
    assert!(!stored.txt_stale);

    let legacy_out = temp.path().join("legacy.txt");
    fs::write(&legacy_out, "旧内容\n").expect("legacy txt");
    let legacy = library
        .create(exportable_session("legacy", &legacy_out))
        .expect("create legacy");
    let rewritten = library
        .export_txt(
            &legacy,
            None,
            "新内容\n",
            Some("旧内容\n"),
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("overwrite legacy txt");
    assert!(
        matches!(rewritten, ExportOutcome::Written { .. }),
        "{rewritten:?}"
    );
    assert_eq!(
        fs::read_to_string(&legacy_out).expect("read legacy"),
        "新内容\n"
    );
}

#[test]
fn exporting_txt_refuses_external_changes_and_confirmed_overwrite_updates_them() {
    let temp = tempfile::tempdir().expect("temp");
    let out = temp.path().join("out.txt");
    let (_guard, library) = open_temp();
    let id = library
        .create(exportable_session("conflict", &out))
        .expect("create");
    library
        .export_txt(
            &id,
            None,
            "原本\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("initial export");
    let original_hash = library.load(&id).expect("load").txt_sha256;
    fs::write(&out, "外部変更\n").expect("external edit");

    let conflict = library
        .export_txt(
            &id,
            None,
            "更新\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("export conflict check");
    assert_eq!(conflict, ExportOutcome::Conflict { path: out.clone() });
    assert_eq!(
        fs::read_to_string(&out).expect("read untouched"),
        "外部変更\n"
    );
    assert_eq!(
        library.load(&id).expect("load after conflict").txt_sha256,
        original_hash
    );

    let overwritten = library
        .export_txt(
            &id,
            None,
            "更新\n",
            None,
            false,
            ExportPolicy::OverwriteConfirmed,
        )
        .expect("confirmed overwrite");
    let ExportOutcome::Written {
        sha256, session, ..
    } = overwritten
    else {
        return;
    };
    assert_eq!(sha256, sha256_hex("更新\n".as_bytes()));
    assert_eq!(session.txt_sha256.as_deref(), Some(sha256.as_str()));
    assert!(!session.txt_stale);
    assert_eq!(
        fs::read_to_string(&out).expect("read overwritten"),
        "更新\n"
    );

    let legacy_out = temp.path().join("legacy-conflict.txt");
    fs::write(&legacy_out, "勝手な内容\n").expect("legacy external");
    let legacy = library
        .create(exportable_session("legacy-conflict", &legacy_out))
        .expect("create legacy");
    let conflict = library
        .export_txt(
            &legacy,
            None,
            "更新\n",
            Some("期待した原本\n"),
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("legacy conflict check");
    assert_eq!(
        conflict,
        ExportOutcome::Conflict {
            path: legacy_out.clone()
        }
    );
    assert_eq!(
        fs::read_to_string(&legacy_out).expect("read legacy untouched"),
        "勝手な内容\n"
    );
}

#[test]
fn exporting_txt_to_another_path_preserves_the_original_and_respects_existing_targets() {
    let temp = tempfile::tempdir().expect("temp");
    let out = temp.path().join("out.txt");
    let (_guard, library) = open_temp();
    let id = library
        .create(exportable_session("save-as", &out))
        .expect("create");
    library
        .export_txt(
            &id,
            None,
            "原本\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("initial export");
    fs::write(&out, "外部変更\n").expect("external edit");

    let save_as = temp.path().join("save-as.txt");
    let outcome = library
        .export_txt(
            &id,
            Some(&save_as),
            "別名\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("save as");
    let ExportOutcome::Written { path, session, .. } = outcome else {
        return;
    };
    assert_eq!(path, save_as);
    assert_eq!(Path::new(&session.output), out.as_path());
    assert_eq!(
        fs::read_to_string(&out).expect("read original"),
        "外部変更\n"
    );
    assert_eq!(fs::read_to_string(&save_as).expect("read copy"), "別名\n");

    let conflict = library
        .export_txt(
            &id,
            Some(&save_as),
            "上書き\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("save as conflict check");
    assert_eq!(
        conflict,
        ExportOutcome::Conflict {
            path: save_as.clone()
        }
    );
    assert_eq!(
        fs::read_to_string(&save_as).expect("read existing target"),
        "別名\n"
    );

    let adopted = temp.path().join("adopted.txt");
    let outcome = library
        .export_txt(
            &id,
            Some(&adopted),
            "保存\n",
            None,
            true,
            ExportPolicy::ProtectExternal,
        )
        .expect("save as and adopt output");
    let ExportOutcome::Written { session, .. } = outcome else {
        return;
    };
    assert_eq!(Path::new(&session.output), adopted.as_path());
    assert_eq!(
        session.txt_sha256.as_deref(),
        Some(sha256_hex("保存\n".as_bytes()).as_str())
    );
    assert!(!session.txt_stale);
    let stored = library.load(&id).expect("load adopted");
    assert_eq!(Path::new(&stored.output), adopted.as_path());
    assert_eq!(stored.txt_sha256, session.txt_sha256);
}

struct JournalFixture {
    nonce: [u8; 16],
    bytes: Vec<u8>,
}

impl JournalFixture {
    fn new() -> Self {
        let nonce = [0x5a_u8; 16];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"UMAYADO1");
        bytes.extend_from_slice(&[0x33_u8; 32]);
        bytes.extend_from_slice(&nonce);
        let checksum = Sha256::digest(&bytes);
        bytes.extend_from_slice(&checksum);
        Self { nonce, bytes }
    }

    fn region(&mut self, ordinal: u64, start: u64, end: u64, text: &str) {
        let mut body = Vec::new();
        for number in [ordinal, start, end, end] {
            body.extend_from_slice(&number.to_le_bytes());
        }
        body.extend_from_slice(&[0_u8; 32]);
        body.extend_from_slice(text.as_bytes());
        let len = u32::try_from(text.len()).expect("text length");
        self.bytes.extend_from_slice(&len.to_le_bytes());
        self.bytes.extend_from_slice(&(!len).to_le_bytes());
        self.bytes.extend_from_slice(&body);
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(&body);
        self.bytes.extend_from_slice(&hash.finalize());
    }

    fn ending(&mut self, lines: u64, length: u64) {
        let mut body = vec![0xff_u8; 8];
        for number in [lines, length, 0] {
            body.extend_from_slice(&number.to_le_bytes());
        }
        body.push(0);
        body.extend_from_slice(&0_u64.to_le_bytes());
        body.extend_from_slice(&0_u64.to_le_bytes());
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(&body);
        self.bytes.extend_from_slice(&body);
        self.bytes.extend_from_slice(&hash.finalize());
    }

    fn write(&self, path: &Path) {
        fs::write(path, &self.bytes).expect("write journal fixture");
    }
}

fn interrupted_session(name: &str, output: &Path) -> Session {
    let mut session = sample_session(name, LabelId::new(1));
    session.models.diarization = None;
    session.output = output.to_string_lossy().into_owned();
    session.status = SessionStatus::Interrupted {
        reached: SamplePos::ZERO,
        settled: SamplePos::ZERO,
    };
    session.length = None;
    session.txt_sha256 = None;
    session.txt_stale = false;
    session
}

fn finished_journal() -> JournalFixture {
    let mut fixture = JournalFixture::new();
    fixture.region(0, 0, 16_000, "前");
    fixture.region(1, 16_000, 32_000, "後");
    fixture.ending(2, 32_000);
    fixture
}

#[test]
fn a_finished_journal_recovers_an_interrupted_session_even_without_its_txt() {
    for (output_content, stale) in [
        (None, true),
        (Some("前\n後\n"), false),
        (Some("別の内容\n"), true),
    ] {
        let temp = tempfile::tempdir().expect("temp");
        let out = temp.path().join("out.txt");
        let (_guard, library) = open_temp();
        let id = library
            .create(interrupted_session("recovered", &out))
            .expect("create");
        finished_journal().write(&library.journal_path(&id));
        if let Some(text) = output_content {
            fs::write(&out, text).expect("write output");
        }
        let loaded = library.load(&id).expect("load recovered session");
        assert_eq!(
            loaded.status,
            SessionStatus::Done {
                lines: 2,
                length: SamplePos::new(32_000),
                skipped: None,
            }
        );
        assert_eq!(loaded.length, Some(SamplePos::new(32_000)));
        assert_eq!(loaded.txt_stale, stale, "output={output_content:?}");
        if !stale {
            assert_eq!(loaded.txt_sha256, Some(sha256_hex("前\n後\n".as_bytes())));
        } else if output_content.is_some() {
            assert_eq!(loaded.txt_sha256, None);
        } else {
            assert!(!out.exists());
        }
        let raw = raw_session(&library, &id);
        assert_eq!(raw.status, loaded.status);
        assert_eq!(raw.txt_stale, stale);
    }
}

#[test]
fn edits_applied_after_publish_make_the_txt_stale_without_overwriting_it() {
    let temp = tempfile::tempdir().expect("temp");
    let out = temp.path().join("out.txt");
    let (_guard, library) = open_temp();
    let id = library
        .create(interrupted_session("edited-publish", &out))
        .expect("create");
    finished_journal().write(&library.journal_path(&id));
    fs::write(&out, "前\n後\n").expect("write raw txt");
    let history = remembered_edit("改");
    fs::write(library.edits_path(&id), history.encode().as_bytes()).expect("write edits");
    let loaded = library.load(&id).expect("load edited session");
    assert!(matches!(
        loaded.status,
        SessionStatus::Done { lines: 2, .. }
    ));
    assert!(loaded.txt_stale);
    assert_eq!(loaded.txt_sha256, None);
    assert_eq!(
        fs::read_to_string(&out).expect("output untouched"),
        "前\n後\n"
    );
}

#[test]
fn a_locked_journal_is_not_reconciled_into_a_finished_session() {
    let temp = tempfile::tempdir().expect("temp");
    let out = temp.path().join("out.txt");
    let (_guard, library) = open_temp();
    let id = library
        .create(interrupted_session("busy", &out))
        .expect("create");
    finished_journal().write(&library.journal_path(&id));
    fs::write(&out, "前\n後\n").expect("write output");
    let journal_path = library.journal_path(&id);
    let held = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&journal_path)
        .expect("open journal");
    fs2::FileExt::lock_exclusive(&held).expect("lock journal");
    let locked = library.load(&id).expect("load while journal locked");
    assert!(matches!(locked.status, SessionStatus::Interrupted { .. }));
    fs2::FileExt::unlock(&held).expect("unlock journal");
    drop(held);
    let unlocked = library.load(&id).expect("load after unlock");
    assert!(matches!(
        unlocked.status,
        SessionStatus::Done { lines: 2, .. }
    ));
    assert!(!unlocked.txt_stale);
}

#[test]
fn loaded_edits_notice_distinguishes_cursor_only_damage_from_line_damage() {
    let cursor_only = crate::LoadedEdits {
        history: EditHistory::new(),
        status: EditsStatus::PartialDamage {
            damaged_lines: 0,
            cursor_damaged: true,
        },
    };
    assert!(
        cursor_only
            .notice()
            .is_some_and(|message| message.contains("位置情報"))
    );

    let both = crate::LoadedEdits {
        history: EditHistory::new(),
        status: EditsStatus::PartialDamage {
            damaged_lines: 2,
            cursor_damaged: true,
        },
    };
    assert!(
        both.notice()
            .is_some_and(|message| message.contains("2 件"))
    );

    let lines_only = crate::LoadedEdits {
        history: EditHistory::new(),
        status: EditsStatus::PartialDamage {
            damaged_lines: 1,
            cursor_damaged: false,
        },
    };
    assert!(
        lines_only
            .notice()
            .is_some_and(|message| message.contains("1 件"))
    );
}

#[test]
fn edits_and_export_report_missing_sessions_and_io_errors_distinctly() {
    let (_temp, library) = open_temp();
    let missing = SessionId::parse("11111111111111111111111111111111").expect("id");
    assert!(matches!(
        library.save_edits(&missing, &EditHistory::new(), 10, true, false),
        Err(LibraryError::NotFound(id)) if id == missing
    ));
    assert!(matches!(
        library.export_txt(&missing, None, "x\n", None, false, ExportPolicy::ProtectExternal),
        Err(LibraryError::NotFound(id)) if id == missing
    ));

    let id = library
        .create(sample_session("dir-error", LabelId::new(1)))
        .expect("create");
    let absent = library
        .load_edits(&id)
        .expect("missing edits file is clean");
    assert_eq!(absent.status, EditsStatus::Clean);
    assert!(absent.history.is_empty());
    let edits_dir = library.edits_path(&id);
    fs::create_dir(&edits_dir).expect("create dir at edits path");
    assert!(matches!(library.load_edits(&id), Err(LibraryError::Io(_))));
    assert!(matches!(
        library.save_edits(&id, &EditHistory::new(), 20, true, true),
        Err(LibraryError::Io(_))
    ));
    fs::remove_dir(&edits_dir).expect("remove dir");

    library
        .save_edits(&id, &remembered_edit("ok"), 30, true, true)
        .expect("quarantine flag with missing edits file still saves");
    assert!(
        !library
            .root()
            .join("records")
            .join(id.as_str())
            .join("edits.damaged-1")
            .exists()
    );
}

#[test]
fn export_txt_guards_existing_explicit_targets_and_creates_missing_parent_dirs() {
    let temp = tempfile::tempdir().expect("temp");
    let nested_out = temp.path().join("nested").join("sub").join("out.txt");
    let (_guard, library) = open_temp();
    let id = library
        .create(interrupted_session("nested", &nested_out))
        .expect("create");

    let first = library
        .export_txt(
            &id,
            None,
            "初回本文\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("export creates nested parent dirs");
    assert!(matches!(first, ExportOutcome::Written { .. }));
    assert_eq!(fs::read_to_string(&nested_out).expect("read"), "初回本文\n");

    let other_same_content = temp.path().join("other.txt");
    fs::write(&other_same_content, "初回本文\n").expect("write other file");
    let conflict_other = library
        .export_txt(
            &id,
            Some(&other_same_content),
            "更新本文\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("other existing path conflicts even with matching sha256");
    assert!(matches!(conflict_other, ExportOutcome::Conflict { .. }));
    assert_eq!(
        fs::read_to_string(&other_same_content).expect("other untouched"),
        "初回本文\n"
    );

    let same_target_ok = library
        .export_txt(
            &id,
            Some(&nested_out),
            "二回目\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("same session output with matching sha256 writes");
    assert!(matches!(same_target_ok, ExportOutcome::Written { .. }));
    assert_eq!(fs::read_to_string(&nested_out).expect("read2"), "二回目\n");

    fs::write(&nested_out, "外部編集\n").expect("external edit");
    let same_target_conflict = library
        .export_txt(
            &id,
            Some(&nested_out),
            "三回目\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("same session output with external change conflicts");
    assert!(matches!(
        same_target_conflict,
        ExportOutcome::Conflict { .. }
    ));
    assert_eq!(
        fs::read_to_string(&nested_out).expect("external edit kept"),
        "外部編集\n"
    );

    finished_journal().write(&library.journal_path(&id));
    fs::write(&nested_out, "前\n後\n").expect("write raw txt");
    let edits_dir = library.edits_path(&id);
    fs::create_dir(&edits_dir).expect("block edits with dir");
    let loaded = library
        .load(&id)
        .expect("io error reading edits marks txt stale");
    assert!(loaded.txt_stale);
    fs::remove_dir(&edits_dir).expect("cleanup edits dir");
}

#[derive(Clone, Copy, Debug)]
enum ExportMachineStep {
    WorkerFinish,
    LockJournal,
    UnlockJournal,
    AutoExportFinished,
    UserEdit(u8),
    DamageEdits(u8),
    ExternalWrite(bool, u8),
    ExternalDelete(bool),
    ExportManual,
    ExportConfirmOverwrite,
    ExportSaveAs,
    MarkCancel,
    DeleteSession,
    Restart,
}

fn export_machine_step_strategy() -> impl Strategy<Value = ExportMachineStep> {
    prop_oneof![
        2 => Just(ExportMachineStep::WorkerFinish),
        1 => Just(ExportMachineStep::LockJournal),
        1 => Just(ExportMachineStep::UnlockJournal),
        2 => Just(ExportMachineStep::AutoExportFinished),
        2 => (0_u8..3).prop_map(ExportMachineStep::UserEdit),
        1 => (0_u8..3).prop_map(ExportMachineStep::DamageEdits),
        2 => (any::<bool>(), 0_u8..3).prop_map(|(b, v)| ExportMachineStep::ExternalWrite(b, v)),
        1 => any::<bool>().prop_map(ExportMachineStep::ExternalDelete),
        3 => Just(ExportMachineStep::ExportManual),
        2 => Just(ExportMachineStep::ExportConfirmOverwrite),
        2 => Just(ExportMachineStep::ExportSaveAs),
        1 => Just(ExportMachineStep::MarkCancel),
        1 => Just(ExportMachineStep::DeleteSession),
        2 => Just(ExportMachineStep::Restart),
    ]
}

fn rendered_for_edit(edit_variant: Option<u8>) -> String {
    match edit_variant {
        None => "前\n後\n".to_owned(),
        Some(v) => format!("編集{v}\n後\n"),
    }
}

proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: 64,
        failure_persistence: None,
        ..Default::default()
    })]

    #[test]
    fn session_export_state_machine_protects_external_txt_and_recovers_cleanly(
        start_damaged in any::<bool>(),
        preexisting_external in any::<bool>(),
        steps in proptest::collection::vec(export_machine_step_strategy(), 1..=14),
    ) {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("data");
        let recording = temp.path().join("recording.wav");
        let path_a = temp.path().join("out_a.txt");
        let path_b = temp.path().join("out_b.txt");
        let recording_bytes = b"RIFF-fake-recording-bytes";
        fs::write(&recording, recording_bytes).expect("write recording");

        let mut library = Library::open(&root).expect("open library");
        let mut init_session = interrupted_session("machine", &path_a);
        init_session.recording = recording.to_string_lossy().into_owned();
        init_session.txt_stale = true;
        let id = library.create(init_session).expect("create session");

        let mut external_owned: [Option<Vec<u8>>; 2] = [None, None];
        if preexisting_external {
            let bytes = b"pre-existing-external\n".to_vec();
            fs::write(&path_a, &bytes).expect("write preexisting external");
            external_owned[0] = Some(bytes);
        }

        let mut edits_damaged_bytes: Option<Vec<u8>> = None;
        let mut quarantine_pending = false;
        let mut quarantined_backups: Vec<Vec<u8>> = Vec::new();
        if start_damaged {
            let bad = b"bad edits header \xff\n".to_vec();
            fs::write(library.edits_path(&id), &bad).expect("write damaged edits");
            edits_damaged_bytes = Some(bad);
            quarantine_pending = true;
        }

        let mut exists = true;
        let mut journal_written = false;
        let mut journal_lock: Option<fs::File> = None;
        let mut cancel_marked = false;
        let mut output_idx: usize = 0; // 0 = path_a, 1 = path_b
        let mut edit_variant: Option<u8> = None;
        let mut conflict_open = false;
        let mut clock = 100_u64;

        let path_for = |idx: usize| if idx == 0 { &path_a } else { &path_b };

        for step in steps {
            clock += 1;
            match step {
                ExportMachineStep::WorkerFinish => {
                    if exists && !journal_written && journal_lock.is_none() {
                        finished_journal().write(&library.journal_path(&id));
                        journal_written = true;
                    }
                }
                ExportMachineStep::LockJournal => {
                    if exists && journal_lock.is_none() {
                        let jp = library.journal_path(&id);
                        if !jp.exists() {
                            fs::write(&jp, b"partial-journal").expect("write partial journal");
                        }
                        let file = OpenOptions::new()
                            .read(true)
                            .write(true)
                            .open(&jp)
                            .expect("open journal");
                        fs2::FileExt::lock_exclusive(&file).expect("lock journal");
                        journal_lock = Some(file);
                    }
                }
                ExportMachineStep::UnlockJournal => {
                    if let Some(file) = journal_lock.take() {
                        fs2::FileExt::unlock(&file).expect("unlock journal");
                    }
                }
                ExportMachineStep::AutoExportFinished => {
                    if exists && journal_written && journal_lock.is_none() && !cancel_marked {
                        let current = library.load(&id).expect("load before auto export");
                        if matches!(current.status, SessionStatus::Done { .. }) {
                            // Mirror work.rs::export_finished_txt: never auto-export with damaged edits.
                            if edits_damaged_bytes.is_some() || quarantine_pending {
                                library
                                    .update(&id, |s| s.txt_stale = true)
                                    .expect("mark stale on damaged edits");
                            } else {
                                let rendered = rendered_for_edit(edit_variant);
                                match library
                                    .export_txt(
                                        &id,
                                        None,
                                        &rendered,
                                        None,
                                        false,
                                        ExportPolicy::ProtectExternal,
                                    )
                                    .expect("auto export")
                                {
                                    ExportOutcome::Written { .. } => {
                                        prop_assert!(
                                            external_owned[output_idx].is_none(),
                                            "auto export silently overwrote externally owned file"
                                        );
                                        conflict_open = false;
                                    }
                                    ExportOutcome::Conflict { .. } => {
                                        library
                                            .update(&id, |s| s.txt_stale = true)
                                            .expect("mark stale on conflict");
                                    }
                                }
                            }
                        }
                    }
                }
                ExportMachineStep::UserEdit(v) => {
                    if exists && !cancel_marked {
                        let history = remembered_edit(&format!("編集{v}"));
                        let expected_backup = if quarantine_pending {
                            edits_damaged_bytes.clone()
                        } else {
                            None
                        };
                        library
                            .save_edits(&id, &history, clock, true, quarantine_pending)
                            .expect("save edits");
                        if let Some(bad) = expected_backup {
                            quarantined_backups.push(bad);
                        }
                        edits_damaged_bytes = None;
                        quarantine_pending = false;
                        edit_variant = Some(v);
                        conflict_open = false;
                    }
                }
                ExportMachineStep::DamageEdits(v) => {
                    if exists && !cancel_marked {
                        let bad = format!("corrupt-edits-{v}\n").into_bytes();
                        fs::write(library.edits_path(&id), &bad).expect("write damaged edits");
                        let loaded = library.load_edits(&id).expect("load damaged edits");
                        prop_assert_ne!(loaded.status, EditsStatus::Clean);
                        edits_damaged_bytes = Some(bad);
                        quarantine_pending = true;
                        library
                            .update(&id, |s| s.txt_stale = true)
                            .expect("mark stale after edits damage");
                        conflict_open = false;
                    }
                }
                ExportMachineStep::ExternalWrite(use_b, v) => {
                    let idx = usize::from(use_b);
                    let bytes = format!("外部編集-{v}-{clock}\n").into_bytes();
                    fs::write(path_for(idx), &bytes).expect("external write");
                    external_owned[idx] = Some(bytes);
                }
                ExportMachineStep::ExternalDelete(use_b) => {
                    let idx = usize::from(use_b);
                    let target = path_for(idx);
                    if target.exists() {
                        fs::remove_file(target).expect("external delete");
                    }
                    external_owned[idx] = None;
                }
                ExportMachineStep::ExportManual => {
                    if exists && !cancel_marked && edits_damaged_bytes.is_none() {
                        let rendered = rendered_for_edit(edit_variant);
                        match library
                            .export_txt(
                                &id,
                                None,
                                &rendered,
                                Some("前\n後\n"),
                                false,
                                ExportPolicy::ProtectExternal,
                            )
                            .expect("manual export")
                        {
                            ExportOutcome::Written { .. } => {
                                prop_assert!(
                                    external_owned[output_idx].is_none(),
                                    "manual ProtectExternal export silently overwrote externally owned file"
                                );
                                conflict_open = false;
                            }
                            ExportOutcome::Conflict { .. } => {
                                library
                                    .update(&id, |s| s.txt_stale = true)
                                    .expect("mark stale on manual conflict");
                                conflict_open = true;
                            }
                        }
                    }
                }
                ExportMachineStep::ExportConfirmOverwrite => {
                    if exists && conflict_open && edits_damaged_bytes.is_none() {
                        let rendered = rendered_for_edit(edit_variant);
                        let out = library
                            .export_txt(
                                &id,
                                None,
                                &rendered,
                                None,
                                false,
                                ExportPolicy::OverwriteConfirmed,
                            )
                            .expect("confirmed overwrite");
                        prop_assert!(
                            matches!(out, ExportOutcome::Written { .. }),
                            "confirmed overwrite must write"
                        );
                        external_owned[output_idx] = None;
                        conflict_open = false;
                    }
                }
                ExportMachineStep::ExportSaveAs => {
                    if exists && conflict_open && edits_damaged_bytes.is_none() {
                        let next_idx = 1 - output_idx;
                        let rendered = rendered_for_edit(edit_variant);
                        let out = library
                            .export_txt(
                                &id,
                                Some(path_for(next_idx)),
                                &rendered,
                                None,
                                true,
                                ExportPolicy::OverwriteConfirmed,
                            )
                            .expect("save as");
                        prop_assert!(
                            matches!(out, ExportOutcome::Written { .. }),
                            "confirmed overwrite must write"
                        );
                        output_idx = next_idx;
                        external_owned[next_idx] = None;
                        conflict_open = false;
                    }
                }
                ExportMachineStep::MarkCancel => {
                    if exists && !cancel_marked {
                        library.mark_cancelled(&id).expect("mark cancelled");
                        cancel_marked = true;
                    }
                }
                ExportMachineStep::DeleteSession => {
                    if exists {
                        let res = library.delete(&id);
                        if journal_lock.is_some() {
                            prop_assert!(
                                matches!(res, Err(LibraryError::JournalBusy)),
                                "delete must fail with JournalBusy while journal is locked"
                            );
                        } else {
                            prop_assert!(res.is_ok(), "delete failed when unlocked: {res:?}");
                            exists = false;
                            cancel_marked = false;
                            conflict_open = false;
                        }
                    }
                }
                ExportMachineStep::Restart => {
                    if let Some(file) = journal_lock.take() {
                        fs2::FileExt::unlock(&file).expect("unlock on simulated crash");
                    }
                    conflict_open = false;
                    library = Library::open(&root).expect("reopen library");
                    let listing = library.list().expect("list after restart");
                    if exists && cancel_marked {
                        prop_assert!(
                            listing.sessions.iter().all(|s| s.id != id),
                            "cancelled session survived Library::open"
                        );
                        prop_assert!(!library.root().join("records").join(id.as_str()).exists());
                        exists = false;
                        cancel_marked = false;
                    } else if exists {
                        prop_assert!(
                            listing.sessions.iter().any(|s| s.id == id),
                            "non-cancelled session disappeared after restart"
                        );
                        quarantine_pending = edits_damaged_bytes.is_some();
                    }
                }
            }

            // ---- Invariants checked after EVERY real Library operation ----

            // 1. Recording file is never modified or deleted.
            prop_assert_eq!(fs::read(&recording).expect("recording intact"), recording_bytes);

            // 2. Every externally owned TXT file keeps its exact bytes.
            for (idx, expected) in external_owned.iter().enumerate() {
                if let Some(expected) = expected {
                    let actual = fs::read(path_for(idx)).expect("external txt must still exist");
                    prop_assert_eq!(&actual, expected);
                }
            }

            // 3. Every quarantined damaged edits backup remains intact on disk.
            if exists {
                let dir = library.root().join("records").join(id.as_str());
                let backups = damaged_files(&dir, "edits.damaged-");
                prop_assert_eq!(backups.len(), quarantined_backups.len());
                for (path, expected) in backups.iter().zip(quarantined_backups.iter()) {
                    prop_assert_eq!(&fs::read(path).expect("read backup"), expected);
                }

                // 4. When txt_stale is false, edits cannot be damaged, no conflict
                //    dialog is open, txt_sha256 matches rendered text, and disk
                //    matches unless externally modified or deleted afterwards.
                let raw = raw_session(&library, &id);
                if !raw.txt_stale {
                    prop_assert!(edits_damaged_bytes.is_none());
                    prop_assert!(!conflict_open);
                    let rendered = rendered_for_edit(edit_variant);
                    let expected_sha = sha256_hex(rendered.as_bytes());
                    prop_assert_eq!(raw.txt_sha256.as_deref(), Some(expected_sha.as_str()));
                    if external_owned[output_idx].is_none() {
                        let out_path = path_for(output_idx);
                        if out_path.exists() {
                            prop_assert_eq!(
                                fs::read_to_string(out_path).expect("read output"),
                                rendered
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn review_round_trips_atomically_and_leaves_session_files_untouched() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let out = temp.path().join("out.txt");
    let library = Library::open(&root).expect("open");
    let id = library
        .create(interrupted_session("review", &out))
        .expect("create");
    let absent = library.load_review(&id).expect("absent review");
    assert_eq!(
        absent,
        LoadedReview {
            store: ReviewStore::default(),
            status: ReviewStatus::Clean,
        }
    );
    let history = remembered_edit("直した文");
    library
        .save_edits(&id, &history, 555, true, false)
        .expect("save edits");
    library
        .export_txt(
            &id,
            None,
            "前\n後\n",
            None,
            false,
            ExportPolicy::ProtectExternal,
        )
        .expect("export");
    let journal = library.journal_path(&id);
    fs::write(&journal, b"journal-bytes").expect("journal");
    let dir = root.join("records").join(id.as_str());
    let record_before = fs::read(dir.join("record")).expect("record before");
    let edits_before = fs::read(library.edits_path(&id)).expect("edits before");
    let txt_before = fs::read(&out).expect("txt before");
    let journal_before = fs::read(&journal).expect("journal before");
    let session_before = library.load(&id).expect("session before");

    let first = review_store(1);
    library.save_review(&id, &first).expect("save review");
    assert!(library.review_path(&id).is_file());
    assert!(temp_files(&dir).is_empty());
    assert!(damaged_files(&dir, "review.damaged-").is_empty());
    let store = review_store(2);
    library
        .save_review(&id, &store)
        .expect("save over clean review");
    assert!(temp_files(&dir).is_empty());
    assert!(damaged_files(&dir, "review.damaged-").is_empty());
    assert_eq!(
        library.load_review(&id).expect("load review"),
        LoadedReview {
            store: store.clone(),
            status: ReviewStatus::Clean,
        }
    );
    let reopened = Library::open(&root).expect("reopen");
    let loaded = reopened.load_review(&id).expect("load after reopen");
    assert_eq!(loaded.store, store);
    assert_eq!(loaded.status, ReviewStatus::Clean);
    assert_eq!(
        fs::read_to_string(reopened.review_path(&id)).expect("review wire"),
        store.encode()
    );
    assert_eq!(
        fs::read(dir.join("record")).expect("record after"),
        record_before
    );
    assert_eq!(
        fs::read(reopened.edits_path(&id)).expect("edits after"),
        edits_before
    );
    assert_eq!(fs::read(&out).expect("txt after"), txt_before);
    assert_eq!(fs::read(&journal).expect("journal after"), journal_before);
    assert_eq!(reopened.load(&id).expect("session after"), session_before);
}

#[test]
fn partial_and_count_damage_keep_readable_marks_and_quarantine_bytes() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("partial-review", LabelId::new(1)))
        .expect("create");
    let store = review_store(2);
    let mut damaged = store.encode();
    damaged.push_str("壊れた行\n");
    fs::write(library.review_path(&id), damaged.as_bytes()).expect("damaged review");
    let loaded = library.load_review(&id).expect("load partial damage");
    assert_eq!(loaded.store, store);
    assert_eq!(
        loaded.status,
        ReviewStatus::PartialDamage { damaged_lines: 1 }
    );

    let replacement = review_store(3);
    library
        .save_review(&id, &replacement)
        .expect("save over partial damage");
    let dir = library.root().join("records").join(id.as_str());
    let kept = damaged_files(&dir, "review.damaged-");
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read(&kept[0]).expect("kept partial"),
        damaged.as_bytes()
    );
    assert!(temp_files(&dir).is_empty());
    assert_eq!(
        library.load_review(&id).expect("repaired review"),
        LoadedReview {
            store: replacement.clone(),
            status: ReviewStatus::Clean,
        }
    );

    let count_damaged = replacement.encode().replacen("count=2", "count=99", 1);
    assert_ne!(count_damaged, replacement.encode());
    fs::write(library.review_path(&id), count_damaged.as_bytes()).expect("count damaged review");
    let loaded = library.load_review(&id).expect("load count damage");
    assert_eq!(loaded.store, replacement);
    assert_eq!(
        loaded.status,
        ReviewStatus::PartialDamage { damaged_lines: 0 }
    );
    let next = review_store(0);
    library
        .save_review(&id, &next)
        .expect("save over count damage");
    let kept = damaged_files(&dir, "review.damaged-");
    assert_eq!(kept.len(), 2);
    let mut kept_bytes: Vec<Vec<u8>> = kept
        .iter()
        .map(|path| fs::read(path).expect("kept bytes"))
        .collect();
    kept_bytes.sort();
    let mut expected = vec![damaged.into_bytes(), count_damaged.into_bytes()];
    expected.sort();
    assert_eq!(kept_bytes, expected);
    assert_eq!(
        library.load_review(&id).expect("clean after count save"),
        LoadedReview {
            store: next,
            status: ReviewStatus::Clean,
        }
    );
}

#[test]
fn unreadable_review_files_quarantine_on_next_save() {
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![0xff, 0xfe], "文字コードが不正です。"),
        (
            b"version=2\n".to_vec(),
            "レビュー判定ファイルの形式に対応していません。",
        ),
        (
            b"garbage\n".to_vec(),
            "レビュー判定ファイルの内容を読み取れません。",
        ),
    ];
    for (index, (bytes, reason)) in cases.into_iter().enumerate() {
        let (_temp, library) = open_temp();
        let id = library
            .create(sample_session(
                &format!("bad-review-{index}"),
                LabelId::new(1),
            ))
            .expect("create");
        fs::write(library.review_path(&id), &bytes).expect("write unreadable review");
        let loaded = library.load_review(&id).expect("load unreadable review");
        assert_eq!(loaded.store, ReviewStore::default());
        assert_eq!(loaded.status, ReviewStatus::Unreadable(reason.to_owned()));
        let store = review_store(u8::try_from(index).expect("case index"));
        library
            .save_review(&id, &store)
            .expect("save over unreadable");
        let dir = library.root().join("records").join(id.as_str());
        let kept = damaged_files(&dir, "review.damaged-");
        assert_eq!(kept.len(), 1, "{reason}");
        assert_eq!(fs::read(&kept[0]).expect("kept bytes"), bytes, "{reason}");
        assert_eq!(
            library.load_review(&id).expect("repaired review"),
            LoadedReview {
                store,
                status: ReviewStatus::Clean,
            }
        );
    }
}

#[test]
fn update_review_merges_into_the_latest_disk_marks() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("merge-review", LabelId::new(1)))
        .expect("create");
    library
        .save_review(&id, &review_store(1))
        .expect("seed review");
    let other = Library::open(library.root()).expect("open second handle");
    let added = review_suppressions(2)[0];
    let updated = other
        .update_review(&id, |store| store.decide(added))
        .expect("update review");
    assert_eq!(updated.status, ReviewStatus::Clean);
    assert!(updated.store.encode().contains("count=3|"));
    for suppression in review_suppressions(1) {
        assert_eq!(
            updated.store.decision(suppression.key),
            Some(suppression.decision)
        );
    }
    assert_eq!(updated.store.decision(added.key), Some(added.decision));
    assert_eq!(library.load_review(&id).expect("reload"), updated);

    let third = review_suppressions(3)[0];
    let second = library
        .update_review(&id, |store| store.decide(third))
        .expect("second update");
    assert!(second.store.encode().contains("count=4|"));
    for suppression in review_suppressions(1) {
        assert_eq!(
            second.store.decision(suppression.key),
            Some(suppression.decision)
        );
    }
    assert_eq!(second.store.decision(added.key), Some(added.decision));
    assert_eq!(second.store.decision(third.key), Some(third.decision));
    assert_eq!(library.load_review(&id).expect("reload second"), second);
}

#[test]
fn update_review_quarantines_damage_and_keeps_readable_marks() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("update-partial", LabelId::new(1)))
        .expect("create");
    let damaged = {
        let mut text = review_store(2).encode();
        text.push_str("壊れた行\n");
        text
    };
    fs::write(library.review_path(&id), damaged.as_bytes()).expect("write partial damage");
    let added = review_suppressions(1)[0];
    let loaded = library
        .update_review(&id, |store| store.decide(added))
        .expect("update partial damage");
    assert_eq!(loaded.status, ReviewStatus::Clean);
    for suppression in review_suppressions(2) {
        assert_eq!(
            loaded.store.decision(suppression.key),
            Some(suppression.decision)
        );
    }
    assert_eq!(loaded.store.decision(added.key), Some(added.decision));
    let dir = library.root().join("records").join(id.as_str());
    let kept = damaged_files(&dir, "review.damaged-");
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read(&kept[0]).expect("kept partial"),
        damaged.as_bytes()
    );
    assert!(temp_files(&dir).is_empty());
    assert_eq!(library.load_review(&id).expect("reload partial"), loaded);

    let id = library
        .create(sample_session("update-count", LabelId::new(1)))
        .expect("create");
    let count_damaged = review_store(2).encode().replacen("count=2", "count=99", 1);
    fs::write(library.review_path(&id), count_damaged.as_bytes()).expect("write count damage");
    let added = review_suppressions(3)[0];
    let loaded = library
        .update_review(&id, |store| store.decide(added))
        .expect("update count damage");
    assert_eq!(loaded.status, ReviewStatus::Clean);
    for suppression in review_suppressions(2) {
        assert_eq!(
            loaded.store.decision(suppression.key),
            Some(suppression.decision)
        );
    }
    assert_eq!(loaded.store.decision(added.key), Some(added.decision));
    let dir = library.root().join("records").join(id.as_str());
    let kept = damaged_files(&dir, "review.damaged-");
    assert_eq!(kept.len(), 1);
    assert_eq!(
        fs::read(&kept[0]).expect("kept count"),
        count_damaged.as_bytes()
    );
    assert_eq!(library.load_review(&id).expect("reload count"), loaded);

    let id = library
        .create(sample_session("update-unreadable", LabelId::new(1)))
        .expect("create");
    let bad = b"version=2\n";
    fs::write(library.review_path(&id), bad).expect("write unreadable review");
    let added = review_suppressions(0)[0];
    let loaded = library
        .update_review(&id, |store| store.decide(added))
        .expect("update unreadable");
    assert_eq!(loaded.status, ReviewStatus::Clean);
    assert_eq!(loaded.store.decision(added.key), Some(added.decision));
    assert_eq!(loaded.store.decision(review_suppressions(2)[0].key), None);
    let dir = library.root().join("records").join(id.as_str());
    let kept = damaged_files(&dir, "review.damaged-");
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).expect("kept unreadable"), bad);
    assert_eq!(library.load_review(&id).expect("reload unreadable"), loaded);
}

#[test]
fn update_review_starts_from_empty_when_review_is_missing() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("missing-review", LabelId::new(1)))
        .expect("create");
    let added = review_suppressions(2)[0];
    let updated = library
        .update_review(&id, |store| store.decide(added))
        .expect("update missing review");
    assert_eq!(updated.status, ReviewStatus::Clean);
    assert_eq!(updated.store.decision(added.key), Some(added.decision));
    assert!(updated.store.encode().contains("count=1|"));
    assert_eq!(library.load_review(&id).expect("reload"), updated);
}

#[test]
fn update_review_read_error_returns_without_writing() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_session("update-io", LabelId::new(1)))
        .expect("create");
    let review_path = library.review_path(&id);
    fs::create_dir(&review_path).expect("directory at review path");
    let called = std::cell::Cell::new(false);
    let result = library.update_review(&id, |_| called.set(true));
    assert!(matches!(result, Err(LibraryError::Io(_))));
    assert!(!called.get());
    assert!(review_path.is_dir());
    let dir = library.root().join("records").join(id.as_str());
    assert!(damaged_files(&dir, "review.damaged-").is_empty());
    assert!(temp_files(&dir).is_empty());
}

#[test]
fn keep_damaged_reports_io_errors_from_the_destination_folder() {
    let temp = tempfile::tempdir().expect("temp");
    let missing = temp.path().join("missing");
    assert!(matches!(
        crate::keep_damaged(&missing, "review.damaged-", b"bytes"),
        Err(LibraryError::Io(_))
    ));
}

#[test]
fn review_io_errors_and_unsafe_session_paths_are_rejected() {
    let (_temp, library) = open_temp();
    let missing = SessionId::parse("22222222222222222222222222222222").expect("id");
    assert_eq!(
        library
            .load_review(&missing)
            .expect("missing session review"),
        LoadedReview {
            store: ReviewStore::default(),
            status: ReviewStatus::Clean,
        }
    );
    assert!(matches!(
        library.save_review(&missing, &ReviewStore::default()),
        Err(LibraryError::NotFound(id)) if id == missing
    ));
    assert!(matches!(
        library.update_review(&missing, |_| {}),
        Err(LibraryError::NotFound(id)) if id == missing
    ));
    let unsafe_id = SessionId::parse("33333333333333333333333333333333").expect("id");
    let unsafe_path = library.root().join("records").join(unsafe_id.as_str());
    fs::write(&unsafe_path, b"not a folder").expect("file at session path");
    assert!(matches!(
        library.save_review(&unsafe_id, &ReviewStore::default()),
        Err(LibraryError::UnsafePath)
    ));
    assert!(matches!(
        library.update_review(&unsafe_id, |_| {}),
        Err(LibraryError::UnsafePath)
    ));
    assert_eq!(
        fs::read(&unsafe_path).expect("file intact"),
        b"not a folder"
    );

    let id = library
        .create(sample_session("review-dir", LabelId::new(1)))
        .expect("create");
    let review_path = library.review_path(&id);
    fs::create_dir(&review_path).expect("directory at review path");
    assert!(matches!(library.load_review(&id), Err(LibraryError::Io(_))));
    assert!(matches!(
        library.save_review(&id, &ReviewStore::default()),
        Err(LibraryError::Io(_))
    ));
    assert!(matches!(
        library.update_review(&id, |_| {}),
        Err(LibraryError::Io(_))
    ));
    assert!(review_path.is_dir());
    let dir = library.root().join("records").join(id.as_str());
    assert!(damaged_files(&dir, "review.damaged-").is_empty());

    let loop_id = library
        .create(sample_session("review-loop", LabelId::new(1)))
        .expect("create");
    let review_link = library.review_path(&loop_id);
    if link_file(&review_link, &review_link).is_ok() {
        assert!(matches!(
            library.load_review(&loop_id),
            Err(LibraryError::Io(_))
        ));
        assert!(matches!(
            library.save_review(&loop_id, &ReviewStore::default()),
            Err(LibraryError::Io(_))
        ));
        assert!(matches!(
            library.update_review(&loop_id, |_| {}),
            Err(LibraryError::Io(_))
        ));
        let metadata = fs::symlink_metadata(&review_link).expect("review symlink kept");
        assert!(metadata.file_type().is_symlink());
        let _ = fs::remove_file(&review_link);
    }

    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let loop_library = Library::open(&root).expect("open");
    let records = root.join("records");
    fs::remove_dir(&records).expect("remove records");
    if link_directory(&records, &records).is_ok() {
        let id = SessionId::parse("44444444444444444444444444444444").expect("id");
        assert!(matches!(
            loop_library.save_review(&id, &ReviewStore::default()),
            Err(LibraryError::Io(_))
        ));
        assert!(matches!(
            loop_library.update_review(&id, |_| {}),
            Err(LibraryError::Io(_))
        ));
        let _ = fs::remove_dir(&records);
    }
}

#[derive(Clone, Debug)]
enum ReviewMachineStep {
    Save(u8),
    Update(u8),
    OtherUpdate(u8),
    Load,
    Corrupt(u8),
    FlipByte(usize),
    Restart,
}

fn review_machine_step_strategy() -> impl Strategy<Value = ReviewMachineStep> {
    prop_oneof![
        2 => (0_u8..4).prop_map(ReviewMachineStep::Save),
        3 => (0_u8..5).prop_map(ReviewMachineStep::Update),
        2 => (0_u8..5).prop_map(ReviewMachineStep::OtherUpdate),
        1 => Just(ReviewMachineStep::Load),
        2 => (0_u8..5).prop_map(ReviewMachineStep::Corrupt),
        1 => any::<usize>().prop_map(ReviewMachineStep::FlipByte),
        2 => Just(ReviewMachineStep::Restart),
    ]
}

proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: 64,
        failure_persistence: None,
        ..Default::default()
    })]

    #[test]
    fn review_sidecar_state_machine_quarantines_damage_and_never_touches_session_files(
        steps in proptest::collection::vec(review_machine_step_strategy(), 1..=18),
    ) {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("data");
        let out = temp.path().join("out.txt");
        let recording = temp.path().join("recording.wav");
        let recording_bytes = b"RIFF-review-machine";
        fs::write(&recording, recording_bytes).expect("write recording");

        let mut library = Library::open(&root).expect("open library");
        let mut other_library = Library::open(&root).expect("open second handle");
        let mut session = interrupted_session("review-machine", &out);
        session.recording = recording.to_string_lossy().into_owned();
        let id = library.create(session).expect("create session");
        let history = remembered_edit("編集済み");
        library
            .save_edits(&id, &history, 555, true, false)
            .expect("save edits");
        library
            .export_txt(
                &id,
                None,
                "編集済み\n後\n",
                None,
                false,
                ExportPolicy::ProtectExternal,
            )
            .expect("export txt");
        let journal = library.journal_path(&id);
        fs::write(&journal, b"journal-review-machine").expect("write journal");
        let dir = root.join("records").join(id.as_str());
        let record_before = fs::read(dir.join("record")).expect("record before");
        let edits_before = fs::read(library.edits_path(&id)).expect("edits before");
        let txt_before = fs::read(&out).expect("txt before");
        let journal_before = fs::read(&journal).expect("journal before");

        let mut expected_store = ReviewStore::default();
        let mut disk_damaged: Option<Vec<u8>> = None;
        let mut quarantined: Vec<Vec<u8>> = Vec::new();
        let review_path = library.review_path(&id);

        for step in steps {
            match step {
                ReviewMachineStep::Save(variant) => {
                    let store = review_store(variant);
                    library.save_review(&id, &store).expect("save review");
                    if let Some(bytes) = disk_damaged.take() {
                        quarantined.push(bytes);
                    }
                    expected_store = store;
                }
                ReviewMachineStep::Update(variant) => {
                    let added = review_suppressions(variant)[0];
                    let before = library.load_review(&id).expect("load before update");
                    let mut model = if let Some(bytes) = disk_damaged.take() {
                        prop_assert_ne!(before.status, ReviewStatus::Clean);
                        quarantined.push(bytes);
                        before.store
                    } else {
                        prop_assert_eq!(before.status, ReviewStatus::Clean);
                        prop_assert_eq!(before.store, expected_store.clone());
                        expected_store
                    };
                    model.decide(added);
                    let loaded = library
                        .update_review(&id, |store| store.decide(added))
                        .expect("update review");
                    prop_assert_eq!(loaded.status, ReviewStatus::Clean);
                    prop_assert_eq!(loaded.store, model.clone());
                    expected_store = model;
                }
                ReviewMachineStep::OtherUpdate(variant) => {
                    let added = review_suppressions(variant)[0];
                    let before = other_library
                        .load_review(&id)
                        .expect("load before second handle update");
                    let mut model = if let Some(bytes) = disk_damaged.take() {
                        prop_assert_ne!(before.status, ReviewStatus::Clean);
                        quarantined.push(bytes);
                        before.store
                    } else {
                        prop_assert_eq!(before.status, ReviewStatus::Clean);
                        prop_assert_eq!(before.store, expected_store.clone());
                        expected_store
                    };
                    model.decide(added);
                    let loaded = other_library
                        .update_review(&id, |store| store.decide(added))
                        .expect("update review through second handle");
                    prop_assert_eq!(loaded.status, ReviewStatus::Clean);
                    prop_assert_eq!(loaded.store, model.clone());
                    expected_store = model;
                }
                ReviewMachineStep::Load => {}
                ReviewMachineStep::Corrupt(kind) => {
                    let bad = match kind % 5 {
                        0 => vec![0xff, 0xfe],
                        1 => b"version=2\n".to_vec(),
                        2 => b"garbage\n".to_vec(),
                        3 => {
                            let mut bytes = fs::read(&review_path).unwrap_or_default();
                            bytes.extend_from_slice(
                                b"mark|confirmed|suspect_words|1|2|-\n",
                            );
                            bytes
                        }
                        _ => b"version=1\n".to_vec(),
                    };
                    fs::write(&review_path, &bad).expect("corrupt review");
                    disk_damaged = Some(bad);
                }
                ReviewMachineStep::FlipByte(raw) => {
                    let mut bytes = match fs::read(&review_path) {
                        Ok(bytes) if !bytes.is_empty() => bytes,
                        _ => b"version=9\n".to_vec(),
                    };
                    let index = raw % bytes.len();
                    bytes[index] ^= 0xff;
                    fs::write(&review_path, &bytes).expect("flip review byte");
                    disk_damaged = Some(bytes);
                }
                ReviewMachineStep::Restart => {
                    library = Library::open(&root).expect("reopen library");
                    other_library = Library::open(&root).expect("reopen second handle");
                    let listing = library.list().expect("list after restart");
                    prop_assert!(listing.sessions.iter().any(|item| item.id == id));
                }
            }

            let dir = library.root().join("records").join(id.as_str());
            let loaded = library.load_review(&id).expect("load review");
            if disk_damaged.is_some() {
                prop_assert_ne!(loaded.status, ReviewStatus::Clean);
            } else {
                prop_assert_eq!(loaded.status, ReviewStatus::Clean);
                prop_assert_eq!(loaded.store, expected_store.clone());
            }
            let record_now = fs::read(dir.join("record")).expect("record intact");
            prop_assert_eq!(record_now.as_slice(), record_before.as_slice());
            let edits_now = fs::read(library.edits_path(&id)).expect("edits intact");
            prop_assert_eq!(edits_now.as_slice(), edits_before.as_slice());
            let txt_now = fs::read(&out).expect("txt intact");
            prop_assert_eq!(txt_now.as_slice(), txt_before.as_slice());
            let journal_now = fs::read(&journal).expect("journal intact");
            prop_assert_eq!(journal_now.as_slice(), journal_before.as_slice());
            let recording_now = fs::read(&recording).expect("recording intact");
            prop_assert_eq!(recording_now.as_slice(), recording_bytes.as_slice());
            let backups = damaged_files(&dir, "review.damaged-");
            prop_assert_eq!(backups.len(), quarantined.len());
            let mut actual: Vec<Vec<u8>> = backups
                .iter()
                .map(|path| fs::read(path).expect("read review backup"))
                .collect();
            let mut expected = quarantined.clone();
            actual.sort();
            expected.sort();
            prop_assert_eq!(actual, expected);
            prop_assert!(temp_files(&dir).is_empty());
        }
    }
}

#[test]
fn vocabulary_is_stored_independently_atomically_and_damage_is_kept() {
    use umayado_ui_model::vocabulary::Vocabulary;

    let (_temp, library) = open_temp();
    let loaded = library.load_vocabulary().expect("empty vocabulary");
    assert!(loaded.vocabulary.is_empty());
    assert_eq!(loaded.status, crate::VocabularyStatus::Clean);

    let vocabulary = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").expect("vocabulary");
    library
        .save_vocabulary(&vocabulary)
        .expect("save vocabulary");
    let loaded = library.load_vocabulary().expect("load vocabulary");
    assert_eq!(loaded.vocabulary, vocabulary);
    assert_eq!(loaded.status, crate::VocabularyStatus::Clean);
    assert_eq!(
        fs::read_to_string(library.vocabulary_path()).expect("stored vocabulary"),
        vocabulary.encode_stored()
    );

    let original = vocabulary.encode_stored();
    fs::write(library.vocabulary_path(), b"not a vocabulary").expect("damage vocabulary");
    let loaded = library
        .load_vocabulary()
        .expect("damaged vocabulary loads as notice");
    assert!(loaded.vocabulary.is_empty());
    assert!(matches!(
        loaded.status,
        crate::VocabularyStatus::Unreadable(_)
    ));

    let changed = Vocabulary::decode("API").expect("changed vocabulary");
    library.save_vocabulary(&changed).expect("replace damage");
    assert_eq!(
        library.load_vocabulary().expect("load changed").vocabulary,
        changed
    );
    let damaged = damaged_files(library.root(), "vocabulary.damaged-");
    assert_eq!(damaged.len(), 1);
    assert_eq!(
        fs::read(&damaged[0]).expect("kept damaged"),
        b"not a vocabulary"
    );
    assert_ne!(original, changed.encode_stored());
}

#[test]
fn vocabulary_saves_merge_concurrent_changes_and_surface_conflicts() {
    use umayado_ui_model::vocabulary::Vocabulary;

    let (_temp, first) = open_temp();
    first.load_vocabulary().expect("load first");
    let second = Library::open(first.root()).expect("open second handle");
    second.load_vocabulary().expect("load second");
    let wifi = Vocabulary::decode("Wi-Fi").expect("wifi");
    let orb = Vocabulary::decode("光の玉=ヒカリノタマ").expect("orb");
    first.save_vocabulary(&wifi).expect("save wifi");
    second.save_vocabulary(&orb).expect("save orb");
    let merged = Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").expect("merged");
    assert_eq!(first.load_vocabulary().expect("reload").vocabulary, merged);
    let wifi_read = Vocabulary::decode("Wi-Fi=ワイファイ\n光の玉=ヒカリノタマ").expect("wifi read");
    first
        .save_vocabulary(&wifi_read)
        .expect("edit wifi while preserving orb");
    assert_eq!(
        first.load_vocabulary().expect("reload edit").vocabulary,
        Vocabulary::decode("Wi-Fi=ワイファイ\n光の玉=ヒカリノタマ").expect("edited")
    );

    let (_temp, library) = open_temp();
    let seed = Vocabulary::decode("Wi-Fi").expect("seed");
    library.save_vocabulary(&seed).expect("seed");
    let left = Library::open(library.root()).expect("left");
    let right = Library::open(library.root()).expect("right");
    left.load_vocabulary().expect("left load");
    right.load_vocabulary().expect("right load");
    let left_edit = Vocabulary::decode("Wi-Fi=ワイファイ").expect("left edit");
    let right_edit = Vocabulary::decode("Wi-Fi=ワイファイ2").expect("right edit");
    left.save_vocabulary(&left_edit).expect("left save");
    assert!(matches!(
        right.save_vocabulary(&right_edit),
        Err(LibraryError::VocabularyConflict)
    ));
    assert_eq!(
        library.load_vocabulary().expect("disk").vocabulary,
        left_edit
    );
}

#[test]
fn vocabulary_save_after_read_failure_preserves_the_good_file() {
    use umayado_ui_model::vocabulary::Vocabulary;

    let (temp, library) = open_temp();
    let good = Vocabulary::decode("既存=キゾン").expect("good");
    library.save_vocabulary(&good).expect("seed");
    let path = library.vocabulary_path();
    let backup = temp.path().join("vocabulary.backup");
    fs::rename(&path, &backup).expect("move good vocabulary aside");
    fs::create_dir(&path).expect("block vocabulary read");
    assert!(library.load_vocabulary().is_err());
    fs::remove_dir(&path).expect("unblock vocabulary read");
    fs::rename(&backup, &path).expect("restore good vocabulary");
    let added = Vocabulary::decode("新規=シンキ").expect("added");
    library.save_vocabulary(&added).expect("save after failure");
    assert_eq!(
        library.load_vocabulary().expect("reload").vocabulary,
        Vocabulary::decode("既存=キゾン\n新規=シンキ").expect("both")
    );
}

#[test]
fn vocabulary_rename_keeps_position_and_merges_concurrent_additions() {
    use umayado_ui_model::vocabulary::Vocabulary;

    let (_temp, library) = open_temp();
    library
        .save_vocabulary(&Vocabulary::decode("A\nC\nD").expect("seed"))
        .expect("seed");
    let left = Library::open(library.root()).expect("left");
    let right = Library::open(library.root()).expect("right");
    left.load_vocabulary().expect("left load");
    right.load_vocabulary().expect("right load");
    right
        .save_vocabulary(&Vocabulary::decode("A\nC\nD\nE").expect("right add"))
        .expect("right save");
    left.save_vocabulary(&Vocabulary::decode("B\nC\nD").expect("left rename"))
        .expect("left save");
    assert_eq!(
        library.load_vocabulary().expect("disk").vocabulary,
        Vocabulary::decode("B\nC\nD\nE").expect("renamed in place")
    );
}
