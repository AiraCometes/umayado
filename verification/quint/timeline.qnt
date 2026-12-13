/// The lost and delayed audio handling of `Timeline` in `src/timeline.rs`, as
/// a state machine small enough to explore every event sequence up to a step
/// bound.
///
/// What is modelled:
///
/// - `Clock.next`, `Clock.lost` and `Timeline::note_lost`'s guard
///   `Clock::starts_lost_stretch`, which is what keeps one stretch of losses
///   from being reported twice.
/// - `Timeline::arrive`'s gap: the hole a packet's timestamp leaves, whether
///   it is paid with silence, and the one that is too long to be anything but
///   a corrupt timestamp.
/// - `Damage`, `Timeline::silence_owed`, `Timeline::held` and
///   `Timeline::produced`, and `Timeline::drain` paying them out.
/// - `Step::End` and `Step::Truncated` reporting a cut-short stream.
///
/// One model tick represents 30 seconds (30,000 samples at 1 kHz).
/// This preserves the 60-second cutoff and excludes sub-10 ms rounding.
/// Only ordered timestamps, a fixed rate, zero origin and Room::Guessed
/// are modeled. Each drain represents all chunks of the same kind.
module timeline {
  /// The room the output gives a hole, in ticks. `longest_hole` is 60 000
  /// samples at 1 kHz, and a longer hole is a corrupt timestamp that is
  /// counted and paid by nothing.
  pure val WINDOW = 2

  /// The furthest any packet's timestamp reaches, in ticks, so that a hole can
  /// be absent, paid, or longer than the window.
  pure val HORIZON = 5

  /// The frames a packet carries.
  pure val LENGTH = 2

  /// The tick the track's first sample sits at, `Origin::at`.
  pure val ORIGIN = 0

  /// `Clock.next`: the tick the next packet is expected at, or -1 while no
  /// packet has set it.
  var clock: int

  /// The tick the first output frame sits at: the tick of the first packet
  /// that arrived, or `ORIGIN` when packets were lost before it. The output
  /// clock and the file clock stay this far apart for the whole stream.
  var base: int

  /// `Clock.lost`: a packet has gone missing since the last good one.
  var lost: bool

  /// How many lost stretches a packet has closed. Every stretch that was
  /// reported is either one of these or the one still open.
  var closed: int

  /// `Damage.count`.
  var count: int

  /// `Damage.first_at`: the output frame the first lost stretch starts at, or
  /// -1 while the stream has lost nothing.
  var firstAt: int

  /// `Timeline.silence_owed`, in frames.
  var owed: int

  /// `Timeline.held.len()`, in frames.
  var held: int

  /// `Timeline.produced`, in frames.
  var produced: int

  /// The ticks a corrupt timestamp jumped over. They are counted, paid by
  /// nothing, and the clock starts again at the packet that carried them.
  var skipped: int

  /// `Timeline.ended`.
  var ended: bool

  action init = all {
    clock' = -1,
    base' = -1,
    lost' = false,
    closed' = 0,
    count' = 0,
    firstAt' = -1,
    owed' = 0,
    held' = 0,
    produced' = 0,
    skipped' = 0,
    ended' = false,
  }

  /// The tick the clock is at when a packet arrives. A packet that comes after
  /// losses is measured from where the file says its audio starts, because
  /// that is the only place the lost audio can begin.
  pure def anchor(lost: bool, clock: int): int =
    if (clock == -1 and lost) ORIGIN else clock

  /// The hole a packet at `pts` leaves: how far past the clock it starts.
  pure def jump(pts: int, anchored: int): int =
    if (anchored == -1) 0 else if (pts > anchored) pts - anchored else 0

  /// A decoded packet: `Timeline::arrive` paid the hole the timestamp left,
  /// then `Clock::decoded` moved the clock to the packet's end and cleared
  /// `lost`.
  action packet(pts, len) = all {
    not(ended),
    // Packets arrive in file order. A packet behind the clock is the case
    // `a_packet_that_starts_early_has_no_gap` covers in Rust.
    clock == -1 or pts >= clock,
    val anchored = anchor(lost, clock)
    val hole = jump(pts, anchored)
    val corrupt = hole > WINDOW
    val pays = hole > 0 and not(corrupt)
    // `note_lost` reports only when no stretch is open, which is what keeps a
    // stretch of losses to one report of damage.
    val reports = (pays or corrupt) and not(lost)
    all {
      clock' = pts + len,
      base' = if (base == -1) (if (clock == -1 and lost) ORIGIN else pts) else base,
      lost' = false,
      // The packet ends the stretch that was open, and the hole it pays is a
      // stretch the packet itself ends: audio follows both.
      closed' = if (lost or reports) closed + 1 else closed,
      count' = if (reports) count + 1 else count,
      firstAt' = if (reports and count == 0) produced else firstAt,
      owed' = if (pays) owed + hole else owed,
      skipped' = if (corrupt) skipped + hole else skipped,
      held' = held + len,
      produced' = produced,
      ended' = ended,
    }
  }

  /// A packet the decoder could not use, `Step::Lost`. It reports damage and
  /// nothing else: its time is paid when a packet after it arrives, from the
  /// hole that packet leaves.
  action loss = all {
    not(ended),
    lost' = true,
    count' = if (lost) count else count + 1,
    firstAt' = if (not(lost) and count == 0) produced else firstAt,
    clock' = clock,
    base' = base,
    closed' = closed,
    owed' = owed,
    held' = held,
    produced' = produced,
    skipped' = skipped,
    ended' = ended,
  }

  /// A reader that walks the clock with no audio, `Step::Resume`. It pays the
  /// hole it leaves and clears `lost` like a packet, but carries no frames.
  action resume(pts) = all {
    not(ended),
    clock == -1 or pts >= clock,
    val anchored = anchor(lost, clock)
    val hole = jump(pts, anchored)
    val corrupt = hole > WINDOW
    val pays = hole > 0 and not(corrupt)
    val reports = (pays or corrupt) and not(lost)
    all {
      clock' = pts,
      base' = if (base == -1) (if (clock == -1 and lost) ORIGIN else pts) else base,
      lost' = false,
      closed' = if (lost or reports) closed + 1 else closed,
      count' = if (reports) count + 1 else count,
      firstAt' = if (reports and count == 0) produced else firstAt,
      owed' = if (pays) owed + hole else owed,
      skipped' = if (corrupt) skipped + hole else skipped,
      held' = held,
      produced' = produced,
      ended' = ended,
    }
  }

  /// The stream ends. `cut` is what `cut_short` decides: an exact length the
  /// stream fell short of, or a decoder that failed or truncated the file. The
  /// report it adds is the same one `Step::Lost` adds, so an end right after a
  /// stretch of losses does not report that stretch twice.
  action finish(cut) = all {
    not(ended),
    ended' = true,
    lost' = if (cut) true else lost,
    count' = if (cut and not(lost)) count + 1 else count,
    firstAt' = if (cut and not(lost) and count == 0) produced else firstAt,
    clock' = clock,
    base' = base,
    closed' = closed,
    owed' = owed,
    held' = held,
    produced' = produced,
    skipped' = skipped,
  }

  /// `Timeline::drain` paying the silence owed, until it is all out. The
  /// reader calls `drain` in a loop after every step, so this is the loop run
  /// to completion; the rate-sized pieces it hands over are what
  /// `owed_silence_is_given_out_in_pieces_and_never_dropped` covers in Rust.
  action drainSilence = all {
    owed > 0,
    owed' = 0,
    produced' = produced + owed,
    ended' = ended,
    clock' = clock,
    base' = base,
    lost' = lost,
    closed' = closed,
    count' = count,
    firstAt' = firstAt,
    held' = held,
    skipped' = skipped,
  }

  /// `Timeline::drain` handing over the audio it held, which it does only
  /// after the silence owed before it has gone out.
  action drainHeld = all {
    owed == 0 and held > 0,
    held' = 0,
    produced' = produced + held,
    ended' = ended,
    clock' = clock,
    base' = base,
    lost' = lost,
    closed' = closed,
    count' = count,
    firstAt' = firstAt,
    owed' = owed,
    skipped' = skipped,
  }

  action step = {
    nondet pts = 0.to(HORIZON).oneOf()
    any {
      packet(pts, LENGTH),
      resume(pts),
      loss,
      drainSilence,
      drainHeld,
      finish(true),
      finish(false),
    }
  }

  // Traces that name a concrete event sequence and the state it must end in.
  //
  // `quint verify` explores every reachable state; these runs say which
  // sequences the numbers in the README came from, so that the Rust side can
  // replay each one as `Step` values and compare.

  /// Three packets lost in a row are one stretch, reported once, at frame 0.
  run aStretchOfLossesIsReportedOnceTest = init
    .then(loss)
    .then(loss)
    .then(loss)
    .expect(count == 1 and closed == 0 and firstAt == 0 and lost)
    .expect(clock == -1 and owed == 0 and held == 0 and produced == 0)

  /// A stream that ends right after a lost packet reports that stretch once:
  /// the end's report is the loss's report, not a second one.
  run anEndAfterALostTailAddsNoReportTest = init
    .then(packet(0, LENGTH))
    .then(drainHeld)
    .then(loss)
    .then(finish(true))
    .expect(count == 1 and firstAt == LENGTH and ended and lost)

  /// A hole is paid once, and a second stretch after it is reported again: the
  /// packet that ended the first stretch gave the clock back.
  run aHoleIsPaidOnceAndTheNextStretchIsReportedTest = init
    .then(loss)
    .then(packet(2, LENGTH))
    .then(drainSilence)
    .then(drainHeld)
    .then(loss)
    .then(packet(4, LENGTH))
    .then(drainHeld)
    .expect(count == 2 and closed == 2 and firstAt == 0)
    .expect(clock == 6 and produced == 6 and owed == 0 and skipped == 0)

  /// A hole longer than the window is a corrupt timestamp: it is reported,
  /// paid by nothing, and the clock starts again at the packet that carried
  /// it, so the packet after it has no hole of its own.
  run aCorruptTimestampPaysNothingAndTheClockResyncsTest = init
    .then(packet(0, LENGTH))
    .then(drainHeld)
    .then(packet(5, LENGTH))
    .then(drainHeld)
    .then(packet(7, LENGTH))
    .then(drainHeld)
    .expect(count == 1 and firstAt == 2 and skipped == 3)
    .expect(clock == 9 and produced == 6 and held == 0 and base == 0)

  /// A reader that walks the clock with no audio ends the stretch and leaves
  /// the next loss free to be reported on its own.
  run aResumeEndsTheStretchTest = init
    .then(packet(0, LENGTH))
    .then(drainHeld)
    .then(resume(5))
    .then(loss)
    .expect(count == 2 and closed == 1 and skipped == 3 and clock == 5)
    .expect(firstAt == 2 and produced == 2 and lost)

  /// Every tick the file clock advanced over is one output frame, one frame
  /// still to be paid, one frame held, or one tick of a corrupt timestamp. A
  /// hole paid twice, or paid without the clock moving, breaks this.
  val clockAccounts =
    clock == -1 or (clock == base + produced + owed + held + skipped and base != -1)

  /// Every report of damage is either the stretch that is still open or one a
  /// later packet closed. One stretch counted twice breaks this.
  val reportIsOneStretch =
    count == closed + (if (lost) 1 else 0)

  /// A stretch of losses is never open without damage reported for it.
  val lostIsReported =
    lost implies count > 0

  /// Silence is never owed and a corrupt timestamp never skipped unless damage
  /// was reported, so the output never carries silence the app does not tell
  /// the user about.
  val silenceIsReported =
    (owed > 0 or skipped > 0) implies count > 0

  /// The damage marker sits at a frame that was already produced.
  val reportIsInsideTheStream =
    (firstAt == -1 and count == 0) or
    (firstAt >= 0 and count > 0 and firstAt <= produced)

  /// No clock and no debt exist before the first packet, however many packets
  /// were lost before it.
  val noClockBeforeAudio =
    clock == -1 implies (base == -1 and produced == 0 and owed == 0 and held == 0 and skipped == 0)

  val inv = all {
    clockAccounts,
    reportIsOneStretch,
    lostIsReported,
    silenceIsReported,
    reportIsInsideTheStream,
    noClockBeforeAudio,
  }
}
