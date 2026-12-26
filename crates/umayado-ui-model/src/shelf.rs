//! The rules of the session list, without a window, a clock or a file.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use umayado_core::{RATE, SamplePos};

use crate::session::{LabelId, Labels, Session, SessionId, SessionStatus};

/// A moment in the local calendar. The list never reads a clock: the caller
/// gives these values for "now" and for each session's last edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTime {
    #[must_use]
    pub const fn new(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
    }
}

/// How a session's name is shortened to a time for the row's right edge.
///
/// A future moment reads as today's clock on the same day or as its date
/// later, never as a negative number of days.
#[must_use]
pub fn time_text(now: LocalTime, then: LocalTime) -> String {
    if same_day(now, then) {
        return format!("{}:{:02}", then.hour, then.minute);
    }
    if is_yesterday(now, then) {
        return "昨日".to_owned();
    }
    if now.year == then.year {
        format!("{}月{}日", then.month, then.day)
    } else {
        format!("{}年{}月{}日", then.year, then.month, then.day)
    }
}

fn same_day(left: LocalTime, right: LocalTime) -> bool {
    left.year == right.year && left.month == right.month && left.day == right.day
}

fn is_yesterday(now: LocalTime, then: LocalTime) -> bool {
    let (year, month, day) = previous_day(now);
    then.year == year && then.month == month && then.day == day
}

fn previous_day(now: LocalTime) -> (i32, u8, u8) {
    if now.day > 1 {
        return (now.year, now.month, now.day - 1);
    }
    if now.month > 1 {
        let month = now.month - 1;
        return (now.year, month, days_in_month(now.year, month));
    }
    (now.year.saturating_sub(1), 12, 31)
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 31,
    }
}

fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The recording length as the row shows it.
#[must_use]
pub fn duration_text(length: SamplePos) -> String {
    let seconds = length.index() / u64::from(RATE);
    format!(
        "{}:{:02}:{:02}",
        seconds / 3_600,
        (seconds / 60) % 60,
        seconds % 60
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SessionState {
    Running,
    Waiting,
    Paused,
    Failed,
    Done,
}

impl SessionState {
    pub const ALL: [Self; 5] = [
        Self::Running,
        Self::Waiting,
        Self::Paused,
        Self::Failed,
        Self::Done,
    ];

    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::Running => "文字起こし中",
            Self::Waiting => "キュー",
            Self::Paused => "一時停止",
            Self::Failed => "失敗",
            Self::Done => "文字起こし済み",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub labels: BTreeSet<LabelId>,
    pub states: BTreeSet<SessionState>,
    pub search: String,
}

impl Filter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn toggle_label(&mut self, label: LabelId) {
        if !self.labels.remove(&label) {
            self.labels.insert(label);
        }
    }

    pub fn toggle_state(&mut self, state: SessionState) {
        if !self.states.remove(&state) {
            self.states.insert(state);
        }
    }

    #[must_use]
    pub fn is_filtered(&self) -> bool {
        !self.labels.is_empty() || !self.states.is_empty()
    }

    #[must_use]
    pub fn is_narrowed(&self) -> bool {
        self.is_filtered() || !term_list(&self.search).is_empty()
    }

    #[must_use]
    pub fn matches_name(&self, name: &str) -> bool {
        let (chars, _) = fold_with_sources(name);
        let terms = term_list(&self.search);
        matches_terms(&chars, &terms)
    }
}

/// Byte ranges in `name`, always on character borders, that cover every found
/// search word.
#[must_use]
pub fn highlight_ranges(name: &str, search: &str) -> Vec<Range<usize>> {
    let (chars, sources) = fold_with_sources(name);
    marks_from_sources(&chars, &sources, &term_list(search))
}

fn marks_from_sources(
    chars: &[char],
    sources: &[(usize, usize)],
    terms: &[Vec<char>],
) -> Vec<Range<usize>> {
    let mut hit = vec![false; chars.len()];
    for term in terms {
        let length = term.len();
        if length == 0 || length > chars.len() {
            continue;
        }
        for start in 0..=chars.len() - length {
            if chars[start..start + length] == term[..] {
                for marked in &mut hit[start..start + length] {
                    *marked = true;
                }
            }
        }
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, marked) in hit.iter().enumerate() {
        if !marked {
            continue;
        }
        let (start, end) = sources[index];
        match ranges.last_mut() {
            Some(last) if start <= last.end => last.end = last.end.max(end),
            _ => ranges.push(start..end),
        }
    }
    ranges
}

fn term_list(search: &str) -> Vec<Vec<char>> {
    let (chars, _) = fold_with_sources(search);
    let mut terms = Vec::new();
    let mut current = Vec::new();
    for ch in chars {
        if ch.is_whitespace() {
            if !current.is_empty() {
                terms.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        terms.push(current);
    }
    terms
}

fn matches_terms(chars: &[char], terms: &[Vec<char>]) -> bool {
    terms.iter().all(|term| contains(chars, term))
}

fn contains(chars: &[char], term: &[char]) -> bool {
    let length = term.len();
    if length == 0 {
        return true;
    }
    if length > chars.len() {
        return false;
    }
    (0..=chars.len() - length).any(|start| chars[start..start + length] == term[..])
}

const HALF_WIDTH_TO_FULL: [char; 63] = [
    '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー',
    'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ',
    'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ',
    'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン', '\u{3099}',
    '\u{309A}',
];

const VOICED: &[(char, char)] = &[
    ('か', 'が'),
    ('き', 'ぎ'),
    ('く', 'ぐ'),
    ('け', 'げ'),
    ('こ', 'ご'),
    ('さ', 'ざ'),
    ('し', 'じ'),
    ('す', 'ず'),
    ('せ', 'ぜ'),
    ('そ', 'ぞ'),
    ('た', 'だ'),
    ('ち', 'ぢ'),
    ('つ', 'づ'),
    ('て', 'で'),
    ('と', 'ど'),
    ('は', 'ば'),
    ('ひ', 'び'),
    ('ふ', 'ぶ'),
    ('へ', 'べ'),
    ('ほ', 'ぼ'),
    ('う', 'ゔ'),
    ('カ', 'ガ'),
    ('キ', 'ギ'),
    ('ク', 'グ'),
    ('ケ', 'ゲ'),
    ('コ', 'ゴ'),
    ('サ', 'ザ'),
    ('シ', 'ジ'),
    ('ス', 'ズ'),
    ('セ', 'ゼ'),
    ('ソ', 'ゾ'),
    ('タ', 'ダ'),
    ('チ', 'ヂ'),
    ('ツ', 'ヅ'),
    ('テ', 'デ'),
    ('ト', 'ド'),
    ('ハ', 'バ'),
    ('ヒ', 'ビ'),
    ('フ', 'ブ'),
    ('ヘ', 'ベ'),
    ('ホ', 'ボ'),
    ('ウ', 'ヴ'),
    ('ワ', 'ヷ'),
    ('ヰ', 'ヸ'),
    ('ヱ', 'ヹ'),
    ('ヲ', 'ヺ'),
];

const SEMI_VOICED: &[(char, char)] = &[
    ('は', 'ぱ'),
    ('ひ', 'ぴ'),
    ('ふ', 'ぷ'),
    ('へ', 'ぺ'),
    ('ほ', 'ぽ'),
    ('ハ', 'パ'),
    ('ヒ', 'ピ'),
    ('フ', 'プ'),
    ('ヘ', 'ペ'),
    ('ホ', 'ポ'),
];

fn compose_mark(base: char, mark: char) -> Option<char> {
    let table = match mark {
        '\u{3099}' => VOICED,
        '\u{309A}' => SEMI_VOICED,
        _ => return None,
    };
    table
        .iter()
        .find(|(from, _)| *from == base)
        .map(|(_, to)| *to)
}

fn fold_width(ch: char) -> char {
    match ch {
        '\u{3000}' => ' ',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(ch) - 0xFEE0).unwrap_or(ch),
        '\u{FF61}'..='\u{FF9F}' => HALF_WIDTH_TO_FULL[(u32::from(ch) - 0xFF61) as usize],
        '\u{FFE0}' => '\u{00A2}',
        '\u{FFE1}' => '\u{00A3}',
        '\u{FFE2}' => '\u{00AC}',
        '\u{FFE3}' => '\u{00AF}',
        '\u{FFE4}' => '\u{00A6}',
        '\u{FFE5}' => '\u{00A5}',
        '\u{FFE6}' => '\u{20A9}',
        _ => ch,
    }
}

fn fold_with_sources(text: &str) -> (Vec<char>, Vec<(usize, usize)>) {
    let mut chars = Vec::new();
    let mut sources: Vec<(usize, usize)> = Vec::new();
    for (start, original) in text.char_indices() {
        let end = start + original.len_utf8();
        let folded = fold_width(original);
        if matches!(folded, '\u{3099}' | '\u{309A}')
            && let Some(last) = chars.last_mut()
            && let Some(composed) = compose_mark(*last, folded)
        {
            *last = composed;
            if let Some(source) = sources.last_mut() {
                source.1 = end;
            }
            continue;
        }
        chars.push(folded);
        sources.push((start, end));
    }
    let mut lower_chars = Vec::with_capacity(chars.len());
    let mut lower_sources = Vec::with_capacity(chars.len());
    for (ch, source) in chars.into_iter().zip(sources) {
        for lower in ch.to_lowercase() {
            lower_chars.push(lower);
            lower_sources.push(source);
        }
    }
    (lower_chars, lower_sources)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Work {
    Running { id: SessionId, percent: u8 },
    Waiting { id: SessionId },
}

impl Work {
    #[must_use]
    pub fn id(&self) -> &SessionId {
        match self {
            Self::Running { id, .. } | Self::Waiting { id } => id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkStanding {
    Running { percent: u8 },
    Waiting { place: usize },
}

pub struct ShelfSession<'a> {
    pub id: &'a SessionId,
    pub session: &'a Session,
    pub edited_local: LocalTime,
    pub recording_missing: bool,
    pub unseen: bool,
}

pub struct ShelfData<'a> {
    pub sessions: &'a [ShelfSession<'a>],
    pub labels: &'a Labels,
    pub open: Option<&'a SessionId>,
    pub work: &'a [Work],
    pub now: LocalTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowEnd {
    Running { percent: u8 },
    Waiting { place: usize },
    Paused,
    Failed,
    Done,
    Time(String),
}

impl RowEnd {
    #[must_use]
    pub fn japanese(&self) -> String {
        match self {
            Self::Running { percent } => format!("文字起こし中 {percent}%"),
            Self::Waiting { place } => format!("キュー {place}"),
            Self::Paused => "一時停止".to_owned(),
            Self::Failed => "失敗".to_owned(),
            Self::Done => "文字起こし済み".to_owned(),
            Self::Time(text) => text.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: SessionId,
    pub name: String,
    pub marks: Vec<Range<usize>>,
    pub open: bool,
    pub label_id: LabelId,
    pub label: String,
    pub length: Option<String>,
    pub recording_missing: bool,
    pub state: SessionState,
    pub end: RowEnd,
    pub txt_stale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyList {
    None,
    NoSessions,
    NoMatches,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfView {
    pub main: Vec<Row>,
    pub work: Vec<Row>,
    pub archive_count: usize,
    pub archive: Vec<Row>,
    pub archive_open: bool,
    pub narrowed: bool,
    pub search_active: bool,
    pub empty: EmptyList,
    pub shown: Vec<SessionId>,
}

impl ShelfView {
    #[must_use]
    pub fn next_session(&self, open: Option<&SessionId>) -> Option<&SessionId> {
        self.step(open, Step::Next)
    }

    #[must_use]
    pub fn previous_session(&self, open: Option<&SessionId>) -> Option<&SessionId> {
        self.step(open, Step::Previous)
    }

    fn step(&self, open: Option<&SessionId>, step: Step) -> Option<&SessionId> {
        let length = self.shown.len();
        if length == 0 {
            return None;
        }
        let index = open.and_then(|id| self.shown.iter().position(|shown| shown == id));
        let next = match (index, step) {
            (Some(index), Step::Next) => (index + 1) % length,
            (Some(index), Step::Previous) => (index + length - 1) % length,
            (None, Step::Next) => 0,
            (None, Step::Previous) => length - 1,
        };
        self.shown.get(next)
    }

    #[must_use]
    pub fn focus_after_leaving(&self, leaving: &SessionId, after: &ShelfView) -> Option<SessionId> {
        focus_after_leaving(&self.shown, leaving, &after.shown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Next,
    Previous,
}

/// The row that takes the focus when `leaving` is gone from `after`: the same
/// place in the list, clamped to the last row, or the first when it was not
/// in `before`. `None` means the focus stays where it is.
#[must_use]
pub fn focus_after_leaving(
    before: &[SessionId],
    leaving: &SessionId,
    after: &[SessionId],
) -> Option<SessionId> {
    if after.iter().any(|id| id == leaving) || after.is_empty() {
        return None;
    }
    let index = before.iter().position(|id| id == leaving).unwrap_or(0);
    let next = index.min(after.len() - 1);
    after.get(next).cloned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterCounts {
    pub labels: BTreeMap<LabelId, usize>,
    pub states: BTreeMap<SessionState, usize>,
}

impl FilterCounts {
    #[must_use]
    pub fn label(&self, label: &LabelId) -> usize {
        self.labels.get(label).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn state(&self, state: SessionState) -> usize {
        self.states.get(&state).copied().unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shelf {
    pub filter: Filter,
    pub archive_open: bool,
}

impl Shelf {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn counts(&self, data: &ShelfData<'_>) -> FilterCounts {
        let terms = term_list(&self.filter.search);
        let mut labels: BTreeMap<LabelId, usize> = data
            .labels
            .entries()
            .iter()
            .map(|label| (label.id, 0))
            .collect();
        let mut states: BTreeMap<SessionState, usize> =
            SessionState::ALL.iter().map(|state| (*state, 0)).collect();
        let standings = work_standings(data.work);
        for entry in data.sessions {
            if effective_archived(entry, &standings) {
                continue;
            }
            let state = state_of(entry, &standings);
            let label = data.labels.resolve(&entry.session.label);
            let (chars, _) = fold_with_sources(&entry.session.name);
            if !matches_terms(&chars, &terms) {
                continue;
            }
            if self.filter.states.is_empty() || self.filter.states.contains(&state) {
                if let Some(count) = labels.get_mut(&label) {
                    *count += 1;
                }
            }
            if self.filter.labels.is_empty() || self.filter.labels.contains(&label) {
                if let Some(count) = states.get_mut(&state) {
                    *count += 1;
                }
            }
        }
        FilterCounts { labels, states }
    }

    #[must_use]
    pub fn view(&self, data: &ShelfData<'_>) -> ShelfView {
        let terms = term_list(&self.filter.search);
        let search_active = !terms.is_empty();
        let filtered = self.filter.is_filtered();
        let narrowed = filtered || search_active;
        let standings = work_standings(data.work);
        let mut live: Vec<&ShelfSession<'_>> = data
            .sessions
            .iter()
            .filter(|entry| !effective_archived(entry, &standings))
            .collect();
        let mut archived: Vec<&ShelfSession<'_>> = data
            .sessions
            .iter()
            .filter(|entry| effective_archived(entry, &standings))
            .collect();
        live.sort_by(|left, right| recent(left, right));
        archived.sort_by(|left, right| recent(left, right));
        let build = |entry: &ShelfSession<'_>| {
            make_row(entry, data.labels, &standings, data.now, data.open, &terms)
        };
        if narrowed {
            let main: Vec<Row> = live
                .iter()
                .copied()
                .filter(|entry| matches_entry(&self.filter, data.labels, &terms, entry, &standings))
                .map(build)
                .collect();
            let matching: Vec<&ShelfSession<'_>> = archived
                .iter()
                .copied()
                .filter(|entry| matches_entry(&self.filter, data.labels, &terms, entry, &standings))
                .collect();
            let archive_count = matching.len();
            let archive_open = if search_active {
                archive_count > 0
            } else {
                self.archive_open
            };
            let archive: Vec<Row> = if archive_open {
                matching.iter().copied().map(build).collect()
            } else {
                Vec::new()
            };
            let work = Vec::new();
            let empty = if main.is_empty() && archive_count == 0 {
                EmptyList::NoMatches
            } else {
                EmptyList::None
            };
            let shown = shown_ids(&main, &work, &archive);
            ShelfView {
                main,
                work,
                archive_count,
                archive,
                archive_open,
                narrowed,
                search_active,
                empty,
                shown,
            }
        } else {
            let main: Vec<Row> = live
                .iter()
                .copied()
                .filter(|entry| !standings.contains_key(entry.id))
                .map(build)
                .collect();
            let mut seen = BTreeSet::new();
            let work: Vec<Row> = data
                .work
                .iter()
                .filter(|item| seen.insert(item.id().clone()))
                .filter_map(|item| data.sessions.iter().find(|entry| entry.id == item.id()))
                .map(build)
                .collect();
            let archive_count = archived.len();
            let archive_open = self.archive_open;
            let archive: Vec<Row> = if archive_open {
                archived.iter().copied().map(build).collect()
            } else {
                Vec::new()
            };
            let empty = if main.is_empty() && work.is_empty() {
                EmptyList::NoSessions
            } else {
                EmptyList::None
            };
            let shown = shown_ids(&main, &work, &archive);
            ShelfView {
                main,
                work,
                archive_count,
                archive,
                archive_open,
                narrowed,
                search_active,
                empty,
                shown,
            }
        }
    }
}

fn shown_ids(main: &[Row], work: &[Row], archive: &[Row]) -> Vec<SessionId> {
    main.iter()
        .chain(work)
        .chain(archive)
        .map(|row| row.id.clone())
        .collect()
}

fn work_standings(work: &[Work]) -> BTreeMap<SessionId, WorkStanding> {
    let mut standings = BTreeMap::new();
    let mut waiting = 0_usize;
    for item in work {
        match item {
            Work::Running { id, percent } => {
                standings
                    .entry(id.clone())
                    .or_insert(WorkStanding::Running {
                        percent: (*percent).min(100),
                    });
            }
            Work::Waiting { id } => {
                waiting += 1;
                standings
                    .entry(id.clone())
                    .or_insert(WorkStanding::Waiting { place: waiting });
            }
        }
    }
    standings
}

#[must_use]
pub fn work_line(work: &[Work]) -> Option<String> {
    let mut running = 0_usize;
    let mut percent = 0_u8;
    let mut waiting = 0_usize;
    for item in work {
        match item {
            Work::Running {
                percent: item_percent,
                ..
            } => {
                running += 1;
                if running == 1 {
                    percent = (*item_percent).min(100);
                }
            }
            Work::Waiting { .. } => waiting += 1,
        }
    }
    let running_text = match running {
        0 => None,
        1 => Some(format!("文字起こし中 {percent}%")),
        count => Some(format!("文字起こし中 {count} 件")),
    };
    let waiting_text = (waiting > 0).then(|| format!("キュー {waiting}"));
    match (running_text, waiting_text) {
        (None, None) => None,
        (Some(running), None) => Some(running),
        (None, Some(waiting)) => Some(waiting),
        (Some(running), Some(waiting)) => Some(format!("{running}\u{3000}{waiting}")),
    }
}

fn make_row(
    entry: &ShelfSession<'_>,
    labels: &Labels,
    standings: &BTreeMap<SessionId, WorkStanding>,
    now: LocalTime,
    open: Option<&SessionId>,
    terms: &[Vec<char>],
) -> Row {
    let state = state_of(entry, standings);
    let label_id = labels.resolve(&entry.session.label);
    let (chars, sources) = fold_with_sources(&entry.session.name);
    let is_open = open.is_some_and(|id| id == entry.id);
    let end = match state {
        SessionState::Running => RowEnd::Running {
            percent: match standings.get(entry.id) {
                Some(WorkStanding::Running { percent }) => *percent,
                _ => 0,
            },
        },
        SessionState::Waiting => RowEnd::Waiting {
            place: match standings.get(entry.id) {
                Some(WorkStanding::Waiting { place }) => *place,
                _ => 0,
            },
        },
        SessionState::Paused => RowEnd::Paused,
        SessionState::Failed => RowEnd::Failed,
        SessionState::Done if entry.unseen && !is_open => RowEnd::Done,
        SessionState::Done => RowEnd::Time(time_text(now, entry.edited_local)),
    };
    Row {
        id: entry.id.clone(),
        name: entry.session.name.clone(),
        marks: marks_from_sources(&chars, &sources, terms),
        open: is_open,
        label_id,
        label: labels.name_of(&label_id).to_owned(),
        length: entry.session.length.map(duration_text),
        recording_missing: entry.recording_missing,
        state,
        end,
        txt_stale: entry.session.txt_stale,
    }
}

fn recent(left: &ShelfSession<'_>, right: &ShelfSession<'_>) -> Ordering {
    right
        .session
        .edited
        .cmp(&left.session.edited)
        .then_with(|| left.id.cmp(right.id))
}

fn effective_archived(
    entry: &ShelfSession<'_>,
    standings: &BTreeMap<SessionId, WorkStanding>,
) -> bool {
    entry.session.archived && !standings.contains_key(entry.id)
}

fn state_of(
    entry: &ShelfSession<'_>,
    standings: &BTreeMap<SessionId, WorkStanding>,
) -> SessionState {
    match standings.get(entry.id) {
        Some(WorkStanding::Running { .. }) => SessionState::Running,
        Some(WorkStanding::Waiting { .. }) => SessionState::Waiting,
        None => match entry.session.status {
            SessionStatus::Interrupted { .. } => SessionState::Paused,
            SessionStatus::Failed { .. } => SessionState::Failed,
            SessionStatus::Done { .. } => SessionState::Done,
        },
    }
}

fn matches_entry(
    filter: &Filter,
    labels: &Labels,
    terms: &[Vec<char>],
    entry: &ShelfSession<'_>,
    standings: &BTreeMap<SessionId, WorkStanding>,
) -> bool {
    let label = labels.resolve(&entry.session.label);
    if !filter.labels.is_empty() && !filter.labels.contains(&label) {
        return false;
    }
    let state = state_of(entry, standings);
    if !filter.states.is_empty() && !filter.states.contains(&state) {
        return false;
    }
    let (chars, _) = fold_with_sources(&entry.session.name);
    matches_terms(&chars, terms)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelErrorTarget {
    Label(LabelId),
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelDialogError {
    pub target: LabelErrorTarget,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LabelDialogState {
    pub error: Option<LabelDialogError>,
    pub ask_delete: Option<LabelId>,
    pub move_to: Option<LabelId>,
    pub move_menu_open: bool,
}

impl LabelDialogState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_error(&mut self, target: LabelErrorTarget, message: String) {
        self.error = Some(LabelDialogError { target, message });
    }

    pub fn clear_error(&mut self, target: LabelErrorTarget) {
        if self
            .error
            .as_ref()
            .is_some_and(|error| error.target == target)
        {
            self.error = None;
        }
    }

    pub fn request_delete(&mut self, id: LabelId, to: LabelId) {
        self.ask_delete = Some(id);
        self.move_to = Some(to);
        self.move_menu_open = false;
    }

    #[must_use]
    pub fn cancel_delete(&mut self) -> Option<LabelId> {
        let id = self.ask_delete.take()?;
        self.move_to = None;
        self.move_menu_open = false;
        Some(id)
    }

    /// Returns whether the move menu was open before closing it.
    pub fn close_move_menu(&mut self) -> bool {
        let was_open = self.move_menu_open;
        self.move_menu_open = false;
        was_open
    }

    pub fn toggle_move_menu(&mut self) -> bool {
        self.move_menu_open = !self.move_menu_open;
        self.move_menu_open
    }

    pub fn choose_move_target(&mut self, id: LabelId) {
        self.move_to = Some(id);
        self.move_menu_open = false;
    }

    pub fn finish_remove(&mut self, id: LabelId) {
        self.ask_delete = None;
        self.move_to = None;
        self.move_menu_open = false;
        self.clear_error(LabelErrorTarget::Label(id));
    }

    #[must_use]
    pub fn move_target(&self, labels: &Labels, id: LabelId) -> LabelId {
        self.move_to
            .filter(|to| labels.contains(to))
            .unwrap_or_else(|| {
                labels
                    .entries()
                    .iter()
                    .find(|other| other.id != id)
                    .map(|other| other.id)
                    .unwrap_or(id)
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelDeletePlan {
    Unavailable,
    DeleteNow(LabelId),
    Ask { from: LabelId, to: LabelId },
}

#[must_use]
pub fn plan_label_delete(labels: &Labels, id: LabelId, in_use: bool) -> LabelDeletePlan {
    if labels.len() <= 1 {
        return LabelDeletePlan::Unavailable;
    }
    let Some(to) = labels
        .entries()
        .iter()
        .find(|label| label.id != id)
        .map(|label| label.id)
    else {
        return LabelDeletePlan::Unavailable;
    };
    if in_use {
        LabelDeletePlan::Ask { from: id, to }
    } else {
        LabelDeletePlan::DeleteNow(to)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceAction {
    Pause,
    Ask,
}

#[must_use]
pub fn space_action(state: SessionState, recording_missing: bool) -> Option<SpaceAction> {
    match state {
        SessionState::Running => Some(SpaceAction::Pause),
        SessionState::Paused | SessionState::Failed if !recording_missing => Some(SpaceAction::Ask),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoAction {
    Archive { id: SessionId, archived: bool },
    Label { id: SessionId, previous: LabelId },
    TakeOut { id: SessionId },
}

impl UndoAction {
    #[must_use]
    pub fn session_id(&self) -> &SessionId {
        match self {
            Self::Archive { id, .. } | Self::Label { id, .. } | Self::TakeOut { id } => id,
        }
    }

    #[must_use]
    pub fn previous_label(&self) -> Option<LabelId> {
        match self {
            Self::Archive { .. } | Self::TakeOut { .. } => None,
            Self::Label { previous, .. } => Some(*previous),
        }
    }

    #[must_use]
    pub fn touches_session(&self, id: &SessionId) -> bool {
        self.session_id() == id
    }

    #[must_use]
    pub fn uses_label(&self, id: LabelId) -> bool {
        self.previous_label() == Some(id)
    }

    #[must_use]
    pub fn applicable(&self, labels: &Labels) -> bool {
        match self {
            Self::Archive { .. } | Self::TakeOut { .. } => true,
            Self::Label { previous, .. } => labels.contains(previous),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowMenu {
    state: SessionState,
    archived: bool,
    first: bool,
    last: bool,
    recording_missing: bool,
}

impl RowMenu {
    #[must_use]
    pub const fn new(
        state: SessionState,
        archived: bool,
        first: bool,
        last: bool,
        recording_missing: bool,
    ) -> Self {
        Self {
            state,
            archived,
            first,
            last,
            recording_missing,
        }
    }

    #[must_use]
    pub const fn archive_disabled(self) -> bool {
        !self.archived && matches!(self.state, SessionState::Running | SessionState::Waiting)
    }

    #[must_use]
    pub const fn delete_disabled(self) -> bool {
        matches!(self.state, SessionState::Running)
    }

    #[must_use]
    pub const fn pause_disabled(self) -> bool {
        !matches!(self.state, SessionState::Running)
    }

    #[must_use]
    pub const fn resume_disabled(self) -> bool {
        self.recording_missing || !matches!(self.state, SessionState::Paused | SessionState::Failed)
    }

    #[must_use]
    pub const fn cancel_disabled(self) -> bool {
        !matches!(self.state, SessionState::Running)
    }

    #[must_use]
    pub const fn move_up_disabled(self) -> bool {
        !matches!(self.state, SessionState::Waiting) || self.first
    }

    #[must_use]
    pub const fn move_down_disabled(self) -> bool {
        !matches!(self.state, SessionState::Waiting) || self.last
    }

    #[must_use]
    pub const fn take_out_disabled(self) -> bool {
        !matches!(self.state, SessionState::Waiting)
    }

    #[must_use]
    pub const fn archive_label(self) -> &'static str {
        if self.archived {
            "アーカイブから戻す"
        } else {
            "アーカイブ"
        }
    }

    #[must_use]
    pub const fn move_up_label(self) -> &'static str {
        "順番を前へ"
    }

    #[must_use]
    pub const fn move_down_label(self) -> &'static str {
        "順番を後へ"
    }

    #[must_use]
    pub const fn take_out_label(self) -> &'static str {
        "キューから外す"
    }
}

#[cfg(test)]
#[path = "shelf_tests.rs"]
mod tests;
