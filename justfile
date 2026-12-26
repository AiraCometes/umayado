# Project task runner

default:
  @just --list

fmt:
  mise exec -- hk fix --all

check:
  mise exec -- hk check --all

test:
  cargo nextest run --workspace --lib
  cargo test --workspace --doc

verify:
  mise exec -- hk check --all
  mise exec -- lean -DwarningAsError=true verification/lean/TickRounding.lean
  mise exec -- lean -DwarningAsError=true verification/lean/Recovery.lean
  mise exec -- npm --prefix verification/quint run all

formal:
  mise exec -- hk --profile formal run ci-formal

kani:
  @if [ "{{os()}}" = "linux" ]; then \
    mise exec -- hk --profile formal run ci-formal --step kani; \
  else \
    echo "Kani is Linux-only; it runs in CI (HK_PROFILE=formal). Harnesses:"; \
    awk '/#\[kani::proof\]/{found=1; next} found && /fn /{name=$2; sub(/\(.*/, "", name); print "  " FILENAME ": " name; found=0}' crates/*/src/*.rs; \
  fi

audit:
  mise exec -- hk run audit

mutants:
  cargo mutants --workspace

cov:
  cargo llvm-cov --all-features --workspace
