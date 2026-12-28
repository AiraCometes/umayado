//! The worker side of the UI protocol.
//!
//! The host frames [`HostCommand`]s on one pipe and reads [`WorkerEvent`]s
//! from another. A single job runs per worker: `Start` begins it, while
//! `Pause` and `Cancel` race against it through the cooperative control flag.

use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use umayado_ui_model::protocol::{
    FrameDecoder, HostCommand, JobSpec, TooLong, WorkerEvent, encode_frame,
};

use crate::app::{self, JobControl, StreamOutcome};

/// `dll` is the speech engine library beside the worker executable.
///
/// # Errors
///
/// Returns an error when the command stream is corrupt or an event cannot be
/// written to `events`.
pub fn serve<R, W>(commands: R, events: W, dll: &Path) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    serve_with(commands, events, dll, run_job)
}

fn serve_with<R, W, F>(commands: R, events: W, dll: &Path, run: F) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
    F: FnOnce(JobSpec, &JobControl, &Mutex<W>, &Path) -> io::Result<()> + Send + 'static,
{
    let writer = Arc::new(Mutex::new(events));
    let (sender, inbox) = mpsc::channel();
    let reader_sender = sender.clone();
    thread::spawn(move || read_commands(commands, reader_sender));

    let control = JobControl::new();
    let mut job: Option<JoinHandle<()>> = None;
    let mut started = false;
    let mut run = Some(run);
    while let Ok(message) = inbox.recv() {
        match message {
            Message::Command(HostCommand::Start(spec)) => {
                if started {
                    continue;
                }
                started = true;
                let Some(run) = run.take() else {
                    continue;
                };
                let control = control.clone();
                let writer = Arc::clone(&writer);
                let sender = sender.clone();
                let dll = dll.to_path_buf();
                job = Some(thread::spawn(move || {
                    let completion = JobCompletion {
                        sender: Some(sender),
                    };
                    let result = run(*spec, &control, &writer, &dll);
                    completion.finish(result);
                }));
            }
            Message::Command(HostCommand::Pause) => control.pause(),
            Message::Command(HostCommand::Cancel) => control.cancel(),
            Message::CommandsClosed => {
                if job.is_none() {
                    return Ok(());
                }
            }
            Message::ProtocolError => {
                control.pause();
                if let Some(handle) = job.take() {
                    let _ = handle.join();
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "worker command stream is corrupt",
                ));
            }
            Message::JobFinished(result) => {
                if let Some(handle) = job.take() {
                    let _ = handle.join();
                }
                return result;
            }
        }
    }
    if let Some(handle) = job.take() {
        let _ = handle.join();
    }
    Ok(())
}

enum Message {
    Command(HostCommand),
    CommandsClosed,
    ProtocolError,
    JobFinished(io::Result<()>),
}

struct JobCompletion {
    sender: Option<Sender<Message>>,
}

impl JobCompletion {
    fn finish(mut self, result: io::Result<()>) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Message::JobFinished(result));
        }
    }
}

impl Drop for JobCompletion {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Message::JobFinished(Err(io::Error::other(
                "worker job thread stopped unexpectedly",
            ))));
        }
    }
}

struct ReaderGuard {
    sender: Option<Sender<Message>>,
}

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Message::ProtocolError);
        }
    }
}

fn read_commands<R: Read>(mut commands: R, sender: Sender<Message>) {
    let mut guard = ReaderGuard {
        sender: Some(sender.clone()),
    };
    let mut decoder = FrameDecoder::<HostCommand>::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let count = match commands.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
            Err(_) => {
                guard.sender.take();
                let _ = sender.send(Message::ProtocolError);
                return;
            }
        };
        decoder.push(&buffer[..count]);
        loop {
            match decoder.next_message() {
                Ok(Some(command)) => {
                    if sender.send(Message::Command(command)).is_err() {
                        guard.sender.take();
                        return;
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    guard.sender.take();
                    let _ = sender.send(Message::ProtocolError);
                    return;
                }
            }
        }
    }
    let finished = decoder.finish();
    guard.sender.take();
    if finished.is_err() {
        let _ = sender.send(Message::ProtocolError);
    } else {
        let _ = sender.send(Message::CommandsClosed);
    }
}

fn run_job<W: Write>(
    spec: JobSpec,
    control: &JobControl,
    writer: &Mutex<W>,
    dll: &Path,
) -> io::Result<()> {
    let models = match app::models_from_spec(spec.models, spec.vocabulary.clone()) {
        Ok(models) => models,
        Err(reason) => return write_event(writer, &WorkerEvent::Refused(reason)),
    };
    let mut write_failed = None;
    let threads = i32::try_from(spec.threads.get()).unwrap_or(i32::MAX);
    let outcome = app::transcribe_streaming_job(
        app::StreamingJob {
            input: spec.input.as_path(),
            models,
            output: spec.output.as_path(),
            journal: &spec.journal,
            threads,
        },
        dll,
        control,
        &mut |event| {
            write_event_or_pause(writer, &event, &mut write_failed, control);
        },
    );
    if let Some(error) = write_failed {
        return Err(error);
    }
    let event = match outcome {
        Ok(StreamOutcome::Finished(summary)) => WorkerEvent::Finished(app::wire_summary(&summary)),
        Ok(StreamOutcome::Paused) => WorkerEvent::Paused,
        Ok(StreamOutcome::Cancelled) => WorkerEvent::Cancelled,
        Err(refusal) => WorkerEvent::Refused(refusal.to_string()),
    };
    write_event(writer, &event)
}

fn write_event_or_pause<W: Write>(
    writer: &Mutex<W>,
    event: &WorkerEvent,
    failed: &mut Option<io::Error>,
    control: &JobControl,
) {
    if failed.is_some() {
        return;
    }
    if let Err(error) = write_event(writer, event) {
        *failed = Some(error);
        control.pause();
    }
}

fn write_event<W: Write>(writer: &Mutex<W>, event: &WorkerEvent) -> io::Result<()> {
    let frame = encode_frame(event).map_err(too_long)?;
    let mut writer = writer
        .lock()
        .map_err(|_| io::Error::other("worker event pipe lock is poisoned"))?;
    writer.write_all(&frame)?;
    writer.flush()
}

fn too_long(_: TooLong) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "worker event exceeds a frame")
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use umayado_ui_model::protocol::{
        DecodeError, JobPath, JournalPlace, ModelChoice, ModelSelection, decode_frame,
    };

    use super::*;

    fn serve<R, W>(commands: R, events: W) -> io::Result<()>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        super::serve(commands, events, Path::new("speech.dll"))
    }

    #[derive(Clone, Default)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("writer lock").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn input_with(commands: &[HostCommand]) -> io::Cursor<Vec<u8>> {
        let mut bytes = Vec::new();
        for command in commands {
            bytes.extend(encode_frame(command).expect("encode command"));
        }
        io::Cursor::new(bytes)
    }

    fn events(writer: &SharedWriter) -> Vec<WorkerEvent> {
        let bytes = writer.0.lock().expect("writer lock").clone();
        let mut decoder = FrameDecoder::<WorkerEvent>::new();
        decoder.push(&bytes);
        let mut decoded = Vec::new();
        while let Some(event) = decoder.next_message().expect("valid event frame") {
            decoded.push(event);
        }
        decoder.finish().expect("whole frames");
        decoded
    }

    fn missing_job(input: &str) -> JobSpec {
        let model = ModelChoice::File(JobPath::from("missing-model.gguf".to_owned()));
        JobSpec {
            input: JobPath::from(input.to_owned()),
            output: JobPath::from("missing-output.txt".to_owned()),
            models: ModelSelection {
                asr: model.clone(),
                vad: model,
                diarization: None,
            },
            threads: NonZeroU32::MIN,
            journal: JournalPlace::BesideOutput,
            vocabulary: umayado_ui_model::vocabulary::Vocabulary::new(),
        }
    }

    #[test]
    #[cfg(not(miri))]
    fn a_missing_input_is_refused_in_well_framed_events() {
        let writer = SharedWriter::default();
        let commands = input_with(&[HostCommand::Start(Box::new(missing_job(
            "no-such-recording-anywhere.wav",
        )))]);
        serve(commands, writer.clone()).expect("worker refusal is a clean exit");
        let decoded = events(&writer);
        assert_eq!(decoded.len(), 1, "{decoded:?}");
        assert!(
            matches!(&decoded[0], WorkerEvent::Refused(_)),
            "expected Refused, got {:?}",
            decoded[0]
        );
        if let WorkerEvent::Refused(reason) = &decoded[0] {
            assert!(reason.contains("入力ファイルが見つかりません"), "{reason}");
        }
    }

    #[test]
    fn an_invalid_selector_is_refused() {
        let writer = SharedWriter::default();
        let model = ModelChoice::Managed {
            folder: JobPath::from("models".to_owned()),
            selector: "not a selector#zz".to_owned(),
        };
        let mut spec = missing_job("anything.wav");
        spec.models = ModelSelection {
            asr: model.clone(),
            vad: model,
            diarization: None,
        };
        serve(
            input_with(&[HostCommand::Start(Box::new(spec))]),
            writer.clone(),
        )
        .expect("clean refusal");
        let decoded = events(&writer);
        assert_eq!(decoded.len(), 1, "{decoded:?}");
        assert!(
            matches!(&decoded[0], WorkerEvent::Refused(_)),
            "expected Refused, got {:?}",
            decoded[0]
        );
        if let WorkerEvent::Refused(reason) = &decoded[0] {
            assert!(reason.contains("モデル ID が不正です"), "{reason}");
        }
    }

    #[test]
    fn a_corrupt_command_is_an_error_and_writes_no_events() {
        let writer = SharedWriter::default();
        let mut bytes = Vec::new();
        bytes.extend(encode_frame(&HostCommand::Pause).expect("encode"));
        bytes.push(0xff);
        let result = serve(io::Cursor::new(bytes), writer.clone());
        assert!(result.is_err(), "{result:?}");
        assert!(events(&writer).is_empty());
    }

    #[test]
    fn a_truncated_command_frame_is_rejected_at_eof() {
        let writer = SharedWriter::default();
        let frame = encode_frame(&HostCommand::Pause).expect("encode");
        let result = serve(
            io::Cursor::new(frame[..frame.len() - 1].to_vec()),
            writer.clone(),
        );
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn a_panicking_job_does_not_hang_the_worker_loop() {
        let writer = SharedWriter::default();
        let (done_tx, done_rx) = mpsc::channel();
        let commands = input_with(&[HostCommand::Start(Box::new(missing_job("anything.wav")))]);
        let serve_writer = writer.clone();
        let spawned = thread::spawn(move || {
            let result = serve_with(
                commands,
                serve_writer,
                Path::new("speech.dll"),
                |_, _, _, _| -> io::Result<()> { std::panic::resume_unwind(Box::new("job panic")) },
            );
            let _ = done_tx.send(result);
        });
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("serve did not return after a panicking job");
        assert!(result.is_err(), "{result:?}");
        spawned.join().expect("serve thread");
        assert!(events(&writer).is_empty());
    }

    #[test]
    fn closing_the_command_pipe_before_a_start_ends_cleanly() {
        let writer = SharedWriter::default();
        serve(io::Cursor::new(Vec::new()), writer.clone()).expect("no job to run");
        assert!(events(&writer).is_empty());
    }

    #[test]
    fn job_control_pause_is_kept_and_cancel_wins() {
        let control = JobControl::new();
        assert_eq!(control.requested(), None);
        control.pause();
        assert_eq!(control.requested(), Some(app::StopKind::Pause));
        control.pause();
        assert_eq!(control.requested(), Some(app::StopKind::Pause));
        control.cancel();
        assert_eq!(control.requested(), Some(app::StopKind::Cancel));
        control.pause();
        assert_eq!(control.requested(), Some(app::StopKind::Cancel));

        let cancelled_first = JobControl::new();
        cancelled_first.cancel();
        cancelled_first.pause();
        assert_eq!(cancelled_first.requested(), Some(app::StopKind::Cancel));
    }

    #[test]
    fn a_corrupt_command_stream_pauses_the_job_instead_of_cancelling() {
        let writer = SharedWriter::default();
        let mut bytes = encode_frame(&HostCommand::Start(Box::new(missing_job("anything.wav"))))
            .expect("encode start");
        bytes.push(0xff);
        let (seen_tx, seen_rx) = mpsc::channel();
        let result = serve_with(
            io::Cursor::new(bytes),
            writer,
            Path::new("speech.dll"),
            move |_spec, control, _writer, _dll| {
                let started = std::time::Instant::now();
                let mut observed = None;
                while started.elapsed() < std::time::Duration::from_secs(5) {
                    observed = control.requested();
                    if observed.is_some() {
                        break;
                    }
                    thread::sleep(std::time::Duration::from_millis(2));
                }
                let _ = seen_tx.send(observed);
                Ok(())
            },
        );
        assert!(result.is_err(), "{result:?}");
        assert_eq!(
            seen_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("the job did not run"),
            Some(app::StopKind::Pause)
        );
    }

    #[test]
    fn a_panicking_command_reader_does_not_hang_serve() {
        struct PanickingRead;

        impl Read for PanickingRead {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                std::panic::resume_unwind(Box::new("reader panic"))
            }
        }

        let writer = SharedWriter::default();
        let serve_writer = writer.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let spawned = thread::spawn(move || {
            let result = serve_with(
                PanickingRead,
                serve_writer,
                Path::new("speech.dll"),
                |_, _, _, _| Ok(()),
            );
            let _ = done_tx.send(result);
        });
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("serve did not return after the reader panicked");
        assert!(result.is_err(), "{result:?}");
        spawned.join().expect("serve thread");
        assert!(events(&writer).is_empty());
    }

    #[test]
    fn a_failed_event_write_pauses_the_job_instead_of_cancelling() {
        struct FailingWriter;

        impl Write for FailingWriter {
            fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "event pipe closed",
                ))
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "event pipe closed",
                ))
            }
        }

        let writer = Mutex::new(FailingWriter);
        let control = JobControl::new();
        let mut failed = None;
        write_event_or_pause(&writer, &WorkerEvent::Ready, &mut failed, &control);
        assert!(failed.is_some());
        assert_eq!(control.requested(), Some(app::StopKind::Pause));
    }

    #[test]
    fn event_frames_decode_one_at_a_time() {
        let frame = encode_frame(&WorkerEvent::Ready).expect("encode");
        assert_eq!(
            decode_frame::<WorkerEvent>(&frame),
            Ok((WorkerEvent::Ready, frame.len()))
        );
        assert_eq!(
            decode_frame::<WorkerEvent>(&frame[..frame.len() - 1]),
            Err(DecodeError::Truncated)
        );
    }
}
