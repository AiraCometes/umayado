# Keep and reopen records

Every transcription job is saved as a record in the temporary library. Closing and launching the app again shows the list beside the transcript, and a click opens the record rebuilt from its journal just as it was left. The list can be searched and filtered, long names flow on hover or focus, and its right edge drags to change its width.

## Sub-features

- `records-list` shows the records with no record open until one is chosen.
- `records-open` rebuilds a finished record's rows, strip and header from its journal and the record file.
- `records-reopen-after-quit` keeps a finished record and a paused one across quit and launch, opens both from the list, and resumes the paused one to the end.
- `records-search` focuses the search field with Ctrl+K (unfolding the list), narrows at once with marked ranges, opens the first hit on Enter, moves into the list on Down, clears on Esc and leaves on a second Esc; the x clears too. Archive hits get their own heading and the running section shrinks to one line. Search text and filters are not saved.
- `records-filter` opens a menu from the filter button (or F) with labels then states and their counts, toggles several while staying open, moves with arrows and returns focus on Esc. A coloured button and a line under the top bar name the active filter with its hit count and 解除; no hits shows 当てはまる記録はありません with 検索と絞り込みを解除.
- `records-names` keeps long row and header names on one line without dots, fading only the hidden side. Hover or keyboard focus waits 0.5 s, moves at 60 px/s, holds 1 s at the end and returns in 0.25 s, repeating; leaving resets at once. Fitting names stay still, a hidden search hit rests in view, and reduced motion shows the full name in a tooltip without moving.
- `records-width` drags the list's right edge between 220 px and the smaller of 460 px and window minus 340 px; 50 px past the minimum folds it, and dragging the left window edge back out unfolds at the previous width. Left/Right on the focused edge also changes width and folds at the minimum. Width and fold are saved in settings.
- `records-fold` hides the list with Ctrl+B or the fold button and brings it back.
- `records-new` opens the full setup screen from + or Ctrl+N and returns with ← 戻る when records exist.
- `records-busy` shows the busy text and keeps the running record open when another row is pressed.
- `records-missing` marks a record whose recording is gone with 録音なし and disables playback and resume.

## How to get to it (user POV)

- Click a record row, or focus the list and press Up/Down then Enter.
- Press Ctrl+Tab or Ctrl+Shift+Tab to walk the shown records.
- Press Ctrl+K to search the list, then type. Enter opens the first hit, Down enters the list, Esc clears and a second Esc leaves; click x to clear.
- Press F or the filter button to open the filter menu; Space or Enter toggles an option, arrows move, Esc closes.
- Hover a row or focus it by keyboard to flow a name that is too long.
- Drag the list's right edge to resize it, or focus the edge and press Left/Right; push it 50 px past the minimum to fold it.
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
- **Search by keyboard.** With records listed, run `focus -Run <id> -Id search-input`, then send letters one at a time with `key -Run <id> -Text k`, `a`, `i`, `g`, `i`; `tree -Id search-box` shows `value='kaigi'`, the rows narrow, and the matching letters are marked. Save `shot -Label typed-search-keyboard`. Press `key -Text {ENTER}` and check the first row is selected (and its transcript opens); save `tree -Label enter-opened-search-hit`. Press `{ESC}` to clear and check `value=''`; press `{ESC}` again to leave the field. Also try a hidden tail such as `録り直し` (use `set -Id search-input -Text 録り直し`, then save `shot -Label hidden-hit` so the hit sits inside the name), an empty result `ないはず` with `当てはまる記録はありません` and `#record-filter-reset`, and a query that matches an archived record to see it under `#search-archive-heading`.
- **Filter.** Run `click -Run <id> -Id record-filter-trigger`, save `tree -Id record-filter-menu` and `shot -Label filter-menu-open`. `click -Id record-filter-label-1` toggles 未着手 while the menu stays open and counts update. `click -Id record-filter-state-failed` leaves no match: `tree -Id record-list` shows `当てはまる記録はありません` and `#record-filter-reset`; save `shot -Label filter-state-failed-nothing`. Press `{ESC}` to close the menu (focus returns to `#record-filter-trigger`), check `#record-filter-line` names 失敗 and `#record-filter-count` says `0 件`. Click `#record-filter-reset` to clear both search and filter. Copy `work\settings.txt` to confirm neither search nor filter was written there.
- **Width.** With the list shown, run `tree -Id sidebar-grip` and note the border in a shot; `drag -Run <id> -Id sidebar-grip -Dx 60 -Dy 0` widens the list by 60 logical points. Save `shot -Label after-drag-wide`; measure the border pixels or read `sidebar_width=348` in `work\settings.txt`. Also try `drag -Id sidebar-grip -Dx -200 -Dy 0` to push past 220 px and see the list fold, and `drag` the left window edge outwards (or focus `#sidebar-grip` and use `key -Text {RIGHT}` / `{LEFT}`) to unfold and step 16 px at a time. Run `quit` and `launch -Run <id>`, then save `shot -Label relaunched-width`: the list keeps the width and fold from `work\settings.txt`.
- **Fold.** Run `click -Run <id> -Id fold-sidebar`, wait for `#sidebar -Gone` and `#fold-sidebar` in the header, save `shot -Label folded`, then click `fold-sidebar` again and wait for `#sidebar`.
- **New recording screen.** On the list, run `click -Run <id> -Id new-recording`. `#workbench-screen` fills the window without `#sidebar`, `#workbench-back` is present, and nothing has started. Click `#workbench-back` to return to the list.

## Gotchas

- Row keys are `record-<32 hex>`; use `tree -Id sidebar` to read them, or `click -Name <recording name>`.
- Search keys are `search-box`, `search-input` (`value=` in `tree`), `search-clear`; filter keys are `record-filter-trigger`, `record-filter-menu` (`#record-filter-options`), `record-filter-label-1|2|3` (未着手, 修正中, 仕上げ済み), `record-filter-state-running|paused|failed|done`, `record-filter-line` (`record-filter-names`, `record-filter-count`, `record-filter-clear`) and `record-filter-reset` in the empty result. Header name keys are `flow-view-header-title` and `file-name`; list names use `flow-view-<row key>` and `flow-content-<row key>`. The resize edge is `sidebar-grip`, exposed as `Thumb`/`一覧の幅`.
- Use `focus -Id <field>` before `key` when the field should receive typewriter input; `set -Id <field> -Text ...` sets text through UI Automation. `key -Text ctrl+k` uses a real chord and needs an interactive desktop; when the run has no foreground window, focus `search-input` directly (Ctrl+K itself is covered by runtime tests). The real Japanese IME is not changed by the script; composition is covered by runtime tests through the IME commit/preedit path.
- `drag` takes logical `Dx`/`Dy`; when another window covers the point the script posts the pointer messages to the app window itself. Always confirm the result from a shot or `tree` and from `work\settings.txt`.
- Search and filter are per-run; width and fold are saved in `work\settings.txt` as `sidebar_width=` and `sidebar_folded=`. Copy that file into `evidence` after changing them.
- `open` clicks `new-recording` when the list is showing and no setup is open.
- The recording is referenced, never copied. Do not edit `record` or `recognition.rsm`; every proof reads the real files and the real UI.
- Stop playback at once if started: `click -Run <id> -Id play-button` until `▶ 再生` returns.
- The archive line opens and closes archived records, but archiving a normal record is a later unit; do not expect a menu yet, and there is no label-editing item yet.
