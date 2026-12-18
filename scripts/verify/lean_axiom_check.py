#!/usr/bin/env python3
"""Audit Lean modules for axioms outside the policy allowlist.

Each input file is compiled with ``lean -DwarningAsError=true`` from a
temporary copy with an appended ``#eval`` metaprogram that calls
``Lean.collectAxioms`` on every constant defined in the current module.
"""

from __future__ import annotations

import argparse
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

from policy_check import strip_lean_comments

DEFAULT_POLICY = ".verification-policy.toml"
NAME_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_.']*$")
FORBIDDEN_LEAN_PATTERNS = (
    ("debug.skipKernelTC", re.compile(r"debug\s*\.\s*skipKernelTC\b")),
    ("@[extern", re.compile(r"@\s*\[[^\]]*\bextern\b")),
    ("@[implemented_by", re.compile(r"@\s*\[[^\]]*\bimplemented_by\b")),
    ("unsafe", re.compile(r"\bunsafe\b")),
    ("#exit", re.compile(r"#\s*exit\b")),
)


def run_git(root: Path, *args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", *args],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def find_repo_root() -> Path:
    result = run_git(Path.cwd(), "rev-parse", "--show-toplevel")
    if result.returncode == 0:
        text = result.stdout.decode("utf-8", errors="replace").strip()
        if text:
            return Path(text).resolve()
    return Path.cwd().resolve()


def load_policy(root: Path, policy_arg: str) -> dict:
    policy_path = Path(policy_arg)
    if not policy_path.is_absolute():
        policy_path = root / policy_path
    with policy_path.open("rb") as handle:
        return tomllib.load(handle)


def lean_working_dir(root: Path) -> Path:
    candidate = root / "verification" / "lean"
    return candidate if candidate.is_dir() else root


def resolve_lean(root: Path) -> list[str]:
    cwd = lean_working_dir(root)
    lean = shutil.which("lean")
    if lean:
        try:
            probe = subprocess.run(
                [lean, "--version"],
                cwd=cwd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=120,
            )
            if probe.returncode == 0:
                return [lean]
        except (OSError, subprocess.SubprocessError):
            pass
    mise = shutil.which("mise")
    if mise:
        try:
            probe = subprocess.run(
                [mise, "x", "lean@4.34.1", "--", "lean", "--version"],
                cwd=cwd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=120,
            )
            if probe.returncode == 0:
                return [mise, "x", "lean@4.34.1", "--", "lean"]
        except (OSError, subprocess.SubprocessError):
            pass
    return ["lean"]


def audit_block(allowed_axioms: list[str]) -> str:
    names = ", ".join(f"`{name}" for name in allowed_axioms)
    return f"""
open Lean in
#eval show CoreM Unit from do
  let env ← getEnv
  let allowed : List Name := [{names}]
  let mut current : Array Name := #[]
  for (name, _) in env.constants.toList do
    if (env.getModuleIdxFor? name).isNone then
      current := current.push name
  let mut axioms : NameSet := {{}}
  for name in current do
    for ax in (← collectAxioms name) do
      axioms := axioms.insert ax
  let bad := axioms.toList.filter (fun ax => !allowed.contains ax)
  if bad.isEmpty then
    IO.println s!"LEAN_AXIOM_CHECK_OK {{current.size}} {{axioms.toList}}"
  else
    throwError "LEAN_AXIOM_CHECK_BAD disallowed axioms: {{bad}}"
"""


def audit_one(
    source: Path,
    display: str,
    lean_cmd: list[str],
    allowed_axioms: list[str],
    workdir: Path,
    cwd: Path,
) -> tuple[bool, str]:
    try:
        text = source.read_text(encoding="utf-8")
    except OSError as error:
        return False, f"{display}: cannot read file: {error}"
    stripped = strip_lean_comments(text)
    for label, pattern in FORBIDDEN_LEAN_PATTERNS:
        match = pattern.search(stripped)
        if match:
            line_number = stripped.count("\n", 0, match.start()) + 1
            return (
                False,
                f"{display}:{line_number}: forbidden Lean construct `{label}`",
            )
    if not re.search(r"(?m)^\s*import\s+Lean\s*$", text):
        text = "import Lean\n" + text
    audited = text + "\n" + audit_block(allowed_axioms)
    copy = workdir / source.name
    copy.write_text(audited, encoding="utf-8")
    try:
        result = subprocess.run(
            [*lean_cmd, "-DwarningAsError=true", str(copy)],
            cwd=cwd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=600,
        )
    except (OSError, subprocess.SubprocessError) as error:
        return False, f"{display}: could not run lean: {error}"
    stdout = result.stdout.strip()
    stderr = result.stderr.strip()
    if result.returncode != 0 or "LEAN_AXIOM_CHECK_OK" not in stdout:
        detail = stderr or stdout or f"lean exited {result.returncode}"
        return False, f"{display}: axiom audit failed:\n{detail}"
    summary = next(
        (line for line in stdout.splitlines() if "LEAN_AXIOM_CHECK_OK" in line),
        "LEAN_AXIOM_CHECK_OK",
    )
    return True, f"{display}: {summary.split(' ', 1)[1]}"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="*", help="Lean files to audit")
    parser.add_argument("--all", action="store_true", help="audit policy lean.files")
    parser.add_argument(
        "--policy",
        default=DEFAULT_POLICY,
        help=f"policy path relative to the repository root (default: {DEFAULT_POLICY})",
    )
    args = parser.parse_args(argv)

    root = find_repo_root()
    try:
        policy = load_policy(root, args.policy)
    except (OSError, tomllib.TOMLDecodeError) as error:
        print(f"lean_axiom_check: cannot read policy: {error}", file=sys.stderr)
        return 2

    allowed_axioms = policy.get("lean", {}).get("allowed_axioms", [])
    if not isinstance(allowed_axioms, list) or not all(
        isinstance(item, str) and NAME_RE.match(item) for item in allowed_axioms
    ):
        print(
            "lean_axiom_check: lean.allowed_axioms must be a list of Lean names",
            file=sys.stderr,
        )
        return 2

    targets: list[tuple[Path, str]] = []
    seen: set[Path] = set()
    audit_all = bool(args.all)
    for raw in args.paths:
        path = Path(raw)
        if not path.is_absolute():
            path = Path.cwd() / path
        if path.suffix != ".lean":
            audit_all = True
            continue
        resolved = path.resolve()
        if resolved not in seen:
            seen.add(resolved)
            targets.append((path, raw))
    if audit_all:
        for relative in policy.get("lean", {}).get("files", []):
            full = root / relative
            resolved = full.resolve()
            if resolved not in seen:
                seen.add(resolved)
                targets.append((full, relative))
    if not targets:
        parser.error("pass one or more Lean files, or --all")

    lean_cmd = resolve_lean(root)
    lean_cwd = lean_working_dir(root)
    failed = False
    with tempfile.TemporaryDirectory(prefix="u-lean-") as tmp:
        workdir = Path(tmp)
        for index, (source, display) in enumerate(targets):
            item_dir = workdir / str(index)
            item_dir.mkdir()
            ok, message = audit_one(
                source,
                display,
                lean_cmd,
                allowed_axioms,
                item_dir,
                lean_cwd,
            )
            print(message, file=sys.stdout if ok else sys.stderr)
            if not ok:
                failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
