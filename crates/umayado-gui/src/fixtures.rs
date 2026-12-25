use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};
use umayado_core::{RATE, SamplePos};
use umayado_ui_model::eta::Progress;
use umayado_ui_model::jobs::Failure;
use umayado_ui_model::projection::Fact;
use umayado_ui_model::protocol::{JobPath, ModelChoice, ModelSelection, WorkerEvent};
use umayado_ui_model::session::{LabelId, Session, SessionId, SessionStatus};
use umayado_ui_model::settings::{Limit, RunModels};
use umayado_ui_model::shelf::{LocalTime, SessionState};

use super::*;

struct JournalWriter {
    nonce: [u8; 16],
    bytes: Vec<u8>,
}

impl JournalWriter {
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
        let len = u32::try_from(text.len()).unwrap_or(u32::MAX);
        self.bytes.extend_from_slice(&len.to_le_bytes());
        self.bytes.extend_from_slice(&(!len).to_le_bytes());
        self.bytes.extend_from_slice(&body);
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(&body);
        self.bytes.extend_from_slice(&hash.finalize());
    }

    fn turns(&mut self, turns: &[(u64, u64, u32)]) {
        let mut body = Vec::new();
        for (index, &(start, end, speaker)) in turns.iter().enumerate() {
            let ordinal = index as u64;
            body.extend_from_slice(&ordinal.to_le_bytes());
            body.extend_from_slice(&start.to_le_bytes());
            body.extend_from_slice(&end.to_le_bytes());
            body.extend_from_slice(&speaker.to_le_bytes());
        }
        let len = u32::try_from(body.len()).unwrap_or(u32::MAX);
        let tag = 0xA5A5_A5A5_u32;
        self.bytes.extend_from_slice(&len.to_le_bytes());
        self.bytes.extend_from_slice(&((!len) ^ tag).to_le_bytes());
        self.bytes.extend_from_slice(&body);
        let mut hash = Sha256::new();
        hash.update(self.nonce);
        hash.update(tag.to_le_bytes());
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

    fn write(&self, path: &Path) -> Result<(), String> {
        fs::write(path, &self.bytes).map_err(|error| error.to_string())
    }
}

#[derive(Clone, Copy)]
struct DialogueLine {
    start: u64,
    end: u64,
    speakers: &'static [u32],
    text: &'static str,
}

fn duration_s(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(6).max(3)
}

fn timed(offset: u64, lines: &'static [(&'static [u32], &'static str)]) -> Vec<DialogueLine> {
    let mut out = Vec::new();
    let mut cursor = offset;
    for &(speakers, text) in lines {
        let start = cursor;
        let end = start + duration_s(text);
        out.push(DialogueLine {
            start,
            end,
            speakers,
            text,
        });
        cursor = end + 1;
    }
    out
}

const MEET_LINES: [(&[u32], &str); 5] = [
    (&[1], "では始めます。まず前の号の振り返りからお願いします。"),
    (
        &[2],
        "はい。締め切りが二日ずれたので、次は写真の確認を先に済ませたいです。",
    ),
    (&[1], "わかりました。写真は誰が持っていますか。"),
    (
        &[3],
        "いま半分くらい届いています。残りは来週の頭にそろう予定です。",
    ),
    (&[1], "では、そろったところで一度集まりましょう。"),
];

const READ_LINES: [(&[u32], &str); 5] = [
    (
        &[1],
        "今日は後半の三章を読みます。気になったところから話してください。",
    ),
    (
        &[2],
        "私は手紙の場面が好きでした。返事を書かないまま終わるのがよくて。",
    ),
    (
        &[3],
        "そこ、私は少し引っかかりました。書かない理由が出てこないので。",
    ),
    (
        &[2],
        "出てこないからいいんだと思うんですけど、どうでしょう。",
    ),
    (
        &[1],
        "二つとも残しておきましょう。次の章でもう一度戻ります。",
    ),
];

const CALL_LINES: [(&[u32], &str); 5] = [
    (
        &[1],
        "お忙しいところすみません。先日の件で、二つだけ確認させてください。",
    ),
    (&[2], "はい、大丈夫です。"),
    (&[1], "部数と、納品の日付です。"),
    (
        &[2],
        "部数は前回と同じです。日付は、金曜の午前でお願いできればと思います。",
    ),
    (&[1], "ありがとうございます。では金曜の午前で進めます。"),
];

const DESIGN_LINES: [(&[u32], &str); 5] = [
    (&[1], "録り直した分から始めます。紙を選ぶところの話でした。"),
    (
        &[2],
        "そうですね。最初は白い紙で組んでいたんですが、並べると強すぎて。",
    ),
    (&[1], "それで少し黄色い紙に変えたんですね。"),
    (
        &[2],
        "はい。帯を外したときに落ち着いて見えるほうを選びました。",
    ),
    (&[1], "題字の大きさも、そのとき変わったんですか。"),
];

const EVENT_LINES: [(&[u32], &str); 4] = [
    (&[1], "本日はお集まりいただきありがとうございます。"),
    (
        &[2],
        "よろしくお願いします。こんなに来ていただけるとは思っていませんでした。",
    ),
    (
        &[1],
        "最初に、この本を書くことになったきっかけから伺います。",
    ),
    (
        &[2],
        "きっかけは、知り合いの店で見つけた一冊の古い目録でした。",
    ),
];

fn talk_lines() -> Vec<DialogueLine> {
    demo_data::fixture_script()
        .into_iter()
        .map(|region| DialogueLine {
            start: region.span.start().index() / u64::from(RATE),
            end: region.span.end().index() / u64::from(RATE),
            speakers: Box::leak(region.speakers.into_boxed_slice()),
            text: region.text,
        })
        .collect()
}

fn meet_from(start: u64) -> Vec<DialogueLine> {
    let base = timed(4, &MEET_LINES);
    base.into_iter()
        .map(|line| DialogueLine {
            start: line.start + start - 4,
            end: line.end + start - 4,
            speakers: line.speakers,
            text: line.text,
        })
        .collect()
}

fn civil_days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn local_seconds(time: LocalTime) -> i64 {
    civil_days(
        i64::from(time.year),
        i64::from(time.month),
        i64::from(time.day),
    ) * 86_400
        + i64::from(time.hour) * 3_600
        + i64::from(time.minute) * 60
        + i64::from(time.second)
}

fn edited_at(target: LocalTime, now_local: LocalTime, now: u64) -> u64 {
    let delta = local_seconds(now_local) - local_seconds(target);
    if delta >= 0 {
        now.saturating_sub(u64::try_from(delta).unwrap_or(0) * 1_000)
    } else {
        now.saturating_add(u64::try_from(-delta).unwrap_or(0) * 1_000)
    }
}

fn at(year: i32, month: u8, day: u8, hour: u8, minute: u8) -> LocalTime {
    LocalTime::new(year, month, day, hour, minute, 0)
}

fn plain_selection() -> (ModelSelection, RunModels) {
    (
        ModelSelection {
            asr: ModelChoice::File(JobPath::from("models/parakeet-ja.gguf".to_owned())),
            vad: ModelChoice::File(JobPath::from("models/silero-vad.gguf".to_owned())),
            diarization: Some(ModelChoice::File(JobPath::from(
                "models/pyannote.gguf".to_owned(),
            ))),
        },
        RunModels {
            asr: "parakeet-ja".to_owned(),
            vad: "silero-vad".to_owned(),
            diarization: Some("pyannote".to_owned()),
        },
    )
}

struct Seed {
    name: &'static str,
    length_s: u64,
    status: SeedStatus,
    label: LabelId,
    edited: LocalTime,
    archived: bool,
    missing: bool,
    lines: Vec<DialogueLine>,
    settled_lines: usize,
}

enum SeedStatus {
    Done,
    Running,
    Failed,
}

fn write_journal(
    path: &Path,
    lines: &[DialogueLine],
    settled: usize,
    ending: Option<(u64, u64)>,
) -> Result<(), String> {
    let mut writer = JournalWriter::new();
    for (index, line) in lines.iter().enumerate() {
        writer.region(
            index as u64,
            line.start * u64::from(RATE),
            line.end * u64::from(RATE),
            line.text,
        );
    }
    let mut turns = Vec::new();
    for line in lines.iter().take(settled) {
        for &speaker in line.speakers {
            turns.push((
                line.start * u64::from(RATE),
                line.end * u64::from(RATE),
                speaker,
            ));
        }
    }
    writer.turns(&turns);
    if let Some((count, length)) = ending {
        writer.ending(count, length * u64::from(RATE));
    }
    writer.write(path)
}

#[derive(Default)]
struct FixtureHost;

impl WorkerHost for FixtureHost {
    fn spawn(&mut self, _job: JobId, _spec: JobSpec, _sink: WorkerSink) {}

    fn send(&mut self, _job: JobId, _stop: Stop) {}

    fn kill(&mut self, _job: JobId) {}

    fn forget(&mut self, _job: JobId) {}
}

impl UiState {
    pub(crate) fn capture_load_sessions(&mut self) -> Vec<SessionId> {
        self.capture_close_overlays();
        self.undo_note = None;
        self.jobs = Jobs::reopened(self.settings.job.at_once, Vec::new());
        self.view = InView::Nothing;
        self.recording_missing = false;
        self.session_notice = None;
        self.transient_error = None;
        self.queue_stopped_notice = false;
        self.selected = None;
        self.live.clear();
        self.replay_place.clear();
        self.reset_transcript(Mode::Plain);
        let existing: Vec<SessionId> = self
            .sessions
            .sessions()
            .iter()
            .map(|stored| stored.id.clone())
            .collect();
        for id in existing {
            let _ = self.sessions.delete(&id);
        }
        let Ok(media) = tempfile::tempdir() else {
            return Vec::new();
        };
        let media_root = media.path().to_path_buf();
        self.fixture_media = Some(media);
        self.shelf_now_override = Some(at(2026, 12, 24, 15, 10));
        self.folded = false;
        self.settings.sidebar.folded = false;
        self.settings.sidebar.width = None;
        self.work_open = true;
        self.shelf.archive_open = false;
        self.shelf.filter.labels.clear();
        self.shelf.filter.states.clear();
        self.shelf.filter.search.clear();
        self.search_edit.replace_text(String::new());
        self.search_focused = false;
        self.session_filter_menu_open = false;
        self.flow.reset();
        self.failure_hidden = true;
        let checking = self
            .sessions
            .add_label("確認待ち")
            .map(|(id, _)| id)
            .unwrap_or(LabelId::new(4));
        let now_local = umayado::app::local_time(now_ms());
        let now = now_ms();
        let seeds = vec![
            Seed {
                name: "2026-12-08_座談会_街の本屋",
                length_s: 5_538,
                status: SeedStatus::Done,
                label: LabelId::new(2),
                edited: at(2026, 12, 24, 14, 52),
                archived: false,
                missing: false,
                lines: talk_lines(),
                settled_lines: 36,
            },
            Seed {
                name: "2026-12-23_編集会議",
                length_s: 7_541,
                status: SeedStatus::Running,
                label: LabelId::new(1),
                edited: at(2026, 12, 24, 14, 30),
                archived: false,
                missing: false,
                lines: meet_from(4),
                settled_lines: 3,
            },
            Seed {
                name: "2026-12-19_読書会_第14回",
                length_s: 6_472,
                status: SeedStatus::Done,
                label: checking,
                edited: at(2026, 12, 23, 18, 5),
                archived: false,
                missing: false,
                lines: timed(2, &READ_LINES),
                settled_lines: 5,
            },
            Seed {
                name: "2026-12-18_電話取材_佐藤さん",
                length_s: 1_479,
                status: SeedStatus::Done,
                label: LabelId::new(2),
                edited: at(2026, 12, 20, 12, 0),
                archived: false,
                missing: true,
                lines: timed(2, &CALL_LINES),
                settled_lines: 5,
            },
            Seed {
                name: "2026-12-17_定例打ち合わせ",
                length_s: 2_770,
                status: SeedStatus::Failed,
                label: LabelId::new(1),
                edited: at(2026, 12, 17, 12, 0),
                archived: false,
                missing: false,
                lines: meet_from(705),
                settled_lines: 5,
            },
            Seed {
                name: "2026-12-15_対談_装丁の話_ロングバージョン_録り直し分を含む",
                length_s: 10_975,
                status: SeedStatus::Done,
                label: LabelId::new(2),
                edited: at(2026, 12, 16, 12, 0),
                archived: false,
                missing: false,
                lines: timed(2, &DESIGN_LINES),
                settled_lines: 5,
            },
            Seed {
                name: "2026-12-11_書店員アンケート聞き取り",
                length_s: 2_001,
                status: SeedStatus::Done,
                label: LabelId::new(3),
                edited: at(2026, 12, 12, 12, 0),
                archived: false,
                missing: false,
                lines: timed(2, &CALL_LINES),
                settled_lines: 5,
            },
            Seed {
                name: "2026-12-05_トークイベント",
                length_s: 4_814,
                status: SeedStatus::Done,
                label: LabelId::new(3),
                edited: at(2026, 12, 7, 12, 0),
                archived: false,
                missing: false,
                lines: timed(2, &EVENT_LINES),
                settled_lines: 4,
            },
            Seed {
                name: "2026-11-28_座談会_古書市",
                length_s: 5_943,
                status: SeedStatus::Done,
                label: LabelId::new(3),
                edited: at(2026, 12, 1, 12, 0),
                archived: true,
                missing: false,
                lines: timed(2, &READ_LINES),
                settled_lines: 5,
            },
            Seed {
                name: "2026-11-20_電話取材_印刷所",
                length_s: 1_188,
                status: SeedStatus::Done,
                label: LabelId::new(3),
                edited: at(2026, 11, 21, 12, 0),
                archived: true,
                missing: false,
                lines: timed(2, &CALL_LINES),
                settled_lines: 5,
            },
        ];
        let (models, model_ids) = plain_selection();
        let mut ids = Vec::new();
        for (index, seed) in seeds.iter().enumerate() {
            let audio = media_root.join(format!("recording-{index}.wav"));
            let recording = if seed.missing {
                media_root.join("missing.wav")
            } else {
                let _ = fs::write(&audio, b"audio");
                audio
            };
            let total = SamplePos::new(seed.length_s * u64::from(RATE));
            let (reached, settled) = match seed.status {
                SeedStatus::Running => (
                    SamplePos::new(3_092 * u64::from(RATE)),
                    SamplePos::new(seed.lines[2].end * u64::from(RATE)),
                ),
                SeedStatus::Failed => (
                    SamplePos::new(753 * u64::from(RATE)),
                    SamplePos::new(seed.lines[4].end * u64::from(RATE)),
                ),
                SeedStatus::Done => (total, SamplePos::ZERO),
            };
            let status = match seed.status {
                SeedStatus::Done => SessionStatus::Done {
                    lines: seed.lines.len() as u64,
                    length: total,
                    skipped: None,
                },
                SeedStatus::Running => SessionStatus::Interrupted { reached, settled },
                SeedStatus::Failed => SessionStatus::Failed {
                    failure: Failure::Refused(
                        "音声ファイルを開けませんでした（デモ）。".to_owned(),
                    ),
                    reached,
                    settled,
                },
            };
            let mut session = Session::new(
                recording.to_string_lossy().into_owned(),
                media_root
                    .join(format!("out-{index}.txt"))
                    .to_string_lossy()
                    .into_owned(),
                models.clone(),
                model_ids.clone(),
                seed.label,
                edited_at(seed.edited, now_local, now),
            );
            session.name = seed.name.to_owned();
            session.edited = edited_at(seed.edited, now_local, now);
            session.created = session.edited;
            session.length = Some(total);
            session.archived = seed.archived;
            session.status = status;
            let Ok(id) = self.sessions.create(session) else {
                continue;
            };
            if let Some(journal) = self.sessions.journal_path(&id) {
                let ending = match seed.status {
                    SeedStatus::Done => Some((seed.lines.len() as u64, seed.length_s)),
                    SeedStatus::Running | SeedStatus::Failed => None,
                };
                let _ = write_journal(&journal, &seed.lines, seed.settled_lines, ending);
            }
            ids.push(id);
        }
        self.known_presence.clear();
        self.request_presence_all();
        self.wait_for_presence();
        self.bump_shelf();
        if let Some(first) = ids.first().cloned() {
            self.open_session(&first);
        }
        self.request_presence_all();
        self.wait_for_presence();
        self.update_open_missing();
        self.failure_hidden = true;
        self.bump_shelf();
        self.sync_shelf_focus();
        ids
    }

    fn fixture_begin_job(&mut self, id: &SessionId, reached: SamplePos, total: SamplePos) -> bool {
        let restore_view = if self.open_session_id() == Some(id) {
            self.view = InView::Nothing;
            true
        } else {
            false
        };
        let original = std::mem::replace(&mut self.host, Box::new(FixtureHost));
        let effects = self.jobs.ask(id.clone());
        self.apply_effects(effects);
        self.host = original;
        if restore_view {
            self.view = InView::Session(id.clone());
        }
        let Some(job_id) = self
            .jobs
            .running()
            .iter()
            .find(|job| &job.session == id)
            .map(|job| job.id)
        else {
            return false;
        };
        self.jobs.hear(job_id, &WorkerEvent::Ready);
        let settled_watermark = self
            .saved_session(id)
            .and_then(|session| match &session.status {
                SessionStatus::Interrupted { settled, .. }
                | SessionStatus::Failed { settled, .. } => Some(*settled),
                SessionStatus::Done { .. } => None,
            });
        if let Some(live) = self.live.get_mut(id) {
            let start = SamplePos::new(reached.index().saturating_sub(10 * u64::from(RATE)));
            live.hear(
                vec![WorkerEvent::Progress(Progress {
                    decoded: start,
                    total: Some(total),
                    replayed: false,
                })],
                0,
            );
            live.hear(
                vec![WorkerEvent::Progress(Progress {
                    decoded: reached,
                    total: Some(total),
                    replayed: false,
                })],
                1_000,
            );
            if let Some(journal) = self.sessions.journal_path(id)
                && let Ok(recognised) = umayado::read_recognition(&journal)
            {
                let events: Vec<WorkerEvent> = recognised
                    .facts
                    .into_iter()
                    .filter_map(|fact| match fact {
                        Fact::RegionHeard(region) => Some(WorkerEvent::RegionHeard(region)),
                        Fact::TurnsSettled(settled) => Some(WorkerEvent::TurnsSettled(settled)),
                        Fact::Finished => None,
                    })
                    .collect();
                live.hear(events, 1_000);
            }
            if let Some(watermark) = settled_watermark
                && watermark > SamplePos::ZERO
            {
                live.hear(
                    vec![WorkerEvent::TurnsSettled(SettledTurns {
                        turns: Vec::new(),
                        watermark,
                    })],
                    1_000,
                );
            }
        }
        self.failure_hidden = true;
        self.rows_version = self.rows_version.wrapping_add(1);
        self.refresh_shown();
        self.bump_shelf();
        self.sync_shelf_focus();
        true
    }

    pub(crate) fn capture_present_running(
        &mut self,
        id: &SessionId,
        percent: u16,
        reached_s: u64,
        eta_s: u64,
    ) {
        let _ = (percent, eta_s);
        self.open_session(id);
        let saved = self.saved_session(id).cloned();
        let total = saved
            .as_ref()
            .and_then(|session| session.length)
            .unwrap_or_else(|| SamplePos::new(reached_s * u64::from(RATE)));
        let reached = SamplePos::new(reached_s * u64::from(RATE));
        if !matches!(self.jobs.standing(id), Some(Standing::Running(_))) {
            self.fixture_begin_job(id, reached, total);
        } else if let Some(job_id) = self
            .jobs
            .running()
            .iter()
            .find(|job| &job.session == id)
            .map(|job| job.id)
        {
            self.jobs.hear(job_id, &WorkerEvent::Ready);
        }
        self.failure_hidden = true;
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn capture_add_waiting_sessions(&mut self) -> Vec<SessionId> {
        let Some(media) = self.fixture_media.as_ref() else {
            return Vec::new();
        };
        let media_root = media.path().to_path_buf();
        let (models, model_ids) = plain_selection();
        let now_local = umayado::app::local_time(now_ms());
        let now = now_ms();
        let seeds: [(&str, u64); 2] = [
            ("2026-12-22_著者インタビュー_前編", 3_487),
            ("2026-12-22_著者インタビュー_後編", 4_286),
        ];
        let mut ids = Vec::new();
        for (index, (name, length_s)) in seeds.iter().enumerate() {
            let audio = media_root.join(format!("waiting-{index}.wav"));
            let _ = fs::write(&audio, b"audio");
            let total = SamplePos::new(length_s * u64::from(RATE));
            let edited = edited_at(at(2026, 12, 24, 14, 31), now_local, now);
            let mut session = Session::new(
                audio.to_string_lossy().into_owned(),
                media_root
                    .join(format!("waiting-out-{index}.txt"))
                    .to_string_lossy()
                    .into_owned(),
                models.clone(),
                model_ids.clone(),
                LabelId::new(1),
                edited,
            );
            session.name = (*name).to_owned();
            session.edited = edited;
            session.created = edited;
            session.length = Some(total);
            session.status = SessionStatus::Interrupted {
                reached: SamplePos::ZERO,
                settled: SamplePos::ZERO,
            };
            let Ok(id) = self.sessions.create(session) else {
                continue;
            };
            if let Some(journal) = self.sessions.journal_path(&id) {
                let lines = meet_from(4);
                let _ = write_journal(&journal, &lines, 3, None);
            }
            ids.push(id);
        }
        self.request_presence_all();
        self.wait_for_presence();
        self.bump_shelf();
        self.sync_shelf_focus();
        ids
    }

    fn capture_queue_state(&mut self, running: &[(&str, u64)], waiting: &[&str]) -> Vec<SessionId> {
        self.capture_load_sessions();
        let waiting_ids = self.capture_add_waiting_sessions();
        for name in [
            "2026-12-22_著者インタビュー_前編",
            "2026-12-22_著者インタビュー_後編",
        ] {
            let needed = running
                .iter()
                .any(|(running_name, _)| *running_name == name)
                || waiting.contains(&name);
            if !needed && let Some(id) = self.capture_session_id(name) {
                let _ = self.sessions.delete(&id);
            }
        }
        let limit = Limit::new(u8::try_from(running.len().max(1)).unwrap_or(1)).unwrap_or_default();
        self.jobs = Jobs::reopened(limit, Vec::new());
        self.live.clear();
        self.replay_place.clear();
        for (index, (name, reached_s)) in running.iter().enumerate() {
            let Some(id) = self.capture_session_id(name) else {
                continue;
            };
            if index == 0 {
                self.open_session(&id);
            }
            let total = self
                .saved_session(&id)
                .and_then(|session| session.length)
                .unwrap_or_else(|| SamplePos::new(reached_s * u64::from(RATE)));
            self.fixture_begin_job(&id, SamplePos::new(reached_s * u64::from(RATE)), total);
        }
        for name in waiting {
            let Some(id) = self.capture_session_id(name) else {
                continue;
            };
            let effects = self.jobs.ask(id);
            self.apply_effects(effects);
        }
        self.bump_shelf();
        self.sync_shelf_focus();
        let mut ids = waiting_ids;
        for (name, _) in running {
            if let Some(id) = self.capture_session_id(name) {
                ids.push(id);
            }
        }
        ids
    }

    pub(crate) fn capture_queue_one_running_two_waiting(&mut self, hover: bool) {
        self.capture_queue_state(
            &[("2026-12-23_編集会議", 3_092)],
            &[
                "2026-12-22_著者インタビュー_前編",
                "2026-12-22_著者インタビュー_後編",
            ],
        );
        if hover {
            self.capture_set_hover("2026-12-22_著者インタビュー_前編", true);
        }
    }

    pub(crate) fn capture_queue_two_running(&mut self) {
        self.capture_queue_state(
            &[
                ("2026-12-23_編集会議", 3_092),
                ("2026-12-22_著者インタビュー_前編", 1_220),
            ],
            &[],
        );
        if let Some(id) = self.capture_session_id("2026-12-23_編集会議") {
            self.open_session(&id);
        }
    }

    pub(crate) fn capture_queue_held(&mut self) {
        self.capture_load_sessions();
        self.capture_add_waiting_sessions();
        let front = self.capture_session_id("2026-12-22_著者インタビュー_前編");
        let back = self.capture_session_id("2026-12-22_著者インタビュー_後編");
        let waiting: Vec<SessionId> = front.into_iter().chain(back).collect();
        self.jobs = Jobs::reopened(self.settings.job.at_once, waiting);
        self.live.clear();
        self.replay_place.clear();
        self.work_open = true;
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn capture_queue_searching(&mut self) {
        self.capture_queue_state(
            &[("2026-12-23_編集会議", 3_092)],
            &[
                "2026-12-22_著者インタビュー_前編",
                "2026-12-22_著者インタビュー_後編",
            ],
        );
        self.capture_set_search("2026-12-1");
    }

    pub(crate) fn capture_queue_folded(&mut self) {
        self.capture_queue_state(
            &[("2026-12-23_編集会議", 3_092)],
            &[
                "2026-12-22_著者インタビュー_前編",
                "2026-12-22_著者インタビュー_後編",
            ],
        );
        if let Some(id) = self.capture_session_id("2026-12-19_読書会_第14回") {
            self.open_session(&id);
        }
        self.capture_set_folded(true);
    }

    pub(crate) fn capture_queue_waiting_open(&mut self) {
        self.capture_queue_state(
            &[("2026-12-23_編集会議", 3_092)],
            &[
                "2026-12-22_著者インタビュー_前編",
                "2026-12-22_著者インタビュー_後編",
            ],
        );
        if let Some(id) = self.capture_session_id("2026-12-22_著者インタビュー_前編") {
            self.open_session(&id);
        }
    }

    pub(crate) fn capture_present_paused(&mut self, id: &SessionId) {
        self.open_session(id);
        self.failure_hidden = true;
        self.bump_shelf();
    }

    pub(crate) fn capture_present_failed(&mut self, id: &SessionId) {
        self.open_session(id);
        self.failure_hidden = false;
        self.bump_shelf();
    }

    pub(crate) fn capture_close_open(&mut self) {
        if let Some(id) = self.open_session_id().cloned() {
            self.save_last_viewed_row(Some(&id));
        }
        self.view = InView::Nothing;
        self.live.clear();
        self.replay_place.clear();
        self.recording_missing = false;
        self.session_notice = None;
        self.selected = None;
        self.reset_transcript(Mode::Plain);
        self.failure_hidden = true;
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn capture_clear_presence(&mut self) {
        self.wait_for_presence();
        self.known_presence.clear();
        self.update_open_missing();
    }

    pub(crate) fn capture_set_folded(&mut self, folded: bool) {
        self.folded = folded;
        self.settings.sidebar.folded = folded;
        if !folded {
            self.sync_shelf_focus();
        }
    }

    pub(crate) fn capture_set_sidebar_width(&mut self, width: Option<u16>) {
        self.settings.sidebar.width = width;
        self.flow.invalidate_rest();
    }

    pub(crate) fn capture_freeze_flow(&mut self, key: &str, fraction: f32) {
        self.flow.capture_freeze(key, fraction);
    }

    pub(crate) fn capture_clear_flow(&mut self) {
        self.flow.capture_clear();
    }

    pub(crate) fn capture_set_hover(&mut self, name: &str, hovered: bool) {
        let Some(id) = self.capture_session_id(name) else {
            return;
        };
        let key = format!("session-{}", id.as_str());
        self.flow.hover_changed(&key, hovered);
    }

    pub(crate) fn capture_set_pressed(&mut self, name: &str) {
        let Some(id) = self.capture_session_id(name) else {
            return;
        };
        let key = format!("session-{}", id.as_str());
        self.flow.set_pressed(Some(&key));
    }

    pub(crate) fn capture_clear_pressed(&mut self) {
        self.flow.clear_pressed();
    }

    pub(crate) fn capture_open_row_menu(&mut self, name: &str, tx: &mut Tx) {
        let Some(id) = self.capture_session_id(name) else {
            return;
        };
        self.open_row_menu(&id, MenuAnchor::Key(super::sidebar::row_more_key(&id)), tx);
    }

    pub(crate) fn capture_open_label_menu(&mut self, name: &str, tx: &mut Tx) {
        let Some(id) = self.capture_session_id(name) else {
            return;
        };
        self.open_label_menu(
            &id,
            MenuAnchor::Key(super::sidebar::row_label_key(&id)),
            super::sidebar::session_widget_key(&id),
            tx,
        );
    }

    pub(crate) fn capture_open_delete_dialog(&mut self, name: &str, tx: &mut Tx) {
        let Some(id) = self.capture_session_id(name) else {
            return;
        };
        self.open_delete_dialog(&id, super::sidebar::session_widget_key(&id), tx);
    }

    pub(crate) fn capture_open_labels_dialog(&mut self, ask: Option<&str>, tx: &mut Tx) {
        self.open_label_dialog(None, tx);
        if let Some(name) = ask {
            let labels = self.sessions.labels().clone();
            if let Some(id) = labels
                .entries()
                .iter()
                .find(|label| label.name == name)
                .map(|label| label.id)
            {
                let to = labels
                    .entries()
                    .iter()
                    .find(|label| label.id != id)
                    .map(|label| label.id);
                if let Some(DialogState {
                    kind: DialogKind::Labels(dialog),
                    ..
                }) = self.dialog.as_mut()
                    && let Some(to) = to
                {
                    dialog.request_delete(id, to);
                }
                tx.focus_when_shown("label-move-target", true);
            }
        }
    }

    pub(crate) fn capture_close_overlays(&mut self) {
        self.popup_menu = None;
        self.dialog = None;
        self.label_edits.clear();
        self.label_add_edit.replace_text("");
        self.flow.clear_pressed();
    }

    pub(crate) fn capture_set_search(&mut self, text: &str) {
        self.search_edit.replace_text(text.to_owned());
        self.search_focused = false;
        self.shelf.filter.search = text.to_owned();
        self.shelf.archive_open = false;
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn capture_set_filter(&mut self, labels: &[u64], states: &[SessionState]) {
        self.shelf.filter.labels.clear();
        self.shelf.filter.states.clear();
        for &label in labels {
            self.shelf.filter.labels.insert(LabelId::new(label));
        }
        for &state in states {
            self.shelf.filter.states.insert(state);
        }
        self.bump_shelf();
        self.sync_shelf_focus();
        self.flow.invalidate_rest();
    }

    pub(crate) fn capture_set_filter_menu(&mut self, open: bool) {
        self.session_filter_menu_open = open;
    }

    pub(crate) fn capture_dismiss_failure_notice(&mut self) {
        self.dismiss(Notice::Failure);
    }

    pub(crate) fn capture_set_archive_open(&mut self, open: bool) {
        self.shelf.archive_open = open;
        self.bump_shelf();
        self.sync_shelf_focus();
    }

    pub(crate) fn capture_set_work_open(&mut self, open: bool) {
        self.work_open = open;
    }

    pub(crate) fn capture_session_id(&self, name: &str) -> Option<SessionId> {
        self.sessions
            .sessions()
            .iter()
            .find(|stored| stored.session.name == name)
            .map(|stored| stored.id.clone())
    }

    pub(crate) fn capture_open_named(&mut self, name: &str) {
        if let Some(id) = self.capture_session_id(name) {
            self.open_session(&id);
            self.failure_hidden = true;
        }
    }

    pub(crate) fn capture_running_named(
        &mut self,
        name: &str,
        percent: u16,
        reached_s: u64,
        eta_s: u64,
    ) {
        if let Some(id) = self.capture_session_id(name) {
            self.capture_present_running(&id, percent, reached_s, eta_s);
        }
    }

    pub(crate) fn capture_paused_named(&mut self, name: &str) {
        if let Some(id) = self.capture_session_id(name) {
            self.capture_present_paused(&id);
        }
    }

    pub(crate) fn capture_failed_named(&mut self, name: &str) {
        if let Some(id) = self.capture_session_id(name) {
            self.capture_present_failed(&id);
        }
    }
}
