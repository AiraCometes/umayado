#!/bin/sh
set -eu

toolchain=${1:?usage: capture.sh <anneal-dir> <out-dir>}
out=${2:?usage: capture.sh <anneal-dir> <out-dir>}
repo=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)

command -v jq >/dev/null || { echo "jq is needed to read the capture response" >&2; exit 1; }
cd "$repo"

response=$out.json
"$toolchain/bin/anneal-rustc-capture" capture \
  --crate-root crates/umayado-core/src/lib.rs \
  --crate-name umayado_core \
  --edition 2024 \
  --target x86_64-unknown-linux-gnu \
  --source-root crates/umayado-core/src \
  --source-file crates/umayado-core/src/lib.rs \
  --select SamplePos::new \
  --out-dir "$out" > "$response"

jq -e '.status == "captured" and .selected_count > 0 and .source_count == 1' "$response"
echo "captured SamplePos::new: $out"
