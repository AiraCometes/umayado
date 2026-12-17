module diarization {
  pure val REGIONS = 3

  pure val NO_KEY = 0
  pure val PLAIN = 1
  pure val SPEAKERS = 2

  pure val UNKNOWN = 0

  type Event = Turn({ region: int, speaker: int }) | Text(int)

  type State = {
    // Who really says each region.
    people: List[int],
    // Whether a turn settles only after the region it belongs to is saved.
    late: bool,
    // Whether the model numbers the two people the other way round.
    swapped: bool,
    running: bool,
    mode: int,
    key: int,
    file: List[Event],
    cursor: int,
    opened: int,
    synced: int,
    durable: int,
    asr: int,
    published: bool,
    out: List[int],
  }

  var s: State

  pure def numbered(person: int, swapped: bool): int = if (swapped) 1 - person else person

  pure def eventsOf(people: List[int], late: bool, swapped: bool, mode: int): List[Event] =
    range(0, REGIONS).foldl(List(), (events, i) => {
      val turn = Turn({ region: i, speaker: numbered(people.nth(i), swapped) })
      if (mode != SPEAKERS) events.append(Text(i))
      else if (late) events.append(Text(i)).append(turn)
      else events.append(turn).append(Text(i))
    })

  pure def isText(event: Event): bool = match event {
    | Text(_) => true
    | Turn(_) => false
  }

  pure def speakerIn(events: List[Event], region: int): int =
    events.foldl(-1, (found, event) => match event {
      | Turn(turn) => if (turn.region == region) turn.speaker else found
      | Text(_) => found
    })

  pure def position(named: List[int], speaker: int): int =
    if (named.length() > 0 and named.nth(0) == speaker) 1
    else if (named.length() > 1 and named.nth(1) == speaker) 2
    else named.length() + 1

  // One number a region, where UNKNOWN is a line that names nobody.
  pure def render(events: List[Event]): List[int] =
    events.foldl({ named: List(), lines: List() }, (made, event) => match event {
      | Turn(_) => made
      | Text(region) => {
        val speaker = speakerIn(events, region)
        val number = position(made.named, speaker)
        if (speaker == -1) made.with("lines", made.lines.append(UNKNOWN))
        else {
          named: if (number > made.named.length()) made.named.append(speaker) else made.named,
          lines: made.lines.append(number),
        }
      }
    }).lines

  // Written from the people themselves, without the events or the numbering.
  pure def reference(people: List[int], mode: int): List[int] =
    range(0, REGIONS).foldl(List(), (lines, i) =>
      lines.append(
        if (mode != SPEAKERS) UNKNOWN
        else if (people.nth(i) == people.nth(0)) 1
        else 2
      ))

  pure def texts(events: List[Event]): int = events.select(event => isText(event)).length()

  pure def larger(a: int, b: int): int = if (a < b) b else a

  val events = eventsOf(s.people, s.late, s.swapped, s.mode)

  action initWith(people: List[int], late: bool, swapped: bool): bool = s' = {
    people: people,
    late: late,
    swapped: swapped,
    running: false,
    mode: PLAIN,
    key: NO_KEY,
    file: List(),
    cursor: 0,
    opened: 0,
    synced: 0,
    durable: 0,
    asr: 0,
    published: false,
    out: List(),
  }

  action init = {
    nondet a = Set(0, 1).oneOf()
    nondet b = Set(0, 1).oneOf()
    nondet c = Set(0, 1).oneOf()
    nondet late = Set(true, false).oneOf()
    nondet swapped = Set(true, false).oneOf()
    initWith(List(a, b, c), late, swapped)
  }

  // The library is free to number the people differently in another run.
  action renumber = all {
    not(s.running),
    s' = s.with("swapped", not(s.swapped)),
  }

  action open(mode: int): bool = all {
    not(s.running),
    not(s.published),
    s.key == NO_KEY or s.key == mode,
    s' = s
      .with("running", true)
      .with("mode", mode)
      .with("key", mode)
      .with("cursor", 0)
      .with("opened", s.file.length())
      .with("synced", s.file.length())
      .with("durable", larger(s.durable, s.file.length()))
      .with("asr", 0),
  }

  action replay = all {
    s.running,
    s.cursor < s.file.length(),
    s.cursor < events.length(),
    s.file.nth(s.cursor) == events.nth(s.cursor),
    s' = s.with("cursor", s.cursor + 1),
  }

  action refuse = all {
    s.running,
    s.cursor < s.file.length(),
    s.cursor < events.length(),
    s.file.nth(s.cursor) != events.nth(s.cursor),
    s' = s.with("running", false),
  }

  action write = all {
    s.running,
    s.cursor == s.file.length(),
    s.cursor < events.length(),
    val event = events.nth(s.cursor)
    val written = s.file.length() + 1
    val synced = if (isText(event)) written else s.synced
    s' = s
      .with("cursor", s.cursor + 1)
      .with("file", s.file.append(event))
      .with("synced", synced)
      .with("durable", larger(s.durable, synced))
      .with("asr", s.asr + if (isText(event)) 1 else 0),
  }

  // What was not synced is kept whole or torn, and a torn frame is cut.
  action crash(kept: int): bool = all {
    s.running,
    s.synced <= kept,
    kept <= s.file.length(),
    s' = s.with("running", false).with("file", s.file.slice(0, kept)),
  }

  action publish = all {
    s.running,
    s.cursor == events.length(),
    s' = s
      .with("running", false)
      .with("published", true)
      .with("out", render(s.file)),
  }

  action step = {
    nondet mode = Set(PLAIN, SPEAKERS).oneOf()
    nondet kept = 0.to(2 * REGIONS).oneOf()
    any {
      renumber,
      open(mode),
      replay,
      refuse,
      write,
      crash(kept),
      publish,
    }
  }

  val aJournalHoldsOneNumberingOfOneKey = Set(true, false).exists(swapped =>
    s.file == eventsOf(s.people, s.late, swapped, s.key).slice(0, s.file.length()))

  val theTranscriptNamesTheSamePeople =
    s.published implies s.out == reference(s.people, s.key)

  val theAsrRunsOnlyForUnsavedRegions =
    s.running implies
      s.asr + texts(s.file.slice(0, if (s.cursor < s.opened) s.cursor else s.opened))
        == texts(s.file.slice(0, s.cursor))

  val durableEventsAreNeverLost = s.durable <= s.file.length()

  val inv = and {
    aJournalHoldsOneNumberingOfOneKey,
    theTranscriptNamesTheSamePeople,
    theAsrRunsOnlyForUnsavedRegions,
    durableEventsAreNeverLost,
  }

  action writeAll = write.then(write).then(write).then(write).then(write).then(write)

  run numbersFollowTheTranscriptTest =
    initWith(List(1, 0, 1), false, false)
      .then(open(SPEAKERS)).then(writeAll).then(publish)
      .expect(s.out == List(1, 2, 1))

  run turnsThatSettleLateStillNameTheirRegionTest =
    initWith(List(0, 1, 1), true, true)
      .then(open(SPEAKERS)).then(write)
      .expect(s.file == List(Text(0)) and render(s.file) == List(UNKNOWN))
      .then(write).then(write).then(write).then(write).then(write).then(publish)
      .expect(s.out == List(1, 2, 2))

  run aCrashKeepsTheRegionAndLosesOnlyTheUnsyncedTurnTest =
    initWith(List(0, 1, 0), false, false)
      .then(open(SPEAKERS)).then(write).then(write).then(write)
      .expect(s.synced == 2 and s.asr == 1)
      .then(crash(2))
      .then(open(SPEAKERS)).then(replay).then(replay)
      .expect(s.asr == 0)
      .then(write).then(write).then(write).then(write).then(publish)
      .expect(s.out == List(1, 2, 1) and s.asr == 2)

  run anotherNumberingIsRefusedAndTheFirstContinuesTest =
    initWith(List(0, 1, 0), false, false)
      .then(open(SPEAKERS)).then(write).then(write).then(crash(2))
      .then(renumber)
      .then(open(SPEAKERS)).then(refuse)
      .expect(s.file.length() == 2 and not(s.published))
      .then(renumber)
      .then(open(SPEAKERS)).then(replay).then(replay)
      .then(write).then(write).then(write).then(write).then(publish)
      .expect(s.out == List(1, 2, 1))

  run anotherNumberingFromTheStartGivesTheSameTranscriptTest =
    initWith(List(0, 1, 1), true, true)
      .then(open(SPEAKERS)).then(crash(0))
      .then(renumber)
      .then(open(SPEAKERS)).then(writeAll).then(publish)
      .expect(s.out == List(1, 2, 2))

  run aPlainJournalIsNotContinuedWithSpeakersTest =
    initWith(List(0, 1, 0), false, false)
      .then(open(PLAIN)).then(write).then(crash(1))
      .then(open(SPEAKERS))
      .fail()
}
