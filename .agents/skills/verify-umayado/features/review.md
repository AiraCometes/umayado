# Review suspicious rows

When a transcript has rows the app wants a second look at, a review bar sits above the transcript with a ruler over the audio timeline, reasons, speaker fixes, and confirm/dismiss decisions. Decisions live in the session's `review` sidecar, and speaker filtering hides matching review items until the user reveals them.

## Sub-features

- `review-bar` shows the ruler, previous/next buttons, open count, reason, speaker fixes, confirm/dismiss controls, and a coverage sentence; each row with an open finding shows a `#row-review-<row-key>` line.
- `review-ruler` maps open, filter-hidden, and checked findings to the audio timeline; clicking `#review-tick-<row-key>` jumps to that row.
- `review-nav` moves through open visible findings in audio order with wrap (`#review-prev` / `#review-next`, or `[` / `]` outside a text field); jumping to a hidden row clears the speaker filter and selects it.
- `review-quickfix` offers one-click speaker assignments for unknown or overlapping speakers (`#review-fix-speaker-<n>`, plus `#review-speaker-more` for the speaker menu), undoable with `Ctrl+Z`.
- `review-decisions` confirms (`#review-confirm` or `c`), dismisses (`#review-dismiss` or `x`), reopens the last decision (`#review-reopen-last`), and clears a row's decisions (`#review-clear`), persisting across restart in `work\library\records\<session-id>\review`.
- `review-hidden` shows how many open findings the speaker filter hides and reveals the first hidden one.
- `review-damaged` shows a notice for a damaged `review` file without blocking transcript edits or TXT export, and quarantines the damaged bytes as `review.damaged-<n>` on the next save.

## How to get to it (user POV)

- Transcribe a recording with speaker separation on or off; any open session with transcript rows shows the review bar above the rows, even when there are no findings yet.
- Press 前へ / 次へ or use `[` / `]`, and 確認済み / 印を消す or `c` / `x`, from the row area when no text field or edit is focused.
- Click a tick on the ruler, or a review row line, to select that finding's row; use 話者で絞り込み to hide rows, then click フィルタ外に N 件 to reveal them.
- Press 1つ前を取り消す to undo only the most recent confirm/dismiss decision, or 取り消す on a decided row to clear all of its decisions.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- Transcribe `kaigi.wav` per [transcribe.md](./transcribe.md), creating the session and `<media>/kaigi.txt`.

- **Plain mode.** Start a fresh transcription of `kaigi.wav` with speaker separation off (`click -Run <id> -Id diarize-off` before `setup-start`) and wait for 文字起こし済み. Save `tree -Id review-bar -Label review-plain` and `shot -Label review-plain`. `#review-bar` has `#review-ruler`, `#review-prev`, `#review-next`, `#review-count` (`要確認 N 件`), and `#review-coverage`; any suspect row also has `#row-review-<row-key>`. When N is 0, coverage reads `印の付く行はありませんでした。印のない行にも誤りが残ることがあります`; report that no suspect row appeared rather than counting suspect detection as verified.
- **Diarized ruler, navigation, and keys.** Transcribe `kaigi.wav` with speaker separation on (`diarize-on`). Save `tree -Id review-bar -Label review-diarized` and `shot -Label review-diarized`. `#review-ruler` holds a `#review-tick-<row-key>` for each marker (labels read `<time> 要確認|フィルタ外|確認済み <count> 件`); click one tick and verify the row is selected. With no text field focused, send `key -Text "]"` to move to the next open row, then `key -Text "["` to go back; `#review-count` changes from `要確認 N 件` to `1 / M` while an open visible row is selected, and `#review-reason` plus `#row-review-<row-key>` show its reasons. `#review-next` and `#review-prev` wrap at the ends.
- **One-click speaker QuickFix and Undo.** Select an open item whose reason is `話者不明` or `話者が重複（…）`. Its bar offers `#review-fix-speaker-1` (the candidate speaker's label) and `#review-speaker-more`. Click `#review-fix-speaker-1`; the row speaker changes, the open finding closes, and `#edit-undo` becomes enabled. Send `key -Text ctrl+z`; the original speaker and open review item return. If the real diarized fixture produces no unknown/overlapping row, record the QuickFix path as not verified on that run and do not edit session files to force it.
- **SpeakerFilter hidden and reveal.** With an open finding on a row of speaker 2, open `#filter-trigger`, choose `#filter-option-speaker-1`, and press `{ESC}`. `wait -Id review-hidden` succeeds and its label reads `フィルタ外に K 件` while `#review-count` still counts all open items. Click `#review-hidden`; `wait -Id review-hidden -Gone`, `#filter-trigger` reads `全員`, and the first hidden open row is selected and visible. Save `tree -Label review-revealed` and `shot -Label review-revealed`.
- **Confirm, dismiss, reopen-last, clear, restart.** Select an open item and click `#review-confirm` (or send `c`). `#review-count` decreases or advances, that row's `#row-review-<row-key>` line disappears, `#review-reopen-last` appears, and `work\library\records\<session-id>\review` contains a `mark|confirmed|…|crc=…` line. Select another open item and click `#review-dismiss` (or send `x`); the file gains `mark|dismissed|…`. Click `#review-reopen-last`; the last mark is removed, the item reopens, and selection returns to its row. Select a decided row (for example via its `#review-tick-<row-key>`); `#review-clear` appears, and clicking it removes the row's marks and reopens it. Confirm or dismiss one row, then run `quit`, `launch`, and click the saved `#session-<session-id>`. The decided row stays closed, has no `row-review-` line, is excluded from `#review-count`, shows `確認済み` or `印を消しました` when selected with `#review-clear` available, and `#review-reopen-last` is absent after restart. Copy the `review` file into `evidence`.
- **Damaged review notice and quarantine.** Quit, overwrite `work\library\records\<session-id>\review` externally with `version=1\nmark|broken\n`, then `launch` and open `#session-<session-id>`. `wait -Id strip-notice` succeeds with `壊れて読めない要確認の印がありました（1 件）。読めた分だけ戻しています。` (an unreadable header such as `version=2` shows `壊れて読めない要確認の印ファイルがありました`). Confirm rows remain and edits/export still work, then select an open item and click `#review-confirm`. Verify the session folder now holds `review.damaged-1` with the original damaged bytes and a fresh `version=1` `review` with `count=` and `mark|confirmed`; `record`, `edits`, `recognition.rsm`, and `<media>/kaigi.txt` stay unchanged. Copy both files into `evidence`.

## Gotchas

- `#review-bar` renders for every open session with rows, including plain (no speakers) and running sessions. `#review-ruler` is always present, but `#review-tick-*` and `#row-review-*` appear only for findings; `#review-count` counts open items including filter-hidden ones once no open visible row is selected.
- `[`, `]`, `c`, and `x` are ignored while a text field, inline edit, search field, dialog, menu, or speaker list is focused; use the bar buttons there. `#review-reopen-last` exists only in memory after a confirm/dismiss and disappears after restart, while `#review-clear` remains available on decided rows.
- QuickFix buttons appear only for open items that offer them (`SpeakerUnknown`, `SpeakerOverlap`, or candidate fixes); `#review-fix-text-<index>` is used for offered text fixes. A stale fix after the row changed is rejected with `行が変わったため、この候補は使えません。` and does not edit the row.
- A damaged `review` file is quarantined on the next save, not on load; the damaged notice stays until dismissed with `#notice-dismiss`. Do not edit `record`, `edits`, or `recognition.rsm` to reach any review state.
