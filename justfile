# Project task runner

default:
  @just --list

fmt:
  mise exec -- hk run check --fix --all --step cargo-fmt --step taplo-fmt

check:
  mise exec -- hk check --all

test:
  cargo nextest run --workspace --lib
  cargo test --workspace --doc

verify:
  mise exec -- hk check --all
  cd verification/lean && mise exec -- lean -DwarningAsError=true TickRounding.lean
  sh verification/quint/verify.sh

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
