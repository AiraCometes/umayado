// The choice of models for a job: `src/models.rs`, and the order in which
// `transcribe` in `src/app.rs` fixes, loads and records with them.
module models {
  // A file's content. Its last digit names the model and its tens digit
  // changes when other weights are written under the same name.
  pure val MISSING = 0
  pure val A = 1
  pure val B = 2
  pure val V = 3
  pure val W = 4
  pure val NAMES = Set(A, B, V, W)
  pure val OTHER_WEIGHTS = 10

  pure def recognises(content: int): bool = Set(A, B).contains(content % 10)
  pure def detects(content: int): bool = Set(V, W).contains(content % 10)

  pure val IDLE = 0
  pure val FIXED = 1
  pure val LOADED = 2

  pure val REGIONS = 2

  type Pair = { asr: int, vad: int }
  pure val NONE: Pair = { asr: MISSING, vad: MISSING }

  type State = {
    // The content under each name in the folder.
    disk: int -> int,
    // Windows keeps a held file as it is. Other systems do not.
    holds: bool,
    // The names chosen for the next job, which can change during this one.
    chosen: Pair,
    phase: int,
    // This job's names, and the contents it hashed and loaded.
    named: Pair,
    fixed: Pair,
    loaded: Pair,
    // The journal's identity, `NONE` with no journal, and what made each record.
    identity: Pair,
    records: List[Pair],
    out: List[Pair],
    // How many records the jobs so far have written for the next transcript.
    written: int,
  }

  var s: State

  pure def under(disk: int -> int, names: Pair): Pair =
    { asr: disk.get(names.asr), vad: disk.get(names.vad) }

  action init = {
    nondet holds = Set(true, false).oneOf()
    s' = {
      disk: NAMES.mapBy(name => name),
      holds: holds,
      chosen: { asr: A, vad: V },
      phase: IDLE,
      named: { asr: A, vad: V },
      fixed: NONE,
      loaded: NONE,
      identity: NONE,
      records: List(),
      out: List(),
      written: 0,
    }
  }

  action chooseAsr(name: int): bool = s' = s.with("chosen", s.chosen.with("asr", name))
  action chooseVad(name: int): bool = s' = s.with("chosen", s.chosen.with("vad", name))

  // Writes, removes or restores the file under a name.
  action rewrite(name: int, content: int): bool = all {
    not(s.holds and s.phase != IDLE and Set(s.named.asr, s.named.vad).contains(name)),
    s' = s.with("disk", s.disk.set(name, content)),
  }

  // `pin`: hashes the files the choice leads to now.
  action fix = all {
    s.phase == IDLE,
    recognises(s.disk.get(s.chosen.asr)),
    detects(s.disk.get(s.chosen.vad)),
    s' = s
      .with("phase", FIXED)
      .with("named", s.chosen)
      .with("fixed", under(s.disk, s.chosen)),
  }

  // `Model::load` reads the paths again, `PinnedModel::check` compares, and
  // `Journal::open` takes a new journal or one with this job's identity.
  action load = all {
    s.phase == FIXED,
    under(s.disk, s.named) == s.fixed,
    s.identity == NONE or s.identity == s.fixed,
    s' = s
      .with("phase", LOADED)
      .with("loaded", under(s.disk, s.named))
      .with("identity", s.fixed),
  }

  action refuse = all {
    s.phase == FIXED,
    or {
      under(s.disk, s.named) != s.fixed,
      s.identity != NONE and s.identity != s.fixed,
    },
    s' = s.with("phase", IDLE),
  }

  action recognise = all {
    s.phase == LOADED,
    s.records.length() < REGIONS,
    s' = s
      .with("records", s.records.append(s.loaded))
      .with("written", s.written + 1),
  }

  action crash = all {
    s.phase != IDLE,
    s' = s.with("phase", IDLE),
  }

  // The user takes the transcript away, so the next job can use its path.
  action publish = all {
    s.phase == LOADED,
    s.records.length() == REGIONS,
    s' = s
      .with("phase", IDLE)
      .with("out", s.records)
      .with("identity", NONE)
      .with("records", List())
      .with("written", 0),
  }

  action step = {
    nondet name = NAMES.oneOf()
    nondet content = Set(MISSING, name, name + OTHER_WEIGHTS).oneOf()
    any {
      chooseAsr(name),
      chooseVad(name),
      rewrite(name, content),
      fix,
      load,
      refuse,
      recognise,
      crash,
      publish,
    }
  }

  // The engine runs the contents whose hashes are in the journal's identity.
  val theLoadedModelsAreTheFixedOnes = s.phase == LOADED implies s.loaded == s.fixed

  val eachModelDoesItsTask =
    s.phase == LOADED implies (recognises(s.loaded.asr) and detects(s.loaded.vad))

  val aJournalHoldsOnePairOfModels =
    s.records.indices().forall(i => s.records.nth(i) == s.identity)

  val aTranscriptComesFromOnePairOfModels =
    s.out.indices().forall(i => s.out.nth(i) == s.out.nth(0))

  // Neither a refusal nor a crash takes a record away.
  val noProgressIsLost = s.records.length() == s.written

  val aHeldFileStays = (s.holds and s.phase != IDLE) implies under(s.disk, s.named) == s.fixed

  val inv = and {
    theLoadedModelsAreTheFixedOnes,
    eachModelDoesItsTask,
    aJournalHoldsOnePairOfModels,
    aTranscriptComesFromOnePairOfModels,
    noProgressIsLost,
    aHeldFileStays,
  }

  action transcribe = fix.then(load).then(recognise).then(recognise).then(publish)

  run switchingThereAndBackTest =
    init
      .then(transcribe)
      .expect(s.out == List({ asr: A, vad: V }, { asr: A, vad: V }))
      .then(chooseAsr(B))
      .then(transcribe)
      .expect(s.out.nth(0) == { asr: B, vad: V })
      .then(chooseAsr(A))
      .then(transcribe)
      .expect(s.out.nth(0) == { asr: A, vad: V })
      .then(chooseVad(W))
      .then(transcribe)
      .expect(s.out.nth(0) == { asr: A, vad: W })

  run anotherModelIsRefusedAndTheFirstResumesTest =
    init
      .then(fix).then(load).then(recognise).then(crash)
      .then(chooseAsr(B))
      .then(fix)
      .then(all { not(s.identity == s.fixed), refuse })
      .expect(s.records.length() == 1)
      .then(chooseAsr(A))
      .then(fix).then(load).then(recognise).then(publish)
      .expect(s.out.length() == REGIONS)

  run otherWeightsUnderTheNameAreRefusedTest =
    init
      .then(fix).then(load).then(recognise).then(crash)
      .then(rewrite(A, A + OTHER_WEIGHTS))
      .then(fix)
      .then(refuse)
      .expect(s.records.length() == 1)
      .then(rewrite(A, A))
      .then(fix).then(load)
      .expect(s.loaded.asr == A)

  run choosingDuringAJobLeavesItAloneTest =
    init
      .then(fix).then(load).then(recognise)
      .then(chooseAsr(B))
      .then(recognise).then(publish)
      .expect(s.out == List({ asr: A, vad: V }, { asr: A, vad: V }))

  run aModelOfAnotherTaskOrAMissingOneIsNotFixedTest =
    init
      .then(chooseAsr(V))
      .then(all { not(recognises(s.disk.get(s.chosen.asr))), s' = s })
      .then(chooseAsr(A))
      .then(rewrite(A, MISSING))
      .then(fix)
      .fail()
}
