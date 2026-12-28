# umayado verification map

The maintained source for verifying what a umayado user sees. Read this index, then follow the matching feature file.

## Baseline preconditions

- `umayado.ps1 prepare` has printed a run id, written `<id>` below.
- `umayado.ps1 launch -Run <id>` has printed `ready`, and `doctor` has no `BAD` line. A fresh library opens the setup screen; a library with sessions opens the list beside the empty transcript.
- `<media>` is `V:/tmp/umayado-verify/<id>/work/media`.
- Use one ASR model, one VAD and one diarization model for speaker checks. A single compatible model is selected automatically. To exercise the model picker, use two ASR models with fresh settings. Record the model filenames and registered terms with the evidence.
- Never drive a window this run did not start.

## Driving conventions

- Start each feature from a fresh `launch` unless its preconditions say otherwise.
- The transcript lands beside the recording and is never overwritten. When the output file or an unfinished session already holds that name, the GUI appends a free number such as `kaigi (2).txt`. Change `#output-name-input` only when you want a specific filename.
- "Transcribe `kaigi.wav`" means steps **Open** to **Finish** in [transcribe.md](./transcribe.md).
- The app remembers the model choice. Skip that step when `setup-start` is already enabled.

## Proof and skip reporting

- Save `tree -Label` and `shot -Label` before and after the action, plus the file it changed.
- Name the feature ID and entry point beside every artifact you report.
- Report a path you could not drive with the command tried and the reason. Do not count it as verified through another path.
- A step that fails because the app is wrong stays a failure. Do not reword the step.

## Feature entry contract

Each file has an H1, one paragraph on the visible behavior, then four H2s in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with umayado.ps1`, `Gotchas`.

## Features

- [Transcribe a recording](./transcribe.md): open, choose models, start, read the result, the refusals, and the CLI.
- [Pause, resume and cancel](./pause-resume.md): stop a long job, keep its session on disk, or throw it away.
- [Filter by speaker](./speaker-filter.md): show only the chosen people's rows.
- [Play the recording from a row](./playback.md): listen from a transcript row and stop.
- [Settings](./settings.md): concurrency (`同時に進める数`), layout, theme, `j`/`k` direction, in-edit playback keys, models folder, and that they are remembered.
- [Vocabulary](./vocabulary.md): register terms and readings, check the terms used by a session, and apply a suggested text correction.
- [Keep and reopen sessions](./sessions.md): the list beside the transcript, switching sessions while transcribing, the queue group below the list, waiting-session rows and playback, numbered session names, reopening after quit, resuming a kept session, search, the filter menu, flowing long names, drag-to-resize width, folding and the new recording screen.
- [Edit transcript, speakers, session name and export TXT](./editing.md): renaming a session, editing row text while completed or transcribing, customizable in-edit playback keys, renaming speakers across all rows, reassigning a single row's speaker, inserting rows, adjusting row timestamps without reordering, deleting rows, undo/redo, persisting edits across restart, and exporting TXT without overwriting externally modified files.
- [Review suspicious rows](./review.md): the 要確認 ruler and bar, `[`/`]` navigation, one-click speaker QuickFixes with undo, speaker-filter hidden review items and reveal, confirm/dismiss/reopen-last/clear decisions with restart persistence, and damaged `review` file notice plus quarantine.
