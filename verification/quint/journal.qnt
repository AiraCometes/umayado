/// The durable journal of `src/resume.rs` and the publication and settle
/// decisions of `src/app.rs`, as a state machine small enough to explore
/// every crash, replay and recrash up to a step bound.
///
/// # What is modelled
///
/// - `Journal::append`: a record is written and synced. A crash may land
///   between the write and the sync, so the last frame can be complete and
///   unsynced or half written.
/// - `Journal::new` and `Journal::read_frame`: at open, a half-written frame
///   is cut (`end_without_zero_padding`, `Frame::Torn`), a complete frame left
///   by a failed sync is kept and synced, and the records are replayed in
///   order against the regions the detector finds again. A replayed record's
///   text is reused without the ASR (`Journal::text`, `Journal::replayed`).
///   A record whose boundary is not the re-detected region's is refused.
/// - `Journal::end`: the ending carries the line count the run accumulated
///   while it recognised and replayed, is written after every record, and a
///   stored ending that is not this run's is refused.
/// - `Journal::render_stage` and `Journal::publish`: the transcript is the
///   non-blank records in order, the stored count must equal its line count,
///   and the stage is moved into place only when the output is absent.
/// - `resume::settle`: a run that finds the output already there only probes
///   the journal. It settles when the count and the bytes match and otherwise
///   reports the output as taken; it never recognises a region or writes a
///   record.
/// - `pipeline::run_detected`: a run that heard no text is refused as
///   `NoSpeech` and `app::transcribe` discards its journal, so no empty
///   transcript is ever written.
/// - `app::transcribe`: a journal whose header names another input is refused
///   before it is read, a journal that is not this run's is never accepted,
///   and nothing this run does rewrites a file it did not write.
///
/// # What is not modelled
///
/// - Byte offsets, lengths, checksums and the nonce. One record is one frame
///   and a frame is one of the texts below. The checksum and the header hash
///   are assumed to reject a damaged frame before it is read; Rust tests
///   truncate a frame at every offset and corrupt its last byte.
/// - Region boundaries as values. The real check compares the ordinal, the
///   span, the pushed sample count and the audio hash. The model keeps the
///   outcome: a record belongs to the region it names, or it was made from
///   other audio (`STALE`), which is exactly when the real comparison fails.
/// - The stage file, the directory sync, and the point where `publish` removes
///   the journal. `publish` leaves the journal behind, which is the crash
///   window between `move_without_replacing` and `discard`; `settle` closes it.
/// - A crash inside `Journal::end`'s own write and sync. `append_ending` takes
///   `File::sync_all`, so the model writes the ending in one step, and a torn
///   ending frame is not a state here. The Rust test
///   `a_zeroed_terminal_frame_is_written_again` covers that cut.
/// - `Journal::finish`'s "fewer regions than the records" branch and
///   `scan_ending`'s "data after the ending" branch. With the region count
///   fixed, the model cannot hold more records than the run detects, and no
///   record can follow the ending.
/// - I/O errors other than a crash. `sync_all` either keeps a frame whole or
///   leaves it torn, and records below a synced one are not reordered.
///
/// # Bounds
///
/// `REGIONS` is 3 and each region is blank or text, so `truth` ranges over the
/// eight possible answers and `file` over their prefixes plus one torn tail.
/// `quint verify` checks every state reachable within `--max-steps` from the
/// two starting sets below; the README gives the step bounds the CI entry
/// uses. The answers are fixed for the whole run because the journal's
/// identity hash pins the input, the two models, the DLL and the thread count,
/// so the same audio gets the same text.
module journal {
  /// A region whose ASR result trims to nothing: it is recorded so that the
  /// replay does not recognise it again, and it adds no line.
  pure val BLANK = 0

  /// A region whose text trims to something: it adds one line.
  pure val TEXT = 1

  /// A record made from audio this run no longer sees. The real journal stores
  /// a boundary hash that no longer matches; the model stores the text that
  /// audio would have had, which is what a wrong acceptance would publish.
  pure val STALE = 2

  /// The bytes of a frame that was cut off by a crash. They are not a record:
  /// a reader that takes them for one breaks `recordsAreTheDetectedPrefix`.
  pure val TORN = 3

  /// A file at the output path that this program did not write.
  pure val FOREIGN = 4

  /// A transcript at the output path that its reader edited.
  pure val EDITED = 5

  /// The bound on the regions a run may recognise.
  pure val REGIONS = 3

  /// No run holds the journal: it is closed, or the output was published and
  /// the journal is waiting for the next run to settle it.
  pure val IDLE = 0

  /// A run opened the journal to replay records, recognise regions and write
  /// the ending and the transcript.
  pure val RUNNING = 1

  /// The output was already there when the run started, so the run probes the
  /// journal and either settles it or reports the output as taken.
  pure val SETTLING = 2

  /// The output path: `Absent` while no file is there, which is not the same
  /// as `Present(List())`, an empty transcript.
  type Out = Absent | Present(List[int])

  type State = {
    // The ASR's answers for this input, one bit per region, fixed at `init`.
    // `recognise` reads it where the run calls the ASR, and the invariants
    // compare against it.
    mask: int,
    // One of `IDLE`, `RUNNING` and `SETTLING`.
    phase: int,
    // The answers this run has taken, in region order: the ASR's answer for a
    // region it recognised, or the text of the record it replayed. The run's
    // own count of regions is its length.
    taken: List[int],
    // How many records the journal held when this run opened it, which is
    // where its replay stops and its own recognition starts.
    opened: int,
    // The record frames on disk, in order, plus at most one torn tail.
    file: List[int],
    // How many of those frames are known synced. `synced < file.length()`
    // while a write awaits its sync.
    synced: int,
    // The largest number of records ever synced in this journal. Ghost state:
    // a crash must not lose a frame below it. Cleared when the journal goes.
    durable: int,
    // The count in the stored ending frame, or -1 while there is none.
    ending: int,
    // The lines at the output path, or `Absent`.
    out: Out,
    // Whether the file at the output path is one this program never wrote.
    foreign: bool,
    // Whether the transcript at the output path was accepted this run as a
    // verified run's own, and its reader has not edited it since.
    published: bool,
    // How many records this run replayed instead of recognising.
    replayed: int,
    // How many times this run called the ASR.
    asr: int,
    // Whether the journal's header is this run's. The header hashes the input,
    // both models, the DLL and the thread count, so another input's journal
    // fails it even when some of its records happen to match.
    identityOk: bool,
    // Whether the journal on disk is not the one this run wrote: a record from
    // other audio, or a count that does not fit the records. Ghost state for
    // the starting sets and the tampering below. The code's job in these
    // states is to refuse, and `aDamagedJournalIsRefused` and the refusal
    // traces check it.
    damaged: bool,
    // Whether this run has discarded its journal before taking every region.
    // Ghost state: the discard clears the records that would show it, so the
    // flag keeps the cursor the discard saw.
    discardedEarly: bool,
    // Whether this run has discarded its journal while the reference
    // transcript had a line. Ghost state like `discardedEarly`.
    discardedWithSpeech: bool,
  }

  var s: State

  /// The ASR's answer for region `i` for the answer mask `m`.
  pure def truthAt(m: int, i: int): int =
    if ((m / ipow(2, i)) % 2 == 0) BLANK else TEXT

  /// The answers as a list, one per region, in region order.
  pure def texts(m: int): List[int] =
    range(0, REGIONS).foldl(List(), (acc, i) => acc.append(truthAt(m, i)))

  /// The lines `m`'s answers produce, written out with `select` instead of
  /// reusing `render` so that a broken `render` cannot move both sides of a
  /// comparison at once.
  pure def linesOf(m: int): List[int] = texts(m).select(region => region != BLANK)

  /// The ASR's answers for this input.
  val truth = texts(s.mask)

  /// The transcript the ASR's answers must produce.
  val referenceLines = linesOf(s.mask)

  /// How many regions this run has taken, replayed or recognised.
  val cursor = s.taken.length()

  /// The mask `initWith` takes for three regions, so the traces read as the
  /// texts they set.
  pure def maskOf(a: int, b: int, c: int): int =
    (if (a == TEXT) 1 else 0) + (if (b == TEXT) 2 else 0) + (if (c == TEXT) 4 else 0)

  /// The records the code would read: a torn tail is not one of them.
  pure def whole(l: List[int]): List[int] =
    if (l.length() > 0 and l.nth(l.length() - 1) == TORN)
      l.slice(0, l.length() - 1)
    else
      l

  /// The transcript lines: every record that carried text, in order.
  pure def render(l: List[int]): List[int] =
    l.select(record => record != BLANK)

  /// The lines the transcript path can hold without a torn frame.
  val lines = render(whole(s.file))

  /// The frames a crash leaves: the newest is half written when its sync had
  /// not completed.
  pure def afterCrash(l: List[int], synced: int): List[int] =
    if (synced < l.length()) l.replaceAt(l.length() - 1, TORN) else l

  /// The larger of two counts, for the durability high-water mark.
  pure def atLeast(counted: int, later: int): int = if (counted < later) later else counted

  /// The lines this run has counted while it took its regions: `run.count`,
  /// which `pipeline::run_detected` returns with the transcript.
  val count = render(s.taken).length()

  /// Whether the run heard any text. `pipeline::run_detected` refuses a run
  /// whose count is still zero as `NoSpeech`, before an ending is written.
  val heard = count > 0

  /// `resume::settle`'s check: the output holds exactly the lines the journal
  /// renders, the journal has no torn tail, and its ending names that count.
  val settleReady = all {
    s.out == Present(lines),
    s.file == whole(s.file),
    s.ending != -1,
    s.ending == lines.length(),
  }

  action init = all {
    nondet m = 0.to(ipow(2, REGIONS) - 1).oneOf()
    initWith(m)
  }

  /// The initial state with the ASR's answers fixed, which is what the traces
  /// start from: a fresh run with no output.
  action initWith(m) = s' = {
    mask: m,
    phase: RUNNING,
    taken: List(),
    opened: 0,
    file: List(),
    synced: 0,
    durable: 0,
    ending: -1,
    out: Absent,
    foreign: false,
    published: false,
    replayed: 0,
    asr: 0,
    identityOk: true,
    damaged: false,
    discardedEarly: false,
    discardedWithSpeech: false,
  }

  /// `Journal::append` with its `sync_all`: the region at `cursor` is
  /// recognised, its record is written and made durable in one step. No crash
  /// lands inside this step; `write` models the ones that do.
  action record = all {
    s.phase == RUNNING,
    s.ending == -1,
    cursor < REGIONS,
    cursor == whole(s.file).length(),
    s.file == whole(s.file),
    s' = s
      .with("taken", s.taken.append(truth.nth(cursor)))
      .with("file", s.file.append(truth.nth(cursor)))
      .with("synced", s.file.length() + 1)
      .with("durable", atLeast(s.durable, s.file.length() + 1))
      .with("asr", s.asr + 1),
  }

  /// The same append with the crash window open: the record is written but not
  /// yet synced.
  action write = all {
    s.phase == RUNNING,
    s.ending == -1,
    cursor < REGIONS,
    cursor == whole(s.file).length(),
    s.file == whole(s.file),
    s' = s
      .with("taken", s.taken.append(truth.nth(cursor)))
      .with("file", s.file.append(truth.nth(cursor)))
      .with("asr", s.asr + 1),
  }

  /// `Journal::text` during replay: the record matches the region the run
  /// found again, so its text is reused and the ASR is not called.
  action replay = all {
    s.phase == RUNNING,
    cursor < whole(s.file).length(),
    s.file.nth(cursor) == truth.nth(cursor),
    s' = s
      .with("taken", s.taken.append(s.file.nth(cursor)))
      .with("replayed", s.replayed + 1),
  }

  /// `Journal::text` refusing a record whose boundary is not the region it
  /// re-detected. The run stops with the journal and the output untouched.
  action refuseReplay = all {
    s.phase == RUNNING,
    cursor < whole(s.file).length(),
    s.file.nth(cursor) != truth.nth(cursor),
    s' = s.with("phase", IDLE),
  }

  /// `Journal::end` writing the ending: the run's own count, the number of
  /// regions whose result carried text, in the same step as the sync that
  /// `append_ending` does.
  action end = all {
    s.phase == RUNNING,
    s.ending == -1,
    cursor == REGIONS,
    heard,
    s' = s
      .with("ending", count)
      .with("synced", s.file.length())
      .with("durable", atLeast(s.durable, s.file.length())),
  }

  /// `Journal::end` refusing a stored ending that is not this run's.
  action refuseEnd = all {
    s.phase == RUNNING,
    s.ending != -1,
    cursor == REGIONS,
    heard,
    s.ending != count,
    s' = s.with("phase", IDLE),
  }

  /// `pipeline::run_detected` hearing no text: the refusal reaches
  /// `app::transcribe`, which discards the journal. No ending is written and
  /// nothing is published, so the output stays absent and the run leaves
  /// nothing behind for the next one to reopen.
  action noSpeech = all {
    s.phase == RUNNING,
    cursor == REGIONS,
    not(heard),
    s' = s
      .with("discardedEarly", s.discardedEarly or cursor != REGIONS)
      .with("discardedWithSpeech", s.discardedWithSpeech or referenceLines != List())
      .with("phase", IDLE)
      .with("taken", List())
      .with("file", List())
      .with("synced", 0)
      .with("durable", 0)
      .with("opened", 0)
      .with("ending", -1)
      .with("replayed", 0)
      .with("asr", 0),
  }

  /// `Journal::render_stage` and `Journal::publish`. The stage holds the
  /// rendered lines, its count is checked against the ending, and the move
  /// into place only happens while the output is absent.
  action publish = all {
    s.phase == RUNNING,
    s.ending != -1,
    cursor == REGIONS,
    s.ending == lines.length(),
    s.out == Absent,
    heard,
    s' = s
      .with("out", Present(lines))
      .with("published", true)
      .with("phase", IDLE),
  }

  /// A run that finds the output already there: `app::transcribe` calls
  /// `resume::settle`, which probes the journal. It recognises no region, so
  /// the next step is `settle` or `refuseOutput`.
  action probe = all {
    s.phase == IDLE,
    s.identityOk,
    s.out != Absent,
    s' = s
      .with("phase", SETTLING)
      .with("taken", List())
      .with("opened", whole(s.file).length())
      .with("replayed", 0)
      .with("asr", 0),
  }

  /// `resume::settle`: the journal finished and the output holds exactly the
  /// lines and count it recorded, so it is removed.
  action settle = all {
    s.phase == SETTLING,
    settleReady,
    s' = s
      .with("phase", IDLE)
      .with("file", List())
      .with("synced", 0)
      .with("durable", 0)
      .with("opened", 0)
      .with("ending", -1)
      .with("published", true),
  }

  /// The output exists and cannot be settled, so `app` reports it as taken.
  /// This covers an edited transcript, a journal without an ending, a torn
  /// tail and an output that appeared while the run was going. The journal and
  /// the file stay, which is what keeps the file intact.
  action refuseOutput = all {
    s.phase != IDLE,
    s.out != Absent,
    not(settleReady),
    s' = s.with("phase", IDLE),
  }

  /// A file the user put at the output path while the run was going.
  action foreignFile = all {
    s.phase == RUNNING,
    s.out == Absent,
    s' = s
      .with("out", Present(List(FOREIGN)))
      .with("foreign", true)
      .with("published", false),
  }

  /// The reader edits the transcript this run published, after the run stopped
  /// and before the journal is settled.
  action editOutput = all {
    s.phase == IDLE,
    not(s.foreign),
    s.out == Present(lines),
    s' = s.with("out", Present(List(EDITED))).with("published", false),
  }

  /// The power drops after the frame reached the disk: the next open finds it
  /// whole, syncs it and replays it. The process stops.
  action crashComplete = all {
    s.phase == RUNNING,
    s' = s
      .with("phase", IDLE)
      .with("synced", s.file.length())
      .with("durable", atLeast(s.durable, s.file.length())),
  }

  /// The power drops mid-write: the last frame is cut off half written.
  /// `reopen` cuts the tail.
  action crashTorn = all {
    s.phase == RUNNING,
    s' = s
      .with("file", afterCrash(s.file, s.synced))
      .with("phase", IDLE),
  }

  /// The next run opens the journal: it cuts a torn tail, syncs what is left,
  /// and starts replaying from the first region.
  action reopen = all {
    s.phase == IDLE,
    s.identityOk,
    s.out == Absent,
    s' = s
      .with("file", whole(s.file))
      .with("synced", whole(s.file).length())
      .with("durable", atLeast(s.durable, whole(s.file).length()))
      .with("opened", whole(s.file).length())
      .with("taken", List())
      .with("replayed", 0)
      .with("asr", 0)
      .with("phase", RUNNING),
  }

  /// A journal written for another input, model, DLL or thread count: the
  /// header check fails before a record is read.
  action changeIdentity = all {
    s.phase == IDLE,
    s.identityOk,
    s.file != List(),
    s' = s.with("identityOk", false).with("damaged", true),
  }

  /// `Journal::open` or `Journal::probe` refusing that header. The run stops
  /// before it reads, cuts or writes anything.
  action refuseIdentity = all {
    s.phase == IDLE,
    not(s.identityOk),
    s' = s,
  }

  /// A record whose text came from other audio, as if the journal had been
  /// written for a file that changed on disk between two runs.
  action tamperStale(k) = all {
    s.phase == IDLE,
    k < whole(s.file).length(),
    s' = s.with("file", s.file.replaceAt(k, STALE)).with("damaged", true),
  }

  /// An ending frame that names a different count than the records it follows,
  /// as a journal written by an older run would.
  action tamperEnding(n) = all {
    s.phase == IDLE,
    s.ending != -1,
    n != s.ending,
    s' = s.with("ending", n).with("damaged", true),
  }

  action step = any {
      record,
      write,
      replay,
      refuseReplay,
      end,
      refuseEnd,
      noSpeech,
      publish,
      probe,
      settle,
      refuseOutput,
      foreignFile,
      editOutput,
      crashComplete,
      crashTorn,
      reopen,
    }

  /// A journal holding a record made from other audio, written by another
  /// version of the program: the run must stop at that record, never take its
  /// text and never accept the journal.
  action staleStart = all {
    nondet m = 1.to(ipow(2, REGIONS) - 1).oneOf()
    nondet k = 0.to(REGIONS - 1).oneOf()
    s' = {
      mask: m,
      phase: IDLE,
      taken: List(),
      opened: 0,
      file: texts(m).replaceAt(k, STALE),
      synced: REGIONS,
      durable: REGIONS,
      ending: -1,
      out: Absent,
      foreign: false,
      published: false,
      replayed: 0,
      asr: 0,
      identityOk: true,
      damaged: true,
      discardedEarly: false,
      discardedWithSpeech: false,
    }
  }

  /// A journal whose stored ending contradicts its records, written by another
  /// version of the program, with the output absent: the run replays the
  /// records and must refuse the ending instead of publishing.
  action endingStart = all {
    nondet m = 1.to(ipow(2, REGIONS) - 1).oneOf()
    s' = {
      mask: m,
      phase: IDLE,
      taken: List(),
      opened: 0,
      file: texts(m),
      synced: REGIONS,
      durable: REGIONS,
      ending: linesOf(m).length() + 1,
      out: Absent,
      foreign: false,
      published: false,
      replayed: 0,
      asr: 0,
      identityOk: true,
      damaged: true,
      discardedEarly: false,
      discardedWithSpeech: false,
    }
  }

  /// The same journal after the output was published: the next run must refuse
  /// to settle it because the ending contradicts the lines it would check.
  action settleStart = all {
    nondet m = 1.to(ipow(2, REGIONS) - 1).oneOf()
    s' = {
      mask: m,
      phase: IDLE,
      taken: List(),
      opened: 0,
      file: texts(m),
      synced: REGIONS,
      durable: REGIONS,
      ending: linesOf(m).length() + 1,
      out: Present(linesOf(m)),
      foreign: false,
      published: false,
      replayed: 0,
      asr: 0,
      identityOk: true,
      damaged: true,
      discardedEarly: false,
      discardedWithSpeech: false,
    }
  }

  /// A journal whose header names another input, holding that input's
  /// records: the run must refuse the header before it opens the journal.
  action foreignStart = all {
    nondet m = 1.to(ipow(2, REGIONS) - 1).oneOf()
    s' = {
      mask: m,
      phase: IDLE,
      taken: List(),
      opened: 0,
      file: texts(ipow(2, REGIONS) - 1 - m),
      synced: REGIONS,
      durable: REGIONS,
      ending: -1,
      out: Absent,
      foreign: false,
      published: false,
      replayed: 0,
      asr: 0,
      identityOk: false,
      damaged: true,
      discardedEarly: false,
      discardedWithSpeech: false,
    }
  }

  /// A journal whose header names another input, while its records, ending
  /// and the output all agree: only the header check stops the run from
  /// probing and settling it. The run must refuse the header before it opens,
  /// probes or settles anything.
  action foreignSettleStart = all {
    nondet m = 1.to(ipow(2, REGIONS) - 1).oneOf()
    s' = {
      mask: m,
      phase: IDLE,
      taken: List(),
      opened: 0,
      file: texts(m),
      synced: REGIONS,
      durable: REGIONS,
      ending: linesOf(m).length(),
      out: Present(linesOf(m)),
      foreign: false,
      published: false,
      replayed: 0,
      asr: 0,
      identityOk: false,
      damaged: true,
      discardedEarly: false,
      discardedWithSpeech: false,
    }
  }

  /// The states a journal written by another version of the program can leave,
  /// from which `quint verify --init=damagedInit` checks that the code's own
  /// actions never accept it.
  action damagedInit = any {
    staleStart,
    endingStart,
    settleStart,
    foreignStart,
    foreignSettleStart,
  }

  /// Every record is the region at its position: the durable journal is an
  /// ordered prefix of what the run detected, blanks included. A record that
  /// moved, vanished, doubled or skipped a blank breaks this. Only a journal
  /// the model damaged for a mismatch test (`damaged`) may hold anything else.
  val recordsAreTheDetectedPrefix = all {
    whole(s.file).length() <= REGIONS,
    not(s.damaged) implies whole(s.file) == truth.slice(0, whole(s.file).length()),
    s.phase == RUNNING implies s.file == whole(s.file),
  }

  /// Replay stops at the records the journal held when the run opened it, and
  /// a run never replays its own writes.
  val replayIsTheCommittedPrefix = all {
    s.opened <= whole(s.file).length(),
    s.replayed == if (cursor < s.opened) cursor else s.opened,
  }

  /// Every region this run took is the reference's answer for that region, in
  /// order: a record replayed from a mismatch would put other audio's text
  /// here, and a record appended over one that was not replayed would move it.
  val takenIsTheReferencePrefix = all {
    cursor <= REGIONS,
    s.taken == truth.slice(0, cursor),
  }

  /// Every region taken is either a replayed record or one ASR call: a
  /// committed record is never recognised again, and a new region always is.
  val theAsrRunsOncePerRegion = s.asr == cursor - s.replayed

  /// A crash never loses a record that was synced before it.
  val durableRecordsAreNeverLost = s.durable <= whole(s.file).length()

  /// The stored count is the transcript's line count, not its record count: a
  /// blank record adds no line and must not be counted. A damaged journal can
  /// hold any count, so `render_stage` and `settle` refuse it instead of
  /// trusting it; the refusal traces above and `aDamagedJournalIsRefused`
  /// show that.
  val theEndingCountsTheLines =
    s.damaged or s.ending == -1 or s.ending == referenceLines.length()

  /// A transcript at the output path was published or settled from a verified
  /// journal, so it is the run's own lines in order, with at least one: a run
  /// that heard no text is refused as `NoSpeech` and publishes nothing.
  val theTranscriptIsTheRunsOwn = all {
    s.published implies s.out == Present(referenceLines),
    s.published implies referenceLines != List(),
  }

  /// A file this program did not write is still what it was.
  val anExistingFileSurvives = s.foreign implies s.out == Present(List(FOREIGN))

  /// `app::transcribe` settles or refuses an output that exists before it
  /// opens the journal for a run, so a run only ever opens the journal while
  /// the output is absent. A file that appears while it runs is `foreign`, and
  /// the run refuses it instead of treating it as its own.
  val aRunStartsWithoutAnOutput = s.phase != RUNNING or s.out == Absent or s.foreign

  /// A journal that is not this run's is never accepted: no record is
  /// published and no transcript is settled from it. Its only outcomes are a
  /// refusal, a rewrite of the torn tail and a rewrite of the ending.
  val aDamagedJournalIsRefused = s.damaged implies not(s.published)

  /// A journal whose header is not this run's is never read: the run stops
  /// before it opens the journal, so it takes no region and publishes nothing.
  val aForeignHeaderIsNeverRead =
    s.identityOk or all {
      s.phase != RUNNING,
      s.opened == 0,
      s.taken == List(),
      s.replayed == 0,
      s.asr == 0,
      not(s.published),
    }

  /// A run discards its journal as `NoSpeech` only after taking every region
  /// and only when the reference transcript is empty. The discard clears the
  /// synced records, so `durableRecordsAreNeverLost` cannot see one that
  /// removed them too early or after speech; the ghost flags keep what the
  /// discard saw and this compares them with the reference.
  val noSpeechDiscardsOnlyAFinishedBlankRun = all {
    not(s.discardedEarly),
    not(s.discardedWithSpeech),
  }

  /// What a run that starts from `init` must never break, up to the step
  /// bound `verify.sh` picks.
  val inv = all {
    recordsAreTheDetectedPrefix,
    replayIsTheCommittedPrefix,
    theAsrRunsOncePerRegion,
    durableRecordsAreNeverLost,
    theEndingCountsTheLines,
    theTranscriptIsTheRunsOwn,
    anExistingFileSurvives,
    aRunStartsWithoutAnOutput,
    noSpeechDiscardsOnlyAFinishedBlankRun,
  }

  /// What the code's own actions must also never break when the journal on
  /// disk is not this run's: `quint verify --init=damagedInit` checks it. No
  /// stale record is taken, no journal from another input is read, and
  /// nothing is published or settled from a journal the run must refuse.
  val damagedInv = all {
    inv,
    takenIsTheReferencePrefix,
    aDamagedJournalIsRefused,
    aForeignHeaderIsNeverRead,
  }

  /// A finished run publishes the lines its records made: the blank record
  /// costs a record but no line, so the ending counts two lines for three
  /// records, and the count is the one the run accumulated.
  run aFinishedRunPublishesItsLinesTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.ending == 2 and count == 2)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.published and s.asr == 3 and s.replayed == 0)
    .expect(s.phase == IDLE and not(s.discardedEarly) and not(s.discardedWithSpeech))

  /// A torn record is cut at open and recognised again. The records before it
  /// are replayed without the ASR, and the bytes end up those of a run that
  /// was never interrupted.
  run aTornRecordIsRewrittenTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(write)
    .then(crashTorn)
    .then(reopen)
    .then(replay)
    .then(replay)
    .expect(s.file == List(TEXT, BLANK) and s.durable == 2 and s.asr == 0 and s.replayed == 2)
    .expect(count == 1)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.durable == 3 and s.asr == 1)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.ending == 2 and s.published)

  /// A complete record left by a failed sync is reused at open, so the region
  /// the first run recognised is not recognised a second time.
  run aCompleteUnsyncedRecordIsReusedTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(write)
    .then(crashComplete)
    .then(reopen)
    .then(replay)
    .expect(s.replayed == 1 and s.asr == 0 and s.durable == 1 and count == 1)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.asr == 2 and s.durable == 3)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.ending == 2)

  /// A blank record survives a crash, is replayed without the ASR, and adds no
  /// line to the transcript.
  run aBlankRecordSurvivesACrashTest = initWith(maskOf(BLANK, TEXT, TEXT))
    .then(record)
    .then(record)
    .then(crashComplete)
    .then(reopen)
    .then(replay)
    .then(replay)
    .expect(s.file == List(BLANK, TEXT) and s.replayed == 2 and s.asr == 0 and count == 1)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.file == List(BLANK, TEXT, TEXT) and s.out == Present(List(TEXT, TEXT)))
    .expect(s.ending == 2 and s.asr == 1 and s.published)

  /// A crash during the replay itself loses nothing: the next open replays the
  /// same prefix again and the run still recognises only what is missing.
  run aCrashDuringReplayRecoversTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(crashComplete)
    .then(reopen)
    .then(replay)
    .then(crashComplete)
    .then(reopen)
    .then(replay)
    .then(replay)
    .expect(s.replayed == 2 and s.asr == 0 and s.file == List(TEXT, BLANK) and count == 1)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.asr == 1 and s.out == Present(List(TEXT, TEXT)) and s.ending == 2)

  /// A run that heard no text is refused as NoSpeech: the journal is
  /// discarded, no ending is written and the output stays absent.
  run anAllBlankRunIsDiscardedTest = initWith(maskOf(BLANK, BLANK, BLANK))
    .then(record)
    .then(record)
    .then(record)
    .expect(s.file == List(BLANK, BLANK, BLANK) and s.asr == 3)
    .expect(s.taken == List(BLANK, BLANK, BLANK) and count == 0 and not(heard))
    .then(noSpeech)
    .expect(s.file == List() and s.ending == -1 and s.out == Absent and not(s.published))
    .expect(s.phase == IDLE and s.taken == List() and s.asr == 0 and s.opened == 0)
    .expect(not(s.discardedEarly) and not(s.discardedWithSpeech))

  /// A published transcript settles on the next run: the journal goes, the
  /// transcript stays, and the count is the line count. The next run probes
  /// the journal because the output is already there.
  run aFinishedPublicationSettlesTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.published and s.phase == IDLE)
    .then(probe)
    .expect(s.phase == SETTLING and s.taken == List() and settleReady)
    .then(settle)
    .expect(s.file == List() and s.ending == -1 and s.durable == 0 and s.opened == 0)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.published and s.phase == IDLE)

  /// A transcript its reader edited is not settled. The journal and the edited
  /// file both stay, and no region is recognised on the way.
  run anEditedTranscriptIsNotSettledTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.asr == 3)
    .then(editOutput)
    .expect(s.out == Present(List(EDITED)) and not(s.published) and not(s.foreign))
    .then(probe)
    .then(refuseOutput)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.ending == 2 and s.phase == IDLE)
    .expect(s.asr == 0 and s.replayed == 0 and s.taken == List())

  /// A file at the output path that this program did not write is refused and
  /// left as it was when the run starts.
  run aForeignFileBeforeTheRunIsKeptTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(foreignFile)
    .then(refuseOutput)
    .expect(s.out == Present(List(FOREIGN)) and s.foreign and not(s.published) and s.phase == IDLE)
    .expect(s.file == List() and s.ending == -1)

  /// The same refusal when the file appears while the run is going: the run
  /// finishes its records but publishes nothing.
  run aForeignFileDuringTheRunIsKeptTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(foreignFile)
    .then(refuseOutput)
    .expect(s.out == Present(List(FOREIGN)) and s.foreign and not(s.published) and s.phase == IDLE)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.ending == 2)

  /// A journal from another input is refused by its header before a record is
  /// read, cut or written. The next run would probe rather than open it, so
  /// this journal is refused at its own open.
  run aJournalFromAnotherInputIsRefusedTest = initWith(maskOf(TEXT, TEXT, BLANK))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(crashComplete)
    .then(changeIdentity)
    .then(refuseIdentity)
    .expect(s.phase == IDLE and not(s.identityOk) and s.file == List(TEXT, TEXT, BLANK))
    .expect(s.ending == 2 and s.out == Absent and not(s.published))

  /// A journal from another input whose records, ending and output all agree
  /// is still refused by its header: the output and journal stay put and the
  /// run settles nothing.
  run aForeignJournalWithMatchingOutputIsRefusedTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .then(changeIdentity)
    .then(refuseIdentity)
    .expect(s.phase == IDLE and not(s.identityOk) and s.published and s.damaged)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.file == List(TEXT, BLANK, TEXT))
    .expect(s.ending == 2 and not(s.discardedEarly) and not(s.discardedWithSpeech))

  /// A record made from other audio is refused where it sits. The run stops
  /// with the journal, the ending and the output untouched.
  run aRecordFromOtherAudioIsRefusedTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(crashComplete)
    .then(tamperStale(1))
    .then(reopen)
    .then(replay)
    .then(refuseReplay)
    .expect(s.file == List(TEXT, STALE) and s.asr == 0 and s.replayed == 1)
    .expect(s.out == Absent and not(s.published) and s.phase == IDLE and s.damaged)

  /// An ending that contradicts the records is refused when the run reaches
  /// it. The replay is complete and no ASR is spent.
  run anEndingThatContradictsTheRunIsRefusedTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(crashComplete)
    .then(tamperEnding(3))
    .then(reopen)
    .then(replay)
    .then(replay)
    .then(replay)
    .then(refuseEnd)
    .expect(s.ending == 3 and s.asr == 0 and s.replayed == 3 and cursor == 3)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.out == Absent and s.phase == IDLE)

  /// An ending that contradicts the records is refused on the settle path too:
  /// the output is already there, so the run only probes the journal and
  /// leaves both the journal and the output.
  run anEndingThatContradictsASettleIsRefusedTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .then(tamperEnding(3))
    .then(probe)
    .then(refuseOutput)
    .expect(s.ending == 3 and s.out == Present(List(TEXT, TEXT)) and s.phase == IDLE)
    .expect(s.file == List(TEXT, BLANK, TEXT) and not(settleReady))
}
