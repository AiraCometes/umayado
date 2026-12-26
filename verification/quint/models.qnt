module models {
  type Content = { model: int, weights: int }
  pure val ORIGINAL_WEIGHTS = 0
  pure val OTHER_WEIGHTS = 10
  pure val MISSING: Content = { model: 0, weights: ORIGINAL_WEIGHTS }
  pure val A = 1
  pure val B = 2
  pure val V = 3
  pure val W = 4
  pure val NAMES = Set(A, B, V, W)

  pure def recognises(content: Content): bool = Set(A, B).contains(content.model)
  pure def detects(content: Content): bool = Set(V, W).contains(content.model)
  pure def original(model: int): Content = { model: model, weights: ORIGINAL_WEIGHTS }

  pure val IDLE = 0
  pure val FIXED = 1
  pure val LOADED = 2

  pure val REGIONS = 2

  type NamePair = { asr: int, vad: int }
  type ContentPair = { asr: Content, vad: Content }
  pure val NONE: ContentPair = { asr: MISSING, vad: MISSING }
  pure def originalPair(asr: int, vad: int): ContentPair =
    { asr: original(asr), vad: original(vad) }

  type State = {
    disk: int -> Content,
    // Windows keeps a held file as it is. Other systems do not.
    holds: bool,
    usable: int -> bool,
    nextChoice: NamePair,
    phase: int,
    jobChoice: NamePair,
    fixed: ContentPair,
    loaded: ContentPair,
    identity: ContentPair,
    records: List[ContentPair],
    out: List[ContentPair],
    recordsSincePublish: int,
  }

  var s: State

  pure def under(disk: int -> Content, names: NamePair): ContentPair =
    { asr: disk.get(names.asr), vad: disk.get(names.vad) }

  action initWith(holds: bool): bool =
    s' = {
      disk: NAMES.mapBy(name => original(name)),
      holds: holds,
      usable: NAMES.mapBy(name => true),
      nextChoice: { asr: A, vad: V },
      phase: IDLE,
      jobChoice: { asr: A, vad: V },
      fixed: NONE,
      loaded: NONE,
      identity: NONE,
      records: List(),
      out: List(),
      recordsSincePublish: 0,
    }

  action init = {
    nondet holds = Set(true, false).oneOf()
    initWith(holds)
  }

  action chooseAsr(name: int): bool = s' = s.with("nextChoice", s.nextChoice.with("asr", name))
  action chooseVad(name: int): bool = s' = s.with("nextChoice", s.nextChoice.with("vad", name))

  action rewrite(name: int, content: Content): bool = all {
    not(s.holds and s.phase != IDLE and Set(s.jobChoice.asr, s.jobChoice.vad).contains(name)),
    s' = s.with("disk", s.disk.set(name, content)),
  }

  action makeUnusable(name: int): bool = all {
    not(s.phase != IDLE and Set(s.jobChoice.asr, s.jobChoice.vad).contains(name)),
    s' = s.with("usable", s.usable.set(name, false)),
  }

  action pin = all {
    s.phase == IDLE,
    recognises(s.disk.get(s.nextChoice.asr)),
    detects(s.disk.get(s.nextChoice.vad)),
    s.usable.get(s.nextChoice.asr),
    s.usable.get(s.nextChoice.vad),
    s' = s
      .with("phase", FIXED)
      .with("jobChoice", s.nextChoice)
      .with("fixed", under(s.disk, s.nextChoice)),
  }

  action load = all {
    s.phase == FIXED,
    under(s.disk, s.jobChoice) == s.fixed,
    s.identity == NONE or s.identity == s.fixed,
    s' = s
      .with("phase", LOADED)
      .with("loaded", under(s.disk, s.jobChoice))
      .with("identity", s.fixed),
  }

  action refuse = all {
    s.phase == FIXED,
    or {
      under(s.disk, s.jobChoice) != s.fixed,
      s.identity != NONE and s.identity != s.fixed,
    },
    s' = s.with("phase", IDLE),
  }

  action recognise = all {
    s.phase == LOADED,
    s.records.length() < REGIONS,
    s' = s
      .with("records", s.records.append(s.loaded))
      .with("recordsSincePublish", s.recordsSincePublish + 1),
  }

  action crash = all {
    s.phase != IDLE,
    s' = s.with("phase", IDLE),
  }

  action publish = all {
    s.phase == LOADED,
    s.records.length() == REGIONS,
    s' = s
      .with("phase", IDLE)
      .with("out", s.records)
      .with("identity", NONE)
      .with("records", List())
      .with("recordsSincePublish", 0),
  }

  action step = {
    nondet name = NAMES.oneOf()
    nondet content = Set(
      MISSING,
      original(name),
      { model: name, weights: OTHER_WEIGHTS },
    ).oneOf()
    any {
      chooseAsr(name),
      chooseVad(name),
      rewrite(name, content),
      makeUnusable(name),
      pin,
      load,
      refuse,
      recognise,
      crash,
      publish,
    }
  }

  val theLoadedModelsAreTheFixedOnes = s.phase == LOADED implies s.loaded == s.fixed

  val eachModelDoesItsTask =
    s.phase == LOADED implies (recognises(s.loaded.asr) and detects(s.loaded.vad))

  val theFixedModelsAreUsable =
    s.phase != IDLE implies (s.usable.get(s.jobChoice.asr) and s.usable.get(s.jobChoice.vad))

  val aJournalHoldsOnePairOfModels =
    s.records.indices().forall(i => s.records.nth(i) == s.identity)

  val aTranscriptComesFromOnePairOfModels =
    s.out.indices().forall(i => s.out.nth(i) == s.out.nth(0))

  val noProgressIsLost = s.records.length() == s.recordsSincePublish

  val aHeldFileStays = (s.holds and s.phase != IDLE) implies under(s.disk, s.jobChoice) == s.fixed

  val inv = and {
    theLoadedModelsAreTheFixedOnes,
    eachModelDoesItsTask,
    theFixedModelsAreUsable,
    aJournalHoldsOnePairOfModels,
    aTranscriptComesFromOnePairOfModels,
    noProgressIsLost,
    aHeldFileStays,
  }

  action transcribe = pin.then(load).then(recognise).then(recognise).then(publish)

  run switchingThereAndBackTest =
    initWith(true)
      .then(transcribe)
      .expect(s.out == List(originalPair(A, V), originalPair(A, V)))
      .then(chooseAsr(B))
      .then(transcribe)
      .expect(s.out.nth(0) == originalPair(B, V))
      .then(chooseAsr(A))
      .then(transcribe)
      .expect(s.out.nth(0) == originalPair(A, V))
      .then(chooseVad(W))
      .then(transcribe)
      .expect(s.out.nth(0) == originalPair(A, W))

  run anotherModelIsRefusedAndTheFirstResumesTest =
    initWith(true)
      .then(pin).then(load).then(recognise).then(crash)
      .then(chooseAsr(B))
      .then(pin)
      .then(all { not(s.identity == s.fixed), refuse })
      .expect(s.records.length() == 1)
      .then(chooseAsr(A))
      .then(pin).then(load).then(recognise).then(publish)
      .expect(s.out.length() == REGIONS)

  run otherWeightsUnderTheNameAreRefusedTest =
    initWith(false)
      .then(pin).then(load).then(recognise).then(crash)
      .then(rewrite(A, { model: A, weights: OTHER_WEIGHTS }))
      .then(pin)
      .then(refuse)
      .expect(s.records.length() == 1)
      .then(rewrite(A, original(A)))
      .then(pin).then(load)
      .expect(s.loaded.asr == original(A))

  run choosingDuringAJobLeavesItAloneTest =
    initWith(true)
      .then(pin).then(load).then(recognise)
      .then(chooseAsr(B))
      .then(recognise).then(publish)
      .expect(s.out == List(originalPair(A, V), originalPair(A, V)))

  run aModelOfAnotherTaskOrAMissingOneIsNotFixedTest =
    initWith(false)
      .then(chooseAsr(V))
      .then(all { not(recognises(s.disk.get(s.nextChoice.asr))), s' = s })
      .then(chooseAsr(A))
      .then(rewrite(A, MISSING))
      .then(pin)
      .fail()

  run anUnusableModelIsNotFixedTest =
    initWith(false)
      .then(makeUnusable(A))
      .then(pin)
      .fail()
}
