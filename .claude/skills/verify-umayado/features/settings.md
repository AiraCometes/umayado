# Settings

詳細設定 changes how transcripts look, which way `j` and `k` move, and where models are read from. Changes apply at once and are remembered the next time the app starts.

## Sub-features

- `settings-look` changes layout (卓, 標準, 対談), light or dark, color theme, font, size and line spacing, with a preview.
- `settings-keys` swaps the `j`/`k` direction.
- `settings-models` lists the models found and changes or rescans the folder.
- `settings-remember` keeps every choice, and the last models used, after a restart.
- `settings-leave` returns to the screen the user came from.

## How to get to it (user POV)

- Press 詳細設定 at the top right of the start screen or the transcript.
- Press `1`, `2` or `3` over a transcript to change only the layout.
- Leave with ← 戻る or Esc.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).

- **Open.** Run `click -Run <id> -Id settings-trigger`, then `wait -Run <id> -Id settings-back`. `#settings-nav-appearance` is selected.
- **Look.** Save `shot -Label look-before`. Run `click -Run <id> -Id mode-light` and `click -Run <id> -Id preset-taidan`. Both turn `selected` in `tree -Id preset-row` and `tree -Id theme-row`. `shot -Label look-after` shows the light theme.
- **Keys.** Run `click -Run <id> -Id settings-nav-controls`, then `click -Run <id> -Id jk-down-up`. `tree -Id jk-row` shows `j で下、k で上` selected.
- **Models.** Run `click -Run <id> -Id settings-nav-models`. `tree -Id models-settings` lists the ASR, VAD and diarization models with their counts, and `#models-folder-source` says where the folder came from.
- **Leave.** Run `click -Run <id> -Id settings-back`, then `wait -Run <id> -Id settings-back -Gone`.
- **Leave with Esc.** Open settings again, run `key -Run <id> -Text "{ESC}"`, then `wait -Run <id> -Id settings-back -Gone -Timeout 5`.
- **Remembered.** Run `quit` and `launch`. `work\settings.txt` has `mode=light`, `preset=taidan` and `jk_direction=j-down`. Open settings: the same choices are selected. Copy `settings.txt` into `evidence`.

## Gotchas

- **Leave with Esc fails as of d691596 (2026-12-24).** The settings screen stays open. The same `key` command does close a notice and the speaker list, so the key arrives. The screen is a `modal_trap()`, which Rune documents as having no Escape dismissal, so the Escape branch in `on_key` is not reached. The unit test calls `on_key` directly and passes. Keep reporting this step as failed until the app is fixed. Use ← 戻る to go on.
- `tree` without `-Id` prints every installed font here. Use `-Id preset-row`, `-Id theme-row`, `-Id palette-row` or `-Id size-row`.
- Dark is not a fixed default. `mode=system` follows Windows, so choose `mode-light` or `mode-dark` before comparing screenshots.
- 変更… for the models folder opens a folder dialog, which `open` does not drive.
