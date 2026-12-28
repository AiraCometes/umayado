use std::fmt::Debug;
use std::num::NonZeroU32;

use proptest::prelude::*;

use super::*;

fn path() -> impl Strategy<Value = JobPath> {
    "[a-z録音/\\\\. ]{0,12}".prop_map(JobPath::from)
}

fn model() -> impl Strategy<Value = ModelChoice> {
    prop_oneof![
        path().prop_map(ModelChoice::File),
        (path(), any::<String>())
            .prop_map(|(folder, selector)| ModelChoice::Managed { folder, selector }),
    ]
}

fn journal() -> impl Strategy<Value = JournalPlace> {
    prop_oneof![
        Just(JournalPlace::BesideOutput),
        path().prop_map(JournalPlace::Kept),
        path().prop_map(JournalPlace::KeptUnpublished),
    ]
}

fn command() -> impl Strategy<Value = HostCommand> {
    let models =
        (model(), model(), proptest::option::of(model())).prop_map(|(asr, vad, diarization)| {
            ModelSelection {
                asr,
                vad,
                diarization,
            }
        });
    prop_oneof![
        Just(HostCommand::Pause),
        Just(HostCommand::Cancel),
        (path(), path(), models, any::<u32>(), journal()).prop_map(
            |(input, output, models, threads, journal)| {
                HostCommand::Start(Box::new(JobSpec {
                    input,
                    output,
                    models,
                    threads: NonZeroU32::new(threads.max(1)).unwrap(),
                    journal,
                    vocabulary: Vocabulary::new(),
                }))
            }
        ),
    ]
}

fn at() -> impl Strategy<Value = SamplePos> {
    any::<u64>().prop_map(SamplePos::new)
}

fn span() -> impl Strategy<Value = Span> {
    (at(), at()).prop_map(|(a, b)| Span::new(a.min(b), a.max(b)).unwrap())
}

fn heard() -> impl Strategy<Value = Recognition> {
    prop_oneof![
        any::<String>().prop_map(Recognition::from),
        proptest::collection::vec((span(), "[a-zあ-ん。]{1,4}"), 0..5).prop_map(|pieces| {
            let text = pieces.iter().map(|(_, piece)| piece.as_str()).collect();
            Recognition::from_pieces(text, &pieces)
        }),
    ]
}

fn event() -> impl Strategy<Value = WorkerEvent> {
    let turn = (span(), any::<u32>()).prop_map(|(span, speaker)| Turn { span, speaker });
    let skipped =
        (any::<u64>(), at()).prop_map(|(count, first_at)| SkippedAudio { count, first_at });
    prop_oneof![
        Just(WorkerEvent::Ready),
        Just(WorkerEvent::Paused),
        Just(WorkerEvent::Cancelled),
        any::<String>().prop_map(WorkerEvent::Refused),
        (at(), proptest::option::of(at()), any::<bool>()).prop_map(|(decoded, total, replayed)| {
            WorkerEvent::Progress(Progress {
                decoded,
                total,
                replayed,
            })
        }),
        (span(), heard())
            .prop_map(|(span, heard)| WorkerEvent::RegionHeard(HeardRegion { span, heard })),
        (proptest::collection::vec(turn, 0..5), at()).prop_map(|(turns, watermark)| {
            WorkerEvent::TurnsSettled(SettledTurns { turns, watermark })
        }),
        (any::<u64>(), at(), proptest::option::of(skipped)).prop_map(|(lines, length, skipped)| {
            WorkerEvent::Finished(Summary {
                lines,
                length,
                skipped,
            })
        }),
    ]
}

fn comes_back<M: Message + PartialEq + Debug>(message: &M) -> Result<(), TestCaseError> {
    let frame = encode_frame(message).unwrap();
    let (back, used) = decode_frame::<M>(&frame).unwrap();
    prop_assert_eq!(&back, message);
    prop_assert_eq!(used, frame.len());
    for cut in 0..frame.len() {
        prop_assert_eq!(
            decode_frame::<M>(&frame[..cut]),
            Err(DecodeError::Truncated)
        );
    }
    Ok(())
}

fn is_canonical<M: Message>(bytes: &[u8]) -> Result<(), TestCaseError> {
    if let Ok((message, used)) = decode_frame::<M>(bytes) {
        prop_assert_eq!(encode_frame(&message).unwrap(), &bytes[..used]);
    }
    Ok(())
}

fn framed(payload: &[u8]) -> Vec<u8> {
    let mut frame = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
    frame.extend_from_slice(payload);
    frame
}

proptest! {
    #![proptest_config(crate::test_config())]

    #[test]
    fn a_command_comes_back_as_it_was_sent(command in command()) {
        comes_back(&command)?;
    }

    #[test]
    fn an_event_comes_back_as_it_was_sent(event in event()) {
        comes_back(&event)?;
    }

    #[test]
    fn any_bytes_are_refused_or_are_a_message(
        bytes in proptest::collection::vec(any::<u8>(), 0..64),
        tag in 0_u8..10,
    ) {
        is_canonical::<HostCommand>(&bytes)?;
        is_canonical::<WorkerEvent>(&bytes)?;
        let mut payload = vec![tag];
        payload.extend_from_slice(&bytes);
        is_canonical::<HostCommand>(&framed(&payload))?;
        is_canonical::<WorkerEvent>(&framed(&payload))?;
    }

    #[test]
    fn a_damaged_frame_is_refused_or_is_another_message(
        event in event(),
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
    ) {
        let mut frame = encode_frame(&event).unwrap();
        let at = at.index(frame.len());
        frame[at] = byte;
        is_canonical::<WorkerEvent>(&frame)?;
    }

    #[test]
    fn a_stream_gives_its_messages_whatever_pieces_it_comes_in(
        events in proptest::collection::vec(event(), 0..5),
        size in 1_usize..40,
    ) {
        let stream: Vec<u8> = events
            .iter()
            .flat_map(|event| encode_frame(event).unwrap())
            .collect();
        let mut decoder = FrameDecoder::<WorkerEvent>::new();
        let mut heard = Vec::new();
        for piece in stream.chunks(size) {
            decoder.push(piece);
            while let Some(event) = decoder.next_message().unwrap() {
                heard.push(event);
            }
        }
        prop_assert_eq!(heard, events);
        prop_assert_eq!(decoder.finish(), Ok(()));
    }
}

fn refused(bytes: &[u8]) -> Invalid {
    match decode_frame::<WorkerEvent>(bytes) {
        Err(DecodeError::Invalid(invalid)) => invalid,
        other => unreachable!("{other:?}"),
    }
}

#[test]
fn a_length_of_zero_or_past_the_limit_is_refused_from_the_prefix_alone() {
    let limit = u32::try_from(MAX_FRAME_BYTES).unwrap();
    for length in [0, limit + 1, u32::MAX] {
        assert_eq!(refused(&length.to_le_bytes()), Invalid::FrameLength(length));
    }
    assert_eq!(
        decode_frame::<WorkerEvent>(&limit.to_le_bytes()),
        Err(DecodeError::Truncated)
    );
}

#[test]
fn a_message_fills_a_frame_to_the_limit_and_no_further() {
    let refusal = |length| WorkerEvent::Refused("a".repeat(length));
    let room = MAX_FRAME_BYTES - 1 - size_of::<u32>();
    let frame = encode_frame(&refusal(room)).unwrap();
    assert_eq!(frame.len(), PREFIX_BYTES + MAX_FRAME_BYTES);
    assert!(decode_frame::<WorkerEvent>(&frame).is_ok());
    assert_eq!(encode_frame(&refusal(room + 1)), Err(TooLong));
}

#[test]
fn a_length_beyond_u32_is_refused_without_truncation() {
    assert_eq!(
        super::wire::write_length(usize::MAX, &mut Vec::new()),
        Err(TooLong)
    );
}

#[test]
fn a_corrupt_payload_says_what_is_wrong() {
    assert_eq!(refused(&framed(&[0])), Invalid::Tag(0));
    assert_eq!(refused(&framed(&[9])), Invalid::Tag(9));
    assert_eq!(refused(&framed(&[1, 0])), Invalid::PayloadLength);
    assert_eq!(refused(&framed(&[8, 5, 0, 0, 0])), Invalid::PayloadLength);
    assert_eq!(refused(&framed(&[8, 1, 0, 0, 0, 0xff])), Invalid::Text);

    let mut turns = vec![4];
    turns.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(refused(&framed(&turns)), Invalid::PayloadLength);

    let mut backwards = vec![3];
    backwards.extend_from_slice(&2_u64.to_le_bytes());
    backwards.extend_from_slice(&1_u64.to_le_bytes());
    assert_eq!(refused(&framed(&backwards)), Invalid::Value);

    let mut progress = vec![2];
    progress.extend_from_slice(&[0; 8]);
    progress.extend_from_slice(&[0, 2]);
    assert_eq!(refused(&framed(&progress)), Invalid::Tag(2));

    use super::wire::Wire;
    let spec = JobSpec {
        input: JobPath::from(String::new()),
        output: JobPath::from(String::new()),
        models: ModelSelection {
            asr: ModelChoice::File(JobPath::from(String::new())),
            vad: ModelChoice::File(JobPath::from(String::new())),
            diarization: None,
        },
        threads: NonZeroU32::MIN,
        journal: JournalPlace::BesideOutput,
        vocabulary: Vocabulary::new(),
    };
    let mut before_journal = vec![1];
    spec.input.write(&mut before_journal).unwrap();
    spec.output.write(&mut before_journal).unwrap();
    spec.models.write(&mut before_journal).unwrap();
    spec.threads.write(&mut before_journal).unwrap();
    let mut vocabulary = Vec::new();
    spec.vocabulary.write(&mut vocabulary).unwrap();
    for tag in [3, 255] {
        let mut payload = before_journal.clone();
        payload.push(tag);
        payload.extend_from_slice(&vocabulary);
        assert!(
            matches!(
                decode_frame::<HostCommand>(&framed(&payload)),
                Err(DecodeError::Invalid(Invalid::Tag(found))) if found == tag
            ),
            "tag {tag}"
        );
    }
}

#[test]
fn a_start_with_zero_threads_is_refused() {
    use super::wire::Wire;

    let spec = JobSpec {
        input: JobPath::from("input.wav".to_owned()),
        output: JobPath::from("output.txt".to_owned()),
        models: ModelSelection {
            asr: ModelChoice::File(JobPath::from("asr.gguf".to_owned())),
            vad: ModelChoice::File(JobPath::from("vad.gguf".to_owned())),
            diarization: None,
        },
        threads: NonZeroU32::MIN,
        journal: JournalPlace::BesideOutput,
        vocabulary: Vocabulary::new(),
    };
    let mut payload = vec![1];
    spec.input.write(&mut payload).unwrap();
    spec.output.write(&mut payload).unwrap();
    spec.models.write(&mut payload).unwrap();
    0_u32.write(&mut payload).unwrap();
    spec.journal.write(&mut payload).unwrap();
    spec.vocabulary.write(&mut payload).unwrap();
    assert_eq!(
        decode_frame::<HostCommand>(&framed(&payload)),
        Err(DecodeError::Invalid(Invalid::Value))
    );
    let mut payload = vec![1];
    spec.input.write(&mut payload).unwrap();
    spec.output.write(&mut payload).unwrap();
    spec.models.write(&mut payload).unwrap();
    spec.threads.write(&mut payload).unwrap();
    spec.journal.write(&mut payload).unwrap();
    spec.vocabulary.write(&mut payload).unwrap();
    let frame = framed(&payload);
    assert_eq!(
        decode_frame::<HostCommand>(&frame),
        Ok((HostCommand::Start(Box::new(spec)), frame.len()))
    );
}

#[test]
fn a_worker_that_dies_while_writing_leaves_a_truncated_stream() {
    let frame = encode_frame(&WorkerEvent::Refused("理由".to_owned())).unwrap();
    let mut decoder = FrameDecoder::<WorkerEvent>::new();
    decoder.push(&frame);
    decoder.push(&frame[..7]);
    assert!(decoder.next_message().unwrap().is_some());
    assert_eq!(decoder.next_message(), Ok(None));
    assert_eq!(decoder.finish(), Err(DecodeError::Truncated));
}

#[test]
fn a_corrupt_stream_stays_refused() {
    let mut decoder = FrameDecoder::<WorkerEvent>::new();
    decoder.push(&[0; 4]);
    assert_eq!(decoder.next_message(), Err(Invalid::FrameLength(0)));
    decoder.push(&encode_frame(&WorkerEvent::Ready).unwrap());
    assert_eq!(decoder.next_message(), Err(Invalid::FrameLength(0)));
    assert_eq!(
        decoder.finish(),
        Err(DecodeError::Invalid(Invalid::FrameLength(0)))
    );
}

#[test]
fn only_what_was_heard_settled_or_ended_reaches_the_transcript() {
    let region = HeardRegion {
        span: Span::new(SamplePos::ZERO, SamplePos::new(1)).unwrap(),
        heard: Recognition::from("はい".to_owned()),
    };
    let settled = SettledTurns {
        turns: Vec::new(),
        watermark: SamplePos::new(1),
    };
    let summary = Summary {
        lines: 1,
        length: SamplePos::new(1),
        skipped: None,
    };
    let facts: Vec<Fact> = [
        WorkerEvent::Ready,
        WorkerEvent::RegionHeard(region.clone()),
        WorkerEvent::TurnsSettled(settled.clone()),
        WorkerEvent::Paused,
        WorkerEvent::Cancelled,
        WorkerEvent::Refused(String::new()),
        WorkerEvent::Finished(summary),
    ]
    .into_iter()
    .filter_map(WorkerEvent::into_fact)
    .collect();
    assert_eq!(
        facts,
        [
            Fact::RegionHeard(region),
            Fact::TurnsSettled(settled),
            Fact::Finished,
        ]
    );
}

#[test]
fn the_transcript_goes_beside_the_recording() {
    let output = |input: &str| JobPath::from(input.to_owned()).default_output();
    assert_eq!(output("会議.2.wav"), JobPath::from("会議.2.txt".to_owned()));
    assert_eq!(output("会議"), JobPath::from("会議.txt".to_owned()));
}

#[test]
fn a_job_spec_carries_a_validated_vocabulary() {
    let vocabulary =
        crate::vocabulary::Vocabulary::decode("Wi-Fi\n光の玉=ヒカリノタマ").expect("vocabulary");
    let spec = JobSpec {
        input: JobPath::from("input.wav".to_owned()),
        output: JobPath::from("output.txt".to_owned()),
        models: ModelSelection {
            asr: ModelChoice::File(JobPath::from("asr.gguf".to_owned())),
            vad: ModelChoice::File(JobPath::from("vad.gguf".to_owned())),
            diarization: None,
        },
        threads: NonZeroU32::MIN,
        journal: JournalPlace::BesideOutput,
        vocabulary: vocabulary.clone(),
    };
    let frame = encode_frame(&HostCommand::Start(Box::new(spec))).expect("frame");
    let (decoded, used) = decode_frame::<HostCommand>(&frame).expect("decode");
    assert_eq!(used, frame.len());
    assert!(matches!(decoded, HostCommand::Start(_)));
    let HostCommand::Start(decoded) = decoded else {
        return;
    };
    assert_eq!(decoded.vocabulary, vocabulary);
    let mut payload = vec![1];
    use super::wire::Wire;
    decoded.input.write(&mut payload).unwrap();
    decoded.output.write(&mut payload).unwrap();
    decoded.models.write(&mut payload).unwrap();
    decoded.threads.write(&mut payload).unwrap();
    decoded.journal.write(&mut payload).unwrap();
    String::from("A\u{0}B").write(&mut payload).unwrap();
    assert_eq!(
        decode_frame::<HostCommand>(&framed(&payload)),
        Err(DecodeError::Invalid(Invalid::Value))
    );
}
