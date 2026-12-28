---
name: verify-umayado
description: Drive the real umayado app on Windows (the desktop GUI, and the `umayado.exe` CLI) with real models and a two-speaker Japanese recording, and keep the evidence. Use when a change touches transcription, pause/resume, the speaker filter, playback, sessions, transcript editing (inline edits, row insertion, timestamp adjustment, TXT export, in-edit playback keys), suspicious-row review (ruler, navigation, quick fixes, confirm/dismiss decisions, review sidecar quarantine), registered terms and readings (用語), settings, the worker process or CLI output, or when asked to run, screenshot or prove umayado beyond its unit tests.
---

# Verify umayado

umayado turns a recording into a Japanese transcript. The primary surface is the
GUI (`crates/umayado-gui`), which runs `umayado.exe` as its worker process. The
same `umayado.exe` is also the CLI.

The script drives the **release build, unmodified**, through Windows UI Automation.
An element's `#id` in the UI tree is its `.key("...")` in
`crates/umayado-gui/src/` (`app.rs`, `app/sidebar.rs`, `app/menus.rs`, `app/dialogs.rs`, `app/undo.rs`, `app/review.rs`), so new controls are reachable without extra work.

Read [features/README.md](features/README.md) before driving a feature.

## The script

Everything goes through one script. Run it from the repo root:

```sh
pwsh -NoProfile -File .agents/skills/verify-umayado/scripts/umayado.ps1 <command> -Run <id> ...
```

The rest of this skill and the feature files write that as `umayado.ps1 <command> ...`.
It works from the fastsh MCP `run` tool as is. The built-in Bash and PowerShell tools need
`# allow-shell` on this machine.

| Command | Does |
| --- | --- |
| `prepare` | Build, stage, seed. Prints the run id every other command needs |
| `launch` | Start the GUI, wait until it is usable |
| `doctor` | Read-only check of the instance |
| `tree [-Id <key>] [-Label <name>]` | Print the UI tree under `-Id`. `-Label` saves it as evidence |
| `shot -Label <name>` | Save a PNG of the window. Works while other windows cover it |
| `click -Id <key>` or `-Name <text>` | Press a button, radio, option or transcript row |
| `rightclick -Id <key>` | Right-click from the element's centre with window messages |
| `focus -Id <key>` | Give keyboard focus to the element |
| `set -Id <key> -Text <text>` | Fill a text field |
| `key -Text <key>` | Send one key: `j`, `1`, `[`, `]`, `ctrl+k`, `ctrl+z`, `alt+p`, `alt+{UP}`, `alt+{LEFT}`, `alt+{RIGHT}`, `shift+{ENTER}`, `shift+{F10}`, `{F2}`, `{DELETE}`, `{SPACE}`, `{ENTER}`, `{ESC}`, `{UP}`, `{DOWN}`, `{LEFT}`, `{RIGHT}`, ... |
| `drag -Id <key> -Dx <px> -Dy <px>` | Drag from the element's centre by logical points |
| `open -Path <file>` | Press the open button and pick the file in the Windows dialog |
| `wait -Id <key>` or `-Text <text>` `[-Gone] [-Enabled] [-Timeout 60]` | Poll until it holds |
| `cli -Label <name> -CliArgs "<a>,<b>"` | Run the staged CLI, save stdout, stderr, command, exit code |
| `quit` | Close the window as a user does |
| `cleanup` | Stop what this run started, delete its scratch, keep its evidence |

`focus` drives keyboard focus through UI Automation, so keys typed with `key` go to that field even when no window can take the foreground. `drag` posts pointer messages to the app's own window from the element's centre; `Dx` and `Dy` are logical points. `rightclick` posts pointer messages to the app window at the element's centre.

A failed command prints `FAIL: ...` and exits 1. `cli` exits with the CLI's own code.

## Launch

```sh
umayado.ps1 prepare
umayado.ps1 launch -Run <id>
```

`prepare` builds both release binaries (about 3 minutes cold, seconds when nothing
changed) and copies them with `speech.dll` and its sibling `ggml*.dll` into
`V:\tmp\umayado-verify\<id>\work\bin`.
It synthesizes the recordings into `work\media`:

- `kaigi.wav`: 30 s, a woman and a man taking turns. 9 transcript rows, 話者1 has 5 and 話者2 has 4.
- `kaigi-long.wav`: the same meeting 12 times, 6 minutes. Long enough to pause.
- `not-audio.wav`: text with a `.wav` name.

`launch` prints `ready pid=<n>` once the start screen's open button is in the UI tree.
There is nothing to migrate. Settings start empty, in `work\settings.txt`, and sessions
start empty, in `work\library\records`.

These are not in git. `prepare` stops with a message when one is missing:

- `speech.dll` and the `ggml*.dll` files beside it: from `mise -C <repo> where github:nyosegawa/speech.cpp` after `mise install github:nyosegawa/speech.cpp`; `UMAYADO_DLL` overrides that path, else `target\release\speech.dll`. Run `mise install github:nyosegawa/speech.cpp` once per machine and version (or set `UMAYADO_DLL`). `prepare` stages the sibling `ggml*.dll` files too.
- Models: from `UMAYADO_MODELS`, else `V:\cache\umayado-models`. Needs a VAD and an ASR model, plus a diarization model for speakers.
- One female and one male `ja-JP` Windows speech voice.

`UMAYADO_VERIFY_ROOT` moves the output off `V:\tmp\umayado-verify`.

For the CLI alone, `prepare` is enough. Do not `launch`.

## Doctor

```sh
umayado.ps1 doctor -Run <id>
```

Run it first whenever something looks off. It exits 1 with a `BAD` line if the staged
build no longer matches the checkout, a staged file or model is missing, the process is
not the one this run started, or the window hangs, is minimized or has no UI tree.
After editing source, `prepare` a new run. The old one still runs the old build.

## Drive

Start with the feature file. The usual shape is act, `wait` for the result, then `tree`:

```sh
umayado.ps1 open  -Run <id> -Path V:/tmp/umayado-verify/<id>/work/media/kaigi.wav
umayado.ps1 click -Run <id> -Id asr-option-0
umayado.ps1 wait  -Run <id> -Id setup-start -Enabled
umayado.ps1 click -Run <id> -Id setup-start
umayado.ps1 wait  -Run <id> -Text 文字起こし済み -Timeout 120
```

- Prefer `-Id`. `-Name` takes the first focusable element containing the text.
- `tree -Id <key>` prints descendants of `#<key>`, not the element itself. To read a leaf control such as `#output-name-input`, pass a parent like `workbench-screen` or `strip`.
- Find an id with `tree`, or `rg '\.key\("' crates/umayado-gui/src`.
- Do not sleep. `wait` for a visible result.
- `--demo` and `--capture-suite` run a fake worker and fake audio on canned text. They
  show layout, not behavior. Never use them as proof that a feature works.

## Evidence

Everything goes to `V:\tmp\umayado-verify\<id>\evidence`. `actions.log` records every
action with its time, so labels only need to name the state.

A proof has all of these:

- The action and the state after it: `tree -Label` and `shot -Label` on both sides.
- The side effect, read from disk: the `.txt` contents, the session folder under
  `work\library\records` (its `record`, `recognition.rsm`, `edits`, `review`, and any `*.damaged-*`
  backups), `settings.txt`. Copy the files that prove it into `evidence`, because `cleanup` deletes `work`.
- The real path: the open dialog, buttons and keys a user has. No edits to `settings.txt`,
  `record` or a `recognition.rsm` file to reach a state.

Open each PNG and look at it. Row selection and playback highlighting exist only in
pixels, not in the tree.

Report an entry point you could not drive as not verified. Dragging a file onto the
window is one: this script cannot do it, and the open dialog does not stand in for it.

## Isolation

Runs do not share binaries, settings, recordings, or libraries, so several can run side by
side, and beside the user's own umayado. `launch` sets `UMAYADO_RECORDS` to `work\library`
so no run touches `%LOCALAPPDATA%\umayado`. They do share the CPU, so do not time anything
with two runs going. Playback comes out of the user's speakers: stop it as soon as it is
proved.

## Cleanup

```sh
umayado.ps1 cleanup -Run <id>
```

It closes the window, then stops any process still running from this run's own `work\bin`,
never by name alone. It deletes `work`, keeps `evidence` and lists it. Run it after failed
attempts too.
