# Edit transcript, speakers, session name and export TXT

The user can rename a session, edit row text (even while transcription is running), rename speakers across every row, change a single row's speaker, insert rows, adjust row timestamps without reordering, delete rows, undo and redo edits, control playback with customizable in-edit playback keys while editing or in row dialogs, and export to TXT without silently overwriting files changed outside the app.

## Sub-features

- `edit-session-name` renames the open session from the header (`#header-title-button` -> `#session-name-input`) or any session from the sidebar row menu (`#row-menu-rename` / `F2` -> `#rename-session-input`), and persists across relaunch.
- `edit-body` edits a row's text via right-click (`#transcript-menu-edit`), double-click, or `F2`/`e` -> `#row-body-edit`. Works on completed and running (`文字起こし中`) sessions without losing edits as new rows arrive.
- `edit-alt-playback` controls playback while `#row-body-edit` is focused or while `#insert-row-dialog` / `#adjust-time-dialog` is open, using the configured in-edit playback keys (defaults: `Alt+P` play/pause, `Alt+Up` row start, `Alt+Left`/`Alt+Right` 5-second seek; customizable in 詳細設定 → 操作).
- `edit-speakers` renames a speaker across all its rows (`#filter-edit-speakers` or `#transcript-menu-rename-speakers` -> `#speaker-input-<n>`), changes one row's speaker (`#transcript-menu-speaker` -> `#row-speaker-option-<n>` / `unknown` / `new`), and deletes a row (`#transcript-menu-delete` or `Delete`).
- `edit-undo-redo` undoes and redoes body, speaker, insert, timestamp, and delete operations (`#edit-undo`/`#edit-redo`, `Ctrl+Z`/`Ctrl+Y`/`Ctrl+Shift+Z`) and persists immediately to `work\library\records\<id>\edits`.
- `insert-row` inserts a missed utterance with speaker, body, and reaction-lag estimated timestamp via the header button (`#insert-row`, `Ctrl+I`) or row right-click menu (`#transcript-menu-insert-above` / `#transcript-menu-insert-below` -> `#insert-row-dialog`).
- `adjust-row-time` adjusts a row's timestamp later without changing row display or TXT order via clicking `#row-time-<row-key>` or right-click `#transcript-menu-adjust-time` -> `#adjust-time-dialog` (`-5秒`/`-1秒`/`+1秒`/`+5秒`, `現在の再生位置`, `ここから再生`, `mm:ss` / `h:mm:ss` input).
- `edit-export-txt` writes edited content to the `.txt` file (`#export-txt`), clears `TXT未更新`, and shows `#export-conflict-dialog` (`キャンセル` / `別名で保存…` / `上書きする`) instead of overwriting a `.txt` modified outside the app.

## How to get to it (user POV)

- Click the session title in the header, or right-click a session in the list and choose 名前を変更 (`F2`).
- Double-click a transcript row, right-click it and choose 本文を編集, or select a row and press `F2` or `e`.
- While editing a row, use the configured in-edit playback keys (defaults `Alt+P`, `Alt+↑`, `Alt+←`, `Alt+→`, customizable in 詳細設定 → 操作) to control playback; press `Enter` to commit or `Escape` to cancel.
- Open 話者の名前を編集… from the speaker filter menu or row right-click menu to rename a speaker across all rows; click a visible speaker label on a non-Plain row or choose 話者を変更… to reassign one row; choose 行を削除 or press `Delete` to remove a row. Use `Delete` with a transcript row selected and focus outside the session list. In the list it opens session deletion.
- Press 行を挿入 (`Ctrl+I`) in the header, or right-click a row and choose この上に挿入… / この下に挿入… to insert a missed utterance with an estimated timestamp.
- Click a row's timestamp or right-click and choose 時刻を調整… to adjust its timestamp without moving its position in the transcript.
- Press 元に戻す / やり直す in the header or `Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`. Below 480 px wide, use shortcuts or row menus for actions missing from the header.
- Press TXTに書き出す in the header.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- Transcribe `kaigi.wav` from [transcribe.md](./transcribe.md) so the 9-row session and `<media>/kaigi.txt` exist.

- **Rename session.** Click `header-title-button`, `wait -Id session-name-input`, `set -Id session-name-input -Text 月次定例`, `focus -Id session-name-input`, `key -Text {ENTER}`. `wait -Text 月次定例` succeeds in both the header and the sidebar.
- **Edit body and Alt playback.** Right-click `row-0-0`, click `transcript-menu-edit`, `wait -Id row-body-edit`, `focus -Id row-body-edit`. Send `key -Text alt+p` and `wait -Text "⏸ 停止"`; send `alt+{RIGHT}`, `alt+{LEFT}`, `alt+{UP}`, then `alt+p` and `wait -Text 再生`. `set -Id row-body-edit -Text 'おはようございます。定例を始めます。'`, `focus -Id row-body-edit`, `key -Text {ENTER}`, `wait -Id row-body-edit -Gone`. The sidebar row shows `TXT未更新` and `#edit-undo` is enabled.
- **Rename speaker, reassign row, delete row, undo/redo.** Click `filter-trigger` -> `filter-edit-speakers`, `set -Id speaker-input-1 -Text 田中`, press `{ENTER}`, click `speaker-dialog-close`. Right-click `row-2-0` -> `transcript-menu-speaker` -> `row-speaker-option-1`. Right-click `row-8-0` -> `transcript-menu-delete`; `wait -Text '8 行'`. Click `edit-undo` -> `wait -Text '9 行'`; click `edit-redo` -> `wait -Text '8 行'`.
- **Insert rows and adjust timestamps without reordering.** Continuing from the 8-row state above, right-click `row-2-0` -> `transcript-menu-insert-below` -> `wait -Id insert-row-dialog`. Pick `insert-speaker-option-1`, `set -Id insert-body-input -Text '補足です。'`, click `insert-time-m1`, click `insert-row-confirm` -> `wait -Text '9 行'`. Right-click `row-0-0` -> `transcript-menu-insert-above`, `set -Id insert-body-input -Text '冒頭の補足です。'`, click `insert-row-confirm` to insert at the top (`10 行`). Click `row-time-row-ins-1` -> `wait -Id adjust-time-dialog`, set `adjust-time-input` to `00:25`, click `adjust-time-confirm`. Verify in `tree -Id rows` that `#row-ins-1` stays at row 5 with time `00:00:25` (order unchanged), and undo/redo restores both timestamp and insertion. During playback (`play-button` -> `wait -Text "⏸ 停止"`), click `insert-row`, confirm `insert-time-use-playback` is enabled, send `alt+p`, close with `insert-row-cancel`, and confirm `wait -Text "▶ 再生"` succeeds.
- **Export TXT and protect external edits.** Click `export-txt` and `wait -Text TXT未更新 -Gone`; verify `<media>/kaigi.txt` has 10 lines with `[田中]`, the edited line, and the inserted rows in display order. Modify `<media>/kaigi.txt` externally, then click `export-txt` again. `wait -Id export-conflict-dialog` succeeds and `<media>/kaigi.txt` retains the external contents. Dismiss with `export-conflict-cancel`.
- **Persistence across restart.** Run `quit`, `launch`, click the saved `#session-<id>`. The renamed title, edited body, renamed speaker, inserted/adjusted rows, and 10-row count remain.
- **Live edit during transcription.** Start `kaigi-long.wav`, wait for `row-0-0`, right-click -> `transcript-menu-edit`, set text, press `{ENTER}`. Confirm `#strip-state` remains `文字起こし中`, the edited first row persists while later rows continue arriving, and `#txt-stale` appears; then click `cancel-button`.

## Gotchas

- `set` drives UI Automation `ValuePattern` and does not exercise a real Windows Japanese IME composition session. IME preedit/Enter non-commit and mid-composition `Alt` playback are verified in headless Rune Runtime tests (`crates/umayado-gui/src/app/editing_tests.rs`).
- `#insert-row-dialog` and `#adjust-time-dialog` are modal, so the background `#play-button` is hidden from the UI Automation tree while they are open (and `wait -Text 再生` will match `現在の再生位置`/`ここから再生`). Verify `alt+p` paused playback with `wait -Text "▶ 再生"` after closing the dialog.
- `#row-time-<row-key>` is not rendered in `対談` layout (default is `表形式`), and timestamp adjustment is disabled on provisional (`仮`) rows.
- In a completed session's sidebar row, `#txt-stale` is `a11y_hidden()` and `TXT未更新` is exposed on the row's label; during live transcription, the running session is in `#work-section` and `#txt-stale` is exposed on `#strip`.
- Stop playback promptly with `alt+p` once `⏸ 停止` is verified so audio does not keep playing through the user's speakers.
- Applying a review QuickFix (`#review-fix-speaker-<n>` or `#review-fix-text-<index>`) pushes one `EditOp` into `EditHistory` (persisted to `edits`, sets `TXT未更新`, undoable with `Ctrl+Z` together with its review finding), and row text/speaker/timestamp edits immediately recompute `#review-bar` and `#row-review-<row-key>` (see [review.md](./review.md)).
