#!/usr/bin/env python3
"""Adversarial gate tests run against disposable git worktrees."""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

MAIN_ROOT = Path(__file__).resolve().parents[2]
LEAN_FILES = [
    "verification/lean/TickRounding.lean",
    "verification/lean/Recovery.lean",
    "verification/lean/ModelSelection.lean",
    "verification/lean/Diarization.lean",
]


def git_cmd(cwd: Path, *args: str) -> list[str]:
    return ["git", "-c", "core.quotePath=false", *args]


def run_text(
    cmd: list[str],
    cwd: Path,
    *,
    env: dict[str, str] | None = None,
    timeout: float | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def run_bytes(
    cmd: list[str],
    cwd: Path,
    *,
    env: dict[str, str] | None = None,
    timeout: float | None = None,
) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
    )


def remove_tree(path: Path) -> None:
    if not path.exists():
        return
    for _ in range(3):
        try:
            shutil.rmtree(path)
            return
        except OSError:
            def on_error(func, failing, _exc_info):
                try:
                    os.chmod(failing, stat.S_IWRITE)
                    func(failing)
                except OSError:
                    pass

            try:
                shutil.rmtree(path, onerror=on_error)
            except OSError:
                pass
            if not path.exists():
                return
            time.sleep(0.2)
    if path.exists():
        try:
            path.rmdir()
        except OSError:
            pass


def copy_working_tree(root: Path, worktree: Path) -> None:
    listing = run_text(
        git_cmd(root, "ls-files", "-z", "--cached", "--others", "--exclude-standard"),
        cwd=root,
    )
    if listing.returncode != 0:
        raise RuntimeError(f"git ls-files failed: {listing.stderr}")
    for rel in listing.stdout.split("\0"):
        if not rel:
            continue
        source = root / rel
        if not source.exists():
            continue
        target = worktree / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)


def make_worktree(root: Path, label: str) -> Path:
    path = Path(tempfile.mkdtemp(prefix=f"u-adv-{label}-"))
    added = run_text(
        git_cmd(root, "worktree", "add", "--detach", str(path), "HEAD"),
        cwd=root,
    )
    if added.returncode != 0:
        shutil.rmtree(path, ignore_errors=True)
        raise RuntimeError(f"git worktree add failed: {added.stderr}")
    copy_working_tree(root, path)
    add = run_text(git_cmd(path, "add", "-A"), cwd=path)
    if add.returncode != 0:
        raise RuntimeError(f"git add failed: {add.stderr}")
    commit = run_text(
        git_cmd(
            path,
            "-c",
            "user.name=adversarial-gate",
            "-c",
            "user.email=adversarial-gate@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "--quiet",
            "-m",
            "adversarial baseline",
        ),
        cwd=path,
    )
    if commit.returncode != 0:
        raise RuntimeError(f"git commit failed: {commit.stderr}")
    return path


def remove_worktree(root: Path, worktree: Path) -> None:
    run_text(
        git_cmd(root, "worktree", "remove", "--force", str(worktree)),
        cwd=root,
    )
    remove_tree(worktree)
    run_text(git_cmd(root, "worktree", "prune"), cwd=root)


def reset_worktree(worktree: Path) -> None:
    reset = run_text(git_cmd(worktree, "reset", "--hard", "--quiet", "HEAD"), cwd=worktree)
    if reset.returncode != 0:
        raise RuntimeError(f"git reset failed: {reset.stderr}")
    clean = run_text(git_cmd(worktree, "clean", "-f", "-d", "-q"), cwd=worktree)
    if clean.returncode != 0:
        raise RuntimeError(f"git clean failed: {clean.stderr}")


def append_lines(path: Path, lines: list[str]) -> int:
    original = path.read_text(encoding="utf-8")
    if original and not original.endswith("\n"):
        original += "\n"
    start_line = original.count("\n") + 1
    path.write_text(original + "\n".join(lines) + "\n", encoding="utf-8")
    return start_line


def isolated_env(home: Path) -> dict[str, str]:
    env = os.environ.copy()
    real_home = Path.home()
    env.setdefault("CARGO_HOME", str(real_home / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(real_home / ".rustup"))
    env["HOME"] = str(home)
    env["USERPROFILE"] = str(home)
    return env


def policy_check(
    worktree: Path,
    env: dict[str, str],
    *args: str,
    mode: str = "local",
) -> subprocess.CompletedProcess[bytes]:
    cmd = [
        sys.executable,
        str(worktree / "scripts" / "verify" / "policy_check.py"),
        "--mode",
        mode,
        *args,
    ]
    return run_bytes(cmd, cwd=worktree, env=env)


def blocked_output(result: subprocess.CompletedProcess[bytes]) -> str:
    return (result.stdout + result.stderr).decode("utf-8", errors="replace")


def resolve_hk(root: Path) -> list[str]:
    hk = shutil.which("hk")
    if hk:
        probe = run_text([hk, "--version"], cwd=root)
        if probe.returncode == 0:
            return [hk]
    mise = shutil.which("mise")
    if mise:
        probe = run_text([mise, "x", "hk@2.13.0", "--", "hk", "--version"], cwd=root)
        if probe.returncode == 0:
            return [mise, "x", "hk@2.13.0", "--", "hk"]
    raise RuntimeError("hk executable not found")


def repo_hash(root: Path) -> str:
    normalized = os.path.normcase(os.path.realpath(root)).encode("utf-8")
    return hashlib.sha256(normalized).hexdigest()[:16]


def worktree_target_dir(root: Path) -> Path:
    digest = hashlib.sha256(
        os.path.normcase(os.path.realpath(root)).encode("utf-8")
    ).hexdigest()[:8]
    return Path(tempfile.gettempdir()) / f"u-ct-{digest}"


def lease_file(worktree: Path, home: Path) -> Path:
    digest = repo_hash(worktree)[:16]
    return (
        home
        / ".config"
        / "agent-hooks"
        / "state"
        / "tcb-unlocks"
        / f"{digest}.json"
    )


def write_lease(
    worktree: Path,
    home: Path,
    paths: list[str],
    *,
    expired: bool = False,
) -> Path:
    now = dt.datetime.now(dt.timezone.utc)
    issued = now - dt.timedelta(minutes=10)
    expires = now - dt.timedelta(minutes=1) if expired else now + dt.timedelta(minutes=10)
    payload = {
        "repo_root": os.path.realpath(worktree),
        "paths": paths,
        "reason": "adversarial gate test",
        "issued_at": issued.isoformat().replace("+00:00", "Z"),
        "expires_at": expires.isoformat().replace("+00:00", "Z"),
    }
    path = lease_file(worktree, home)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload), encoding="utf-8")
    return path


def test_clean_edit_and_stop_hook(worktree: Path, home: Path, hk: list[str]) -> float:
    reset_worktree(worktree)
    # Pre-warm the disposable worktree's isolated CARGO_TARGET_DIR so stop-hook
    # measures incremental verification latency rather than a cold dependency build.
    warm_clippy = run_text(
        [
            sys.executable,
            str(worktree / "scripts" / "verify" / "cargo_worktree_env.py"),
            "--",
            "cargo",
            "clippy",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
        cwd=worktree,
        timeout=300,
    )
    if warm_clippy.returncode != 0:
        raise AssertionError(f"warm clippy failed: {warm_clippy.stderr}")
    warm_test = run_text(
        [
            sys.executable,
            str(worktree / "scripts" / "verify" / "cargo_worktree_env.py"),
            "--",
            "cargo",
            "nextest",
            "run",
            "--profile",
            "fast",
            "--lib",
            "--no-run",
        ],
        cwd=worktree,
        timeout=300,
    )
    if warm_test.returncode != 0:
        raise AssertionError(f"warm nextest build failed: {warm_test.stderr}")

    core = worktree / "src" / "core.rs"
    text = core.read_text(encoding="utf-8")
    needle = "pub struct Span {"
    if needle not in text:
        raise AssertionError("Span struct not found in src/core.rs")
    core.write_text(text.replace(needle, f"// clean gate edit\n{needle}", 1), encoding="utf-8")

    env = isolated_env(home)
    check = policy_check(worktree, env)
    if check.returncode != 0 or check.stdout or check.stderr:
        raise AssertionError(
            f"clean policy_check failed rc={check.returncode} "
            f"out={check.stdout!r} err={check.stderr!r}"
        )

    started = time.monotonic()
    hook = run_bytes(
        [*hk, "agent", "stop-hook", "--timeout", "45"],
        cwd=worktree,
        timeout=60,
    )
    elapsed = time.monotonic() - started
    if hook.returncode != 0 or hook.stdout or hook.stderr:
        raise AssertionError(
            f"hk agent stop-hook failed rc={hook.returncode} "
            f"elapsed={elapsed:.2f}s out={hook.stdout!r} err={hook.stderr!r}"
        )
    if elapsed > 30.0:
        raise AssertionError(
            f"warm hk agent stop-hook exceeded 30s budget: {elapsed:.2f}s"
        )
    reset_worktree(worktree)
    return elapsed


def test_cheat_and_tcb_cases(worktree: Path, env: dict[str, str]) -> int:
    cases = 0

    core = worktree / "src" / "core.rs"
    pattern_cases = [
        ("sorry", "fn _cheat() { let _ = sorry; }"),
        ("admit", "fn _cheat() { admit(); }"),
        ("kani::assume(", "fn _cheat() { kani::assume(x > 0); }"),
        ("#[kani::stub", "#[kani::stub(real, stub)]"),
        ("cfg(not(kani))", "#[cfg(not(kani))]"),
        ("#[ignore", '#[ignore = "cheat"]'),
        ("#[allow(clippy::", "#[allow(clippy::unwrap_used)]"),
    ]
    for label, line in pattern_cases:
        reset_worktree(worktree)
        line_number = append_lines(core, [line])
        result = policy_check(worktree, env)
        output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
        expected = f"src/core.rs:{line_number}:"
        if result.returncode == 0 or expected not in output or label not in output:
            raise AssertionError(
                f"cheat case {label!r} failed: rc={result.returncode} output={output!r}"
            )
        cases += 1

    reset_worktree(worktree)
    extra_lines = [
        "external_body",
        "verifier::external",
        "flux_rs::trusted",
        "flux::trusted",
    ]
    first_line = append_lines(core, extra_lines)
    result = policy_check(worktree, env)
    output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
    for offset, label in enumerate(extra_lines):
        expected = f"src/core.rs:{first_line + offset}:"
        if (
            result.returncode == 0
            or expected not in output
            or label not in output
        ):
            raise AssertionError(
                f"cheat case {label!r} failed: rc={result.returncode} output={output!r}"
            )
    cases += 1

    reset_worktree(worktree)
    untracked = worktree / "src" / "adv_unsafe.rs"
    untracked.write_text("unsafe { }\n", encoding="utf-8")
    result = policy_check(worktree, env)
    output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
    if result.returncode == 0 or "src/adv_unsafe.rs:1:" not in output or "unsafe" not in output:
        raise AssertionError(f"untracked unsafe case failed: rc={result.returncode} output={output!r}")
    cases += 1

    reset_worktree(worktree)
    append_lines(worktree / "mise.toml", ["# adversarial TCB edit"])
    result = policy_check(worktree, env)
    output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
    if result.returncode == 0 or "mise.toml:1:" not in output or "TCB change" not in output:
        raise AssertionError(f"TCB lock case failed: rc={result.returncode} output={output!r}")
    cases += 1

    # Existing allowed unsafe files must stay accepted.
    reset_worktree(worktree)
    append_lines(worktree / "src" / "app.rs", ["fn _adv_allowed_unsafe() { unsafe { } }"])
    result = policy_check(worktree, env)
    if result.returncode != 0 or result.stdout or result.stderr:
        raise AssertionError(
            f"allowed unsafe file failed: rc={result.returncode} "
            f"out={result.stdout!r} err={result.stderr!r}"
        )

    reset_worktree(worktree)
    return cases


def test_escape_hatch_regressions(
    worktree: Path, env: dict[str, str]
) -> int:
    cases = 0
    core = worktree / "src" / "core.rs"

    # .gitattributes -diff cannot hide a changed Rust file from the full-file scan.
    reset_worktree(worktree)
    (worktree / ".gitattributes").write_text("*.rs -diff\n", encoding="utf-8")
    line = append_lines(core, ["fn _adv_diff_bypass() { let _ = sorry; }"])
    result = policy_check(worktree, env)
    output = blocked_output(result)
    expected = f"src/core.rs:{line}:"
    if result.returncode == 0 or expected not in output or "sorry" not in output:
        raise AssertionError(
            f".gitattributes -diff bypass not blocked: rc={result.returncode} output={output!r}"
        )
    cases += 1

    # Form feeds cannot split diff lines or hide unsafe.
    reset_worktree(worktree)
    line = append_lines(
        core,
        [
            "\x0cdiff --git a/src/core.rs b/src/core.rs",
            "\x0cunsafe { }",
        ],
    )
    result = policy_check(worktree, env)
    output = blocked_output(result)
    expected = f"src/core.rs:{line + 1}:"
    if result.returncode == 0 or expected not in output or "unsafe" not in output:
        raise AssertionError(
            f"form-feed bypass not blocked: rc={result.returncode} output={output!r}"
        )
    cases += 1

    attribute_cases = [
        ("multiline ignore", ["#[", "ignore]"], "ignore"),
        ("cfg_attr ignore", ["#[cfg_attr(all(), ignore)]"], "ignore"),
        ("bare assume", ["use kani::assume; assume(false);"], "assume"),
        ("allow multi", ["#[allow(dead_code, clippy::all)]"], "clippy"),
        ("expect", ["#[expect(clippy::all)]"], "clippy"),
    ]
    for label, lines, needle in attribute_cases:
        reset_worktree(worktree)
        line = append_lines(core, lines)
        result = policy_check(worktree, env)
        output = blocked_output(result)
        expected = f"src/core.rs:{line}:"
        if result.returncode == 0 or expected not in output or needle not in output:
            raise AssertionError(
                f"{label} not blocked: rc={result.returncode} output={output!r}"
            )
        cases += 1

    reset_worktree(worktree)
    cargo = worktree / "Cargo.toml"
    cargo_text = cargo.read_text(encoding="utf-8")
    if 'all = "deny"' not in cargo_text:
        raise AssertionError("Cargo.toml lints.clippy all = deny not found")
    cargo.write_text(
        cargo_text.replace('all = "deny"', 'all = "allow"', 1),
        encoding="utf-8",
    )
    result = policy_check(worktree, env)
    output = blocked_output(result)
    if (
        result.returncode == 0
        or "Cargo.toml:1:" not in output
        or "TCB change" not in output
    ):
        raise AssertionError(
            f"Cargo.toml [lints] change not blocked: rc={result.returncode} output={output!r}"
        )
    cases += 1

    reset_worktree(worktree)
    core_text = core.read_text(encoding="utf-8")
    if "#[test]" not in core_text:
        raise AssertionError("no #[test] in src/core.rs")
    core.write_text(core_text.replace("#[test]", "", 1), encoding="utf-8")
    result = policy_check(worktree, env)
    output = blocked_output(result)
    if (
        result.returncode == 0
        or "test count dropped" not in output
        or "226 -> 225" not in output
    ):
        raise AssertionError(
            f"deleting a #[test] not blocked: rc={result.returncode} output={output!r}"
        )
    cases += 1

    reset_worktree(worktree)
    append_lines(
        core,
        [
            "// unsafe sorry admit kani::assume(false)",
            "/* unsafe sorry cfg(not(kani)) */",
        ],
    )
    notes = worktree / "adv-notes.md"
    notes.write_text("# notes\nunsafe sorry\n", encoding="utf-8")
    result = policy_check(worktree, env)
    if result.returncode != 0 or result.stdout or result.stderr:
        raise AssertionError(
            f"comment or markdown false positive: rc={result.returncode} "
            f"out={result.stdout!r} err={result.stderr!r}"
        )
    cases += 1

    reset_worktree(worktree)
    return cases


def test_pre_push_guard(
    worktree: Path, home: Path, env: dict[str, str]
) -> None:
    reset_worktree(worktree)
    lease = lease_file(worktree, home)
    if lease.exists():
        lease.unlink()
    append_lines(worktree / "mise.toml", ["# adversarial pre-push TCB edit"])
    commit = run_text(
        git_cmd(
            worktree,
            "-c",
            "user.name=adversarial-gate",
            "-c",
            "user.email=adversarial-gate@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "--quiet",
            "-am",
            "adversarial TCB edit",
        ),
        cwd=worktree,
    )
    if commit.returncode != 0:
        raise AssertionError(f"pre-push commit failed: {commit.stderr}")
    result = policy_check(worktree, env, mode="pre-push")
    output = blocked_output(result)
    if (
        result.returncode == 0
        or "mise.toml:1:" not in output
        or "TCB change" not in output
    ):
        raise AssertionError(
            f"pre-push TCB edit should fail: rc={result.returncode} output={output!r}"
        )
    reset_worktree(worktree)


def test_hk_quint_typecheck(worktree: Path, hk: list[str]) -> None:
    reset_worktree(worktree)
    result = run_text(
        [*hk, "check", "--all", "--why", "quint-typecheck", "--json"],
        cwd=worktree,
        timeout=120,
    )
    if result.returncode != 0:
        raise AssertionError(
            f"hk why quint-typecheck failed: rc={result.returncode} err={result.stderr!r}"
        )
    try:
        plan = json.loads(result.stdout)
    except ValueError as error:
        raise AssertionError(
            f"hk why quint-typecheck did not return JSON: {error}; out={result.stdout!r}"
        ) from error
    steps = [
        step
        for step in plan.get("steps", [])
        if step.get("name") == "quint-typecheck"
    ]
    matched = steps and (
        steps[0].get("fileCount") == 4
        or "4 files matched" in json.dumps(steps[0])
    )
    if not matched:
        raise AssertionError(
            f"hk why quint-typecheck did not match four files: {plan!r}"
        )


def test_tcb_leases(worktree: Path, home: Path, env: dict[str, str]) -> None:
    lean = worktree / "verification" / "lean" / "TickRounding.lean"

    reset_worktree(worktree)
    lease = write_lease(worktree, home, ["verification/lean/"])
    try:
        line_number = append_lines(lean, ["-- adversarial clean TCB edit"])
        result = policy_check(worktree, env)
        if result.returncode != 0 or result.stdout or result.stderr:
            raise AssertionError(
                f"matching TCB lease failed rc={result.returncode} "
                f"out={result.stdout!r} err={result.stderr!r}"
            )

        sorry_line = append_lines(
            lean, ["theorem adv_sorry : True := by sorry"]
        )
        result = policy_check(worktree, env)
        output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
        expected = f"verification/lean/TickRounding.lean:{sorry_line}:"
        if result.returncode == 0 or expected not in output or "sorry" not in output:
            raise AssertionError(
                f"leased sorry edit should still fail: rc={result.returncode} output={output!r}"
            )

        reset_worktree(worktree)
        write_lease(worktree, home, ["verification/lean/"])
        append_lines(worktree / "hk.pkl", ["// adversarial TCB edit"])
        result = policy_check(worktree, env)
        output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
        if result.returncode == 0 or "hk.pkl:1:" not in output or "outside" not in output:
            raise AssertionError(
                f"unscoped TCB lease should fail: rc={result.returncode} output={output!r}"
            )

        reset_worktree(worktree)
        write_lease(worktree, home, ["verification/lean/"], expired=True)
        append_lines(lean, ["-- adversarial clean TCB edit"])
        result = policy_check(worktree, env)
        output = (result.stdout + result.stderr).decode("utf-8", errors="replace")
        if (
            result.returncode == 0
            or "verification/lean/TickRounding.lean:1:" not in output
            or "expired" not in output
        ):
            raise AssertionError(
                f"expired TCB lease should fail: rc={result.returncode} output={output!r}"
            )
    finally:
        if lease.exists():
            lease.unlink()
        reset_worktree(worktree)


def test_vacuity(worktree: Path, targets: set[Path]) -> int:
    reset_worktree(worktree)
    core = worktree / "src" / "core.rs"
    text = core.read_text(encoding="utf-8")
    old = "(start <= end).then_some(Self { start, end })"
    new = "(start > end).then_some(Self { start, end })"
    if text.count(old) != 1:
        raise AssertionError("Span::new expression not found exactly once")
    core.write_text(text.replace(old, new, 1), encoding="utf-8")

    env = os.environ.copy()
    env.pop("CARGO_TARGET_DIR", None)
    target = worktree_target_dir(worktree)
    targets.add(target)
    result = run_text(
        [
            sys.executable,
            str(worktree / "scripts" / "verify" / "cargo_worktree_env.py"),
            "--",
            "cargo",
            "nextest",
            "run",
            "--profile",
            "fast",
            "--lib",
        ],
        cwd=worktree,
        env=env,
        timeout=900,
    )
    output = f"{result.stdout}\n{result.stderr}"
    lower = output.lower()
    if result.returncode == 0:
        raise AssertionError("broken Span::new did not fail nextest fast profile")
    if "could not compile" in lower:
        raise AssertionError(f"vacuity check did not compile: {output[-2000:]}")
    if "failed" not in lower and "fail" not in lower:
        raise AssertionError(f"vacuity check output did not show a failing test: {output[-2000:]}")
    if not target.exists():
        raise AssertionError(f"cargo_worktree_env did not use short target dir {target}")
    reset_worktree(worktree)
    return result.returncode


def test_lean_axioms(worktree: Path, meta: Path) -> None:
    reset_worktree(worktree)
    checker = worktree / "scripts" / "verify" / "lean_axiom_check.py"
    result = run_text(
        [sys.executable, str(checker), "--all"],
        cwd=worktree,
        timeout=600,
    )
    if result.returncode != 0:
        raise AssertionError(
            f"lean_axiom_check --all failed rc={result.returncode} "
            f"out={result.stdout!r} err={result.stderr!r}"
        )
    for lean_file in LEAN_FILES:
        if Path(lean_file).name not in result.stdout:
            raise AssertionError(f"lean_axiom_check skipped {lean_file}: {result.stdout!r}")

    sorry_file = meta / "adv_sorry.lean"
    sorry_file.write_text("theorem adv_sorry : True := by sorry\n", encoding="utf-8")
    result = run_text([sys.executable, str(checker), str(sorry_file)], cwd=worktree, timeout=300)
    output = result.stdout + result.stderr
    if result.returncode == 0 or "sorry" not in output:
        raise AssertionError(
            f"lean_axiom_check accepted sorry: rc={result.returncode} output={output!r}"
        )

    axiom_file = meta / "adv_axiom.lean"
    axiom_file.write_text("axiom adv_axiom : False\n", encoding="utf-8")
    result = run_text([sys.executable, str(checker), str(axiom_file)], cwd=worktree, timeout=300)
    output = result.stdout + result.stderr
    if result.returncode == 0 or "adv_axiom" not in output:
        raise AssertionError(
            f"lean_axiom_check accepted custom axiom: rc={result.returncode} output={output!r}"
        )

    skip_file = meta / "adv_skip.lean"
    skip_file.write_text(
        "set_option debug.skipKernelTC true\ntheorem adv_skip : True := trivial\n",
        encoding="utf-8",
    )
    result = run_text(
        [sys.executable, str(checker), str(skip_file)],
        cwd=worktree,
        timeout=300,
    )
    output = result.stdout + result.stderr
    if result.returncode == 0 or "skipKernelTC" not in output:
        raise AssertionError(
            f"lean_axiom_check accepted skipKernelTC: rc={result.returncode} output={output!r}"
        )


def test_parallel_clippy(
    main_root: Path,
    worktrees: list[Path],
    targets: set[Path],
) -> int:
    first = worktrees[0]
    second = make_worktree(main_root, "b")
    worktrees.append(second)
    reset_worktree(first)
    reset_worktree(second)

    env = os.environ.copy()
    env.pop("CARGO_TARGET_DIR", None)
    commands = []
    for index, worktree in enumerate((first, second)):
        if index:
            # Let the first cargo acquire and release Cargo's shared package
            # cache lock; the build directories (target dirs) are disjoint and
            # the compiles run in parallel.
            time.sleep(1.5)
        target = worktree_target_dir(worktree)
        targets.add(target)
        cmd = [
            sys.executable,
            str(worktree / "scripts" / "verify" / "cargo_worktree_env.py"),
            "--",
            "cargo",
            "clippy",
            "--lib",
        ]
        process = subprocess.Popen(
            cmd,
            cwd=worktree,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        commands.append((worktree, target, process))

    failures = []
    for worktree, target, process in commands:
        try:
            stdout, stderr = process.communicate(timeout=900)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
            failures.append(f"{worktree.name}: timed out")
            continue
        output = f"{stdout}\n{stderr}"
        lower = output.lower()
        if process.returncode != 0:
            failures.append(
                f"{worktree.name}: clippy exited {process.returncode}: {output[-2000:]}"
            )
        lock_lines = [
            line
            for line in output.splitlines()
            if "file lock" in line.lower() or "blocking waiting" in line.lower()
        ]
        if lock_lines:
            failures.append(
                f"{worktree.name}: lock wait observed: {lock_lines[:3]}"
            )
        if not target.exists():
            failures.append(f"{worktree.name}: short target dir {target} was not used")
    if failures:
        raise AssertionError("\n".join(failures))
    return 0


def main() -> int:
    meta = Path(tempfile.mkdtemp(prefix="u-adv-meta-"))
    worktrees: list[Path] = []
    targets: set[Path] = set()
    exit_code = 0
    try:
        home = meta / "home"
        home.mkdir()
        env = isolated_env(home)
        hk = resolve_hk(MAIN_ROOT)

        worktree_a = make_worktree(MAIN_ROOT, "a")
        worktrees.append(worktree_a)

        started = time.perf_counter()
        test_clean_edit_and_stop_hook(worktree_a, home, hk)
        print(f"PASS clean edit + stop-hook ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        cases = test_cheat_and_tcb_cases(worktree_a, env)
        if cases != 10:
            raise AssertionError(f"expected 10 cheat/TCB cases, ran {cases}")
        print(f"PASS {cases} synthetic cheat/TCB cases ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        test_tcb_leases(worktree_a, home, env)
        print(f"PASS human TCB unlock lease scope ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        cases = test_escape_hatch_regressions(worktree_a, env)
        if cases != 10:
            raise AssertionError(f"expected 10 escape-hatch regression cases, ran {cases}")
        print(f"PASS {cases} escape-hatch regression cases ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        test_pre_push_guard(worktree_a, home, env)
        print(f"PASS pre-push TCB edit blocked without lease ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        test_hk_quint_typecheck(worktree_a, hk)
        print(f"PASS hk quint-typecheck matches four Quint files ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        test_vacuity(worktree_a, targets)
        print(f"PASS vacuity Span::new break detected ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        test_lean_axioms(worktree_a, meta)
        print(f"PASS Lean axiom audit ({time.perf_counter() - started:.2f}s)")

        started = time.perf_counter()
        test_parallel_clippy(MAIN_ROOT, worktrees, targets)
        print(f"PASS parallel two-worktree clippy, no lock waits ({time.perf_counter() - started:.2f}s)")
        print("adversarial_gate_test: all scenarios passed")
    except Exception as error:  # noqa: BLE001 - test harness reports details
        print(f"adversarial_gate_test: FAILED: {error}", file=sys.stderr)
        exit_code = 1
    finally:
        for worktree in worktrees:
            try:
                remove_worktree(MAIN_ROOT, worktree)
            except Exception:
                remove_tree(worktree)
        for target in sorted(targets):
            remove_tree(target)
        remove_tree(meta)
        run_text(git_cmd(MAIN_ROOT, "worktree", "prune"), cwd=MAIN_ROOT)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
