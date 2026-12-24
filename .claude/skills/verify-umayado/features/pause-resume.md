# Pause, resume and cancel

The user can pause a running job, close the app, and later continue from the same place. Progress lives in a `.rsm` file beside the output. Cancelling removes it.

## Sub-features

- `pause-stop` pauses and keeps the rows and the `.rsm` file.
- `pause-resume` continues in the same window.
- `pause-restart` offers to continue after the app was closed.
- `pause-cancel` throws the job away and returns to the start screen.

## How to get to it (user POV)

- Press 一時停止, 再開 or 中止 above the transcript.
- Press Space to pause or resume.
- Open the same recording again after a restart.

## Driving it with umayado.ps1

Preconditions:

- The baseline in [README](./README.md).
- `<media>/kaigi-long.txt` and `<media>/kaigi-long.txt.rsm` do not exist.

- **Start.** Open `<media>/kaigi-long.wav`, choose a model if needed, click `setup-start`, then `wait -Run <id> -Id row-3-0 -Timeout 90`. The strip reads `文字起こし中`.
- **Pause.** Run `click -Run <id> -Id primary-action`, then `wait -Run <id> -Text 再開`. The strip reads `一時停止中`. Save `tree -Label paused` and note `#row-count`. `kaigi-long.txt.rsm` exists and `kaigi-long.txt` does not.
- **Restart.** Run `quit`, then `launch`, then open `kaigi-long.wav` again. The tree shows `途中までの記録があります`, `kaigi-long.txt.rsm` and `同じ設定なら続きから再開します`. Save `tree -Label resume-notice`.
- **Resume.** Click `setup-start` and `wait` for a row past the count at the pause (`-Id row-<count + 2>-0`). The rows from before the pause are back with the same text.
- **Resume in place.** Click `primary-action`, `wait -Text 再開`, click it again, and `wait -Text 文字起こし中`.
- **Cancel.** Run `click -Run <id> -Id cancel-button`, then `wait -Run <id> -Id workbench-open`. `kaigi-long.txt.rsm` is gone and there is no `kaigi-long.txt`.
- **Finish instead.** To prove the resumed file is whole, let it run to 完了 (`-Timeout 300`). `kaigi-long.txt` has every row once, with none doubled at the pause.

## Gotchas

- Do not use `kaigi.wav` here. It can finish before the pause lands.
- `primary-action` is 一時停止 while running and 再開 while paused. Wait for the label before pressing again.
- The resume notice needs the same output name, models and speaker setting. Changing one starts over or is refused.
- `一時停止中…` with an ellipsis means the pause is still in progress. 再開 on the button is the settled state.
