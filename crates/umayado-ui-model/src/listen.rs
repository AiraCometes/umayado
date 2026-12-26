//! Playback decisions for listening to the recording from a transcript row.

use umayado_core::{RATE, SamplePos};

const SAMPLES_PER_MS: u64 = RATE as u64 / 1_000;

/// How far the skip buttons move playback, in seconds.
pub const EDIT_SKIP_SECONDS: u64 = 5;
/// How far the skip buttons move playback, in samples.
pub const EDIT_SKIP_SAMPLES: i64 = (EDIT_SKIP_SECONDS * RATE as u64) as i64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockOffset(pub i64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlayerTime(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lead {
    pub from_stopped: u64,
    pub while_playing: u64,
}

impl Lead {
    pub const MEASURED: Self = Self {
        from_stopped: 300 * SAMPLES_PER_MS,
        while_playing: 300 * SAMPLES_PER_MS,
    };
}

impl Default for Lead {
    fn default() -> Self {
        Self::MEASURED
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unplayable {
    Missing,
    Format,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transport {
    Closed,
    Unplayable(Unplayable),
    Stopped,
    Playing {
        anchor: Option<SamplePos>,
    },
    Paused {
        at: SamplePos,
        anchor: Option<SamplePos>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    PlayFrom(SamplePos),
    Toggle,
    Skip {
        delta_samples: i64,
        fallback: SamplePos,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observed {
    Opened,
    Unplayable(Unplayable),
    Ended,
    Offset(ClockOffset),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    Open,
    Seek(PlayerTime),
    Play,
    Pause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Deferred {
    target: SamplePos,
    lead: u64,
}

impl Deferred {
    fn start(self) -> SamplePos {
        self.target.before(self.lead)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerClock {
    pub time: PlayerTime,
    pub seeking: bool,
}

pub struct Listening {
    transport: Transport,
    offset: ClockOffset,
    lead: Lead,
    deferred: Option<Deferred>,
    seeking: Option<SamplePos>,
    furthest: PlayerTime,
}

impl Listening {
    #[must_use]
    pub fn new(lead: Lead) -> Self {
        Self {
            transport: Transport::Closed,
            offset: ClockOffset::default(),
            lead,
            deferred: None,
            seeking: None,
            furthest: PlayerTime(0),
        }
    }

    fn seek_to(&mut self, start: SamplePos) {
        self.seeking = Some(start);
        self.furthest = PlayerTime(0);
    }

    fn land(&mut self, clock: PlayerTime) -> SamplePos {
        self.seeking = None;
        self.furthest = self.furthest.max(clock);
        heard_pos(self.furthest, self.offset)
    }

    fn set_offset(&mut self, offset: ClockOffset) {
        let old = std::mem::replace(&mut self.offset, offset);
        let moved = |at| heard_pos(seek_time(at, 0, old), offset);
        self.seeking = self.seeking.map(moved);
        if let Transport::Paused { at, .. } = &mut self.transport {
            *at = moved(*at);
        }
    }

    #[must_use]
    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        matches!(self.transport, Transport::Playing { .. })
    }

    fn terminal(&self) -> bool {
        matches!(
            self.transport,
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_))
        )
    }

    fn current_position(&mut self, clock: PlayerClock) -> SamplePos {
        if let Some(deferred) = self.deferred {
            return deferred.start();
        }
        match self.seeking {
            Some(target) if clock.seeking => target,
            _ => self.land(clock.time),
        }
    }

    fn position(&self, clock: PlayerTime) -> SamplePos {
        if let Some(deferred) = self.deferred {
            return deferred.start();
        }
        if let Some(target) = self.seeking {
            return target;
        }
        heard_pos(clock.max(self.furthest), self.offset)
    }

    pub fn sync(&mut self, clock: PlayerClock) {
        if clock.seeking || self.deferred.is_some() {
            return;
        }
        let position = self.land(clock.time);
        if let Transport::Playing { anchor } = &mut self.transport
            && anchor.is_some_and(|anchor| position >= anchor)
        {
            *anchor = None;
        }
    }

    pub fn request(&mut self, intent: Intent, clock: PlayerClock) -> Vec<AudioCommand> {
        if self.terminal() {
            return Vec::new();
        }
        match intent {
            Intent::PlayFrom(target) => self.play_from(target),
            Intent::Toggle => self.toggle(clock),
            Intent::Skip {
                delta_samples,
                fallback,
            } => self.skip(delta_samples, fallback, clock),
        }
    }

    fn skip(
        &mut self,
        delta_samples: i64,
        fallback: SamplePos,
        clock: PlayerClock,
    ) -> Vec<AudioCommand> {
        match self.transport {
            Transport::Playing { .. } => {
                let current = self.current_position(clock);
                let target = shift_pos(current, delta_samples);
                if self.deferred.is_some() {
                    self.transport = Transport::Playing { anchor: None };
                    self.seeking = None;
                    self.deferred = Some(Deferred { target, lead: 0 });
                    Vec::new()
                } else {
                    self.transport = Transport::Playing { anchor: None };
                    self.seek_to(target);
                    vec![
                        AudioCommand::Seek(seek_time(target, 0, self.offset)),
                        AudioCommand::Play,
                    ]
                }
            }
            Transport::Paused { at, .. } => {
                let target = shift_pos(at, delta_samples);
                self.transport = Transport::Paused {
                    at: target,
                    anchor: None,
                };
                self.deferred = None;
                self.seeking = None;
                vec![AudioCommand::Seek(seek_time(target, 0, self.offset))]
            }
            Transport::Stopped => {
                let target = shift_pos(fallback, delta_samples);
                self.transport = Transport::Playing { anchor: None };
                self.deferred = None;
                self.seek_to(target);
                vec![
                    AudioCommand::Seek(seek_time(target, 0, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Transport::Closed | Transport::Unplayable(Unplayable::Missing) => {
                let target = shift_pos(fallback, delta_samples);
                self.transport = Transport::Playing { anchor: None };
                self.seeking = None;
                self.deferred = Some(Deferred { target, lead: 0 });
                vec![AudioCommand::Open]
            }
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_)) => Vec::new(),
        }
    }

    fn play_from(&mut self, target: SamplePos) -> Vec<AudioCommand> {
        match self.transport {
            Transport::Closed | Transport::Unplayable(Unplayable::Missing) => {
                self.transport = Transport::Playing {
                    anchor: Some(target),
                };
                self.seeking = None;
                self.deferred = Some(Deferred {
                    target,
                    lead: self.lead.from_stopped,
                });
                vec![AudioCommand::Open]
            }
            Transport::Stopped | Transport::Paused { .. } => {
                let lead = self.lead.from_stopped;
                let start = target.before(lead);
                self.transport = Transport::Playing {
                    anchor: Some(target),
                };
                self.deferred = None;
                self.seek_to(start);
                vec![
                    AudioCommand::Seek(seek_time(target, lead, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Transport::Playing { .. } => {
                if self.deferred.is_some() {
                    self.transport = Transport::Playing {
                        anchor: Some(target),
                    };
                    self.seeking = None;
                    self.deferred = Some(Deferred {
                        target,
                        lead: self.lead.from_stopped,
                    });
                    Vec::new()
                } else {
                    let lead = self.lead.while_playing;
                    let start = target.before(lead);
                    self.transport = Transport::Playing {
                        anchor: Some(target),
                    };
                    self.seek_to(start);
                    vec![
                        AudioCommand::Seek(seek_time(target, lead, self.offset)),
                        AudioCommand::Play,
                    ]
                }
            }
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_)) => Vec::new(),
        }
    }

    fn toggle(&mut self, clock: PlayerClock) -> Vec<AudioCommand> {
        match self.transport {
            Transport::Closed | Transport::Unplayable(Unplayable::Missing) => {
                self.transport = Transport::Playing { anchor: None };
                self.seeking = None;
                self.deferred = Some(Deferred {
                    target: SamplePos::ZERO,
                    lead: self.lead.from_stopped,
                });
                vec![AudioCommand::Open]
            }
            Transport::Stopped => {
                let lead = self.lead.from_stopped;
                self.transport = Transport::Playing { anchor: None };
                self.deferred = None;
                self.seek_to(SamplePos::ZERO.before(lead));
                vec![
                    AudioCommand::Seek(seek_time(SamplePos::ZERO, lead, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Transport::Paused { at, anchor } => {
                self.transport = Transport::Playing { anchor };
                self.deferred = None;
                self.seek_to(at);
                vec![
                    AudioCommand::Seek(seek_time(at, 0, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Transport::Playing { anchor } => {
                let at = self.current_position(clock);
                let anchor = anchor.filter(|anchor| at < *anchor);
                self.transport = Transport::Paused { at, anchor };
                self.deferred = None;
                self.seeking = None;
                vec![AudioCommand::Pause]
            }
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_)) => Vec::new(),
        }
    }

    pub fn observe(&mut self, observed: Observed) -> Vec<AudioCommand> {
        if self.terminal() {
            if let Observed::Offset(offset) = observed {
                self.set_offset(offset);
            }
            return Vec::new();
        }
        match observed {
            Observed::Offset(offset) => {
                self.set_offset(offset);
                Vec::new()
            }
            Observed::Unplayable(unplayable) => {
                self.transport = Transport::Unplayable(unplayable);
                self.deferred = None;
                self.seeking = None;
                Vec::new()
            }
            Observed::Opened => {
                let Some(deferred) = self.deferred.take() else {
                    return Vec::new();
                };
                if !matches!(self.transport, Transport::Playing { .. }) {
                    return Vec::new();
                }
                self.seek_to(deferred.start());
                vec![
                    AudioCommand::Seek(seek_time(deferred.target, deferred.lead, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Observed::Ended => {
                if matches!(
                    self.transport,
                    Transport::Playing { .. } | Transport::Paused { .. }
                ) {
                    self.transport = Transport::Stopped;
                    self.deferred = None;
                    self.seeking = None;
                }
                Vec::new()
            }
        }
    }

    #[must_use]
    pub fn heard_at(&self, clock: PlayerTime) -> Option<SamplePos> {
        match &self.transport {
            Transport::Playing { anchor } => {
                let position = self.position(clock);
                Some(anchor.map_or(position, |anchor| position.max(anchor)))
            }
            Transport::Paused { at, anchor } => {
                Some(anchor.map_or(*at, |anchor| (*at).max(anchor)))
            }
            Transport::Closed | Transport::Unplayable(_) | Transport::Stopped => None,
        }
    }
}

fn shift_pos(pos: SamplePos, delta: i64) -> SamplePos {
    if delta >= 0 {
        pos.after(delta as u64)
    } else {
        pos.before(delta.unsigned_abs())
    }
}

#[must_use]
pub fn seek_time(target: SamplePos, lead: u64, offset: ClockOffset) -> PlayerTime {
    let start = i128::from(target.index().saturating_sub(lead));
    let clock_samples = start - i128::from(offset.0);
    if clock_samples <= 0 {
        return PlayerTime(0);
    }
    let micros = (clock_samples * 1_000 + 8) / 16;
    PlayerTime(u64::try_from(micros).unwrap_or(u64::MAX))
}

#[must_use]
pub fn heard_pos(clock: PlayerTime, offset: ClockOffset) -> SamplePos {
    let samples = (u128::from(clock.0) * 16 + 500) / 1_000;
    let signed = i128::try_from(samples)
        .unwrap_or(i128::MAX)
        .saturating_add(i128::from(offset.0));
    if signed <= 0 {
        return SamplePos::ZERO;
    }
    SamplePos::new(u64::try_from(signed).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn pos(index: u64) -> SamplePos {
        SamplePos::new(index)
    }

    fn lead(from_stopped: u64, while_playing: u64) -> Lead {
        Lead {
            from_stopped,
            while_playing,
        }
    }

    fn off(samples: i64) -> ClockOffset {
        ClockOffset(samples)
    }

    fn clock_at(samples: u64) -> PlayerTime {
        PlayerTime(samples * 1_000 / 16)
    }

    fn settled(time: PlayerTime) -> PlayerClock {
        PlayerClock {
            time,
            seeking: false,
        }
    }

    fn seeking(time: PlayerTime) -> PlayerClock {
        PlayerClock {
            time,
            seeking: true,
        }
    }

    fn seek_of(commands: &[AudioCommand]) -> Option<PlayerTime> {
        commands.iter().find_map(|command| match command {
            AudioCommand::Seek(time) => Some(*time),
            _ => None,
        })
    }

    #[test]
    fn a_closed_listener_opens_and_starts_after_it_reports_opened() {
        let mut listening = Listening::new(Lead::MEASURED);
        assert_eq!(
            listening.request(Intent::PlayFrom(pos(80_000)), settled(PlayerTime(0))),
            vec![AudioCommand::Open]
        );
        assert!(listening.is_playing());
        assert_eq!(listening.heard_at(PlayerTime(0)), Some(pos(80_000)));
        assert_eq!(
            listening.observe(Observed::Opened),
            vec![
                AudioCommand::Seek(seek_time(pos(80_000), 4_800, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn toggling_from_stopped_starts_at_the_beginning() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let _ = listening.observe(Observed::Ended);
        assert_eq!(
            listening.request(Intent::Toggle, settled(PlayerTime(9_000_000))),
            vec![
                AudioCommand::Seek(seek_time(SamplePos::ZERO, 4_800, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn pausing_in_the_lead_in_keeps_the_anchor_and_resumes_from_the_real_position() {
        let mut listening = Listening::new(lead(1_000, 1_000));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let seek = seek_time(pos(20_000), 1_000, off(0));
        let clock = PlayerTime(seek.0 + 300 * 1_000 / 16);
        listening.sync(settled(clock));
        assert_eq!(listening.heard_at(clock), Some(pos(20_000)));
        assert_eq!(
            listening.request(Intent::Toggle, settled(clock)),
            vec![AudioCommand::Pause]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(19_300),
                anchor: Some(pos(20_000)),
            }
        );
        assert_eq!(
            listening.request(Intent::Toggle, settled(clock)),
            vec![
                AudioCommand::Seek(seek_time(pos(19_300), 0, off(0))),
                AudioCommand::Play,
            ]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Playing {
                anchor: Some(pos(20_000))
            }
        );
    }

    #[test]
    fn a_stale_clock_after_a_seek_pauses_at_the_new_target() {
        let mut listening = Listening::new(lead(0, 0));
        let old = PlayerTime(10_000 * 1_000 / 16);
        let _ = listening.request(Intent::PlayFrom(pos(10_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        listening.sync(settled(old));
        assert_eq!(
            listening.request(Intent::PlayFrom(pos(50_000)), settled(old)),
            vec![
                AudioCommand::Seek(seek_time(pos(50_000), 0, off(0))),
                AudioCommand::Play,
            ]
        );
        assert_eq!(
            listening.request(Intent::Toggle, seeking(old)),
            vec![AudioCommand::Pause]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(50_000),
                anchor: None,
            }
        );
    }

    #[test]
    fn a_second_row_while_opening_wins() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        assert_eq!(
            listening.request(Intent::PlayFrom(pos(64_000)), settled(PlayerTime(0))),
            Vec::new()
        );
        assert_eq!(
            listening.observe(Observed::Opened),
            vec![
                AudioCommand::Seek(seek_time(pos(64_000), 4_800, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn a_pause_while_opening_keeps_it_silent_when_it_opens() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        assert_eq!(
            listening.request(Intent::Toggle, settled(PlayerTime(0))),
            vec![AudioCommand::Pause]
        );
        assert_eq!(listening.observe(Observed::Opened), Vec::new());
        assert!(!listening.is_playing());
    }

    #[test]
    fn format_and_failure_stay_terminal() {
        for reason in [
            Unplayable::Format,
            Unplayable::Failed(String::from("cannot decode")),
        ] {
            let mut listening = Listening::new(Lead::MEASURED);
            assert_eq!(
                listening.observe(Observed::Unplayable(reason.clone())),
                Vec::new()
            );
            for intent in [
                Intent::PlayFrom(pos(1_000)),
                Intent::Toggle,
                Intent::Skip {
                    delta_samples: EDIT_SKIP_SAMPLES,
                    fallback: pos(1_000),
                },
            ] {
                assert_eq!(
                    listening.request(intent, settled(PlayerTime(5_000))),
                    Vec::new()
                );
            }
            for observed in [
                Observed::Opened,
                Observed::Ended,
                Observed::Unplayable(Unplayable::Missing),
                Observed::Offset(off(99)),
            ] {
                assert_eq!(listening.observe(observed), Vec::new());
            }
            assert_eq!(listening.transport(), &Transport::Unplayable(reason));
        }
    }

    #[test]
    fn a_missing_recording_is_checked_again_on_the_next_press() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.observe(Observed::Unplayable(Unplayable::Missing));
        assert_eq!(
            listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0))),
            vec![AudioCommand::Open]
        );
        assert_eq!(
            listening.observe(Observed::Unplayable(Unplayable::Missing)),
            Vec::new()
        );
        assert_eq!(
            listening.request(Intent::Toggle, settled(PlayerTime(0))),
            vec![AudioCommand::Open]
        );
    }

    #[test]
    fn ended_stops_and_toggle_restarts_from_zero() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        assert_eq!(listening.observe(Observed::Ended), Vec::new());
        assert_eq!(listening.transport(), &Transport::Stopped);
        assert_eq!(listening.heard_at(PlayerTime(0)), None);
        assert_eq!(
            listening.request(Intent::Toggle, settled(PlayerTime(0))),
            vec![
                AudioCommand::Seek(seek_time(SamplePos::ZERO, 4_800, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn a_pause_pressed_as_the_recording_ends_stays_silent_and_then_restarts() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let end = clock_at(80_000);
        listening.sync(settled(end));
        assert_eq!(
            listening.request(Intent::Toggle, settled(end)),
            vec![AudioCommand::Pause]
        );
        assert_eq!(listening.observe(Observed::Ended), Vec::new());
        assert_eq!(listening.transport(), &Transport::Stopped);
        assert_eq!(
            listening.request(Intent::Toggle, settled(end)),
            vec![AudioCommand::Seek(PlayerTime(0)), AudioCommand::Play]
        );
    }

    #[test]
    fn a_pause_before_the_next_poll_uses_the_clock_of_a_landed_seek() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let _ = listening.request(Intent::Toggle, settled(clock_at(20_000)));
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(20_000),
                anchor: None,
            }
        );
    }

    #[test]
    fn a_round_trip_lands_on_the_target() {
        for offset in [off(-1_000), off(0), off(737)] {
            for target in [0, 1, 100, 16_000, 1_000_000] {
                let clock = seek_time(pos(target), 0, offset);
                let heard = heard_pos(clock, offset);
                let shifted = i128::from(target) - i128::from(offset.0);
                if shifted >= 0 {
                    assert!(
                        i128::from(heard.index()).abs_diff(i128::from(target)) <= 1,
                        "target={target} offset={offset:?} clock={clock:?} heard={heard:?}"
                    );
                } else {
                    assert_eq!(clock, PlayerTime(0));
                }
            }
        }
    }

    fn sample_pos() -> impl Strategy<Value = SamplePos> {
        (0_u64..2_000_000).prop_map(pos)
    }

    fn skip_delta_strategy() -> impl Strategy<Value = i64> {
        prop_oneof![
            (-EDIT_SKIP_SAMPLES..=EDIT_SKIP_SAMPLES),
            Just(0),
            Just(i64::MIN),
            Just(i64::MAX),
        ]
    }

    fn offset_strategy() -> impl Strategy<Value = ClockOffset> {
        (-4_000_i64..=4_000).prop_map(off)
    }

    fn lead_strategy() -> impl Strategy<Value = Lead> {
        (0_u64..20_000, 0_u64..20_000).prop_map(|(a, b)| lead(a, b))
    }

    fn clock_strategy() -> impl Strategy<Value = PlayerTime> {
        (0_u64..40_000_000).prop_map(PlayerTime)
    }

    fn unplayable_strategy() -> impl Strategy<Value = Unplayable> {
        prop_oneof![
            Just(Unplayable::Missing),
            Just(Unplayable::Format),
            Just(Unplayable::Failed(String::from("failed"))),
        ]
    }

    fn observed_strategy() -> impl Strategy<Value = Observed> {
        prop_oneof![
            Just(Observed::Opened),
            unplayable_strategy().prop_map(Observed::Unplayable),
            Just(Observed::Ended),
            offset_strategy().prop_map(Observed::Offset),
        ]
    }

    fn intent_strategy() -> impl Strategy<Value = Intent> {
        prop_oneof![
            sample_pos().prop_map(Intent::PlayFrom),
            Just(Intent::Toggle),
        ]
    }

    fn player_clock_strategy() -> impl Strategy<Value = PlayerClock> {
        (clock_strategy(), any::<bool>()).prop_map(|(time, seeking)| PlayerClock { time, seeking })
    }

    #[derive(Clone, Debug)]
    enum Op {
        Request(Intent, PlayerClock),
        Observe(Observed),
        Sync(PlayerClock),
    }

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            (intent_strategy(), player_clock_strategy())
                .prop_map(|(intent, clock)| Op::Request(intent, clock)),
            observed_strategy().prop_map(Op::Observe),
            player_clock_strategy().prop_map(Op::Sync),
        ]
    }

    fn is_terminal(listening: &Listening) -> bool {
        matches!(
            listening.transport(),
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_))
        )
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn a_round_trip_stays_within_one_sample(
            target in 0_u64..2_000_000_000,
            offset in -20_000_i64..=20_000,
        ) {
            let offset = ClockOffset(offset);
            let clock = seek_time(pos(target), 0, offset);
            let shifted = i128::from(target) - i128::from(offset.0);
            if shifted >= 0 {
                let heard = heard_pos(clock, offset);
                prop_assert!(i128::from(heard.index()).abs_diff(i128::from(target)) <= 1);
            } else {
                prop_assert_eq!(clock, PlayerTime(0));
            }
        }

        #[test]
        fn arbitrary_sequences_keep_the_playback_properties(
            lead in lead_strategy(),
            offset in offset_strategy(),
            ops in proptest::collection::vec(op_strategy(), 0..40),
        ) {
            let mut listening = Listening::new(lead);
            let _ = listening.observe(Observed::Offset(offset));
            let mut expected_play: Option<(SamplePos, u64)> = None;
            for op in ops {
                let was_terminal = is_terminal(&listening);
                let was_paused = matches!(listening.transport(), Transport::Paused { .. });
                let mut requested_from: Option<(SamplePos, u64)> = None;
                let commands = match op {
                    Op::Request(intent, clock) => {
                        if let Intent::PlayFrom(target) = intent {
                            let used_lead = match listening.transport() {
                                Transport::Playing { .. } if listening.deferred.is_none() => {
                                    lead.while_playing
                                }
                                _ => lead.from_stopped,
                            };
                            requested_from = Some((target, used_lead));
                            expected_play = Some((target, used_lead));
                        }
                        let commands = listening.request(intent, clock);
                        if was_terminal {
                            prop_assert!(commands.is_empty());
                        }
                        if was_paused && intent == Intent::Toggle {
                            prop_assert_eq!(commands.len(), 2);
                            prop_assert!(matches!(commands[0], AudioCommand::Seek(_)));
                            prop_assert_eq!(commands[1], AudioCommand::Play);
                        }
                        commands
                    }
                    Op::Observe(observed) => {
                        let commands = listening.observe(observed);
                        if was_terminal {
                            prop_assert!(commands.is_empty());
                        }
                        commands
                    }
                    Op::Sync(clock) => {
                        listening.sync(clock);
                        Vec::new()
                    }
                };
                for (index, command) in commands.iter().enumerate() {
                    if *command == AudioCommand::Play {
                        prop_assert!(index > 0);
                        prop_assert!(matches!(commands[index - 1], AudioCommand::Seek(_)));
                    }
                }
                if let Some((target, used_lead)) = requested_from {
                    if let Transport::Playing { anchor } = listening.transport() {
                        prop_assert_eq!(*anchor, Some(target));
                    }
                    let start = target.before(used_lead);
                    if let Some(seek) = seek_of(&commands) {
                        let heard = heard_pos(seek, listening.offset);
                        if i128::from(start.index()) - i128::from(listening.offset.0) >= 0 {
                            prop_assert!(
                                i128::from(heard.index()).abs_diff(i128::from(start.index())) <= 1
                            );
                        }
                        expected_play = None;
                    }
                }
                if let Some((target, used_lead)) = expected_play {
                    if let Some(seek) = seek_of(&commands) {
                        let start = target.before(used_lead);
                        let heard = heard_pos(seek, listening.offset);
                        if i128::from(start.index()) - i128::from(listening.offset.0) >= 0 {
                            prop_assert!(
                                i128::from(heard.index()).abs_diff(i128::from(start.index())) <= 1
                            );
                        }
                        expected_play = None;
                    }
                }
                if is_terminal(&listening)
                    || !matches!(listening.transport(), Transport::Playing { .. })
                {
                    expected_play = None;
                }
                if let Transport::Playing { anchor: Some(anchor) } = listening.transport() {
                    let heard = listening.heard_at(PlayerTime(0)).unwrap_or(SamplePos::ZERO);
                    prop_assert!(heard >= *anchor);
                }
                if let Transport::Paused { at, anchor: Some(anchor) } = listening.transport() {
                    let heard = listening.heard_at(PlayerTime(0)).unwrap_or(SamplePos::ZERO);
                    prop_assert!(heard >= *anchor);
                    prop_assert!(heard >= *at);
                }
            }
        }

        #[test]
        fn pausing_in_the_lead_in_and_resuming_keeps_the_real_position(
            target in 1_u64..1_000_000,
            offset in offset_strategy(),
            stopped_lead in 1_u64..20_000,
            elapsed in 0_u64..20_000,
        ) {
            let elapsed = elapsed.min(stopped_lead - 1);
            let mut listening = Listening::new(lead(stopped_lead, stopped_lead));
            let _ = listening.observe(Observed::Offset(offset));
            let _ = listening.request(Intent::PlayFrom(pos(target)), settled(PlayerTime(0)));
            let _ = listening.observe(Observed::Opened);
            let start = pos(target).before(stopped_lead);
            let seek = seek_time(pos(target), stopped_lead, offset);
            let elapsed_us = (elapsed as u128 * 1_000 / 16) as u64;
            let clock = PlayerTime(seek.0 + elapsed_us);
            listening.sync(settled(clock));
            let _ = listening.request(Intent::Toggle, settled(clock));
            if let Transport::Paused { at, anchor } = listening.transport().clone() {
                let expected = heard_pos(clock, offset);
                prop_assert!(at.index().abs_diff(expected.index()) <= 1);
                if at < pos(target) {
                    prop_assert_eq!(anchor, Some(pos(target)));
                } else {
                    prop_assert_eq!(anchor, None);
                }
                prop_assert!(at.after(1) >= start);
                let commands = listening.request(Intent::Toggle, settled(clock));
                if let Some(seek) = seek_of(&commands) {
                    prop_assert_eq!(seek, seek_time(at, 0, offset));
                    let resumed = heard_pos(seek, offset);
                    if i128::from(at.index()) - i128::from(offset.0) >= 0 {
                        prop_assert!(
                            i128::from(resumed.index()).abs_diff(i128::from(at.index())) <= 1
                        );
                    }
                } else {
                    prop_assert!(false, "no seek on resume");
                }
            } else {
                prop_assert!(false, "not paused");
            }
        }

        #[test]
        fn the_last_pressed_row_wins(
            lead in lead_strategy(),
            offset in offset_strategy(),
            first in sample_pos(),
            second in sample_pos(),
            clock in clock_strategy(),
            start_kind in 0_u8..4,
        ) {
            let mut listening = Listening::new(lead);
            let _ = listening.observe(Observed::Offset(offset));
            let clock = settled(clock);
            match start_kind {
                1 => {
                    let _ = listening.request(Intent::PlayFrom(pos(100)), clock);
                    let _ = listening.observe(Observed::Opened);
                    let _ = listening.observe(Observed::Ended);
                }
                2 => {
                    let _ = listening.request(Intent::PlayFrom(pos(100)), clock);
                    let _ = listening.observe(Observed::Opened);
                    let _ = listening.request(Intent::Toggle, clock);
                }
                3 => {
                    let _ = listening.request(Intent::PlayFrom(pos(100)), clock);
                    let _ = listening.observe(Observed::Opened);
                }
                _ => {}
            }
            let mut commands = listening.request(Intent::PlayFrom(first), clock);
            commands.extend(listening.request(Intent::PlayFrom(second), clock));
            if listening.deferred.is_some() {
                commands.extend(listening.observe(Observed::Opened));
            }
            let expected_lead = if start_kind == 0 {
                lead.from_stopped
            } else {
                lead.while_playing
            };
            let expected_start = second.before(expected_lead);
            if let Some(seek) = commands
                .iter()
                .rev()
                .find_map(|command| match command {
                    AudioCommand::Seek(time) => Some(*time),
                    _ => None,
                })
            {
                let heard = heard_pos(seek, offset);
                if i128::from(expected_start.index()) - i128::from(offset.0) >= 0 {
                    prop_assert!(
                        i128::from(heard.index()).abs_diff(i128::from(expected_start.index())) <= 1
                    );
                }
            } else {
                prop_assert!(false, "no seek emitted");
            }
            if let Transport::Playing { anchor } = listening.transport() {
                prop_assert_eq!(*anchor, Some(second));
            } else {
                prop_assert!(false, "not playing");
            }
        }
    }

    #[test]
    fn the_default_lead_is_300_ms_at_16_khz() {
        assert_eq!(Lead::MEASURED.from_stopped, 4_800);
        assert_eq!(Lead::MEASURED.while_playing, 4_800);
        assert_eq!(Lead::default(), Lead::MEASURED);
    }

    #[test]
    fn a_row_less_than_the_lead_into_the_recording_starts_from_the_beginning() {
        let mut listening = Listening::new(Lead::MEASURED);
        let target = pos(2_000);
        assert!(target.index() < Lead::MEASURED.from_stopped);
        assert_eq!(
            listening.request(Intent::PlayFrom(target), settled(PlayerTime(0))),
            vec![AudioCommand::Open]
        );
        assert_eq!(
            listening.observe(Observed::Opened),
            vec![AudioCommand::Seek(PlayerTime(0)), AudioCommand::Play]
        );
        assert_eq!(
            listening.request(Intent::PlayFrom(target), settled(PlayerTime(0))),
            vec![AudioCommand::Seek(PlayerTime(0)), AudioCommand::Play]
        );
    }

    #[test]
    fn seek_time_rounds_to_the_nearest_microsecond() {
        assert_eq!(seek_time(pos(1), 0, off(0)), PlayerTime(63));
        assert_eq!(seek_time(pos(2), 0, off(0)), PlayerTime(125));
        assert_eq!(seek_time(pos(3), 0, off(0)), PlayerTime(188));
        assert_eq!(seek_time(pos(16), 0, off(0)), PlayerTime(1_000));
        assert_eq!(heard_pos(PlayerTime(31), off(0)), pos(0));
        assert_eq!(heard_pos(PlayerTime(32), off(0)), pos(1));
        assert_eq!(heard_pos(PlayerTime(63), off(0)), pos(1));
    }

    #[test]
    fn a_backward_seek_follows_a_late_clock_after_it_lands() {
        let mut listening = Listening::new(lead(0, 0));
        let old = clock_at(160_000);
        let _ = listening.request(Intent::PlayFrom(pos(160_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        listening.sync(settled(old));
        assert_eq!(listening.heard_at(old), Some(pos(160_000)));
        let target = pos(158_400);
        let _ = listening.request(Intent::PlayFrom(target), settled(old));
        listening.sync(seeking(old));
        assert_eq!(listening.heard_at(old), Some(target));
        let late = clock_at(161_600);
        listening.sync(settled(late));
        assert_eq!(listening.heard_at(late), Some(pos(161_600)));
    }

    #[test]
    fn a_clock_that_falls_back_to_the_seek_target_does_not_rewind() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(160_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        listening.sync(settled(clock_at(480_000)));
        let fallback = clock_at(160_000);
        assert_eq!(listening.heard_at(fallback), Some(pos(480_000)));
        let _ = listening.request(Intent::Toggle, settled(fallback));
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(480_000),
                anchor: None,
            }
        );
    }

    #[test]
    fn an_offset_that_arrives_while_paused_keeps_the_place_in_the_recording() {
        for offset in [off(-848), off(756)] {
            let mut listening = Listening::new(lead(0, 0));
            let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
            let _ = listening.observe(Observed::Opened);
            let stopped = clock_at(80_000);
            listening.sync(settled(stopped));
            let _ = listening.request(Intent::Toggle, settled(stopped));
            let _ = listening.observe(Observed::Offset(offset));
            assert_eq!(
                listening.heard_at(PlayerTime(0)),
                Some(heard_pos(stopped, offset))
            );
            assert_eq!(
                listening.request(Intent::Toggle, settled(stopped)),
                vec![AudioCommand::Seek(stopped), AudioCommand::Play]
            );
        }
    }

    #[test]
    fn an_offset_that_arrives_during_a_seek_keeps_the_place_in_the_recording() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        let sought = seek_of(&listening.observe(Observed::Opened)).unwrap();
        let _ = listening.observe(Observed::Offset(off(-848)));
        let _ = listening.request(Intent::Toggle, seeking(PlayerTime(0)));
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: heard_pos(sought, off(-848)),
                anchor: Some(pos(16_000)),
            }
        );
    }

    #[test]
    fn heard_at_reports_the_playing_clock_and_paused_position() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.observe(Observed::Offset(off(500)));
        let _ = listening.request(Intent::Toggle, settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let clock = PlayerTime(2_000_000);
        listening.sync(settled(clock));
        assert_eq!(listening.heard_at(clock), Some(heard_pos(clock, off(500))));
        let _ = listening.request(Intent::Toggle, settled(clock));
        assert_eq!(
            listening.heard_at(PlayerTime(0)),
            Some(heard_pos(clock, off(500)))
        );
    }

    #[test]
    fn pausing_after_open_before_the_clock_lands_keeps_the_lead_in_position() {
        let mut listening = Listening::new(lead(1_000, 1_000));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        assert_eq!(
            listening.request(Intent::Toggle, seeking(PlayerTime(0))),
            vec![AudioCommand::Pause]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(19_000),
                anchor: Some(pos(20_000)),
            }
        );
    }

    #[test]
    fn pausing_while_opening_keeps_the_deferred_start_position() {
        let mut listening = Listening::new(lead(1_000, 1_000));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), settled(PlayerTime(0)));
        assert_eq!(
            listening.request(Intent::Toggle, settled(PlayerTime(0))),
            vec![AudioCommand::Pause]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(19_000),
                anchor: Some(pos(20_000)),
            }
        );
    }

    #[test]
    fn pausing_after_a_backward_seek_ignores_the_stale_old_clock() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(50_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let old_clock = clock_at(50_000);
        listening.sync(settled(old_clock));
        assert_eq!(listening.heard_at(old_clock), Some(pos(50_000)));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), settled(old_clock));
        assert_eq!(
            listening.request(Intent::Toggle, seeking(old_clock)),
            vec![AudioCommand::Pause]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(20_000),
                anchor: None,
            }
        );
    }

    #[test]
    fn sync_clears_the_seek_and_anchor_after_a_backward_seek_lands() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(50_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let start = clock_at(50_000);
        listening.sync(settled(start));
        assert_eq!(listening.transport(), &Transport::Playing { anchor: None });
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), settled(start));
        let landed = clock_at(20_000);
        listening.sync(settled(landed));
        let later = clock_at(60_000);
        listening.sync(settled(later));
        assert_eq!(listening.heard_at(later), Some(pos(60_000)));
    }

    #[test]
    fn the_edit_skip_step_is_five_seconds() {
        assert_eq!(EDIT_SKIP_SECONDS, 5);
        assert_eq!(EDIT_SKIP_SAMPLES, 5 * u64::from(RATE) as i64);
    }

    #[test]
    fn skipping_while_playing_seeks_and_plays_with_no_anchor() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.observe(Observed::Offset(off(500)));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let clock = clock_at(30_000);
        listening.sync(settled(clock));
        let current = heard_pos(clock, off(500));
        let target = current.after(EDIT_SKIP_SAMPLES as u64);
        assert_eq!(
            listening.request(
                Intent::Skip {
                    delta_samples: EDIT_SKIP_SAMPLES,
                    fallback: pos(999_999),
                },
                settled(clock),
            ),
            vec![
                AudioCommand::Seek(seek_time(target, 0, off(500))),
                AudioCommand::Play,
            ]
        );
        assert_eq!(listening.transport(), &Transport::Playing { anchor: None });
        assert_eq!(listening.heard_at(clock), Some(target));
    }

    #[test]
    fn skipping_while_opening_waits_for_open_and_lands_on_the_shifted_start() {
        let mut listening = Listening::new(Lead::MEASURED);
        assert_eq!(
            listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0))),
            vec![AudioCommand::Open]
        );
        assert_eq!(
            listening.request(
                Intent::Skip {
                    delta_samples: EDIT_SKIP_SAMPLES,
                    fallback: pos(0),
                },
                settled(PlayerTime(0)),
            ),
            Vec::new()
        );
        assert_eq!(listening.transport(), &Transport::Playing { anchor: None });
        assert_eq!(
            listening.observe(Observed::Opened),
            vec![
                AudioCommand::Seek(seek_time(pos(91_200), 0, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn skipping_while_paused_moves_in_place_without_playing() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(200_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        assert_eq!(
            listening.request(Intent::Toggle, seeking(PlayerTime(0))),
            vec![AudioCommand::Pause]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(200_000),
                anchor: None,
            }
        );
        assert_eq!(
            listening.request(
                Intent::Skip {
                    delta_samples: EDIT_SKIP_SAMPLES,
                    fallback: pos(0),
                },
                settled(PlayerTime(0)),
            ),
            vec![AudioCommand::Seek(seek_time(pos(280_000), 0, off(0)))]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(280_000),
                anchor: None,
            }
        );
        assert_eq!(
            listening.request(
                Intent::Skip {
                    delta_samples: -EDIT_SKIP_SAMPLES * 10,
                    fallback: pos(0),
                },
                settled(PlayerTime(0)),
            ),
            vec![AudioCommand::Seek(PlayerTime(0))]
        );
        assert_eq!(
            listening.transport(),
            &Transport::Paused {
                at: pos(0),
                anchor: None,
            }
        );
    }

    #[test]
    fn skipping_from_stopped_starts_playing_from_the_shifted_fallback() {
        let mut listening = Listening::new(lead(1_000, 1_000));
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), settled(PlayerTime(0)));
        let _ = listening.observe(Observed::Opened);
        let _ = listening.observe(Observed::Ended);
        assert_eq!(listening.transport(), &Transport::Stopped);
        assert_eq!(
            listening.request(
                Intent::Skip {
                    delta_samples: EDIT_SKIP_SAMPLES,
                    fallback: pos(5_000),
                },
                settled(PlayerTime(0)),
            ),
            vec![
                AudioCommand::Seek(seek_time(pos(85_000), 0, off(0))),
                AudioCommand::Play,
            ]
        );
        assert_eq!(listening.transport(), &Transport::Playing { anchor: None });
    }

    #[test]
    fn skipping_from_closed_or_missing_opens_at_the_shifted_fallback() {
        for missing in [false, true] {
            let mut listening = Listening::new(Lead::MEASURED);
            if missing {
                let _ = listening.observe(Observed::Unplayable(Unplayable::Missing));
            }
            assert_eq!(
                listening.request(
                    Intent::Skip {
                        delta_samples: -1_000,
                        fallback: pos(500),
                    },
                    settled(PlayerTime(0)),
                ),
                vec![AudioCommand::Open]
            );
            assert_eq!(listening.transport(), &Transport::Playing { anchor: None });
            assert_eq!(
                listening.observe(Observed::Opened),
                vec![AudioCommand::Seek(PlayerTime(0)), AudioCommand::Play]
            );
        }
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn skipping_while_paused_lands_exactly_on_the_shifted_target(
            start in sample_pos(),
            delta in skip_delta_strategy(),
            fallback in sample_pos(),
            offset in offset_strategy(),
        ) {
            let mut listening = Listening::new(lead(0, 0));
            let _ = listening.observe(Observed::Offset(offset));
            let _ = listening.request(Intent::PlayFrom(start), settled(PlayerTime(0)));
            let _ = listening.observe(Observed::Opened);
            let _ = listening.request(Intent::Toggle, seeking(PlayerTime(0)));
            prop_assert_eq!(
                listening.transport(),
                &Transport::Paused {
                    at: start,
                    anchor: None,
                }
            );
            let target = shift_pos(start, delta);
            let commands = listening.request(
                Intent::Skip {
                    delta_samples: delta,
                    fallback,
                },
                settled(PlayerTime(0)),
            );
            prop_assert_eq!(
                commands,
                vec![AudioCommand::Seek(seek_time(target, 0, offset))]
            );
            prop_assert_eq!(
                listening.transport(),
                &Transport::Paused {
                    at: target,
                    anchor: None,
                }
            );
            prop_assert_eq!(listening.heard_at(PlayerTime(0)), Some(target));
        }

        #[test]
        fn skipping_from_closed_or_missing_opens_and_lands_on_the_shifted_fallback(
            fallback in sample_pos(),
            delta in skip_delta_strategy(),
            offset in offset_strategy(),
            lead in lead_strategy(),
            missing in any::<bool>(),
        ) {
            let mut listening = Listening::new(lead);
            let _ = listening.observe(Observed::Offset(offset));
            if missing {
                let _ = listening.observe(Observed::Unplayable(Unplayable::Missing));
            }
            let target = shift_pos(fallback, delta);
            prop_assert_eq!(
                listening.request(
                    Intent::Skip {
                        delta_samples: delta,
                        fallback,
                    },
                    settled(PlayerTime(0)),
                ),
                vec![AudioCommand::Open]
            );
            prop_assert_eq!(
                listening.transport(),
                &Transport::Playing { anchor: None }
            );
            prop_assert_eq!(
                listening.observe(Observed::Opened),
                vec![
                    AudioCommand::Seek(seek_time(target, 0, offset)),
                    AudioCommand::Play,
                ]
            );
        }

        #[test]
        fn skipping_while_opening_waits_and_lands_on_the_shifted_start(
            target in sample_pos(),
            delta in skip_delta_strategy(),
            offset in offset_strategy(),
            lead in lead_strategy(),
        ) {
            let mut listening = Listening::new(lead);
            let _ = listening.observe(Observed::Offset(offset));
            let _ = listening.request(Intent::PlayFrom(target), settled(PlayerTime(0)));
            let expected = shift_pos(target.before(lead.from_stopped), delta);
            prop_assert_eq!(
                listening.request(
                    Intent::Skip {
                        delta_samples: delta,
                        fallback: pos(0),
                    },
                    settled(PlayerTime(0)),
                ),
                Vec::new()
            );
            prop_assert_eq!(
                listening.transport(),
                &Transport::Playing { anchor: None }
            );
            prop_assert_eq!(
                listening.observe(Observed::Opened),
                vec![
                    AudioCommand::Seek(seek_time(expected, 0, offset)),
                    AudioCommand::Play,
                ]
            );
        }

        #[test]
        fn skipping_while_playing_seeks_from_the_landed_position(
            start in sample_pos(),
            clock in clock_strategy(),
            delta in skip_delta_strategy(),
            offset in offset_strategy(),
        ) {
            let mut listening = Listening::new(lead(0, 0));
            let _ = listening.observe(Observed::Offset(offset));
            let _ = listening.request(Intent::PlayFrom(start), settled(PlayerTime(0)));
            let _ = listening.observe(Observed::Opened);
            let target = shift_pos(heard_pos(clock, offset), delta);
            prop_assert_eq!(
                listening.request(
                    Intent::Skip {
                        delta_samples: delta,
                        fallback: pos(0),
                    },
                    settled(clock),
                ),
                vec![
                    AudioCommand::Seek(seek_time(target, 0, offset)),
                    AudioCommand::Play,
                ]
            );
            prop_assert_eq!(
                listening.transport(),
                &Transport::Playing { anchor: None }
            );
        }
    }

    proptest! {
        #![proptest_config(crate::test_config())]

        #[test]
        fn after_a_seek_the_position_waits_for_the_landing_and_then_follows_the_clock(
            lead in lead_strategy(),
            offset in offset_strategy(),
            first in 0_u64..200_000,
            second in 0_u64..200_000,
            stale_time in clock_strategy(),
            extra in 0_u64..600_000,
        ) {
            let mut listening = Listening::new(lead);
            let _ = listening.observe(Observed::Offset(offset));
            let first = pos(first);
            let second = pos(second);
            let _ = listening.request(Intent::PlayFrom(first), settled(PlayerTime(0)));
            let opened = listening.observe(Observed::Opened);
            let open_seek = seek_of(&opened).unwrap();
            let pre = PlayerTime(open_seek.0 + 300_000 * 1_000 / 16);
            listening.sync(settled(pre));
            let commands = listening.request(Intent::PlayFrom(second), settled(pre));
            let start = second.before(lead.while_playing);
            prop_assert_eq!(
                seek_of(&commands),
                Some(seek_time(second, lead.while_playing, offset))
            );
            listening.sync(seeking(stale_time));
            let paused = listening.request(Intent::Toggle, seeking(stale_time));
            prop_assert_eq!(paused, vec![AudioCommand::Pause]);
            prop_assert_eq!(
                listening.transport(),
                &Transport::Paused {
                    at: start,
                    anchor: (start < second).then_some(second),
                }
            );
            let resumed = listening.request(Intent::Toggle, seeking(stale_time));
            let resume_seek = seek_of(&resumed).unwrap();
            let late = PlayerTime(resume_seek.0 + extra * 1_000 / 16);
            listening.sync(settled(late));
            let expected = heard_pos(late, offset).max(second);
            prop_assert_eq!(listening.heard_at(late), Some(expected));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn round_trip_stays_within_one_sample() {
        let target: u64 = kani::any();
        let offset: i64 = kani::any();
        kani::assume(target <= 1_000_000);
        kani::assume(offset >= -16_000 && offset <= 16_000);
        let offset = ClockOffset(offset);
        let clock = seek_time(SamplePos::new(target), 0, offset);
        let shifted = i128::from(target) - i128::from(offset.0);
        if shifted >= 0 {
            let heard = heard_pos(clock, offset);
            let difference = i128::from(heard.index()) - i128::from(target);
            assert!(difference >= -1 && difference <= 1);
        } else {
            assert_eq!(clock, PlayerTime(0));
        }
        kani::cover!(shifted >= 0 && target > 100);
        kani::cover!(shifted < 0);
    }
}
