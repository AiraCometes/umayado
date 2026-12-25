# Play the recording from a row

The user listens to the recording from any transcript row. The row being heard is emphasized, the others dim, and the list follows.

## Sub-features

- `play-row` starts at the pressed row's time.
- `play-toggle` stops and continues.
- `play-highlight` emphasizes the row being heard and dims the rest.
- `play-select` moves the row selection with the keyboard.

## How to get to it (user POV)

- Press a transcript row.
- Press ▶ 再生 or ⏸ 止める in the header over the transcript, or `p`.
- Choose a row with `j`, `k` or the arrows and press Enter.

## Driving it with umayado.ps1

Preconditions:

- `kaigi.wav` has been transcribed, 文字起こし済み is showing and the speaker list is closed.
- The machine has an audio output. The sound is audible to the user.

- **Press a row.** Run `click -Run <id> -Id row-4-0`, then `wait -Run <id> -Text 止める -Timeout 5`. Run `shot -Label playing` at once. In the picture, row 5 (`来月の予算は…`) is emphasized and the others are dim.
- **Stop.** Run `click -Run <id> -Id play-button`, then `wait -Run <id> -Text "▶ 再生" -Timeout 5`. `shot -Label stopped` shows every row at full strength.
- **Key.** Run `key -Run <id> -Text p` and wait for `止める`, then `key -Run <id> -Text p` again and wait for `▶ 再生`.
- **Select.** Run `key -Run <id> -Text k` twice, then `shot -Label selected`. The highlight has moved down two rows from the row pressed above, to row 7 (`資料は…`). With the default setting `k` moves down. With nothing selected yet, the first `k` selects row 1.

## Gotchas

- Playback state is only the button label in the tree. The row highlight and the selection are visible only in a screenshot.
- `kaigi.wav` ends after 30 s and the button goes back to ▶ 再生 by itself. Do not read that as a working stop.
- Enter goes to the control that has keyboard focus, and after a job that is often a toolbar control: it opened the speaker list instead of playing. Report the Enter path as not verified unless the screenshot shows no focus ring.
- `click` proves the row responds and the state changes. It does not prove sound came out or matched the text.
- Ogg and Opus cannot be played, by design. The notice is `この形式（Ogg/Opus）は再生できません。文字起こしはできます`.
