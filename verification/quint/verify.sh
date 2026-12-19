#!/bin/sh
#   ./verification/quint/verify.sh
#   QUINT_MAX_STEPS=8 JOURNAL_MAX_STEPS=12 ./verification/quint/verify.sh
set -eu
cd "$(dirname "$0")"

CHECK="${1:-all}"
case "$CHECK" in
  all|tests|timeline|models|diarization|journal-damaged) ;;
  journal-verify-[0-3]) ;;
  *)
    echo "unknown check: $CHECK" >&2
    exit 2
    ;;
esac

: "${QUINT_MAX_STEPS:=8}"
: "${JOURNAL_MAX_STEPS:=10}"
: "${DAMAGED_MAX_STEPS:=6}"
: "${MODELS_MAX_STEPS:=10}"
: "${DIARIZATION_MAX_STEPS:=10}"

command -v node >/dev/null || { echo "node is needed for quint" >&2; exit 1; }
if [ "$CHECK" != tests ]; then
  command -v java >/dev/null || { echo "a JRE 17 or newer is needed for Apalache" >&2; exit 1; }
fi

if [ -f node_modules/@informalsystems/quint/dist/src/cli.js ] \
  && cmp -s package-lock.json node_modules/.verify-lock; then
  :
else
  npm ci --no-audit --no-fund
  cp package-lock.json node_modules/.verify-lock
fi

quint() {
  node ./node_modules/@informalsystems/quint/dist/src/cli.js "$@"
}

echo "node     $(node --version)"
if [ "$CHECK" != tests ]; then
  echo "java     $(java -version 2>&1 | head -n 1)"
fi
echo "quint    $(quint --version)"
if [ "$CHECK" != tests ]; then
  APALACHE_VERSION=${APALACHE_VERSION:-$(node -p "require('./package.json').apalacheVersion")}
  echo "apalache $APALACHE_VERSION, downloaded by quint into \$HOME/.quint"
fi

timeline() {
  echo "verifying every timeline state within $QUINT_MAX_STEPS steps"
  quint verify \
    --verbosity=0 \
    --max-steps="$QUINT_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --invariant=inv \
    timeline.qnt
  echo "verified: no timeline invariant broken within $QUINT_MAX_STEPS steps"
}

journal() {
  echo "verifying journal $1 within $JOURNAL_MAX_STEPS steps"
  quint verify \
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
  quint verify \
    --verbosity=0 \
    --max-steps="$DAMAGED_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --apalache-config=apalache-invariant-after.json \
    --init=damagedInit \
    --invariant=damagedInv \
    journal.qnt
  echo "verified: no journal from another version is accepted within $DAMAGED_MAX_STEPS steps"
}

models() {
  echo "verifying the choice of models within $MODELS_MAX_STEPS steps"
  quint verify \
    --verbosity=0 \
    --max-steps="$MODELS_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --apalache-config=apalache-invariant-after.json \
    --invariant=inv \
    models.qnt
  echo "verified: no model-choice invariant broken within $MODELS_MAX_STEPS steps"
}

diarization() {
  echo "verifying the journal with speakers within $DIARIZATION_MAX_STEPS steps"
  quint verify \
    --verbosity=0 \
    --max-steps="$DIARIZATION_MAX_STEPS" \
    --apalache-version="$APALACHE_VERSION" \
    --invariant=inv \
    diarization.qnt
  echo "verified: no speaker changes place within $DIARIZATION_MAX_STEPS steps"
}

run_model() {
  model=$1
  quint test --backend=rust "$model"
  quint run --backend=rust --max-samples=20000 --max-steps=16 --invariant=inv "$model"
}

tests() {
  evaluator_version=$(node -p "require('./node_modules/@informalsystems/quint/dist/src/rust/binaryManager').QUINT_EVALUATOR_VERSION")
  evaluator_dir="${QUINT_HOME:-$HOME/.quint}/rust-evaluator-$evaluator_version"

  logs=$(mktemp -d)
  pids=
  trap 'rm -rf "$logs"' EXIT
  trap 'kill $pids 2>/dev/null || :; rm -rf "$logs"; exit 130' INT
  trap 'kill $pids 2>/dev/null || :; rm -rf "$logs"; exit 143' TERM

  if [ ! -f "$evaluator_dir/quint_evaluator" ] && [ ! -f "$evaluator_dir/quint_evaluator.exe" ]; then
    echo "downloading the Rust evaluator once with timeline.qnt"
    run_model timeline.qnt
    parallel_models="journal.qnt models.qnt diarization.qnt"
  else
    parallel_models="timeline.qnt journal.qnt models.qnt diarization.qnt"
  fi

  for model in $parallel_models; do
    run_model "$model" >"$logs/$model.log" 2>&1 &
    pids="${pids:+$pids }$!"
  done

  failed=
  for model in $parallel_models; do
    pid=${pids%% *}
    pids=${pids#* }
    if ! wait "$pid"; then
      failed="$failed $model"
    fi
  done

  for model in $parallel_models; do
    echo "=== $model ==="
    cat "$logs/$model.log"
  done

  if [ -n "$failed" ]; then
    echo "failed:$failed" >&2
    return 1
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
  "$PYTHON" faults.py --check-anchors
  "$PYTHON" journal_faults.py --check-anchors
  "$PYTHON" models_faults.py --check-anchors
  "$PYTHON" diarization_faults.py --check-anchors
  echo "verified: every mutation still finds its anchor"
}

case "$CHECK" in
  all)
    tests
    timeline
    journal init
    damaged
    models
    diarization
    ;;
  tests) tests ;;
  timeline) timeline ;;
  models) models ;;
  diarization) diarization ;;
  journal-verify-[0-3]) journal "initPart${CHECK#journal-verify-}" ;;
  journal-damaged) damaged ;;
esac
