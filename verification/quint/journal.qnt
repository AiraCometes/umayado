module journal {
  pure val BLANK = 0

  pure val TEXT = 1

  pure val STALE = 2

  pure val TORN = 3

  pure val FOREIGN = 4

  pure val EDITED = 5

  pure val REGIONS = 3

  pure val IDLE = 0

  pure val RUNNING = 1

  pure val SETTLING = 2

  type Out = Absent | Present(List[int])

  type State = {
    mask: int,
    phase: int,
    taken: List[int],
    opened: int,
    file: List[int],
    synced: int,
    durable: int,
    ending: int,
    out: Out,
    foreign: bool,
    published: bool,
    replayed: int,
    asr: int,
    identityOk: bool,
    damaged: bool,
    discardedEarly: bool,
    discardedWithSpeech: bool,
  }

  var s: State

  pure def truthAt(m: int, i: int): int =
    if ((m / ipow(2, i)) % 2 == 0) BLANK else TEXT

  pure def texts(m: int): List[int] =
    range(0, REGIONS).foldl(List(), (acc, i) => acc.append(truthAt(m, i)))

  pure def linesOf(m: int): List[int] = texts(m).select(region => region != BLANK)

  val truth = texts(s.mask)

  val referenceLines = linesOf(s.mask)

  val cursor = s.taken.length()

  pure def maskOf(a: int, b: int, c: int): int =
    (if (a == TEXT) 1 else 0) + (if (b == TEXT) 2 else 0) + (if (c == TEXT) 4 else 0)

  pure def withoutTornTail(l: List[int]): List[int] =
    if (l.length() > 0 and l.nth(l.length() - 1) == TORN)
      l.slice(0, l.length() - 1)
    else
      l

  pure def render(l: List[int]): List[int] =
    l.select(record => record != BLANK)

  val renderedLines = render(withoutTornTail(s.file))

  pure def afterCrash(l: List[int], synced: int): List[int] =
    if (synced < l.length()) l.replaceAt(l.length() - 1, TORN) else l

  pure def maxCount(counted: int, later: int): int = if (counted < later) later else counted

  val count = render(s.taken).length()

  val heard = count > 0

  val settleReady = all {
    s.out == Present(renderedLines),
    s.file == withoutTornTail(s.file),
    s.ending != -1,
    s.ending == renderedLines.length(),
  }

  pure val masks = 0.to(ipow(2, REGIONS) - 1)

  action init = all {
    nondet m = masks.oneOf()
    initWith(m)
  }

  action initPart(part) = all {
    nondet m = masks.filter(mask => mask % 4 == part).oneOf()
    initWith(m)
  }

  action initPart0 = initPart(0)
  action initPart1 = initPart(1)
  action initPart2 = initPart(2)
  action initPart3 = initPart(3)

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

  action record = all {
    s.phase == RUNNING,
    s.ending == -1,
    cursor < REGIONS,
    cursor == withoutTornTail(s.file).length(),
    s.file == withoutTornTail(s.file),
    s' = s
      .with("taken", s.taken.append(truth.nth(cursor)))
      .with("file", s.file.append(truth.nth(cursor)))
      .with("synced", s.file.length() + 1)
      .with("durable", maxCount(s.durable, s.file.length() + 1))
      .with("asr", s.asr + 1),
  }

  action write = all {
    s.phase == RUNNING,
    s.ending == -1,
    cursor < REGIONS,
    cursor == withoutTornTail(s.file).length(),
    s.file == withoutTornTail(s.file),
    s' = s
      .with("taken", s.taken.append(truth.nth(cursor)))
      .with("file", s.file.append(truth.nth(cursor)))
      .with("asr", s.asr + 1),
  }

  action replay = all {
    s.phase == RUNNING,
    cursor < withoutTornTail(s.file).length(),
    s.file.nth(cursor) == truth.nth(cursor),
    s' = s
      .with("taken", s.taken.append(s.file.nth(cursor)))
      .with("replayed", s.replayed + 1),
  }

  action refuseReplay = all {
    s.phase == RUNNING,
    cursor < withoutTornTail(s.file).length(),
    s.file.nth(cursor) != truth.nth(cursor),
    s' = s.with("phase", IDLE),
  }

  action end = all {
    s.phase == RUNNING,
    s.ending == -1,
    cursor == REGIONS,
    heard,
    s' = s
      .with("ending", count)
      .with("synced", s.file.length())
      .with("durable", maxCount(s.durable, s.file.length())),
  }

  action refuseEnd = all {
    s.phase == RUNNING,
    s.ending != -1,
    cursor == REGIONS,
    heard,
    s.ending != count,
    s' = s.with("phase", IDLE),
  }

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

  action publish = all {
    s.phase == RUNNING,
    s.ending != -1,
    cursor == REGIONS,
    s.ending == renderedLines.length(),
    s.out == Absent,
    heard,
    s' = s
      .with("out", Present(renderedLines))
      .with("published", true)
      .with("phase", IDLE),
  }

  action probe = all {
    s.phase == IDLE,
    s.identityOk,
    s.out != Absent,
    s' = s
      .with("phase", SETTLING)
      .with("taken", List())
      .with("opened", withoutTornTail(s.file).length())
      .with("replayed", 0)
      .with("asr", 0),
  }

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

  action refuseOutput = all {
    s.phase != IDLE,
    s.out != Absent,
    not(settleReady),
    s' = s.with("phase", IDLE),
  }

  action foreignFile = all {
    s.phase == RUNNING,
    s.out == Absent,
    s' = s
      .with("out", Present(List(FOREIGN)))
      .with("foreign", true)
      .with("published", false),
  }

  action editOutput = all {
    s.phase == IDLE,
    not(s.foreign),
    s.out == Present(renderedLines),
    s' = s.with("out", Present(List(EDITED))).with("published", false),
  }

  action crashComplete = all {
    s.phase == RUNNING,
    s' = s
      .with("phase", IDLE)
      .with("synced", s.file.length())
      .with("durable", maxCount(s.durable, s.file.length())),
  }

  action crashTorn = all {
    s.phase == RUNNING,
    s' = s
      .with("file", afterCrash(s.file, s.synced))
      .with("phase", IDLE),
  }

  action reopen = all {
    s.phase == IDLE,
    s.identityOk,
    s.out == Absent,
    s' = s
      .with("file", withoutTornTail(s.file))
      .with("synced", withoutTornTail(s.file).length())
      .with("durable", maxCount(s.durable, withoutTornTail(s.file).length()))
      .with("opened", withoutTornTail(s.file).length())
      .with("taken", List())
      .with("replayed", 0)
      .with("asr", 0)
      .with("phase", RUNNING),
  }

  action changeIdentity = all {
    s.phase == IDLE,
    s.identityOk,
    s.file != List(),
    s' = s.with("identityOk", false).with("damaged", true),
  }

  action refuseIdentity = all {
    s.phase == IDLE,
    not(s.identityOk),
    s' = s,
  }

  action tamperStale(k) = all {
    s.phase == IDLE,
    k < withoutTornTail(s.file).length(),
    s' = s.with("file", s.file.replaceAt(k, STALE)).with("damaged", true),
  }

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

  action endingSettleStart = all {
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

  action damagedInit = any {
    staleStart,
    endingStart,
    endingSettleStart,
    foreignStart,
    foreignSettleStart,
  }

  val recordsAreTheDetectedPrefix = all {
    withoutTornTail(s.file).length() <= REGIONS,
    not(s.damaged) implies withoutTornTail(s.file) == truth.slice(0, withoutTornTail(s.file).length()),
    s.phase == RUNNING implies s.file == withoutTornTail(s.file),
  }

  val replayIsTheCommittedPrefix = all {
    s.opened <= withoutTornTail(s.file).length(),
    s.replayed == if (cursor < s.opened) cursor else s.opened,
  }

  val takenIsTheReferencePrefix = all {
    cursor <= REGIONS,
    s.taken == truth.slice(0, cursor),
  }

  val theAsrRunsOncePerRegion = s.asr == cursor - s.replayed

  val durableRecordsAreNeverLost = s.durable <= withoutTornTail(s.file).length()

  val theEndingCountsTheLines =
    s.damaged or s.ending == -1 or s.ending == referenceLines.length()

  val theTranscriptIsTheRunsOwn = all {
    s.published implies s.out == Present(referenceLines),
    s.published implies referenceLines != List(),
  }

  val anExistingFileSurvives = s.foreign implies s.out == Present(List(FOREIGN))

  val aRunStartsWithoutAnOutput = s.phase != RUNNING or s.out == Absent or s.foreign

  val aDamagedJournalIsRefused = s.damaged implies not(s.published)

  val aForeignHeaderIsNeverRead =
    s.identityOk or all {
      s.phase != RUNNING,
      s.opened == 0,
      s.taken == List(),
      s.replayed == 0,
      s.asr == 0,
      not(s.published),
    }

  val noSpeechDiscardsOnlyAFinishedBlankRun = all {
    not(s.discardedEarly),
    not(s.discardedWithSpeech),
  }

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

  val damagedInv = all {
    inv,
    takenIsTheReferencePrefix,
    aDamagedJournalIsRefused,
    aForeignHeaderIsNeverRead,
  }

  run aFinishedRunPublishesItsLinesTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(publish)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.ending == 2 and count == 2)
    .expect(s.out == Present(List(TEXT, TEXT)) and s.published and s.asr == 3 and s.replayed == 0)
    .expect(s.phase == IDLE and not(s.discardedEarly) and not(s.discardedWithSpeech))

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

  run aForeignFileBeforeTheFirstRecordIsKeptTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(foreignFile)
    .then(refuseOutput)
    .expect(s.out == Present(List(FOREIGN)) and s.foreign and not(s.published) and s.phase == IDLE)
    .expect(s.file == List() and s.ending == -1)

  run aForeignFileDuringTheRunIsKeptTest = initWith(maskOf(TEXT, BLANK, TEXT))
    .then(record)
    .then(record)
    .then(record)
    .then(end)
    .then(foreignFile)
    .then(refuseOutput)
    .expect(s.out == Present(List(FOREIGN)) and s.foreign and not(s.published) and s.phase == IDLE)
    .expect(s.file == List(TEXT, BLANK, TEXT) and s.ending == 2)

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
