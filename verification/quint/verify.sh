#!/bin/sh
#   ./verification/quint/verify.sh
#   QUINT_MAX_STEPS=8 JOURNAL_MAX_STEPS=12 ./verification/quint/verify.sh
set -eu
cd "$(dirname "$0")"

: "${QUINT_MAX_STEPS:=8}"
: "${JOURNAL_MAX_STEPS:=10}"
: "${DAMAGED_MAX_STEPS:=6}"
: "${MODELS_MAX_STEPS:=10}"
: "${DIARIZATION_MAX_STEPS:=10}"

command -v node >/dev/null || { echo "node is needed for quint" >&2; exit 1; }
command -v java >/dev/null || { echo "a JRE 17 or newer is needed for Apalache" >&2; exit 1; }

APALACHE_VERSION=${APALACHE_VERSION:-$(node -p "require('./package.json').apalacheVersion")}
npm ci --no-audit --no-fund

echo "node     $(node --version)"
echo "java     $(java -version 2>&1 | head -n 1)"
echo "quint    $(npx --no-install quint --version)"
echo "apalache $APALACHE_VERSION, downloaded by quint into \$HOME/.quint"

timeline() {
  echo "verifying every timeline state within $QUINT_MAX_STEPS steps"
  npx --no-install quint verify \
    --verbosity=0 \
    --max-steps="$QUINT_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --invariant=inv \
    timeline.qnt
  echo "verified: no timeline invariant broken within $QUINT_MAX_STEPS steps"
}

journal() {
  echo "verifying journal $1 within $JOURNAL_MAX_STEPS steps"
  npx --no-install quint verify \
    --verbosity=0 \
    --max-steps="$JOURNAL_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --init="$1" \
    --invariant=inv \
    journal.qnt
  echo "verified: journal $1 within $JOURNAL_MAX_STEPS steps"
}

damaged() {
  echo "verifying the same actions on a journal written by another version"
  npx --no-install quint verify \
    --verbosity=0 \
    --max-steps="$DAMAGED_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --init=damagedInit \
    --invariant=damagedInv \
    journal.qnt
  echo "verified: no journal from another version is accepted within $DAMAGED_MAX_STEPS steps"
}

models() {
  echo "verifying the choice of models within $MODELS_MAX_STEPS steps"
  npx --no-install quint verify \
    --verbosity=0 \
    --max-steps="$MODELS_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --invariant=inv \
    models.qnt
  echo "verified: no model-choice invariant broken within $MODELS_MAX_STEPS steps"
}

diarization() {
  echo "verifying the journal with speakers within $DIARIZATION_MAX_STEPS steps"
  npx --no-install quint verify \
    --verbosity=0 \
    --max-steps="$DIARIZATION_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --invariant=inv \
    diarization.qnt
  echo "verified: no speaker changes place within $DIARIZATION_MAX_STEPS steps"
}

verify_model() {
  echo "verifying $1 within $QUINT_MAX_STEPS steps"
  npx --no-install quint verify \
    --verbosity=0 \
    --max-steps="$QUINT_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --invariant=inv \
    "$1"
  echo "verified: $1 within $QUINT_MAX_STEPS steps"
}

tests() {
  found=0
  for model in *.qnt; do
    [ -f "$model" ] || continue
    found=$((found + 1))
    npx --no-install quint typecheck "$model"
    npx --no-install quint test --backend=typescript "$model"
    npx --no-install quint run --backend=typescript --max-samples=20000 --max-steps=16 --invariant=inv "$model"
  done
  if [ "$found" -eq 0 ]; then
    echo "no quint models found" >&2
    exit 1
  fi

  # `python3` is a Store stub on Windows that exits without running anything, so
  # the candidate has to start, not just exist.
  PYTHON=
  for candidate in python3 python; do
    if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -V >/dev/null 2>&1; then
      PYTHON=$candidate
      break
    fi
  done
  if [ -z "$PYTHON" ]; then
    echo "python is needed for the mutation anchor check" >&2
    exit 1
  fi
  fault_found=0
  for script in faults.py *_faults.py; do
    [ -f "$script" ] || continue
    fault_found=$((fault_found + 1))
    "$PYTHON" "$script" --check-anchors
  done
  if [ "$fault_found" -eq 0 ]; then
    echo "no mutation scripts found" >&2
    exit 1
  fi
  echo "verified: every mutation still finds its anchor"
}

case "${1:-all}" in
  all)
    tests
    timeline
    journal init
    damaged
    models
    diarization
    for model in *.qnt; do
      [ -f "$model" ] || continue
      case "$model" in
        timeline.qnt|journal.qnt|models.qnt|diarization.qnt) ;;
        *) verify_model "$model" ;;
      esac
    done
    ;;
  tests) tests ;;
  timeline) timeline ;;
  models) models ;;
  diarization) diarization ;;
  journal-verify-[0-3]) journal "initPart${1#journal-verify-}" ;;
  journal-damaged) damaged ;;
  *)
    if [ -f "${1}.qnt" ]; then
      verify_model "${1}.qnt"
    else
      echo "unknown check: $1" >&2
      exit 2
    fi
    ;;
esac
