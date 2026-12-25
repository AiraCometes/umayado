# Pause, resume and cancel

The user can pause a running job, close the app, and keep its session on disk. Progress lives in the job's session folder under `work\library\records\<id>\recognition.rsm`. Cancelling removes that folder.

## Sub-features

- `pause-stop` pauses and keeps the rows and the session folder with its `recognition.rsm`.
- `pause-resume` continues in the same window.
- `pause-keep` keeps the session folder and journal on disk after the app is closed.
- `pause-cancel` throws the job away and returns to the start screen.

## How to get to it (user POV)

- Press 一時停止, 再開 or 中止 in the header over the transcript.
- Press Space to pause or resume.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- `<media>/kaigi-long.txt` does not exist.
- No earlier session in `work\library\records` has a `record` whose `recording` is `<media>/kaigi-long.wav`.

- **Start.** Open `<media>/kaigi-long.wav`, choose a model if needed, click `setup-start`, then `wait -Run <id> -Id row-3-0 -Timeout 90`. The strip reads `文字起こし中`.
- **Pause.** Run `click -Run <id> -Id primary-action`, then `wait -Run <id> -Text 再開`. The strip reads `一時停止中`. Save `tree -Label paused` and note `#row-count`. `work\library\records\<id>\record` and `work\library\records\<id>\recognition.rsm` exist, `kaigi-long.txt` does not, and no `kaigi-long.txt.rsm` sits beside the output.
- **Resume in place.** Run `click -Run <id> -Id primary-action`, wait for `文字起こし中`, then pause again and wait for `再開`.
- **Keep.** Run `quit`. The session folder and its `recognition.rsm` stay under `work\library\records\<id>`. `launch` shows the list with `開いているセッションはありません`; click the paused session row to reopen it and see `再開`.
- **Cancel.** From the list press + (`new-recording`), open `<media>/kaigi-long.wav` again, choose a model if needed, click `setup-start`, wait for `row-1-0`, then `click -Run <id> -Id cancel-button` and `wait -Run <id> -Id new-recording`. The new session folder is gone while the kept folder from above stays; there is no `kaigi-long.txt`.
- **Finish instead.** To prove a finished file is whole, run `<media>/kaigi.wav` to 文字起こし済み (`-Timeout 120`). `kaigi.txt` has every row once; its session folder keeps `recognition.rsm` and its `record` says `status=done`.

## Gotchas

- Do not use `kaigi.wav` here. It can finish before the pause lands.
- `primary-action` is 一時停止 while running and 再開 while paused. Wait for the label before pressing again.
- Session ids are the 32-character folder names under `work\library\records`; read each `record` to see which recording it belongs to.
- `一時停止中…` with an ellipsis means the pause is still in progress. 再開 on the button is the settled state.
- `launch` sets `UMAYADO_RECORDS` to `work\library`; never point a run at the user's real library.
