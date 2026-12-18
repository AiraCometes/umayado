# Canonical task entrypoint for AI coding agents

default:
  @just --list

fmt:
  mise exec -- hk run check --fix --all --step cargo-fmt --step taplo-fmt

check:
  mise exec -- hk check --all

test:
  @if command -v python3 >/dev/null 2>&1 && python3 -V >/dev/null 2>&1; then \
    python3 scripts/verify/cargo_worktree_env.py -- cargo nextest run --lib; \
  else \
    python scripts/verify/cargo_worktree_env.py -- cargo nextest run --lib; \
  fi
  @if [ -f src/lib.rs ] || grep -qE '^\[workspace\]|^\[lib\]' Cargo.toml; then cargo test --doc; fi

verify:
  mise exec -- hk check --all
  mise exec -- hk --profile formal run ci-formal --step lean-axioms
  sh verification/quint/verify.sh

formal:
  mise exec -- hk --profile formal run ci-formal

kani:
  @if [ "{{os()}}" = "linux" ]; then \
    mise exec -- hk --profile formal run ci-formal --step kani; \
  else \
    echo "Kani is Linux-only; it runs in CI (HK_PROFILE=formal). Harnesses:"; \
    awk '/#\[kani::proof\]/{found=1; next} found && /fn /{name=$2; sub(/\(.*/, "", name); print "  " FILENAME ": " name; found=0}' src/*.rs; \
  fi

gate-test:
  @if command -v python3 >/dev/null 2>&1 && python3 -V >/dev/null 2>&1; then \
    python3 scripts/verify/adversarial_gate_test.py; \
  else \
    python scripts/verify/adversarial_gate_test.py; \
  fi

audit:
  mise exec -- hk run audit

cov:
  cargo llvm-cov --all-features --workspace
