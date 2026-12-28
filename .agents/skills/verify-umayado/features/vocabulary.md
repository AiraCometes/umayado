# Vocabulary

In 詳細設定 → 用語, register a spelling and optional readings. A new job takes a snapshot of the list. Resuming an existing job uses its original terms.

## Sub-features

- Add a term, edit its spelling or readings, and remove it. Check the saved list after reopening settings.
- Check recognition and [review suggestions](./review.md) separately. Models without keyword support can still produce review suggestions.

## How to get to it (user POV)

Open 詳細設定, select 用語 and enter one term per line. Use `用語=読み,読み` for alternate readings. Add the term before starting the recording.

## Driving it with umayado.ps1

- Click `settings-trigger`, then `settings-nav-vocabulary`. Capture `tree -Id vocabulary-settings -Label terms-before`.
- Run `set -Id vocabulary-add-input -Text "Wi-Fi=ワイファイ"`, then `click -Id vocabulary-add-button`. Capture `tree -Id vocabulary-settings -Label terms-after`. Check the count and the value of `#vocabulary-term-<row-id>`. Read the ID from the tree.
- Leave with `settings-back` and [transcribe](./transcribe.md) `kaigi.wav` in a fresh session. Check `vocabulary.count=1` and `vocabulary.0=Wi-Fi=ワイファイ` in `work\library\records\<session-id>\record`.
- To exercise suggestions independently of ASR wording, [edit](./editing.md) a completed recognized row to `ワイファイの確認です。`. Save `tree -Label edited` and `shot -Label edited`. Click the button labelled Wi-Fi (`review-fix-text-0` for a single candidate). Expect `Wi-Fiの確認です。`. Click `edit-undo` to restore the reading and its suggestion, then again to restore the original text.
- Reopen 用語 and check the saved entry. Click the matching `vocabulary-remove-<row-id>`. Verify the count drops and the last removal restores `#vocabulary-empty`. The old session record should still contain its original entry.

## Gotchas

- A matching spelling alone cannot establish that the decoder used the term. Keep a baseline with the same model and recording and an empty list.
- With keyword recognition, some rows may lack word timing. Check row playback separately from word tracking and speech-rate findings.
- Inspect `#vocabulary-error` on a rejected change. After a concurrent edit, compare the draft with `#vocabulary-current-<row-id>` before retrying.
