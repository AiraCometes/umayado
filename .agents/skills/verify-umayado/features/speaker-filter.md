# Filter by speaker

When a transcript has speakers, the user can show only the rows of the people they choose. The file on disk does not change.

## Sub-features

- `filter-open` opens the list of speakers.
- `filter-choose` keeps the chosen speakers' rows and shows how many of the total remain.
- `filter-multi` keeps the list open so several people can be chosen.
- `filter-clear` returns to everyone.

## How to get to it (user POV)

- Press the 話者で絞り込み box in the header over the transcript (it reads 全員 at first).
- Move focus to it with Tab and press Enter or Space.

## Driving it with umayado.ps1

Preconditions:

- `kaigi.wav` has been transcribed with speaker separation on, and 文字起こし済み is showing.

- **Open list.** Run `click -Run <id> -Id filter-trigger`. `tree -Id filter-list` shows `#filter-option-all` selected, `#filter-option-speaker-1`, `#filter-option-speaker-2`, and `#filter-edit-speakers` (`話者の名前を編集…`).
- **Choose one.** Run `click -Run <id> -Id filter-option-speaker-2`. The option turns `selected` and 全員 does not. The list stays open.
- **Close.** Run `key -Run <id> -Text "{ESC}"`, then `wait -Run <id> -Id filter-list -Gone`. `#filter-trigger` has `value='話者2'`, `#row-count` shows the number of 話者2 rows over the original total. Compare the visible row IDs against the unfiltered tree for that speaker. Save `tree -Label filtered` and `shot -Label filtered`.
- **Multi-select.** Open the list with `click -Run <id> -Id filter-trigger`, click `filter-option-speaker-1` while `filter-option-speaker-2` is selected. Both stay `selected` and the list remains open; press `{ESC}`. `#filter-trigger` has `value='話者1, 話者2'` and `#row-count` reads `N / N 行` for a two-speaker transcript of N rows.
- **Clear.** Open the list, click `filter-option-all`, close it. `#row-count` reads `N 行`.
- **File untouched.** `<media>/kaigi.txt` is byte-identical to the unfiltered export.

## Gotchas

- While the list is open, all transcript and app-level shortcuts (`j`, `k`, `p`, `1`, `2`, `3`, `e`, `F2`, `Delete`, `f`, `[`, `]`, `c`, `x`, `Ctrl+*`, Space, arrows, Enter) are blocked from acting on the transcript. Inside `#filter-list`, `Up`/`Down`/`Home`/`End` move focus, `Space`/`Enter` toggle the focused speaker option (or open the rename dialog on `#filter-edit-speakers`), and `Esc`/`Tab`/`Shift+Tab` close the list and return focus to `#filter-trigger`.
- The box is visible whenever a filter is active or at least one speaker exists in the edited transcript. On a speaker-separation-off transcript it stays hidden until a speaker is manually assigned or inserted, and `Plain` rows remain visible even while filtered (`Unknown` and `Pending` rows are hidden). If editing or deleting leaves zero matching rows, `#filter-empty` (`選んだ話者の行はまだありません`) appears; inserting a row with a filtered-out speaker expands or clears the filter so the new row stays visible.
- Open suspicious-row review items hidden by the filter appear behind `#review-hidden` (`フィルタ外に N 件`) and muted ruler ticks; clicking `#review-hidden`, a hidden `#review-tick-<row-key>`, or `#review-reopen-last` targeting a hidden row automatically clears the speaker filter (see [review.md](./review.md)).
- Switching to another session clears the speaker filter; re-clicking the already-open session keeps it. Closing the list with Esc returns keyboard focus to `#filter-trigger`, so pressing Space on a finished session reopens the list (with focus landing on `#filter-option-all`).
- Recognized row ids keep their original numbers under a filter, so `#row-2-0` is the third utterance, not the third visible row. Inserted rows use `#row-ins-<id>`.
