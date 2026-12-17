#!/usr/bin/env python3
"""Run a command with a short CARGO_TARGET_DIR inside secondary git worktrees.

Usage: python scripts/verify/cargo_worktree_env.py -- <command...>

When the enclosing repository is a secondary git worktree (``.git`` is a
file) and ``CARGO_TARGET_DIR`` is unset, set it to
``<tempdir>/u-ct-<8 hex chars of the repository path>`` to keep Windows build
paths under MAX_PATH.
"""

from __future__ import annotations

import hashlib
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def find_repo_root(start: Path) -> Path | None:
    for directory in (start, *start.parents):
        if (directory / ".git").exists():
            return directory
    return None


def main(argv: list[str]) -> int:
    if "--" in argv:
        command = argv[argv.index("--") + 1 :]
    else:
        command = argv[1:]
    if not command:
        print(
            "usage: cargo_worktree_env.py -- <command...>",
            file=sys.stderr,
        )
        return 2

    env = os.environ.copy()
    root = find_repo_root(Path.cwd())
    if (
        root is not None
        and (root / ".git").is_file()
        and not env.get("CARGO_TARGET_DIR")
    ):
        digest = hashlib.sha256(
            os.path.normcase(os.path.realpath(root)).encode("utf-8")
        ).hexdigest()[:8]
        env["CARGO_TARGET_DIR"] = str(Path(tempfile.gettempdir()) / f"u-ct-{digest}")

    if os.name == "nt":
        return subprocess.run(command, env=env).returncode
    try:
        os.execvpe(command[0], command, env)
    except OSError as error:
        print(f"cargo_worktree_env: {error}", file=sys.stderr)
        return 127


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
