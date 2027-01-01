# Play the recording from a row

The user listens to the recording from any transcript row. The playing row’s text is emphasized, other transcript text dims, and the list follows until the user moves selection or scrolls. Switching to another session stops playback, and a waiting session that already has saved rows can also be played.

## Sub-features

- `play-row` starts at the pressed row's time with a 300 ms pre-roll lead-in (including inserted `#row-ins-<id>` rows, time-adjusted rows, and waiting sessions that already have saved recognized rows).
- `play-toggle` stops and continues with `p` or `#play-button`; switching to another session stops playback. While editing a row or inside `#insert-row-dialog` / `#adjust-time-dialog`, use the customizable in-edit playback keys (see [editing.md](./editing.md) and [settings.md](./settings.md)).
- `play-highlight` highlights the text up to the current token boundary on rows with word timestamps, including speaker-only edits. Look for whole-row text emphasis on untimed, text-edited, inserted or time-adjusted rows. Speaker labels, timestamps and the selection background are separate cues.
- `play-select` moves the row selection with the keyboard (`j`/`k`/Up/Down) and stops automatic following (`PageUp`/`PageDown`/`Home`/`End`, scrolling, starting inline row edit, and suspicious-row review jumps also stop following).

## How to get to it (user POV)

- Press a transcript row (single-clicking a row plays it, except clicking the row currently open in `#row-body-edit` is a no-op and clicking another row commits the edit first; double-clicking opens inline edit; clicking `#row-time-*` opens time adjustment and clicking `#row-speaker-*` opens the speaker menu).
- Press ▶ 再生 or ⏸ 停止 in the header over the transcript, or `p`.
- Choose a row with `j`, `k` or Up/Down and press Enter.

## Driving it with umayado.ps1

Preconditions:

- `kaigi.wav` has been transcribed, 文字起こし済み is showing and the speaker list is closed.
- The machine has an audio output. The sound is audible to the user.

- **Press a row.** Run `click -Run <id> -Id row-4-0`, then `wait -Run <id> -Text "⏸ 停止" -Timeout 5`. Run `shot -Label playing` at once. In the picture, row 5 (`来月の予算は…`) is emphasized and the others are dim.
- **Stop.** Run `click -Run <id> -Id play-button`, then `wait -Run <id> -Text "▶ 再生" -Timeout 5`. `shot -Label stopped` shows every row at full strength.
- **Key.** Run `key -Run <id> -Text p` and wait for `⏸ 停止`, then `key -Run <id> -Text p` again and wait for `▶ 再生`.
- **Switch stops playback.** Start playback on a row (or on a waiting session that has saved rows), confirm `⏸ 停止`, then click a different session in `#sidebar`. Wait for `▶ 再生`; playback stops and the highlight clears. Clicking the already-open session does not stop playback.
- **Select.** Run `key -Run <id> -Text k` twice (with a brief pause or tree read before `shot` so the second frame renders), then `shot -Label selected`. The highlight has moved down two rows from the row pressed above, to row 7 (`資料は…`). With the default setting `k` moves down. With nothing selected yet, the first `k` selects the first visible row (`visible.start`).

## Gotchas

- Playback state is only the button label in the tree. The row highlight and the selection are visible only in a screenshot.
- `kaigi.wav` ends after 30 s and the button goes back to ▶ 再生 by itself. Do not read that as a working stop.
- While a popup menu, `#filter-list`, `#row-body-edit`, or a modal dialog is open, plain `p`, `j`, `k` and arrows do not drive transcript playback or selection.
- Space is not a playback toggle. Space acts on the open session's transcription job only (`Running` pauses, `Paused` or `Failed` with an existing recording asks to resume, `Waiting` and `Done` do nothing). If `#filter-trigger` holds keyboard focus after closing the speaker list with Esc, pressing Space on a `Done` session reopens `#filter-list` and blocks `p` until Esc closes it.
- Enter goes to the control that has keyboard focus, and after a job that is often a toolbar control: it opened the speaker list instead of playing. Report the Enter path as not verified unless the screenshot shows no focus ring.
- `click` proves the row responds and the state changes. It does not prove sound came out or matched the text.
- Playback rejects `.ogg`, `.oga` and `.opus` extensions regardless of case. The `#playback-notice` text is `この形式（Ogg/Opus）は再生できません。文字起こしはできます`. If the recording file is missing, `#playback-notice` reads `音声ファイルが見つかりません（移動または削除された可能性があります）` and `#play-button` is disabled.
