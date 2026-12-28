# Pause, resume and cancel

The user can pause a running job, close the app, and keep its session on disk. Progress lives in the job's session folder under `work\library\records\<id>\recognition.rsm`. Cancelling removes that folder.

## Sub-features

- `pause-stop` pauses, keeps the rows and the session folder with its `recognition.rsm`, and releases the worker slot to the next waiting session.
- `pause-resume` continues in the same window while keeping all saved rows and the reading place visible through replay, even when leaving and returning or starting in the background.
- `pause-keep` keeps the session folder and journal on disk after the app is closed.
- `pause-cancel` applies to running jobs. Once the worker stops, check that its folder disappears and the next waiting session gets the slot. Cancelling the viewed job shows `#no-session-open` if other sessions remain or `#workbench-screen` otherwise. Cancelling a background job keeps the current view.

## How to get to it (user POV)

- Press 一時停止, 再開 or 中止 in the header over the transcript, in the sidebar's running row (`#work-pause-<id>` / `#work-stop-<id>`), or from the row context menu (`#row-menu-pause` / `#row-menu-resume` / `#row-menu-cancel`).
- Press Space to pause or resume (for a `Running`, `Paused`, or `Failed` session whose recording exists).

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- `<media>/kaigi-long.txt` does not exist.
- No earlier session in `work\library\records` has a `record` whose `recording` is `<media>/kaigi-long.wav`.

- **Start.** Open `<media>/kaigi-long.wav`, choose a model if needed, click `setup-start`, then `wait -Run <id> -Id row-3-0 -Timeout 90`. The strip reads `文字起こし中`.
- **Pause.** Run `click -Run <id> -Id primary-action`, then `wait -Run <id> -Text 再開`. `#strip-state` reads `一時停止`. Save `tree -Label paused` and note `#row-count`. `work\library\records\<id>\record` and `work\library\records\<id>\recognition.rsm` exist, `kaigi-long.txt` does not, and no `kaigi-long.txt.rsm` sits beside the output. If another session was waiting in the queue, it starts after the worker exits.
- **Resume in place.** Run `click -Run <id> -Id primary-action` and wait for `#work-pause-<session-id>` (when the sidebar is unfolded, unfiltered, and `#work-section` is expanded) or `#strip-state` reading `モデルを読み込み中` then `文字起こし中`. Confirm `#row-count` stays at least the paused row count through replay (if another session exists, switching to it and back keeps the saved rows visible). Pause again with `click -Id primary-action` or `key -Text "{SPACE}"` and wait for `再開`.
- **Keep.** Run `quit`. The session folder and its `recognition.rsm` stay under `work\library\records\<id>`. `launch` shows the list with `開いているセッションはありません`; click the paused session row to reopen it and see `再開`.
- **Cancel.** From the list press + (`new-recording`), open `<media>/kaigi-long.wav` again (its output auto-numbers to `kaigi-long (2).txt` because the kept paused session holds `kaigi-long.txt`), choose a model if needed, click `setup-start`, wait for `row-1-0`, then `click -Run <id> -Id cancel-button` and `wait -Run <id> -Id no-session-open`. The new session folder is gone while the kept folder from above stays; neither `kaigi-long.txt` nor `kaigi-long (2).txt` exists. (Cancelling the sole session in an otherwise empty library returns to `#workbench-screen` instead of `#no-session-open`.)
- **Finish instead.** To prove a finished file is whole, run `<media>/kaigi.wav` to 文字起こし済み (`-Timeout 120`). `kaigi.txt` has every row once; its session folder keeps `recognition.rsm` and its `record` says `status=done`.

## Gotchas

- Do not use `kaigi.wav` here. It can finish before the pause lands.
- `primary-action` is 一時停止 while running and 再開 while paused. Wait for the label before pressing again.
- Session ids are the 32-character folder names under `work\library\records`; read each `record` to see which recording it belongs to.
- `一時停止中…` with an ellipsis means the pause is still in progress. `一時停止` in `#strip-state` and `再開` on `#primary-action` are the settled state.
- As soon as `#cancel-button` is pressed once, `#primary-action` and `#strip-state` read `中止しています…` and `#cancel-button` immediately changes to `強制終了`; pressing `#cancel-button` a second time kills the worker immediately (and the host kills it automatically after 5 seconds if it has not exited). `#work-stop-<id>` keeps the label `中止` while cancelling, and pressing it again also triggers force-kill.
- Do not wait on `#new-recording` after cancel: `#new-recording` is always present in the sidebar. Wait on `#no-session-open` when other sessions exist, or `#workbench-screen` when the library becomes empty.
- `launch` sets `UMAYADO_RECORDS` to `work\library`; never point a run at the user's real library.
