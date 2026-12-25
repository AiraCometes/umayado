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

- **Open list.** Run `click -Run <id> -Id filter-trigger`. `tree -Id filter-list` shows `#filter-option-all` selected, `#filter-option-speaker-1` and `#filter-option-speaker-2`.
- **Choose one.** Run `click -Run <id> -Id filter-option-speaker-2`. The option turns `selected` and 全員 does not. The list stays open.
- **Close.** Run `key -Run <id> -Text "{ESC}"`, then `wait -Run <id> -Id filter-list -Gone`. `#filter-trigger` has `value='話者2'`, `#row-count` reads `4 / 9 行`, and only `#row-2-0`, `#row-3-0`, `#row-5-0` and `#row-6-0` remain. Save `tree -Label filtered` and `shot -Label filtered`.
- **Clear.** Open the list, click `filter-option-all`, close it. `#row-count` reads `9 行`.
- **File untouched.** `<media>/kaigi.txt` still has 9 lines.

## Gotchas

- While the list is open, `j`, `k`, `p`, `1`, `2`, `3`, Space and the arrows do nothing to the transcript. Close it first, or later steps look broken.
- The box is hidden when speaker separation is off or no speaker has been decided yet (unless a filter is already active).
- Switching to another session clears the speaker filter. Closing the list with Esc returns keyboard focus to `#filter-trigger`, so pressing Space on a finished session reopens the list.
- Row ids keep their original numbers under a filter, so `#row-2-0` is the third utterance, not the third visible row.
