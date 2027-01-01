# Transcribe a recording

The user picks a recording, chooses models, presses 開始 and watches rows arrive. When it finishes, the transcript is a UTF-8 text file beside the recording, one utterance per line, with the speaker in front when speaker separation is on.

## Sub-features

- `transcribe-open` loads a recording and proposes an output name, appending a free number such as `kaigi (2).txt` when a file or unfinished session already holds the base name.
- `transcribe-models` keeps 開始 disabled until every needed model is chosen, and auto-selects any slot with a single installed model.
- `transcribe-run` shows progress and rows, then 文字起こし済み in the strip, and writes the text file.
- `transcribe-name` rejects an output name Windows cannot use.
- `transcribe-refuse` explains an unreadable file in the GUI (saving a failed session while writing no `.txt`) or an existing output in the CLI.
- `transcribe-cli` writes the same text from the terminal.

## How to get to it (user POV)

- Press ファイルを参照… on the start screen, or + (新しい文字起こし) beside the session list.
- Press Ctrl+N or Ctrl+O.
- Drop a recording on the window; it goes to the setup screen and never starts by itself.
- Run `umayado.exe <recording> --model-id <id> --vad-id <id>`.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- `<media>/kaigi.txt` does not exist.

- **Open.** Run `open -Run <id> -Path <media>/kaigi.wav`. `tree -Id workbench-screen` shows `kaigi.wav` and `#output-name-input` with `value='kaigi.txt'`.
- **Choose a model.** On a fresh run with two ASR models, `#workbench-readiness` reads `音声認識のモデルを選んでください` and `#setup-start` is disabled. Slots with a single installed model are chosen automatically. Run `click -Run <id> -Id asr-option-0`, then `wait -Run <id> -Id setup-start -Enabled`. `#workbench-readiness` reads `準備ができました`.
- **Start.** Save `tree -Label setup` and `shot -Label setup`. Run `click -Run <id> -Id setup-start`.
- **Finish.** Run `wait -Run <id> -Text 文字起こし済み -Timeout 120`. Save `tree -Label done` and `shot -Label done`. `#row-count` reads `N 行`, and `#review-bar` appears above the rows (see [review.md](./review.md)). Count both speaker labels and compare the budget utterance with the recording. Segmentation and wording vary by model and vocabulary.
- **Check the file.** `<media>/kaigi.txt` has the same N lines, each starting `[話者1] ` or `[話者2] `, and no `kaigi.txt.rsm`, `kaigi.txt.part`, or `.tmp` file is left beside it. Its session folder under `work\library\records` holds `record` with `status=done` and `txt.sha256`, plus `recognition.rsm`. Copy the `.txt`, `record` and `recognition.rsm` into `evidence`.
- **Existing output (auto-numbering).** From the list use + (`new-recording`) or Ctrl+N, then open `kaigi.wav` again. `tree -Id workbench-screen` shows `#output-name-input` with `value='kaigi (2).txt'`, and starting creates session `kaigi (2)` and writes `<media>/kaigi (2).txt` while leaving `kaigi.txt` unchanged. If a file appears after setup before `setup-start` is clicked, `start_job` auto-numbers the output; if it appears after `setup-start` before the worker checks the output path, the worker refuses with `出力先が既に存在します`; if it appears while transcribing before completion, the GUI keeps `status=done`, marks `txt.stale=true`, leaves the external file untouched, and notices `出力先の TXT ファイルが外部で変更されているため、上書きを中止しました。「TXTに書き出す」から確認してください。`.
- **Unreadable file.** Open `<media>/not-audio.wav` and click `setup-start`. `wait -Text 音声ファイルとして読み取れません` succeeds. No `not-audio.txt` appears and the recording is unchanged; a failed session (`status=failed`, `failed.kind=refused`) is kept in `work\library\records` with `#failure-resume` and `#failure-setup-again` in `#strip-notice`.
- **Bad name.** Run `set -Run <id> -Id output-name-input -Text a/b.txt`. `tree -Id workbench-screen` shows `#output-name-error` reading `ファイル名に使用できない文字が含まれています。` and `#setup-start` disabled. Setting `second.txt` clears both.
- **CLI models.** Run `cli -Run <id> -Label list -CliArgs "--list-models"`. Exit 0, and it lists the IDs the next step uses.
- **CLI run.** Run `cli -Run <id> -Label run -CliArgs "media\kaigi.wav,--model-id,Haas-ja-v1.0-dialogue,--vad-id,silero-vad,--diarize-id,Nemotron-3-Diarization,-o,out\cli.txt"`. Use the installed IDs from `--list-models`. Expect exit 0 and a completion message with the actual count. Compare `work\out\cli.txt` with the unedited GUI export using identical models and terms. For a GUI job with [vocabulary](./vocabulary.md), add `,--vocabulary,media\terms.txt` with the same entries as the session snapshot, one per line.
- **CLI refusal.** Run the same command again. Exit 2 with `出力先が既に存在します`.

## Gotchas

- Model IDs come from inside the file, not its name. `Haas-616M-ja-dialogue` is refused. Use `--list-models`.
- Drag and drop is not drivable here. Report it as not verified.
- `key -Text ctrl+o` uses a real chord through messages to the app window only.
- Exact wording depends on the model. If a different ASR model is chosen, check the row count and speakers, not the sentence.
- 完了 is what the CLI prints; the GUI strip reads 文字起こし済み. For the GUI, `wait` on 文字起こし済み only after `click`, since the finished state stays on screen until the next recording is opened, and any unseen finished session row in the sidebar also contains `文字起こし済み`. The session list is now beside the transcript; a fresh library opens the setup screen, while a library with sessions opens the list.
- Without keyword biasing, plain (`#diarize-off` / CLI without `--diarize-id`) runs also use timed word recognition and write `Kind::Timed` frames into `recognition.rsm` whenever token timestamps are available (falling back to `Kind::Text` otherwise), so `#review-bar` and token-level playback highlighting work without a diarization model.
