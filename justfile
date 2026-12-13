# Canonical task entrypoint for AI coding agents

default:
  @just --list

fmt:
  cargo fmt --all

check:
  cargo fmt --check
  cargo clippy --all-targets --all-features -- -D warnings

test:
  cargo nextest run || cargo test
  @if [ -f src/lib.rs ] || grep -qE '^\[workspace\]|^\[lib\]' Cargo.toml; then cargo test --doc; fi

# Runs every proof harness where Kani is installed (Linux only), and lists
# the harnesses otherwise. The CI `kani` job runs the same set. Both pass
# `-Z stubbing`: three harnesses replace a conversion with `#[kani::stub]`,
# which Kani 0.68.0 refuses unless that unstable feature is on.
kani:
  @if command -v cargo-kani >/dev/null 2>&1; then \
    cargo kani -Z stubbing; \
  else \
    echo "Kani is not installed here. The harnesses the CI kani job proves:"; \
    awk '/#\[kani::proof\]/{found=1; next} found && /fn /{name=$2; sub(/\(.*/, "", name); print "  " FILENAME ": " name; found=0}' src/*.rs; \
  fi

cov:
  cargo llvm-cov --all-features --workspace

audit:
  cargo deny check
  cargo audit
  cargo machete
