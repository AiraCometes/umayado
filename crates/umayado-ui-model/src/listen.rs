//! Playback decisions for listening to the recording from a transcript row.

use umayado_core::{RATE, SamplePos};

const SAMPLES_PER_MS: u64 = RATE as u64 / 1_000;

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
        from_stopped: 700 * SAMPLES_PER_MS,
        while_playing: 700 * SAMPLES_PER_MS,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Gate {
    target: SamplePos,
    from: SamplePos,
}

impl Gate {
    fn landed(self, live: SamplePos) -> bool {
        if self.from <= self.target {
            live >= self.target
        } else {
            live >= self.target && live < self.from
        }
    }
}

pub struct Listening {
    transport: Transport,
    offset: ClockOffset,
    lead: Lead,
    deferred: Option<Deferred>,
    gate: Option<Gate>,
}

impl Listening {
    #[must_use]
    pub fn new(lead: Lead) -> Self {
        Self {
            transport: Transport::Closed,
            offset: ClockOffset::default(),
            lead,
            deferred: None,
            gate: None,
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

    fn gate_for(&self, target: SamplePos, clock: PlayerTime) -> Option<Gate> {
        let from = heard_pos(clock, self.offset);
        (from != target).then_some(Gate { target, from })
    }

    fn current_position(&mut self, clock: PlayerTime) -> SamplePos {
        if let Some(deferred) = self.deferred {
            return deferred.start();
        }
        let live = heard_pos(clock, self.offset);
        if let Some(gate) = self.gate {
            if gate.landed(live) {
                self.gate = None;
                return live;
            }
            return gate.target;
        }
        live
    }

    fn position(&self, clock: PlayerTime) -> SamplePos {
        if let Some(deferred) = self.deferred {
            return deferred.start();
        }
        let live = heard_pos(clock, self.offset);
        if let Some(gate) = self.gate {
            return if gate.landed(live) { live } else { gate.target };
        }
        live
    }

    pub fn sync(&mut self, clock: PlayerTime) {
        let position = self.current_position(clock);
        if self.gate.is_none()
            && self.deferred.is_none()
            && let Transport::Playing { anchor } = &mut self.transport
            && anchor.is_some_and(|anchor| position >= anchor)
        {
            *anchor = None;
        }
    }

    pub fn request(&mut self, intent: Intent, clock: PlayerTime) -> Vec<AudioCommand> {
        if self.terminal() {
            return Vec::new();
        }
        match intent {
            Intent::PlayFrom(target) => self.play_from(target, clock),
            Intent::Toggle => self.toggle(clock),
        }
    }

    fn play_from(&mut self, target: SamplePos, clock: PlayerTime) -> Vec<AudioCommand> {
        match self.transport {
            Transport::Closed | Transport::Unplayable(Unplayable::Missing) => {
                self.transport = Transport::Playing {
                    anchor: Some(target),
                };
                self.gate = None;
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
                self.gate = self.gate_for(start, clock);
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
                    self.gate = self.gate_for(start, clock);
                    vec![AudioCommand::Seek(seek_time(target, lead, self.offset))]
                }
            }
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_)) => Vec::new(),
        }
    }

    fn toggle(&mut self, clock: PlayerTime) -> Vec<AudioCommand> {
        match self.transport {
            Transport::Closed | Transport::Unplayable(Unplayable::Missing) => {
                self.transport = Transport::Playing { anchor: None };
                self.gate = None;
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
                self.gate = self.gate_for(SamplePos::ZERO, clock);
                vec![
                    AudioCommand::Seek(seek_time(SamplePos::ZERO, lead, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Transport::Paused { at, anchor } => {
                self.transport = Transport::Playing { anchor };
                self.deferred = None;
                self.gate = self.gate_for(at, clock);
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
                self.gate = None;
                vec![AudioCommand::Pause]
            }
            Transport::Unplayable(Unplayable::Format | Unplayable::Failed(_)) => Vec::new(),
        }
    }

    pub fn observe(&mut self, observed: Observed) -> Vec<AudioCommand> {
        if self.terminal() {
            if let Observed::Offset(offset) = observed {
                self.offset = offset;
            }
            return Vec::new();
        }
        match observed {
            Observed::Offset(offset) => {
                self.offset = offset;
                Vec::new()
            }
            Observed::Unplayable(unplayable) => {
                self.transport = Transport::Unplayable(unplayable);
                self.deferred = None;
                self.gate = None;
                Vec::new()
            }
            Observed::Opened => {
                let Some(deferred) = self.deferred.take() else {
                    return Vec::new();
                };
                if !matches!(self.transport, Transport::Playing { .. }) {
                    return Vec::new();
                }
                let start = deferred.start();
                self.gate = (start != SamplePos::ZERO).then_some(Gate {
                    target: start,
                    from: SamplePos::ZERO,
                });
                vec![
                    AudioCommand::Seek(seek_time(deferred.target, deferred.lead, self.offset)),
                    AudioCommand::Play,
                ]
            }
            Observed::Ended => {
                if matches!(self.transport, Transport::Playing { .. }) {
                    self.transport = Transport::Stopped;
                    self.deferred = None;
                    self.gate = None;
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
            listening.request(Intent::PlayFrom(pos(80_000)), PlayerTime(0)),
            vec![AudioCommand::Open]
        );
        assert!(listening.is_playing());
        assert_eq!(listening.heard_at(PlayerTime(0)), Some(pos(80_000)));
        assert_eq!(
            listening.observe(Observed::Opened),
            vec![
                AudioCommand::Seek(seek_time(pos(80_000), 11_200, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn toggling_from_stopped_starts_at_the_beginning() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        let _ = listening.observe(Observed::Ended);
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(9_000_000)),
            vec![
                AudioCommand::Seek(seek_time(SamplePos::ZERO, 11_200, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn pausing_in_the_lead_in_keeps_the_anchor_and_resumes_from_the_real_position() {
        let mut listening = Listening::new(lead(1_000, 1_000));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        let seek = seek_time(pos(20_000), 1_000, off(0));
        let clock = PlayerTime(seek.0 + 300 * 1_000 / 16);
        listening.sync(clock);
        assert_eq!(listening.heard_at(clock), Some(pos(20_000)));
        assert_eq!(
            listening.request(Intent::Toggle, clock),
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
            listening.request(Intent::Toggle, clock),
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
        let _ = listening.request(Intent::PlayFrom(pos(10_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        listening.sync(PlayerTime(10_000 * 1_000 / 16));
        assert_eq!(
            listening.request(
                Intent::PlayFrom(pos(50_000)),
                PlayerTime(10_000 * 1_000 / 16)
            ),
            vec![AudioCommand::Seek(seek_time(pos(50_000), 0, off(0)))]
        );
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(10_000 * 1_000 / 16)),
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
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), PlayerTime(0));
        assert_eq!(
            listening.request(Intent::PlayFrom(pos(64_000)), PlayerTime(0)),
            Vec::new()
        );
        assert_eq!(
            listening.observe(Observed::Opened),
            vec![
                AudioCommand::Seek(seek_time(pos(64_000), 11_200, off(0))),
                AudioCommand::Play,
            ]
        );
    }

    #[test]
    fn a_pause_while_opening_keeps_it_silent_when_it_opens() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), PlayerTime(0));
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(0)),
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
            for intent in [Intent::PlayFrom(pos(1_000)), Intent::Toggle] {
                assert_eq!(listening.request(intent, PlayerTime(5_000)), Vec::new());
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
            listening.request(Intent::PlayFrom(pos(16_000)), PlayerTime(0)),
            vec![AudioCommand::Open]
        );
        assert_eq!(
            listening.observe(Observed::Unplayable(Unplayable::Missing)),
            Vec::new()
        );
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(0)),
            vec![AudioCommand::Open]
        );
    }

    #[test]
    fn ended_stops_and_toggle_restarts_from_zero() {
        let mut listening = Listening::new(Lead::MEASURED);
        let _ = listening.request(Intent::PlayFrom(pos(16_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        assert_eq!(listening.observe(Observed::Ended), Vec::new());
        assert_eq!(listening.transport(), &Transport::Stopped);
        assert_eq!(listening.heard_at(PlayerTime(0)), None);
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(0)),
            vec![
                AudioCommand::Seek(seek_time(SamplePos::ZERO, 11_200, off(0))),
                AudioCommand::Play,
            ]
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

    #[derive(Clone, Debug)]
    enum Op {
        Request(Intent, PlayerTime),
        Observe(Observed),
        Sync(PlayerTime),
    }

    fn op_strategy() -> impl Strategy<Value = Op> {
        prop_oneof![
            (intent_strategy(), clock_strategy())
                .prop_map(|(intent, clock)| Op::Request(intent, clock)),
            observed_strategy().prop_map(Op::Observe),
            clock_strategy().prop_map(Op::Sync),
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
            let _ = listening.request(Intent::PlayFrom(pos(target)), PlayerTime(0));
            let _ = listening.observe(Observed::Opened);
            let start = pos(target).before(stopped_lead);
            let seek = seek_time(pos(target), stopped_lead, offset);
            let elapsed_us = (elapsed as u128 * 1_000 / 16) as u64;
            let clock = PlayerTime(seek.0 + elapsed_us);
            listening.sync(clock);
            let _ = listening.request(Intent::Toggle, clock);
            if let Transport::Paused { at, anchor } = listening.transport().clone() {
                let expected = heard_pos(clock, offset);
                prop_assert!(at.index().abs_diff(expected.index()) <= 1);
                if at < pos(target) {
                    prop_assert_eq!(anchor, Some(pos(target)));
                } else {
                    prop_assert_eq!(anchor, None);
                }
                prop_assert!(at.after(1) >= start);
                let commands = listening.request(Intent::Toggle, clock);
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
    fn the_default_lead_is_700_ms_at_16_khz() {
        assert_eq!(Lead::MEASURED.from_stopped, 11_200);
        assert_eq!(Lead::MEASURED.while_playing, 11_200);
        assert_eq!(Lead::default(), Lead::MEASURED);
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
    fn gate_landing_checks_both_ends_of_a_jump() {
        let forward = Gate {
            target: pos(100),
            from: pos(50),
        };
        assert!(!forward.landed(pos(99)));
        assert!(forward.landed(pos(100)));
        assert!(forward.landed(pos(101)));
        let equal = Gate {
            target: pos(100),
            from: pos(100),
        };
        assert!(!equal.landed(pos(99)));
        assert!(equal.landed(pos(100)));
        assert!(equal.landed(pos(101)));
        let backward = Gate {
            target: pos(100),
            from: pos(200),
        };
        assert!(!backward.landed(pos(99)));
        assert!(backward.landed(pos(100)));
        assert!(backward.landed(pos(150)));
        assert!(!backward.landed(pos(200)));
        assert!(!backward.landed(pos(201)));
    }

    #[test]
    fn heard_at_reports_the_playing_clock_gate_and_paused_position() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.observe(Observed::Offset(off(500)));
        let _ = listening.request(Intent::Toggle, PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        let clock = PlayerTime(2_000_000);
        assert_eq!(listening.heard_at(clock), Some(heard_pos(clock, off(500))));
        let _ = listening.request(Intent::Toggle, clock);
        assert_eq!(
            listening.heard_at(PlayerTime(0)),
            Some(heard_pos(clock, off(500)))
        );
    }

    #[test]
    fn pausing_after_open_before_the_clock_lands_keeps_the_lead_in_position() {
        let mut listening = Listening::new(lead(1_000, 1_000));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(0)),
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
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), PlayerTime(0));
        assert_eq!(
            listening.request(Intent::Toggle, PlayerTime(0)),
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
        let _ = listening.request(Intent::PlayFrom(pos(50_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        let old_clock = clock_at(50_000);
        listening.sync(old_clock);
        assert_eq!(listening.heard_at(old_clock), Some(pos(50_000)));
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), old_clock);
        assert_eq!(
            listening.request(Intent::Toggle, old_clock),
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
    fn sync_clears_the_gate_and_anchor_after_a_backward_seek_lands() {
        let mut listening = Listening::new(lead(0, 0));
        let _ = listening.request(Intent::PlayFrom(pos(50_000)), PlayerTime(0));
        let _ = listening.observe(Observed::Opened);
        let start = clock_at(50_000);
        listening.sync(start);
        assert_eq!(listening.transport(), &Transport::Playing { anchor: None });
        let _ = listening.request(Intent::PlayFrom(pos(20_000)), start);
        let landed = clock_at(20_000);
        listening.sync(landed);
        let later = clock_at(60_000);
        listening.sync(later);
        assert_eq!(listening.heard_at(later), Some(pos(60_000)));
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
