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
/// - `Journal::end`: the ending carries the run's line count, is written after
///   every record, and a stored ending that is not this run's is refused.
/// - `Journal::render_stage` and `Journal::publish`: the transcript is the
///   non-blank records in order, the stored count must equal its line count,
///   and the stage is moved into place only when the output is absent.
/// - `resume::settle`: a finished journal settles an output only when the
///   count matches and the output's bytes are the rendered records; otherwise
///   the caller reports the output as taken and the journal stays.
/// - `app::transcribe`: an output that cannot be settled is refused, a journal
///   whose header names another input is refused, and nothing this run does
///   rewrites a file it did not write.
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
/// `quint verify` checks every state reachable within `--max-steps`; the
/// README gives the step bound the CI entry uses. The answers are fixed for
/// the whole run because the journal's identity hash pins the input, the two
/// models, the DLL and the thread count, so the same audio gets the same text.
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

  /// The ASR's answers for this input, one bit per region, fixed at `init`.
  /// `record` reads it where the run calls the ASR, and the invariants compare
  /// against it.
  var mask: int

  /// How many regions this run has taken, replayed or recognised.
  var cursor: int

  /// How many records the journal held when this run opened it, which is where
  /// its replay stops and its own recognition starts.
  var opened: int

  /// The record frames on disk, in order, plus at most one torn tail.
  var file: List[int]

  /// How many of those frames are known synced. `synced < file.length()` while
  /// a write awaits its sync.
  var synced: int

  /// The largest number of records ever synced in this journal. Ghost state: a
  /// crash must not lose a frame below it. Cleared when `settle` removes the
  /// journal.
  var durable: int

  /// The count in the stored ending frame, or -1 while there is none.
  var ending: int

  /// The lines at the output path, `List()` while it is absent.
  var out: List[int]

  /// Whether the file at the output path is one this program never wrote.
  var foreign: bool

  /// Whether the lines at the output path were published from a verified
  /// journal, which is what `settle` and `publish` establish.
  var published: bool

  /// Whether a process is running. A crash, a refusal and the end of a run
  /// clear it; `reopen` starts the next run.
  var live: bool

  /// How many records this run replayed instead of recognising.
  var replayed: int

  /// How many times this run called the ASR.
  var asr: int

  /// Whether the journal's header is this run's. The header hashes the input,
  /// both models, the DLL and the thread count.
  var identityOk: bool

  /// Whether the journal on disk is not the one this run wrote: a record from
  /// other audio, or a count that does not fit the records. Ghost state for the
  /// tampering below. The code's job in these states is to refuse, and the
  /// refusal traces and the published-transcript invariant check it.
  var damaged: bool

  /// The text of region `i` for the answer mask `m`.
  pure def truthAt(m: int, i: int): int =
    if ((m / ipow(2, i)) % 2 == 0) BLANK else TEXT

  /// The answers as a list, one per region, in region order.
  pure def texts(m: int): List[int] =
    range(0, REGIONS).foldl(List(), (acc, i) => acc.append(truthAt(m, i)))

  /// The ASR's answers for this input.
  val truth = texts(mask)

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
  val lines = render(whole(file))

  /// The transcript the ASR's answers must produce, written out instead of
  /// reusing `render` so that a broken `render` cannot move both sides of the
  /// comparison at once.
  val referenceLines = truth.select(region => region != BLANK)

  /// `resume::settle`'s check: the output is there, the count matches the
  /// lines, and the output holds exactly those lines.
  val settleReady =
    out != List() and
      ending != -1 and
      ending == lines.length() and
      out == lines

  action init = {
    nondet m = 0.to(ipow(2, REGIONS) - 1).oneOf()
    initWith(m)
  }

  /// The initial state with the ASR's answers fixed, which is what the traces
  /// start from.
  action initWith(m) = all {
    mask' = m,
    cursor' = 0,
    opened' = 0,
    file' = List(),
    synced' = 0,
    durable' = 0,
    ending' = -1,
    out' = List(),
    foreign' = false,
    published' = false,
    live' = true,
    replayed' = 0,
    asr' = 0,
    identityOk' = true,
    damaged' = false,
  }

  /// `Journal::append` with its `sync_all`: the region at `cursor` is
  /// recognised, its record is written and made durable in one step. No crash
  /// lands inside this step; `write` models the ones that do.
  action record = all {
    live,
    identityOk,
    ending == -1,
    cursor < REGIONS,
    cursor == whole(file).length(),
    file == whole(file),
    file' = file.append(truth.nth(cursor)),
    synced' = file.length() + 1,
    durable' = if (durable < file.length() + 1) file.length() + 1 else durable,
    cursor' = cursor + 1,
    asr' = asr + 1,
    replayed' = replayed,
    opened' = opened,
    mask' = mask,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// The same append with the crash window open: the record is written but not
  /// yet synced.
  action write = all {
    live,
    identityOk,
    ending == -1,
    cursor < REGIONS,
    cursor == whole(file).length(),
    file == whole(file),
    file' = file.append(truth.nth(cursor)),
    synced' = synced,
    durable' = durable,
    cursor' = cursor + 1,
    asr' = asr + 1,
    replayed' = replayed,
    opened' = opened,
    mask' = mask,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// `Journal::text` during replay: the record matches the region the run
  /// found again, so its text is reused and the ASR is not called.
  action replay = all {
    live,
    identityOk,
    cursor < whole(file).length(),
    file.nth(cursor) == truth.nth(cursor),
    cursor' = cursor + 1,
    replayed' = replayed + 1,
    asr' = asr,
    opened' = opened,
    mask' = mask,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// `Journal::text` refusing a record whose boundary is not the region it
  /// re-detected. The run stops with the journal and the output untouched.
  action refuseReplay = all {
    live,
    identityOk,
    cursor < whole(file).length(),
    file.nth(cursor) != truth.nth(cursor),
    live' = false,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// `Journal::end` writing the ending: the run's own count, the number of
  /// regions whose result carried text, in the same step as the sync that
  /// `append_ending` does.
  action end = all {
    live,
    identityOk,
    ending == -1,
    cursor == REGIONS,
    ending' = render(truth).length(),
    synced' = file.length(),
    durable' = if (durable < file.length()) file.length() else durable,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// `Journal::end` refusing a stored ending that is not this run's.
  action refuseEnd = all {
    live,
    identityOk,
    ending != -1,
    cursor == REGIONS,
    ending != render(truth).length(),
    live' = false,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// `Journal::render_stage` and `Journal::publish`. The stage holds the
  /// rendered lines, its count is checked against the ending, and the move
  /// into place only happens while the output is absent.
  action publish = all {
    live,
    identityOk,
    ending != -1,
    cursor == REGIONS,
    ending == lines.length(),
    out == List(),
    out' = lines,
    published' = true,
    live' = false,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    foreign' = foreign,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// `resume::settle`: the journal finished and the output holds exactly the
  /// lines and count it recorded, so it is removed.
  action settle = all {
    live,
    settleReady,
    cursor == 0,
    out' = out,
    published' = true,
    file' = List(),
    synced' = 0,
    durable' = 0,
    opened' = 0,
    ending' = -1,
    live' = false,
    mask' = mask,
    cursor' = cursor,
    foreign' = foreign,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// The output exists and cannot be settled, so `app` reports it as taken.
  /// This covers the start of a run, an edited transcript, a journal without
  /// an ending and an output that appeared while the run was going. Nothing
  /// changes, which is what keeps the file intact.
  action refuseOutput = all {
    live,
    out != List(),
    not(settleReady),
    live' = false,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// A file the user put at the output path, before or during a run.
  action foreignFile = all {
    live,
    out == List(),
    out' = List(FOREIGN),
    foreign' = true,
    published' = false,
    live' = live,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// The reader edits the transcript this run published, after a crash and
  /// before the journal is settled.
  action editOutput = all {
    live,
    not(foreign),
    out == lines,
    out' = List(EDITED),
    published' = false,
    foreign' = foreign,
    live' = live,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// The power drops after the frame reached the disk: the next open finds it
  /// whole, syncs it and replays it. The process stops.
  action crashComplete = all {
    live,
    synced' = file.length(),
    durable' = if (durable < file.length()) file.length() else durable,
    live' = false,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// The power drops mid-write: the last frame is cut off half written.
  /// `reopen` cuts the tail.
  action crashTorn = all {
    live,
    file' = if (synced < file.length())
      file.replaceAt(file.length() - 1, TORN)
    else
      file,
    ending' = ending,
    live' = false,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    synced' = synced,
    durable' = durable,
    out' = out,
    foreign' = foreign,
    published' = published,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// The next run opens the journal: it cuts a torn tail, syncs what is left,
  /// and starts replaying from the first region.
  action reopen = all {
    not(live),
    identityOk,
    file' = whole(file),
    synced' = whole(file).length(),
    durable' = if (durable < whole(file).length()) whole(file).length() else durable,
    opened' = whole(file).length(),
    cursor' = 0,
    replayed' = 0,
    asr' = 0,
    live' = true,
    mask' = mask,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// A journal written for another input, model, DLL or thread count: the
  /// header check fails before a record is read.
  action changeIdentity = all {
    not(live),
    identityOk,
    file != List(),
    identityOk' = false,
    damaged' = damaged,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    replayed' = replayed,
    asr' = asr,
  }

  /// `Journal::open` refusing that header. The run stops before it reads,
  /// cuts or writes anything.
  action refuseIdentity = all {
    not(live),
    not(identityOk),
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
    damaged' = damaged,
  }

  /// A record whose text came from other audio, as if the journal had been
  /// written for a file that changed on disk between two runs.
  action tamperStale(k) = all {
    not(live),
    k < whole(file).length(),
    file' = file.replaceAt(k, STALE),
    damaged' = true,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    synced' = synced,
    durable' = durable,
    ending' = ending,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
  }

  /// An ending frame that names a different count than the records it follows,
  /// as a journal written by an older run would.
  action tamperEnding(n) = all {
    not(live),
    ending != -1,
    n != ending,
    ending' = n,
    damaged' = true,
    mask' = mask,
    cursor' = cursor,
    opened' = opened,
    file' = file,
    synced' = synced,
    durable' = durable,
    out' = out,
    foreign' = foreign,
    published' = published,
    live' = live,
    replayed' = replayed,
    asr' = asr,
    identityOk' = identityOk,
  }

  action step = any {
      record,
      write,
      replay,
      refuseReplay,
      end,
      refuseEnd,
      publish,
      settle,
      refuseOutput,
      foreignFile,
      editOutput,
      crashComplete,
      crashTorn,
      reopen,
    }

  /// A finished run publishes the lines its records made: the blank record
  /// costs a record but no line, so the ending counts two lines for three
  /// records.
  run aFinishedRunPublishesItsLinesTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(file == List(TEXT, BLANK, TEXT) and ending == 2)
    .expect(out == List(TEXT, TEXT) and published and asr == 3 and replayed == 0)
    .expect(not(live))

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
    .expect(file == List(TEXT, BLANK) and durable == 2 and asr == 0 and replayed == 2)
    .then(record)
    .then(end)
    .then(publish)
    .expect(file == List(TEXT, BLANK, TEXT) and durable == 3 and asr == 1)
    .expect(out == List(TEXT, TEXT) and ending == 2 and published)

  /// A complete record left by a failed sync is reused at open, so the region
  /// the first run recognised is not recognised a second time.
  run aCompleteUnsyncedRecordIsReusedTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(write)
    .then(crashComplete)
    .then(reopen)
    .then(replay)
    .expect(replayed == 1 and asr == 0 and durable == 1)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(file == List(TEXT, BLANK, TEXT) and asr == 2 and durable == 3)
    .expect(out == List(TEXT, TEXT) and ending == 2)

  /// A blank record survives a crash, is replayed without the ASR, and adds no
  /// line to the transcript.
  run aBlankRecordSurvivesACrashTest = initWith(maskOf(BLANK, TEXT, TEXT))
    .then(record)
    .then(record)
    .then(crashComplete)
    .then(reopen)
    .then(replay)
    .then(replay)
    .expect(file == List(BLANK, TEXT) and replayed == 2 and asr == 0)
    .then(record)
    .then(end)
    .then(publish)
    .expect(file == List(BLANK, TEXT, TEXT) and out == List(TEXT, TEXT))
    .expect(ending == 2 and asr == 1 and published)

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
    .expect(replayed == 2 and asr == 0 and file == List(TEXT, BLANK))
    .then(record)
    .then(end)
    .then(publish)
    .expect(asr == 1 and out == List(TEXT, TEXT) and ending == 2)

  /// A journal from another input is refused by its header before a record is
  /// read, cut or written.
  run aJournalFromAnotherInputIsRefusedTest = initWith(maskOf(TEXT, TEXT, BLANK))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(crashComplete)
    .then(changeIdentity)
    .then(refuseIdentity)
    .expect(not(live) and not(identityOk) and file == List(TEXT, TEXT, BLANK))
    .expect(ending == 2 and out == List() and not(published))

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
    .expect(file == List(TEXT, STALE) and asr == 0 and replayed == 1)
    .expect(out == List() and not(published) and not(live))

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
    .expect(ending == 3 and asr == 0 and replayed == 3 and cursor == 3)
    .expect(file == List(TEXT, BLANK, TEXT) and out == List() and not(live))

  /// A transcript its reader edited is not settled. The journal and the edited
  /// file both stay.
  run anEditedTranscriptIsNotSettledTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .then(reopen)
    .then(editOutput)
    .then(refuseOutput)
    .expect(out == List(EDITED) and not(published) and not(foreign))
    .expect(file == List(TEXT, BLANK, TEXT) and ending == 2 and not(live))

  /// A finished publication settles on the next run: the journal goes, the
  /// transcript stays, and the count is the line count.
  run aFinishedPublicationSettlesTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .then(reopen)
    .then(settle)
    .expect(file == List() and ending == -1 and durable == 0 and opened == 0)
    .expect(out == List(TEXT, TEXT) and published and not(live))

  /// A file at the output path that this program did not write is refused and
  /// left as it was when the run starts.
  run aForeignFileBeforeTheRunIsKeptTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(foreignFile)
    .then(refuseOutput)
    .expect(out == List(FOREIGN) and foreign and not(published) and not(live))
    .expect(file == List() and ending == -1)

  /// The same refusal when the file appears while the run is going: the run
  /// finishes its records but publishes nothing.
  run aForeignFileDuringTheRunIsKeptTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(foreignFile)
    .then(refuseOutput)
    .expect(out == List(FOREIGN) and foreign and not(published) and not(live))
    .expect(file == List(TEXT, BLANK, TEXT) and ending == 2)

  /// A run that heard no text must not publish an empty transcript. It has no
  /// text to write, so `app::transcribe` refuses it as NoSpeech and discards
  /// the journal instead of moving an empty stage into place.
  run anAllBlankRunIsNotPublishedTest = initWith(maskOf(BLANK, BLANK, BLANK))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(not(published))

  /// Every record is the region at its position: the durable journal is an
  /// ordered prefix of what the run detected, blanks included. A record that
  /// moved, vanished, doubled or skipped a blank breaks this. Only a journal
  /// the model damaged for a mismatch test (`damaged`) may hold anything else.
  val recordsAreTheDetectedPrefix = all {
    whole(file).length() <= REGIONS,
    not(damaged) implies whole(file) == truth.slice(0, whole(file).length()),
    live implies file == whole(file),
  }

  /// Replay stops at the records the journal held when the run opened it, and
  /// a run never replays its own writes.
  val replayIsTheCommittedPrefix = all {
    opened <= whole(file).length(),
    replayed == if (cursor < opened) cursor else opened,
  }

  /// Every region taken is either a replayed record or one ASR call: a
  /// committed record is never recognised again, and a new region always is.
  val theAsrRunsOncePerRegion = asr == cursor - replayed

  /// A crash never loses a record that was synced before it.
  val durableRecordsAreNeverLost = durable <= whole(file).length()

  /// The stored count is the transcript's line count, not its record count:
  /// a blank record adds no line and must not be counted. A damaged journal can
  /// hold any count, so `render_stage` and `settle` refuse it instead of
  /// trusting it; the refusal traces above show that.
  val theEndingCountsTheLines =
    damaged or ending == -1 or ending == referenceLines.length()

  /// A transcript at the output path was published or settled from a verified
  /// journal, so it is the run's own lines in order: no stale text, no blank
  /// line and no line out of place.
  val theTranscriptIsTheRunsOwn = published implies out == referenceLines

  /// A file this program did not write is still what it was.
  val anExistingFileSurvives = foreign implies out == List(FOREIGN)

  val inv = all {
    recordsAreTheDetectedPrefix,
    replayIsTheCommittedPrefix,
    theAsrRunsOncePerRegion,
    durableRecordsAreNeverLost,
    theEndingCountsTheLines,
    theTranscriptIsTheRunsOwn,
    anExistingFileSurvives,
  }
}
