# Settings

詳細設定 changes how many transcriptions run at once, which terms to recognize, how transcripts look, which way `j` and `k` move, which keys control playback while editing, and where models are read from. Changes apply at once and are remembered the next time the app starts.

## Sub-features

- `settings-transcript` sets 同時に進める数 (1 to 8) with `-` and `+`; it applies at once and is saved.
- `settings-vocabulary` stores terms and optional readings for future jobs. See [Vocabulary](./vocabulary.md).
- `settings-look` changes layout (卓, 標準, 対談), theme mode (システム, ライト, ダーク), color theme, font, size and line spacing, with a preview.
- `settings-keys` swaps the `j`/`k` direction.
- `settings-edit-keys` binds the four in-edit playback keys (`再生と停止`, `行の頭から再生`, `数秒戻る`, `数秒進む`), accepts chords including `Shift + Enter`, rejects conflicting keys with an inline error while keeping the previous binding, and resets all four back to defaults.
- `settings-models` lists the models found and changes or rescans the folder.
- `settings-remember` keeps every choice, and the last models used, after a restart.
- `settings-leave` returns to the screen the user came from.

## How to get to it (user POV)

- Press 詳細設定 at the bottom of the session list or at the top right of the start screen (or press モデル管理を開く on a missing-model prompt in setup to jump straight to モデル管理).
- Press `1`, `2` or `3` over a transcript to change only the layout.
- Leave with ← 戻る or Esc.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).

- **Open.** Run `click -Run <id> -Id settings-trigger`, then `wait -Run <id> -Id settings-back`. `#settings-nav-appearance` is selected by default; `#settings-nav-transcript` is first in the section list. `#settings-nav-vocabulary` (用語) follows 文字起こし.
- **Look.** While still on `#settings-nav-appearance` (click `settings-nav-appearance` first if coming from another tab), save `shot -Label look-before`. Run `click -Run <id> -Id mode-light` and `click -Run <id> -Id preset-taidan`. Both turn `selected` in `tree -Id preset-row` and `tree -Id theme-row`. `shot -Label look-after` shows the light theme.
- **Transcript count.** Run `click -Run <id> -Id settings-nav-transcript`. `#transcript-settings` shows 「同時に進める数」 with `#at-once-value` between `#at-once-dec` (`-`) and `#at-once-inc` (`+`); `-` is disabled at 1 and `+` at 8. Run `click -Run <id> -Id at-once-inc`, wait for `#at-once-value` to read `2 件`, and check `at_once=2` in `work\settings.txt` (`UMAYADO_SETTINGS` sets the exact settings file path; when unset it falls back to `%LOCALAPPDATA%\umayado\settings.txt`). With a waiting session and a non-held queue, raising the number starts it at once; lowering it stops nothing.
- **Keys.** Run `click -Run <id> -Id settings-nav-controls`, then `click -Run <id> -Id jk-down-up`. `tree -Id jk-row` shows `j で下、k で上` selected.
- **Edit playback keys.** Under `#controls-settings`, the four capture buttons are `#edit-key-toggle`, `#edit-key-play-row-start`, `#edit-key-skip-back` and `#edit-key-skip-forward` (defaults `Alt + P`, `Alt + ↑`, `Alt + ←`, `Alt + →`), with `#edit-keys-reset` disabled while default. Click `#edit-key-toggle` (label becomes `キーを押してください…`), press `{ESC}` to verify capture cancels without leaving settings. Click `#edit-key-toggle` and send `ctrl+p`, then `#edit-key-play-row-start` and send `shift+{ENTER}`: the buttons update to `Ctrl + P` and `Shift + Enter`, and `work\settings.txt` records `edit_key_toggle=ctrl+p` and `edit_key_play_row_start=shift+enter`. Click `#edit-key-skip-back` and send `ctrl+c` or `ctrl+p`: `#edit-key-error` appears and `#edit-key-skip-back` stays `Alt + ←`. Click `#edit-keys-reset` to restore all four defaults. To verify persistence across restart below, re-bind `#edit-key-toggle` to `ctrl+p` before quitting.
- **Models.** Run `click -Run <id> -Id settings-nav-models`. `tree -Id models-settings` lists the ASR, VAD and diarization models with their counts, and `#models-folder-source` says where the folder came from.
- **Leave.** Run `click -Run <id> -Id settings-back`, then `wait -Run <id> -Id settings-back -Gone`.
- **Leave with Esc.** Open settings again, run `key -Run <id> -Text "{ESC}"`, then `wait -Run <id> -Id settings-back -Gone -Timeout 5`.
- **Remembered.** Run `quit` and `launch`. `work\settings.txt` has `mode=light`, `preset=taidan`, `jk_direction=j-down`, `at_once=2`, and `edit_key_toggle=ctrl+p`. Open settings: the same choices are selected (check `#controls-settings` for `Ctrl + P` too). Copy `settings.txt` into `evidence`.

## Gotchas

- `tree` without `-Id` prints every installed font here. Use `-Id preset-row`, `-Id theme-row`, `-Id palette-row` or `-Id size-row`.
- Dark is not a fixed default. `mode=system` follows Windows, so choose `mode-light` or `mode-dark` before comparing screenshots.
- フォルダーを変更… (`models-change-folder`) opens a native folder dialog, which `open` does not drive. `models-rescan` (再読み込み) and `models-reset-folder` (既定に戻す, shown only when custom) are clickable buttons.
- For a settings change, inspect `work\settings.txt` after the control updates. The save runs synchronously. Check for a save error if the file still contains the previous value.
- If a notice banner is open, the first `Esc` dismisses the notice and a second `Esc` leaves settings.
