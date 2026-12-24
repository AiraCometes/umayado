#![cfg(not(miri))]

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use umayado_core::SamplePos;
use umayado_ui_model::projection::RowKey;
use umayado_ui_model::protocol::{JobPath, ModelChoice, ModelSelection, SkippedAudio};
use umayado_ui_model::record::{LabelError, LabelId, Labels, Record, RecordId, RecordStatus};
use umayado_ui_model::settings::RunModels;

use crate::{Library, LibraryError, data_root_from};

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

fn sample_record(name: &str, label: LabelId) -> Record {
    let mut record = Record::new(
        format!("/audio/{name}.wav"),
        format!("/out/{name}.txt"),
        selection(),
        run_models(),
        label,
        1_700_000_000_000,
    );
    record.name = name.to_owned();
    record.edited = 1_700_000_000_001;
    record.length = Some(SamplePos::new(16_000));
    record.last_viewed_row = Some(RowKey { region: 2, line: 1 });
    record.archived = true;
    record.status = RecordStatus::Done {
        lines: 12,
        length: SamplePos::new(16_000),
        skipped: Some(SkippedAudio {
            count: 2,
            first_at: SamplePos::new(400),
        }),
    };
    record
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

fn raw_record(library: &Library, id: &RecordId) -> Record {
    let path = library
        .root()
        .join("records")
        .join(id.as_str())
        .join("record");
    let text = fs::read_to_string(path).expect("raw record");
    Record::decode(&text).expect("raw record decodes")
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
        .create(sample_record("first", LabelId::new(2)))
        .expect("create first");
    let second = library
        .create(sample_record("second", LabelId::new(3)))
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
        .update(&second, |record| {
            record.name = "renamed".to_owned();
            record.archived = false;
            record.status = RecordStatus::Failed {
                reason: "理由\n".to_owned(),
            };
            record.edited = 99;
        })
        .expect("update second");
    assert_eq!(updated.name, "renamed");
    assert!(!updated.archived);
    assert_eq!(updated.label, LabelId::new(3));
    assert_eq!(library.load(&second).expect("load updated"), updated);

    let listing = library.list().expect("list");
    assert!(listing.unreadable.is_empty());
    let mut names: Vec<&str> = listing
        .records
        .iter()
        .map(|item| item.record.name.as_str())
        .collect();
    names.sort();
    assert_eq!(names, ["first", "renamed"]);
    assert!(listing.records.iter().any(|item| item.id == first));
    assert!(listing.records.iter().any(|item| item.id == second));

    assert!(matches!(
        library.load(&RecordId::parse("00000000000000000000000000000000").expect("id")),
        Err(LibraryError::NotFound(_))
    ));
    assert!(matches!(
        library.update(
            &RecordId::parse("00000000000000000000000000000000").expect("id"),
            |_| {}
        ),
        Err(LibraryError::NotFound(_))
    ));
}

#[test]
fn list_ignores_damaged_records_and_reports_them_separately() {
    let (_temp, library) = open_temp();
    let good = library
        .create(sample_record("good", LabelId::new(1)))
        .expect("create good");
    let bad_id = RecordId::parse("ffffffffffffffffffffffffffffffff").expect("id");
    let bad_dir = library.root().join("records").join(bad_id.as_str());
    fs::create_dir_all(&bad_dir).expect("bad dir");
    fs::write(bad_dir.join("record"), b"not a record").expect("bad record");
    let invalid_dir = library.root().join("records").join("not-a-record-id");
    fs::create_dir_all(&invalid_dir).expect("invalid dir");
    fs::write(invalid_dir.join("record"), b"whatever").expect("invalid record");

    let listing = library.list().expect("list");
    assert_eq!(listing.records.len(), 1);
    assert_eq!(listing.records[0].id, good);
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
            .any(|item| item.folder == "not-a-record-id")
    );
    assert!(matches!(
        library.load(&bad_id),
        Err(LibraryError::Record(_))
    ));
    assert_eq!(library.load(&good).expect("good loads").name, "good");
}

#[test]
fn cut_or_altered_record_file_never_loads_a_wrong_record() {
    let (_temp, library) = open_temp();
    let record = sample_record("damaged", LabelId::new(1));
    let id = library.create(record.clone()).expect("create");
    let path = library
        .root()
        .join("records")
        .join(id.as_str())
        .join("record");
    let original = fs::read(&path).expect("original record");
    for cut in 0..original.len() {
        fs::write(&path, &original[..cut]).expect("cut record");
        if let Ok(decoded) = library.load(&id) {
            assert_eq!(decoded, record, "cut at {cut} loaded a different record");
        }
    }
    fs::write(&path, &original).expect("restore record");
    assert_eq!(library.load(&id).expect("load restored"), record);
    for index in 0..original.len() {
        let mut altered = original.clone();
        altered[index] ^= 0xff;
        fs::write(&path, &altered).expect("alter record");
        assert!(library.load(&id).is_err(), "altering byte {index} loaded");
    }
    fs::write(&path, &original).expect("restore original");
    assert_eq!(library.load(&id).expect("load original"), record);
}

#[test]
fn list_reads_only_the_small_record_file() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_record("only-record", LabelId::new(1)))
        .expect("create");
    let dir = library.root().join("records").join(id.as_str());
    fs::create_dir_all(dir.join("recognition.rsm")).expect("journal placeholder");
    fs::write(dir.join("recognition.rsm").join("junk"), vec![0_u8; 1024]).expect("junk");
    let listing = library.list().expect("list");
    assert_eq!(listing.records.len(), 1);
    assert!(listing.unreadable.is_empty());
    assert_eq!(listing.records[0].record.name, "only-record");
}

#[test]
fn unknown_label_ids_read_as_the_first_label() {
    let (_temp, library) = open_temp();
    let id = library
        .create(sample_record("orphan", LabelId::new(999)))
        .expect("create");
    assert_eq!(library.load(&id).expect("load").label, LabelId::new(1));
    let listing = library.list().expect("list");
    assert_eq!(listing.records[0].record.label, LabelId::new(1));
    let updated = library
        .update(&id, |record| record.edited = 5)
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

    let mut record = sample_record("labelled", added);
    record.name = "labelled".to_owned();
    let id = library.create(record).expect("create");
    let after_remove = library.remove_label(&added).expect("remove");
    assert!(!after_remove.contains(&added));
    assert_eq!(after_remove.entries()[0].id, LabelId::new(1));
    assert_eq!(library.load(&id).expect("load").label, LabelId::new(1));
    assert!(matches!(
        library.remove_label(&added),
        Err(LibraryError::Labels(LabelError::UnknownLabel))
    ));
}

#[test]
fn removing_the_second_label_moves_its_records_to_the_first() {
    let (_temp, library) = open_temp();
    let first = library
        .create(sample_record("one", LabelId::new(2)))
        .expect("create");
    let second = library
        .create(sample_record("two", LabelId::new(3)))
        .expect("create");
    let labels = library.remove_label(&LabelId::new(2)).expect("remove");
    assert_eq!(labels.first().id, LabelId::new(1));
    assert_eq!(library.load(&first).expect("load").label, LabelId::new(1));
    assert_eq!(library.load(&second).expect("load").label, LabelId::new(3));
}

#[test]
fn removing_the_last_label_is_refused_and_changes_nothing() {
    let (_temp, library) = open_temp();
    library.remove_label(&LabelId::new(2)).expect("remove 2");
    library.remove_label(&LabelId::new(3)).expect("remove 3");
    assert_eq!(library.labels().expect("labels").len(), 1);
    assert!(matches!(
        library.remove_label(&LabelId::new(1)),
        Err(LibraryError::Labels(LabelError::LastLabel))
    ));
    assert_eq!(library.labels().expect("labels").len(), 1);
}

#[test]
fn label_removal_recovers_from_every_interrupted_record_move() {
    for moved in 0..=3 {
        let (_temp, library) = open_temp();
        let moving: Vec<RecordId> = (0..3)
            .map(|index| {
                library
                    .create(sample_record(&format!("moving-{index}"), LabelId::new(2)))
                    .expect("create")
            })
            .collect();
        let kept = library
            .create(sample_record("kept", LabelId::new(3)))
            .expect("create kept");
        for id in moving.iter().take(moved) {
            library
                .update(id, |record| record.label = LabelId::new(1))
                .expect("simulate step");
        }
        let before = library.labels().expect("labels before");
        assert!(before.contains(&LabelId::new(2)));
        let listing = library.list().expect("list before");
        assert_eq!(listing.records.len(), 4);
        assert!(
            listing
                .records
                .iter()
                .all(|item| before.contains(&item.record.label))
        );

        let labels = library
            .remove_label(&LabelId::new(2))
            .expect("finish removal");
        assert!(!labels.contains(&LabelId::new(2)));
        for id in moving.iter().chain(std::iter::once(&kept)) {
            let record = library.load(id).expect("load");
            assert!(labels.contains(&record.label), "record lost its label");
        }
        for id in &moving {
            assert_eq!(raw_record(&library, id).label, LabelId::new(1));
        }
        assert_eq!(raw_record(&library, &kept).label, LabelId::new(3));
    }
}

#[test]
fn delete_refuses_while_the_journal_is_locked_and_leaves_the_record_usable() {
    let (temp, library) = open_temp();
    let media = temp.path().join("audio.wav");
    let output = temp.path().join("output.txt");
    fs::write(&media, b"audio bytes").expect("media");
    fs::write(&output, b"transcript bytes").expect("output");
    let mut record = sample_record("busy", LabelId::new(1));
    record.recording = media.to_string_lossy().into_owned();
    record.output = output.to_string_lossy().into_owned();
    let id = library.create(record).expect("create");
    let other = library
        .create(sample_record("other", LabelId::new(1)))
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
    assert_eq!(library.load(&id).expect("record still usable").name, "busy");
    assert_eq!(library.list().expect("list").records.len(), 2);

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
    assert_eq!(library.list().expect("list").records.len(), 1);
    library.delete(&id).expect("delete is idempotent");
    assert!(matches!(library.load(&id), Err(LibraryError::NotFound(_))));
}

#[test]
fn delete_rejects_a_non_folder_at_the_record_path() {
    let (_temp, library) = open_temp();
    let id = RecordId::parse("0123456789abcdef0123456789abcdef").expect("id");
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
        .create(sample_record("kept", LabelId::new(1)))
        .expect("create");
    let leftover = root
        .join("records")
        .join(format!(".deleting-{}-0-0", id.as_str()));
    fs::create_dir_all(leftover.join("nested")).expect("leftover");
    fs::write(leftover.join("nested").join("file"), b"left").expect("leftover file");
    assert_eq!(library.list().expect("list").records.len(), 1);
    assert!(library.list().expect("list").unreadable.is_empty());
    drop(library);

    let reopened = Library::open(&root).expect("reopen");
    assert!(!leftover.exists());
    assert_eq!(reopened.list().expect("list").records.len(), 1);
}

#[test]
fn list_500_records_within_the_budget() {
    let (_temp, library) = open_temp();
    for index in 0..500 {
        let mut record = sample_record(&format!("record-{index:03}"), LabelId::new(1));
        record.created = index;
        library.create(record).expect("create record");
    }
    let mut times = Vec::new();
    let mut listing = None;
    for _ in 0..5 {
        let started = Instant::now();
        listing = Some(library.list().expect("list"));
        times.push(started.elapsed());
    }
    let listing = listing.expect("listed");
    assert_eq!(listing.records.len(), 500);
    assert!(listing.unreadable.is_empty());
    eprintln!(
        "listing 500 records took {:?} ms",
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
            "listing 500 records took {:?}",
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
        other => assert_eq!(other, "update", "unknown child mode"),
    }
}

fn child_update() {
    let root = env_path(CHILD_ROOT);
    let id = RecordId::parse(&env_text(CHILD_ID)).expect("id");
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
            .update(&id, |record| {
                let next = record
                    .last_viewed_row
                    .map_or(1, |row| row.region.saturating_add(1));
                record.last_viewed_row = Some(RowKey {
                    region: next,
                    line: 0,
                });
                record.edited = record.edited.saturating_add(1);
                acked = u64::try_from(next).unwrap_or(u64::MAX);
            })
            .expect("update");
        writeln!(file, "{acked}").expect("write ack");
        file.flush().expect("flush ack");
    }
}

fn child_field(side: &str) {
    let root = env_path(CHILD_ROOT);
    let id = RecordId::parse(&env_text(CHILD_ID)).expect("id");
    let ready = env_path(CHILD_READY);
    let go = env_path(CHILD_GO);
    let done = env_path(CHILD_DONE);
    let library = Library::open(&root).expect("open");
    fs::write(&ready, b"ready").expect("ready");
    wait_for_path(&go, Duration::from_secs(5));
    for step in 1..=80_u64 {
        if side == "a" {
            library
                .update(&id, |record| {
                    record.edited = step;
                    record.name = format!("A-{step}");
                })
                .expect("field a");
        } else {
            library
                .update(&id, |record| {
                    record.length = Some(SamplePos::new(step));
                    record.archived = step % 2 == 0;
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
    let mut record = sample_record("shared", LabelId::new(1));
    record.name = "start".to_owned();
    record.edited = 0;
    record.length = None;
    record.archived = false;
    record.last_viewed_row = None;
    let id = library.create(record).expect("create");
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
fn killed_child_keeps_every_acknowledged_update() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("data");
    let library = Library::open(&root).expect("open");
    let mut record = sample_record("killed", LabelId::new(1));
    record.edited = 0;
    record.last_viewed_row = None;
    record.status = RecordStatus::Interrupted;
    let id = library.create(record).expect("create");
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
        let stored = library.load(&id).expect("stored record decodes");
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
    }
}
