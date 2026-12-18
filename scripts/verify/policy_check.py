#!/usr/bin/env python3
"""Policy gate for the trusted computing base and soundness escape hatches.

Modes:
  local     Diff the working tree (staged, unstaged and untracked) against HEAD.
  pre-push  Diff the working tree against the merge-base with origin/main.
  ci        Diff ``--base <sha>`` against ``--head <sha>``.

A clean pass prints nothing. Failures are concise ``file:line: reason`` lines.
"""

from __future__ import annotations

import argparse
import bisect
import datetime as dt
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib
from collections import defaultdict
from pathlib import Path

DEFAULT_POLICY = ".verification-policy.toml"

# Rule definitions live in the TCB; the gate must not flag its own source or
# its adversarial test fixtures when a baseline commit adds them.
RULE_SOURCE_FILES = {
    "scripts/verify/policy_check.py",
    "scripts/verify/adversarial_gate_test.py",
}

SCANNED_ESCAPE_EXTENSIONS = (".rs", ".lean", ".qnt")

# Ordered so failure output is deterministic.
ESCAPE_RULES = (
    "sorry",
    "admit",
    "kani_assume",
    "kani_stub",
    "cfg_not_kani",
    "ignore_attr",
    "clippy_attr",
    "external_body",
    "verifier_external",
    "flux_rs_trusted",
    "flux_trusted",
    "unsafe",
)

# Escape rules tracked by [assumption_ledger]:
# rule -> (ledger field, totals metric)
RULE_LEDGER_FIELDS = {
    "kani_assume": ("kani_assume_sites", "kani_assume"),
    "kani_stub": ("kani_stub_sites", "kani_stub"),
    "ignore_attr": ("ignored_tests", "ignore_direct"),
}

SORRY_RE = re.compile(r"\bsorry\b")
ADMIT_RE = re.compile(r"\badmit\b")
KANI_EVIDENCE_RE = re.compile(r"\b(?:kani|verus|vstd)\b")
KANI_ASSUME_GLOBAL_RE = re.compile(r"\bkani\s*::\s*assume\s*\(")
KANI_ASSUME_LOCAL_RE = re.compile(r"\b(?:kani\s*::\s*)?assume\s*\(")
KANI_STUB_ATTR_RE = re.compile(r"\bkani\s*::\s*stub\b")
CFG_NOT_KANI_RE = re.compile(r"\bcfg\s*\(\s*not\s*\(\s*kani\s*\)\s*\)")
IGNORE_ATTR_RE = re.compile(r"\bignore\b")
IGNORE_DIRECT_RE = re.compile(r"^ignore\b")
CLIPPY_ALLOW_RE = re.compile(r"\b(allow|expect)\s*\([^)]*\bclippy\s*::")
EXTERNAL_BODY_RE = re.compile(r"\bexternal_body\b")
VERIFIER_EXTERNAL_RE = re.compile(r"\bverifier\s*::\s*external\b")
FLUX_RS_TRUSTED_RE = re.compile(r"\bflux_rs\s*::\s*trusted\b")
FLUX_TRUSTED_RE = re.compile(r"\bflux\s*::\s*trusted\b")
UNSAFE_RE = re.compile(r"\bunsafe\b")
TEST_ATTR_RE = re.compile(r"^(?:test(?:\s|$|\()|tokio\s*::\s*test\b)")
KANI_PROOF_ATTR_RE = re.compile(r"^kani\s*::\s*proof\b")


def normalize_rel(path: str) -> str:
    path = path.replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    return path


def path_matches(entry: str, path: str) -> bool:
    entry = normalize_rel(entry).strip("/")
    if not entry:
        return False
    return path == entry or path.startswith(entry + "/")


def run_git(root: Path, *args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", "-c", "core.quotePath=false", *args],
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


def split_nul(data: bytes) -> list[str]:
    return [
        normalize_rel(item.decode("utf-8", errors="replace"))
        for item in data.split(b"\0")
        if item
    ]


def _blank_span(chars: list[str], start: int, end: int) -> None:
    for index in range(start, end):
        if chars[index] not in ("\n", "\r"):
            chars[index] = " "


def _scan_quoted(text: str, start: int, quote: str) -> int:
    n = len(text)
    index = start + 1
    while index < n:
        ch = text[index]
        if ch == "\\":
            index += 2
            continue
        if ch == quote:
            return index + 1
        index += 1
    return n


def _is_ident_char(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def _rust_raw_string_end(text: str, start: int) -> int | None:
    n = len(text)
    if start > 0 and _is_ident_char(text[start - 1]):
        return None
    index = start
    if text[index] == "r":
        index += 1
    elif (
        text[index] in ("b", "c")
        and index + 1 < n
        and text[index + 1] == "r"
    ):
        index += 2
    else:
        return None
    hashes = 0
    while index < n and text[index] == "#":
        hashes += 1
        index += 1
    if index >= n or text[index] != '"':
        return None
    terminator = '"' + "#" * hashes
    end = text.find(terminator, index + 1)
    if end == -1:
        return n
    return end + len(terminator)


def _rust_char_literal_end(text: str, start: int) -> int | None:
    n = len(text)
    if start + 1 >= n:
        return None
    nxt = text[start + 1]
    if nxt == "\\":
        limit = min(n, start + 14)
        index = start + 2
        while index < limit:
            if text[index] == "'":
                return index + 1
            if text[index] == "\n":
                return None
            index += 1
        return None
    if nxt in ("'", "\n", "\r"):
        return None
    if start + 2 < n and text[start + 2] == "'":
        return start + 3
    return None


def strip_rust_comments(text: str) -> str:
    out = list(text)
    n = len(text)
    index = 0
    while index < n:
        ch = text[index]
        if ch == "/" and index + 1 < n and text[index + 1] == "/":
            end = index
            while end < n and text[end] != "\n":
                end += 1
            _blank_span(out, index, end)
            index = end
            continue
        if ch == "/" and index + 1 < n and text[index + 1] == "*":
            start = index
            index += 2
            depth = 1
            while index < n and depth > 0:
                if (
                    text[index] == "/"
                    and index + 1 < n
                    and text[index + 1] == "*"
                ):
                    depth += 1
                    index += 2
                elif (
                    text[index] == "*"
                    and index + 1 < n
                    and text[index + 1] == "/"
                ):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            _blank_span(out, start, index)
            continue
        raw_end = _rust_raw_string_end(text, index)
        if raw_end is not None:
            index = raw_end
            continue
        if ch == '"':
            index = _scan_quoted(text, index, '"')
            continue
        if ch == "'":
            char_end = _rust_char_literal_end(text, index)
            if char_end is not None:
                index = char_end
            else:
                index += 1
            continue
        index += 1
    return "".join(out)


def strip_lean_comments(text: str) -> str:
    out = list(text)
    n = len(text)
    index = 0
    while index < n:
        ch = text[index]
        if ch == "-" and index + 1 < n and text[index + 1] == "-":
            end = index
            while end < n and text[end] != "\n":
                end += 1
            _blank_span(out, index, end)
            index = end
            continue
        if ch == "/" and index + 1 < n and text[index + 1] == "-":
            start = index
            index += 2
            depth = 1
            while index < n and depth > 0:
                if (
                    text[index] == "/"
                    and index + 1 < n
                    and text[index + 1] == "-"
                ):
                    depth += 1
                    index += 2
                elif (
                    text[index] == "-"
                    and index + 1 < n
                    and text[index + 1] == "/"
                ):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            _blank_span(out, start, index)
            continue
        if ch == '"':
            index = _scan_quoted(text, index, '"')
            continue
        if ch == "'":
            char_end = _rust_char_literal_end(text, index)
            if char_end is not None:
                index = char_end
            else:
                index += 1
            continue
        index += 1
    return "".join(out)


def strip_quint_comments(text: str) -> str:
    out = list(text)
    n = len(text)
    index = 0
    while index < n:
        ch = text[index]
        if ch == "/" and index + 1 < n and text[index + 1] == "/":
            end = index
            while end < n and text[end] != "\n":
                end += 1
            _blank_span(out, index, end)
            index = end
            continue
        if ch == "/" and index + 1 < n and text[index + 1] == "*":
            start = index
            close = text.find("*/", index + 2)
            end = n if close == -1 else close + 2
            _blank_span(out, start, end)
            index = end
            continue
        if ch == '"':
            index = _scan_quoted(text, index, '"')
            continue
        index += 1
    return "".join(out)


class LineIndex:
    def __init__(self, text: str):
        self.starts = [0] + [
            match.end() for match in re.finditer("\n", text)
        ]

    def line(self, offset: int) -> int:
        return bisect.bisect_right(self.starts, offset)


def extract_rust_attributes(text: str) -> list[tuple[str, int]]:
    attributes: list[tuple[str, int]] = []
    lines = LineIndex(text)
    n = len(text)
    index = 0
    while index < n:
        ch = text[index]
        raw_end = _rust_raw_string_end(text, index)
        if raw_end is not None:
            index = raw_end
            continue
        if ch == '"':
            index = _scan_quoted(text, index, '"')
            continue
        if ch == "'":
            char_end = _rust_char_literal_end(text, index)
            if char_end is not None:
                index = char_end
                continue
        if ch == "#":
            cursor = index + 1
            if cursor < n and text[cursor] == "!":
                cursor += 1
            if cursor < n and text[cursor] == "[":
                depth = 0
                scan = cursor
                while scan < n:
                    current = text[scan]
                    raw_inner = _rust_raw_string_end(text, scan)
                    if raw_inner is not None:
                        scan = raw_inner
                        continue
                    if current == '"':
                        scan = _scan_quoted(text, scan, '"')
                        continue
                    if current == "'":
                        char_inner = _rust_char_literal_end(text, scan)
                        if char_inner is not None:
                            scan = char_inner
                            continue
                    if current == "[":
                        depth += 1
                    elif current == "]":
                        depth -= 1
                        if depth == 0:
                            break
                    scan += 1
                if scan < n:
                    inner = text[cursor + 1 : scan]
                    collapsed = " ".join(inner.split())
                    attributes.append((collapsed, lines.line(index)))
                    index = scan + 1
                    continue
        index += 1
    return attributes


def scan_rust(
    text: str, *, allowed_unsafe: bool
) -> dict[str, list[tuple[int, str]]]:
    stripped = strip_rust_comments(text)
    lines = LineIndex(stripped)
    results: dict[str, list[tuple[int, str]]] = defaultdict(list)

    for rule, pattern, label in (
        ("sorry", SORRY_RE, "sorry"),
        ("admit", ADMIT_RE, "admit"),
        ("cfg_not_kani", CFG_NOT_KANI_RE, "cfg(not(kani))"),
        ("external_body", EXTERNAL_BODY_RE, "external_body"),
        ("verifier_external", VERIFIER_EXTERNAL_RE, "verifier::external"),
        ("flux_rs_trusted", FLUX_RS_TRUSTED_RE, "flux_rs::trusted"),
        ("flux_trusted", FLUX_TRUSTED_RE, "flux::trusted"),
    ):
        for match in pattern.finditer(stripped):
            results[rule].append((lines.line(match.start()), label))

    assume_re = (
        KANI_ASSUME_LOCAL_RE
        if KANI_EVIDENCE_RE.search(stripped)
        else KANI_ASSUME_GLOBAL_RE
    )
    for match in assume_re.finditer(stripped):
        results["kani_assume"].append(
            (lines.line(match.start()), "kani::assume(")
        )

    if not allowed_unsafe:
        for match in UNSAFE_RE.finditer(stripped):
            results["unsafe"].append((lines.line(match.start()), "unsafe"))

    for content, line in extract_rust_attributes(stripped):
        if KANI_STUB_ATTR_RE.search(content):
            results["kani_stub"].append((line, "#[kani::stub"))
        if IGNORE_ATTR_RE.search(content):
            results["ignore_attr"].append((line, "#[ignore"))
        if IGNORE_DIRECT_RE.search(content):
            results["ignore_direct"].append((line, "#[ignore"))
        clippy = CLIPPY_ALLOW_RE.search(content)
        if clippy:
            label = (
                "#[expect(clippy::"
                if clippy.group(1) == "expect"
                else "#[allow(clippy::"
            )
            results["clippy_attr"].append((line, label))
        if TEST_ATTR_RE.search(content):
            results["test"].append((line, "#[test"))
        if KANI_PROOF_ATTR_RE.search(content):
            results["kani_proof"].append((line, "#[kani::proof"))
    return results


def scan_lean(text: str) -> dict[str, list[tuple[int, str]]]:
    stripped = strip_lean_comments(text)
    lines = LineIndex(stripped)
    results: dict[str, list[tuple[int, str]]] = defaultdict(list)
    for rule, pattern in (("sorry", SORRY_RE), ("admit", ADMIT_RE)):
        for match in pattern.finditer(stripped):
            results[rule].append((lines.line(match.start()), rule))
    return results


def scan_quint(text: str) -> dict[str, list[tuple[int, str]]]:
    stripped = strip_quint_comments(text)
    lines = LineIndex(stripped)
    results: dict[str, list[tuple[int, str]]] = defaultdict(list)
    for rule, pattern in (("sorry", SORRY_RE), ("admit", ADMIT_RE)):
        for match in pattern.finditer(stripped):
            results[rule].append((lines.line(match.start()), rule))
    return results


def scan_source(
    path: str, text: str, allowed_unsafe: bool
) -> dict[str, list[tuple[int, str]]]:
    if path.endswith(".rs"):
        return scan_rust(text, allowed_unsafe=allowed_unsafe)
    if path.endswith(".lean"):
        return scan_lean(text)
    if path.endswith(".qnt"):
        return scan_quint(text)
    return {}


def read_git_file(root: Path, rev: str, path: str) -> str | None:
    result = run_git(root, "show", f"{rev}:{path}")
    if result.returncode != 0:
        return None
    return result.stdout.decode("utf-8", errors="replace")


class SourceReader:
    def __init__(
        self, root: Path, mode: str, base_ref: str, head_ref: str | None
    ):
        self.root = root
        self.mode = mode
        self.base_ref = base_ref
        self.head_ref = head_ref
        self._content: dict[tuple[str, str], str | None] = {}
        self._scans: dict[
            tuple[str, str, bool], dict[str, list[tuple[int, str]]]
        ] = {}

    def content(self, side: str, path: str) -> str | None:
        key = (side, path)
        if key in self._content:
            return self._content[key]
        if side == "base":
            value = read_git_file(self.root, self.base_ref, path)
        elif self.mode == "ci":
            assert self.head_ref is not None
            value = read_git_file(self.root, self.head_ref, path)
        else:
            try:
                value = (self.root / path).read_bytes().decode(
                    "utf-8", errors="replace"
                )
            except OSError:
                value = None
        self._content[key] = value
        return value

    def scan(
        self, side: str, path: str, allowed_unsafe: set[str]
    ) -> dict[str, list[tuple[int, str]]]:
        allowed = path in allowed_unsafe
        key = (side, path, allowed)
        if key not in self._scans:
            text = self.content(side, path)
            if text is None:
                self._scans[key] = {}
            else:
                self._scans[key] = scan_source(path, text, allowed)
        return self._scans[key]


def list_revision_rs_files(root: Path, rev: str) -> list[str]:
    result = run_git(root, "ls-tree", "-r", "--name-only", "-z", rev, "--")
    if result.returncode != 0:
        raise RuntimeError(
            result.stderr.decode("utf-8", errors="replace").strip()
        )
    return [path for path in split_nul(result.stdout) if path.endswith(".rs")]


def list_worktree_rs_files(root: Path) -> list[str]:
    tracked = run_git(root, "ls-files", "-z")
    if tracked.returncode != 0:
        raise RuntimeError(
            tracked.stderr.decode("utf-8", errors="replace").strip()
        )
    paths = set(split_nul(tracked.stdout))
    untracked = run_git(
        root, "ls-files", "--others", "--exclude-standard", "-z"
    )
    if untracked.returncode != 0:
        raise RuntimeError(
            untracked.stderr.decode("utf-8", errors="replace").strip()
        )
    paths.update(split_nul(untracked.stdout))
    return sorted(
        path
        for path in paths
        if path.endswith(".rs") and (root / path).is_file()
    )


def collect_rs_scans(
    reader: SourceReader, side: str, allowed_unsafe: set[str]
) -> dict[str, dict[str, list[tuple[int, str]]]]:
    if side == "base" or reader.mode == "ci":
        rev = reader.base_ref if side == "base" else reader.head_ref
        assert rev is not None
        paths = list_revision_rs_files(reader.root, rev)
    else:
        paths = list_worktree_rs_files(reader.root)
    return {path: reader.scan(side, path, allowed_unsafe) for path in paths}


def tree_totals(
    scans: dict[str, dict[str, list[tuple[int, str]]]],
) -> dict[str, int]:
    totals: dict[str, int] = defaultdict(int)
    for scan in scans.values():
        for rule, hits in scan.items():
            totals[rule] += len(hits)
    return totals


def collect_changed(
    root: Path, mode: str, base_ref: str, head_ref: str | None
) -> set[str]:
    args = [
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        "--text",
        "--no-textconv",
        base_ref,
    ]
    if head_ref is not None:
        args.append(head_ref)
    args.append("--")
    names = run_git(root, *args)
    if names.returncode != 0:
        raise RuntimeError(
            names.stderr.decode("utf-8", errors="replace").strip()
        )
    changed = set(split_nul(names.stdout))
    if mode != "ci":
        untracked = run_git(
            root, "ls-files", "--others", "--exclude-standard", "-z"
        )
        if untracked.returncode != 0:
            raise RuntimeError(
                untracked.stderr.decode("utf-8", errors="replace").strip()
            )
        changed.update(split_nul(untracked.stdout))
    return changed


def pre_push_base(root: Path) -> str:
    for ref in ("origin/main", "main"):
        result = run_git(root, "merge-base", ref, "HEAD")
        if result.returncode == 0:
            text = result.stdout.decode("utf-8", errors="replace").strip()
            if text:
                return text
    result = run_git(root, "rev-parse", "--verify", "HEAD~1^{commit}")
    if result.returncode == 0:
        text = result.stdout.decode("utf-8", errors="replace").strip()
        if text:
            return text
    return "HEAD"


def repo_hash(root: Path) -> str:
    normalized = os.path.normcase(os.path.realpath(root)).encode("utf-8")
    return hashlib.sha256(normalized).hexdigest()[:16]


def lease_path(root: Path) -> Path:
    return (
        Path.home()
        / ".config"
        / "agent-hooks"
        / "state"
        / "tcb-unlocks"
        / f"{repo_hash(root)}.json"
    )


def parse_timestamp(value: str) -> dt.datetime:
    text = value.strip()
    if text.endswith(("Z", "z")):
        text = text[:-1] + "+00:00"
    parsed = dt.datetime.fromisoformat(text)
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=dt.timezone.utc)
    return parsed.astimezone(dt.timezone.utc)


def valid_lease_entry(item: str) -> bool:
    normalized = normalize_rel(item.strip())
    if not normalized or normalized in {".", "/"}:
        return False
    if normalized.startswith("/") or "*" in normalized:
        return False
    return True


def load_lease(root: Path) -> tuple[list[str] | None, str | None]:
    path = lease_path(root)
    if not path.is_file():
        return None, "missing"
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None, "unreadable"
    if not isinstance(data, dict):
        return None, "malformed"
    recorded_root = data.get("repo_root")
    if not isinstance(recorded_root, str):
        return None, "malformed"
    if os.path.normcase(os.path.realpath(recorded_root)) != os.path.normcase(
        os.path.realpath(root)
    ):
        return None, "repo mismatch"
    paths = data.get("paths")
    if not isinstance(paths, list) or not paths:
        return None, "malformed"
    if not all(isinstance(item, str) and valid_lease_entry(item) for item in paths):
        return None, "malformed"
    expires = data.get("expires_at")
    if not isinstance(expires, str):
        return None, "malformed"
    try:
        expires_at = parse_timestamp(expires)
    except ValueError:
        return None, "malformed"
    if expires_at <= dt.datetime.now(dt.timezone.utc):
        return None, "expired"
    return [normalize_rel(item.strip()) for item in paths], None


def load_policy(root: Path, policy_arg: str) -> dict:
    policy_path = Path(policy_arg)
    if not policy_path.is_absolute():
        policy_path = root / policy_path
    with policy_path.open("rb") as handle:
        return tomllib.load(handle)


def load_head_policy(
    root: Path, head: str, policy_arg: str
) -> tuple[dict | None, str | None]:
    if Path(policy_arg).is_absolute():
        return None, "policy path must be repository-relative"
    rel = normalize_rel(policy_arg)
    text = read_git_file(root, head, rel)
    if text is None:
        return None, f"{rel} was not found at {head}"
    try:
        return tomllib.loads(text), None
    except tomllib.TOMLDecodeError as error:
        return None, str(error)


def parse_toml_text(
    text: str | None, path: str
) -> tuple[dict | None, list[str]]:
    if text is None:
        return {}, []
    try:
        return tomllib.loads(text), []
    except tomllib.TOMLDecodeError as error:
        return None, [f"{path}:1: cannot parse TOML: {error}"]


def check_cargo_lints(reader: SourceReader) -> tuple[bool, list[str]]:
    base_doc, base_errors = parse_toml_text(
        reader.content("base", "Cargo.toml"), "Cargo.toml"
    )
    head_doc, head_errors = parse_toml_text(
        reader.content("head", "Cargo.toml"), "Cargo.toml"
    )
    findings = [*base_errors, *head_errors]
    if base_doc is None or head_doc is None:
        return False, findings
    base_lints = base_doc.get("lints")
    head_lints = head_doc.get("lints")
    return base_lints != head_lints, findings


def approved_for_path(
    path: str,
    mode: str,
    lease_paths: list[str] | None,
    tcb_approved: bool,
) -> bool:
    if mode == "ci":
        return tcb_approved
    return lease_paths is not None and any(
        path_matches(entry, path) for entry in lease_paths
    )


def check_tcb(
    changed: set[str],
    policy: dict,
    *,
    mode: str,
    tcb_approved: bool,
    lease_paths: list[str] | None,
    lease_error: str | None,
    lints_changed: bool,
) -> list[str]:
    tcb_paths = [str(item) for item in policy.get("tcb", {}).get("paths", [])]
    locked = {
        path
        for path in changed
        if any(path_matches(entry, path) for entry in tcb_paths)
    }
    if lints_changed:
        locked.add("Cargo.toml")
    if not locked:
        return []
    if mode == "ci":
        if tcb_approved:
            return []
        findings = []
        for path in sorted(locked):
            suffix = (
                " ([lints] table changed)"
                if path == "Cargo.toml" and lints_changed
                else ""
            )
            findings.append(
                f"{path}:1: TCB change requires human approval "
                f"(exact-SHA review or /approve-tcb <sha>){suffix}"
            )
        return findings

    findings = []
    for path in sorted(locked):
        if lease_paths is not None and any(
            path_matches(entry, path) for entry in lease_paths
        ):
            continue
        if lease_paths is None:
            reason = (
                "TCB change requires a valid human unlock lease "
                f"({lease_error})"
            )
        else:
            reason = "TCB change is outside the human unlock lease scope"
        if path == "Cargo.toml" and lints_changed:
            reason += " ([lints] table changed)"
        findings.append(f"{path}:1: {reason}")
    return findings


def ledger_limit_ok(
    rule: str, ledger_policy: dict, head_totals: dict[str, int]
) -> bool:
    pair = RULE_LEDGER_FIELDS.get(rule)
    if pair is None:
        return False
    limit_field, total_metric = pair
    limits = ledger_policy.get("assumption_ledger", {})
    if not isinstance(limits, dict):
        return False
    limit = limits.get(limit_field)
    if not isinstance(limit, int):
        return False
    return head_totals.get(total_metric, 0) <= limit


def check_escape_hatches(
    reader: SourceReader,
    changed: set[str],
    policy: dict,
    ledger_policy: dict,
    head_totals: dict[str, int],
    *,
    mode: str,
    lease_paths: list[str] | None,
    tcb_approved: bool,
) -> list[str]:
    allowed_unsafe = {
        normalize_rel(str(item))
        for item in policy.get("unsafe_policy", {}).get("allowed_files", [])
    }
    findings: list[str] = []
    for path in sorted(changed):
        if path in RULE_SOURCE_FILES or not path.endswith(
            SCANNED_ESCAPE_EXTENSIONS
        ):
            continue
        base_scan = reader.scan("base", path, allowed_unsafe)
        head_scan = reader.scan("head", path, allowed_unsafe)
        for rule in ESCAPE_RULES:
            base_hits = base_scan.get(rule, [])
            head_hits = head_scan.get(rule, [])
            delta = len(head_hits) - len(base_hits)
            if delta <= 0:
                continue
            if (
                rule in RULE_LEDGER_FIELDS
                and approved_for_path(
                    path, mode, lease_paths, tcb_approved
                )
                and ledger_limit_ok(rule, ledger_policy, head_totals)
            ):
                continue
            for line, label in head_hits[-delta:]:
                if rule == "unsafe":
                    findings.append(
                        f"{path}:{line}: net-new `unsafe` outside allowed unsafe files"
                    )
                else:
                    findings.append(
                        f"{path}:{line}: forbidden escape hatch `{label}`"
                    )
    return findings


def check_ratchet(
    base_scans: dict[str, dict[str, list[tuple[int, str]]]],
    head_scans: dict[str, dict[str, list[tuple[int, str]]]],
    base_totals: dict[str, int],
    head_totals: dict[str, int],
    *,
    mode: str,
    lease_paths: list[str] | None,
    tcb_approved: bool,
) -> list[str]:
    findings: list[str] = []
    for rule, noun in (("test", "test count"), ("kani_proof", "Kani proof count")):
        base_total = base_totals.get(rule, 0)
        head_total = head_totals.get(rule, 0)
        if head_total >= base_total:
            continue
        delta = base_total - head_total
        dropped: list[tuple[str, int, int]] = []
        for path in sorted(set(base_scans) | set(head_scans)):
            base_count = len(base_scans.get(path, {}).get(rule, []))
            head_count = len(head_scans.get(path, {}).get(rule, []))
            if head_count < base_count:
                dropped.append((path, base_count, head_count))
        if not dropped:
            dropped = [("(repository)", base_total, head_total)]
        if mode == "ci":
            approved = tcb_approved
        else:
            approved = lease_paths is not None and all(
                any(path_matches(entry, path) for entry in lease_paths)
                for path, _, _ in dropped
            )
        if approved:
            continue
        for path, base_count, head_count in dropped:
            findings.append(
                f"{path}:1: {noun} dropped: repository {base_total} -> "
                f"{head_total} (-{delta}); {path} {base_count} -> {head_count}"
            )
    return findings


def check_assumption_ledger(
    policy_label: str, ledger_policy: dict, head_totals: dict[str, int]
) -> list[str]:
    findings: list[str] = []
    ledger = ledger_policy.get("assumption_ledger", {})
    if not isinstance(ledger, dict):
        return [f"{policy_label}:1: assumption_ledger must be a table"]
    for field_name, metric in (
        ("kani_assume_sites", "kani_assume"),
        ("kani_stub_sites", "kani_stub"),
        ("ignored_tests", "ignore_direct"),
    ):
        limit = ledger.get(field_name)
        if not isinstance(limit, int):
            findings.append(
                f"{policy_label}:1: assumption_ledger.{field_name} must be an integer"
            )
            continue
        actual = head_totals.get(metric, 0)
        if actual > limit:
            findings.append(
                f"{policy_label}:1: assumption_ledger.{field_name} exceeded: "
                f"{actual} > {limit}"
            )
    for field_name, metric, noun in (
        ("min_test_count", "test", "test count"),
        ("min_kani_proof_count", "kani_proof", "Kani proof count"),
    ):
        minimum = ledger.get(field_name)
        if not isinstance(minimum, int):
            findings.append(
                f"{policy_label}:1: assumption_ledger.{field_name} must be an integer"
            )
            continue
        actual = head_totals.get(metric, 0)
        if actual < minimum:
            findings.append(
                f"{policy_label}:1: {noun} {actual} is below "
                f"assumption_ledger.{field_name} {minimum}"
            )
    return findings


def compute_spec_digest(
    root: Path, watched: list[str], head: str | None = None
) -> tuple[str | None, str | None]:
    hasher = hashlib.sha256()
    for rel in sorted(set(watched)):
        if head:
            blob = run_git(root, "show", f"{head}:{rel}")
            if blob.returncode != 0:
                return None, f"cannot read `{rel}` at `{head}`"
            raw = blob.stdout
        else:
            file_path = root / rel
            try:
                raw = file_path.read_bytes()
            except OSError as error:
                return None, f"cannot read `{rel}`: {error}"
        normalized = raw.replace(b"\r\n", b"\n")
        hasher.update(rel.encode("utf-8"))
        hasher.update(b"\0")
        hasher.update(normalized)
        hasher.update(b"\0")
    return hasher.hexdigest(), None


def check_spec_sync(
    root: Path, policy: dict, head: str | None = None
) -> list[str]:
    findings: list[str] = []
    for entry in policy.get("spec_sync", []):
        spec = entry.get("spec")
        sources = entry.get("sources", [])
        expected_digest = entry.get("content_sha256")
        if (
            not isinstance(spec, str)
            or not isinstance(sources, list)
            or not all(isinstance(item, str) for item in sources)
        ):
            findings.append(
                f"{spec or '<policy>'}:1: spec_sync entry must name spec and sources"
            )
            continue
        watched = [normalize_rel(spec)] + [
            normalize_rel(item) for item in sources
        ]
        if isinstance(expected_digest, str) and re.fullmatch(
            r"[0-9a-fA-F]{64}", expected_digest
        ):
            actual_digest, error = compute_spec_digest(root, watched, head=head)
            if error is not None or actual_digest is None:
                findings.append(f"{spec}:1: spec_sync digest failed: {error}")
                continue
            if actual_digest.lower() != expected_digest.lower():
                findings.append(
                    f"{spec}:1: spec_sync stale: content_sha256 {actual_digest[:12]} != "
                    f"recorded {expected_digest[:12]}; re-verify and update content_sha256"
                )
            continue
        findings.append(
            f"{spec}:1: spec_sync entry must record a 64-hex content_sha256 digest"
        )
    return findings


def soundness_notice(policy: dict) -> str:
    unsafe = policy.get("unsafe_policy", {})
    boundary = ", ".join(
        str(item) for item in unsafe.get("soundness_boundary_files", [])
    )
    ledger = policy.get("assumption_ledger", {})
    assume_sites = ledger.get("kani_assume_sites", "?")
    stub_sites = ledger.get("kani_stub_sites", "?")
    ignored = ledger.get("ignored_tests", "?")
    axioms = ", ".join(
        str(item) for item in policy.get("lean", {}).get("allowed_axioms", [])
    )
    return (
        "Soundness Boundary: allowed unsafe files: "
        f"{boundary or 'none'}; Kani assumptions: {assume_sites} assume, {stub_sites} stub; "
        f"ignored tests: {ignored}; allowed Lean axioms: {axioms or 'none'}. "
        "TCB changes need a human unlock lease locally or exact-SHA approval in CI."
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mode", choices=("local", "ci", "pre-push"), default="local"
    )
    parser.add_argument("--base", help="base commit for --mode ci")
    parser.add_argument("--head", help="head commit for --mode ci")
    parser.add_argument(
        "--tcb-approved",
        action="store_true",
        help="allow TCB changes in --mode ci (human approval recorded)",
    )
    parser.add_argument(
        "--policy",
        default=DEFAULT_POLICY,
        help=f"policy path relative to the repository root (default: {DEFAULT_POLICY})",
    )
    parser.add_argument("--verbose", action="store_true")
    parser.add_argument(
        "--check-sync",
        action="store_true",
        help="report stale spec_sync bindings without failing",
    )
    parser.add_argument(
        "--strict-sync",
        action="store_true",
        help="fail when spec_sync bindings are stale",
    )
    parser.add_argument(
        "--print-sync-digests",
        action="store_true",
        help="print current content_sha256 for every spec_sync entry and exit",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.mode == "ci" and (not args.base or not args.head):
        parser.error("--mode ci requires --base and --head")

    root = find_repo_root()
    try:
        policy = load_policy(root, args.policy)
    except (OSError, tomllib.TOMLDecodeError) as error:
        print(f"policy_check: cannot read policy: {error}", file=sys.stderr)
        return 2

    if args.print_sync_digests:
        for entry in policy.get("spec_sync", []):
            spec = entry.get("spec")
            sources = entry.get("sources", [])
            if not isinstance(spec, str) or not isinstance(sources, list):
                continue
            watched = [normalize_rel(spec)] + [normalize_rel(str(s)) for s in sources]
            digest, err = compute_spec_digest(root, watched, head=args.head)
            if err:
                print(f"{spec}: ERROR {err}", file=sys.stderr)
                return 2
            print(f"{spec} = \"{digest}\"")
        return 0

    if args.mode == "ci":
        base_ref = args.base
        head_ref = args.head
    elif args.mode == "pre-push":
        base_ref = pre_push_base(root)
        head_ref = None
    else:
        base_ref = "HEAD"
        head_ref = None

    ledger_policy = policy
    if args.mode == "ci" and args.tcb_approved:
        loaded, error = load_head_policy(root, args.head, args.policy)
        if loaded is None:
            print(
                f"policy_check: cannot read approved head policy: {error}",
                file=sys.stderr,
            )
            return 2
        ledger_policy = loaded

    if args.mode == "ci":
        lease_paths, lease_error = None, None
    else:
        lease_paths, lease_error = load_lease(root)

    try:
        changed = collect_changed(root, args.mode, base_ref, head_ref)
    except RuntimeError as error:
        print(f"policy_check: git diff failed: {error}", file=sys.stderr)
        return 2

    reader = SourceReader(root, args.mode, base_ref, head_ref)
    allowed_unsafe = {
        normalize_rel(str(item))
        for item in policy.get("unsafe_policy", {}).get("allowed_files", [])
    }
    try:
        base_scans = collect_rs_scans(reader, "base", allowed_unsafe)
        head_scans = collect_rs_scans(reader, "head", allowed_unsafe)
    except RuntimeError as error:
        print(f"policy_check: git tree read failed: {error}", file=sys.stderr)
        return 2
    base_totals = tree_totals(base_scans)
    head_totals = tree_totals(head_scans)

    lints_changed, cargo_findings = check_cargo_lints(reader)
    failures: list[str] = list(cargo_findings)
    failures.extend(
        check_tcb(
            changed,
            policy,
            mode=args.mode,
            tcb_approved=args.tcb_approved,
            lease_paths=lease_paths,
            lease_error=lease_error,
            lints_changed=lints_changed,
        )
    )
    failures.extend(
        check_escape_hatches(
            reader,
            changed,
            policy,
            ledger_policy,
            head_totals,
            mode=args.mode,
            lease_paths=lease_paths,
            tcb_approved=args.tcb_approved,
        )
    )
    failures.extend(
        check_ratchet(
            base_scans,
            head_scans,
            base_totals,
            head_totals,
            mode=args.mode,
            lease_paths=lease_paths,
            tcb_approved=args.tcb_approved,
        )
    )
    policy_label = (
        args.policy
        if Path(args.policy).is_absolute()
        else normalize_rel(args.policy)
    )
    failures.extend(
        check_assumption_ledger(policy_label, ledger_policy, head_totals)
    )

    advisories: list[str] = []
    if args.check_sync or args.strict_sync:
        sync_findings = check_spec_sync(
            root,
            ledger_policy,
            head=args.head if args.mode == "ci" else None,
        )
        if args.strict_sync:
            failures.extend(sync_findings)
        elif args.check_sync:
            advisories.extend(sync_findings)

    for line in failures:
        print(line)
    for line in advisories:
        print(line)
    if failures:
        print(soundness_notice(policy))
        return 1
    if args.verbose:
        print(soundness_notice(policy))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
