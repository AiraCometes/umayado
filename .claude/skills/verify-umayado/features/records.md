# Keep and reopen records

Every transcription job is saved as a record in the temporary library. Closing and launching the app again shows the list beside the transcript, and a click opens the record rebuilt from its journal just as it was left.

## Sub-features

- `records-list` shows the records with no record open until one is chosen.
- `records-open` rebuilds a finished record's rows, strip and header from its journal and the record file.
- `records-reopen-after-quit` keeps a finished record and a paused one across quit and launch, opens both from the list, and resumes the paused one to the end.
- `records-fold` hides the list with Ctrl+B or the fold button and brings it back.
- `records-new` opens the full setup screen from + or Ctrl+N and returns with ← 戻る when records exist.
- `records-busy` shows the busy text and keeps the running record open when another row is pressed.
- `records-missing` marks a record whose recording is gone with 録音なし and disables playback and resume.

## How to get to it (user POV)

- Click a record row, or focus the list and press Up/Down then Enter.
- Press Ctrl+Tab or Ctrl+Shift+Tab to walk the shown records.
- Press Ctrl+B or the fold button to hide or show the list.
- Press + or Ctrl+N for a new recording; ← 戻る returns to the list.
- Press Ctrl+O or ファイルを参照… to choose a recording.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- `<media>/kaigi.txt` and `<media>/kaigi-long.txt` do not exist.
- `work\library\records` starts empty.

- **Finish one.** Follow [transcribe.md](./transcribe.md) for `kaigi.wav` to 文字起こし済み. Save `tree -Label done-list` and `shot -Label done-list`; `#sidebar` lists the record and the open rows equal `kaigi.txt`.
- **Pause another.** Run `click -Run <id> -Id new-recording`, then `open -Run <id> -Path <media>/kaigi-long.wav`. Choose a model if needed, click `setup-start`, wait for `row-3-0`, then `click -Run <id> -Id primary-action` and `wait -Run <id> -Text 再開 -Timeout 30`. Save `tree -Label paused-before-quit` and `shot -Label paused-before-quit`. Copy the record folder under `work\library\records` into `evidence`.
- **Busy refusal.** While `kaigi-long.wav` runs again, click the finished record's row. Wait for `文字起こしが終わるか一時停止すると` in `#strip-notice`, save `tree -Label busy`, and confirm the paused job's header is still showing.
- **Quit and launch again.** Run `quit`, then `launch -Run <id>`. The list shows both records and `#no-record-open` reads `開いている記録はありません`; save `tree -Label relaunched` and `shot -Label relaunched`.
- **Open the finished one.** Run `click -Run <id> -Name "kaigi 未着手"` (or the row id read from `tree -Id sidebar`). Wait for `#row-count` `9 行`, save `tree -Label reopened-done` and `shot -Label reopened-done`. Its rows equal `kaigi.txt` line for line, and `#job-model` reads the model name in `#strip`.
- **Open the paused one.** Run `click -Run <id> -Name kaigi-long`, wait for `再開`, save `tree -Label reopened-paused` and `shot -Label reopened-paused`. Its rows equal the rows saved in `paused-before-quit`; the row itself carries its label and `一時停止`.
- **Resume to the end.** Run `click -Run <id> -Id primary-action`, wait for `文字起こし済み -Timeout 120`, save `tree -Label resumed-done` and `shot -Label resumed-done`. `kaigi-long.txt` has every row once; the reopened rows equal the TXT (send `{PGUP}` to the top and collect `tree` while sending `{PGDN}` to cover all 108 rows). The record folder keeps `recognition.rsm` and its `record` says `status=done`. Copy the TXT, record and journal into `evidence`.
- **Fold.** Run `click -Run <id> -Id fold-sidebar`, wait for `#sidebar -Gone` and `#fold-sidebar` in the header, save `shot -Label folded`, then click `fold-sidebar` again and wait for `#sidebar`.
- **New recording screen.** On the list, run `click -Run <id> -Id new-recording`. `#workbench-screen` fills the window without `#sidebar`, `#workbench-back` is present, and nothing has started. Click `#workbench-back` to return to the list.

## Gotchas

- Row keys are `record-<32 hex>`; use `tree -Id sidebar` to read them, or `click -Name <recording name>`.
- `open` clicks `new-recording` when the list is showing and no setup is open.
- The recording is referenced, never copied. Do not edit `record` or `recognition.rsm`; every proof reads the real files and the real UI.
- Stop playback at once if started: `click -Run <id> -Id play-button` until `▶ 再生` returns.
- The archive line opens and closes archived records, but archiving a normal record is a later unit; do not expect a menu yet.
