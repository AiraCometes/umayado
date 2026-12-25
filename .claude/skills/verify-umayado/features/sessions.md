# Keep and reopen sessions

Every transcription job is saved as a session in the temporary library. Closing and launching the app again shows the list beside the transcript, and a click opens the session rebuilt from its journal just as it was left. The list can be searched and filtered, long names flow on hover or focus, and its right edge drags to change its width. Each row has a menu for opening, labels, archiving and deleting, and the label list can be edited while sessions keep their labels.

## Sub-features

- `sessions-list` shows the sessions with no session open until one is chosen.
- `sessions-open` rebuilds a finished session's rows, strip and header from its journal and its `record` file.
- `sessions-reopen-after-quit` keeps a finished session and a paused one across quit and launch, opens both from the list, and resumes the paused one to the end.
- `sessions-search` focuses the search field with Ctrl+K (unfolding the list), narrows at once with marked ranges, opens the first hit on Enter, moves into the list on Down, clears on Esc and leaves on a second Esc; the x clears too. Archive hits get their own heading and the running section shrinks to one line. Search text and filters are not saved.
- `sessions-filter` opens a menu from the filter button (or F) with labels then states and their counts, toggles several while staying open, moves with arrows and returns focus on Esc. A coloured button and a line under the top bar name the active filter with its hit count and 解除; no hits shows 当てはまるセッションはありません with 検索と絞り込みを解除.
- `sessions-names` keeps long row and header names on one line without dots, fading only the hidden side. Hover or keyboard focus waits 0.5 s, moves at 60 px/s, holds 1 s at the end and returns in 0.25 s, repeating; leaving resets at once. Fitting names stay still, a hidden search hit rests in view, and reduced motion shows the full name in a tooltip without moving.
- `sessions-width` drags the list's right edge between 220 px and the smaller of 460 px and window minus 340 px; 50 px past the minimum folds it, and dragging the left window edge back out unfolds at the previous width. Left/Right on the focused edge also changes width and folds at the minimum. Width and fold are saved in settings.
- `sessions-fold` hides the list with Ctrl+B or the fold button and brings it back.
- `sessions-new` opens the full setup screen from + or Ctrl+N and returns with ← 戻る when sessions exist.
- `sessions-busy` shows the busy text and keeps the running session open when another row is pressed.
- `sessions-missing` marks a session whose recording is gone with 録音なし and disables playback and resume.
- `sessions-menu` opens the row menu from ⋯ on hover or focus, right click, Shift+F10 or the menu key: 開く, ラベル…, アーカイブ or アーカイブから戻す, 削除…; keyboard choosing works, Esc returns focus to the row, and impossible items are disabled for the running session.
- `sessions-label` opens the label menu from the row's label ▼ or the strip's label when the row is hidden; choosing changes the label, ラベルを編集… opens the label dialog, and a change that hides a filtered row offers 元に戻す.
- `sessions-labels` edits labels in place: rename, add, move up/down and delete. Empty and duplicate names show the error under the field and keep typing; IME Enter does not save; deleting an unused label is immediate, an in-use label asks where its sessions go with the count, the last label cannot be deleted, and a deleted label leaves the filter.
- `sessions-archive` archives or brings back at once with 元に戻す for 8 seconds at the bottom of the list; archiving the open session keeps it open, and the running session cannot be archived.
- `sessions-delete` asks with the session's name and 録音と TXT は残ります。文字起こしはこのアプリから消えます。, focuses やめる, deletes a paused session, leaves 開いているセッションはありません when it was open, and leaves the recording and TXT bytes and times untouched.
- `sessions-undo` undoes an archive or a label change that hid a filtered row from the line at the bottom of the list.

## How to get to it (user POV)

- Click a session row, or focus the list and press Up/Down then Enter.
- Press Ctrl+Tab or Ctrl+Shift+Tab to walk the shown sessions.
- Press Ctrl+K to search the list, then type. Enter opens the first hit, Down enters the list, Esc clears and a second Esc leaves; click x to clear.
- Press F or the filter button to open the filter menu; Space or Enter toggles an option, arrows move, Esc closes.
- Hover a row or focus it by keyboard to flow a name that is too long.
- Drag the list's right edge to resize it, or focus the edge and press Left/Right; push it 50 px past the minimum to fold it.
- Press Ctrl+B or the fold button to hide or show the list.
- Press + or Ctrl+N for a new recording; ← 戻る returns to the list.
- Press Ctrl+O or ファイルを参照… to choose a recording.
- Hover or focus a row and press L for its label menu, A to archive or bring back, Delete to delete; ⋯, right click, Shift+F10 or the menu key open the row menu.
- Click the label in a row's second line (or the strip's label when the row is hidden) to choose a label or open ラベルを編集… from the label menu or the filter menu.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- `<media>/kaigi.txt` and `<media>/kaigi-long.txt` do not exist.
- `work\library\records` starts empty.

- **Finish one.** Follow [transcribe.md](./transcribe.md) for `kaigi.wav` to 文字起こし済み. Save `tree -Label done-list` and `shot -Label done-list`; `#sidebar` lists the session and the open rows equal `kaigi.txt`.
- **Pause another.** Run `click -Run <id> -Id new-recording`, then `open -Run <id> -Path <media>/kaigi-long.wav`. Choose a model if needed, click `setup-start`, wait for `row-3-0`, then `click -Run <id> -Id primary-action` and `wait -Run <id> -Text 再開 -Timeout 30`. Save `tree -Label paused-before-quit` and `shot -Label paused-before-quit`. Copy the session folder under `work\library\records` into `evidence`.
- **Busy refusal.** While `kaigi-long.wav` runs again, click the finished session's row. Wait for `文字起こしが終わるか一時停止すると` in `#strip-notice`, save `tree -Label busy`, and confirm the paused job's header is still showing.
- **Quit and launch again.** Run `quit`, then `launch -Run <id>`. The list shows both sessions and `#no-session-open` reads `開いているセッションはありません`; save `tree -Label relaunched` and `shot -Label relaunched`.
- **Open the finished one.** Run `click -Run <id> -Name "kaigi 未着手"` (or the row id read from `tree -Id sidebar`). Wait for `#row-count` `9 行`, save `tree -Label reopened-done` and `shot -Label reopened-done`. Its rows equal `kaigi.txt` line for line, and `#job-model` reads the model name in `#strip`.
- **Open the paused one.** Run `click -Run <id> -Name kaigi-long`, wait for `再開`, save `tree -Label reopened-paused` and `shot -Label reopened-paused`. Its rows equal the rows saved in `paused-before-quit`; the row itself carries its label and `一時停止`.
- **Resume to the end.** Run `click -Run <id> -Id primary-action`, wait for `文字起こし済み -Timeout 120`, save `tree -Label resumed-done` and `shot -Label resumed-done`. `kaigi-long.txt` has every row once; the reopened rows equal the TXT (send `{PGUP}` to the top and collect `tree` while sending `{PGDN}` to cover all 108 rows). The session folder keeps `recognition.rsm` and its `record` says `status=done`. Copy the TXT, `record` and journal into `evidence`.
- **Search by keyboard.** With sessions listed, run `focus -Run <id> -Id search-input`, then send letters one at a time with `key -Run <id> -Text k`, `a`, `i`, `g`, `i`; `tree -Id search-box` shows `value='kaigi'`, the rows narrow, and the matching letters are marked. Save `shot -Label typed-search-keyboard`. Press `key -Text {ENTER}` and check the first row is selected (and its transcript opens); save `tree -Label enter-opened-search-hit`. Press `{ESC}` to clear and check `value=''`; press `{ESC}` again to leave the field. Also try a hidden tail such as `録り直し` (use `set -Id search-input -Text 録り直し`, then save `shot -Label hidden-hit` so the hit sits inside the name), an empty result `ないはず` with `当てはまるセッションはありません` and `#session-filter-reset`, and a query that matches an archived session to see it under `#search-archive-heading`.
- **Filter.** Run `click -Run <id> -Id session-filter-trigger`, save `tree -Id session-filter-menu` and `shot -Label filter-menu-open`. `click -Id session-filter-label-1` toggles 未着手 while the menu stays open and counts update. `click -Id session-filter-state-failed` leaves no match: `tree -Id session-list` shows `当てはまるセッションはありません` and `#session-filter-reset`; save `shot -Label filter-state-failed-nothing`. Press `{ESC}` to close the menu (focus returns to `#session-filter-trigger`), check `#session-filter-line` names 失敗 and `#session-filter-count` says `0 件`. Click `#session-filter-reset` to clear both search and filter. Copy `work\settings.txt` to confirm neither search nor filter was written there.
- **Width.** With the list shown, run `tree -Id sidebar-grip` and note the border in a shot; `drag -Run <id> -Id sidebar-grip -Dx 60 -Dy 0` widens the list by 60 logical points. Save `shot -Label after-drag-wide`; measure the border pixels or read `sidebar_width=348` in `work\settings.txt`. Also try `drag -Id sidebar-grip -Dx -200 -Dy 0` to push past 220 px and see the list fold, and `drag` the left window edge outwards (or focus `#sidebar-grip` and use `key -Text {RIGHT}` / `{LEFT}`) to unfold and step 16 px at a time. Run `quit` and `launch -Run <id>`, then save `shot -Label relaunched-width`: the list keeps the width and fold from `work\settings.txt`.
- **Fold.** Run `click -Run <id> -Id fold-sidebar`, wait for `#sidebar -Gone` and `#fold-sidebar` in the header, save `shot -Label folded`, then click `fold-sidebar` again and wait for `#sidebar`.
- **New recording screen.** On the list, run `click -Run <id> -Id new-recording`. `#workbench-screen` fills the window without `#sidebar`, `#workbench-back` is present, and nothing has started. Click `#workbench-back` to return to the list.
- **Shortcuts.** Run `key -Text ctrl+k` and check `search-input` takes typed letters; with text in the field `key -Text ctrl+k` selects it so the next letter replaces it. Run `key -Text ctrl+b` twice and check the sidebar hides and returns. Run `key -Text ctrl+n` and check `#workbench-screen` opens, then `{ESC}` returns. With two sessions run `key -Text ctrl+tab` and check `#file-name` changes. The script sends all of these with messages to the app window only.
- **Row menu.** Focus a row with `focus -Id session-<id>`, then `key -Text shift+{F10}` opens the row menu; `click -Id session-more-<id>` or `rightclick -Id session-<id>` opens it too. Save `tree -Id row-menu` and `shot -Label row-menu`; press `{ESC}` and check focus is back on the row. On a focused row, `key -Text l` opens its label menu, `key -Text a` archives it, and `key -Text {DELETE}` opens the delete dialog. With the running session open, check `row-menu-archive` and `row-menu-delete` are disabled.
- **Label change and undo.** `click -Id session-label-<id>`, choose a label in `#label-menu`, save `tree -Id sidebar` and the `record` file. With a label filter hiding a row after the change, check `#undo-note` says ラベルを「…」にしました and `click -Id undo-action` brings the row back.
- **Label dialog.** Open `label-menu-edit` or `session-filter-edit-labels`; save `tree -Id label-dialog` and `shot -Label label-dialog`. Rename with `set -Id label-input-<n> -Text ...` then `focus` and `key -Text {ENTER}`; check empty and duplicate names show `#label-error-<n>` and keep the text. Add with `set -Id label-add -Text ...` and `click -Id label-add-button`. Move with `label-up-<n>`/`label-down-<n>`. `click -Id label-delete-<n>` deletes an unused label at once; an in-use label opens `#label-move-panel` with この N 件を移すラベル, `label-move-target` chooses the target and `label-move-confirm` deletes; the last label's delete button is disabled. Copy `work\library\labels` into evidence.
- **Archive, undo and bring back.** From `#row-menu-archive`, save `#undo-note` and `shot -Label archive-undo`; `click -Id undo-action` restores it. Archive again, open `#archive-toggle`, use `row-menu-archive` (now アーカイブから戻す) and undo. Check the open session stays open when archived.
- **Delete and file safety.** Open a paused session, use `row-menu-delete`, check `#delete-dialog` names the session, shows 録音と TXT は残ります。文字起こしはこのアプリから消えます。 and focuses `#delete-cancel`. Esc leaves it; confirm with `#delete-confirm`, check `#no-session-open` reads 開いているセッションはありません and its session folder is gone while its recording and any TXT keep their bytes and times. Copy the files into evidence.
- **Labels rebuilt notice.** Damage `work\library\labels` before launch, then launch and check `#strip-notice` mentions rebuilding labels; dismiss it with `#notice-dismiss`.

## Gotchas

- Row keys are `session-<32 hex>`; use `tree -Id sidebar` to read them, or `click -Name <recording name>`.
- Search keys are `search-box`, `search-input` (`value=` in `tree`), `search-clear`; filter keys are `session-filter-trigger`, `session-filter-menu` (`#session-filter-options`), `session-filter-label-1|2|3` (未着手, 修正中, 仕上げ済み), `session-filter-state-running|paused|failed|done`, `session-filter-line` (`session-filter-names`, `session-filter-count`, `session-filter-clear`) and `session-filter-reset` in the empty result. Header name keys are `flow-view-header-title` and `file-name`; list names use `flow-view-<row key>` and `flow-content-<row key>`. The resize edge is `sidebar-grip`, exposed as `Thumb`/`一覧の幅`.
- Use `focus -Id <field>` before `key` when the field should receive typewriter input; `set -Id <field> -Text ...` sets text through UI Automation. `key` with `ctrl+<letter>`, `ctrl+tab` and `ctrl+shift+tab` sets the window thread's key state and posts key messages to the app window only, with no global input and no foreground change. The real Japanese IME is not changed by the script; composition is covered by runtime tests through the IME commit/preedit path.
- `drag` takes logical `Dx`/`Dy` and posts pointer messages to the app window itself, so it works while another window covers it and never touches another window. Always confirm the result from a shot or `tree` and from `work\settings.txt`.
- Search and filter are per-run; width and fold are saved in `work\settings.txt` as `sidebar_width=` and `sidebar_folded=`. Copy that file into `evidence` after changing them.
- `open` clicks `new-recording` when the list is showing and no setup is open.
- The recording is referenced, never copied. Do not edit `record` or `recognition.rsm`; every proof reads the real files and the real UI.
- Stop playback at once if started: `click -Run <id> -Id play-button` until `▶ 再生` returns.
