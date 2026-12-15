#!/bin/sh
#   ./verification/quint/verify.sh
#   QUINT_MAX_STEPS=8 JOURNAL_MAX_STEPS=12 ./verification/quint/verify.sh
set -eu
cd "$(dirname "$0")"

: "${QUINT_MAX_STEPS:=8}"
# From a fresh start a run publishes within 5 steps, a journal torn by a crash
# is rewritten, replayed and published within 10, and an edited transcript is
# refused within 8. 12 is the first bound that also publishes after a second
# crash during a replay, but it takes several times longer than 10, which is
# the default.
: "${JOURNAL_MAX_STEPS:=10}"
# A journal written by another version of the program shows its refusal within
# 5 steps; 6 leaves one transition of slack. The run is checked separately
# because its starting states are not ones the code reaches from `init`.
: "${DAMAGED_MAX_STEPS:=6}"

command -v node >/dev/null || { echo "node is needed for quint" >&2; exit 1; }
command -v java >/dev/null || { echo "a JRE 17 or newer is needed for Apalache" >&2; exit 1; }

APALACHE_VERSION=${APALACHE_VERSION:-$(node -p "require('./package.json').apalacheVersion")}
npm ci --no-audit --no-fund

echo "node     $(node --version)"
echo "java     $(java -version 2>&1 | head -n 1)"
echo "quint    $(npx --no-install quint --version)"
echo "apalache $APALACHE_VERSION, downloaded by quint into \$HOME/.quint"

npx --no-install quint typecheck timeline.qnt
# The bundled evaluator avoids a GitHub API request on each fresh CI runner.
npx --no-install quint test --backend=typescript timeline.qnt
echo "verifying every timeline state within $QUINT_MAX_STEPS steps"
npx --no-install quint verify \
  --verbosity=0 \
  --max-steps="$QUINT_MAX_STEPS" \
  --apalache-version="$APALACHE_VERSION" \
  --invariant=inv \
  timeline.qnt
echo "verified: no timeline invariant broken within $QUINT_MAX_STEPS steps"
npx --no-install quint run --backend=typescript --max-samples=20000 --max-steps=16 --invariant=inv timeline.qnt

npx --no-install quint typecheck journal.qnt
npx --no-install quint test --backend=typescript journal.qnt
echo "verifying every journal state within $JOURNAL_MAX_STEPS steps"
npx --no-install quint verify \
  --verbosity=0 \
  --max-steps="$JOURNAL_MAX_STEPS" \
  --apalache-version="$APALACHE_VERSION" \
  --invariant=inv \
  journal.qnt
echo "verified: no journal invariant broken within $JOURNAL_MAX_STEPS steps"
echo "verifying the same actions on a journal written by another version"
npx --no-install quint verify \
  --verbosity=0 \
  --max-steps="$DAMAGED_MAX_STEPS" \
  --apalache-version="$APALACHE_VERSION" \
  --init=damagedInit \
  --invariant=damagedInv \
  journal.qnt
echo "verified: no journal from another version is accepted within $DAMAGED_MAX_STEPS steps"
npx --no-install quint run journal.qnt \
  --backend=typescript \
  --max-samples=20000 \
  --max-steps=16 \
  --invariant=inv

# The mutation scripts rewrite one anchor each. A model edit that removes an
# anchor would leave the model unchanged and the check passing, so every CI run
# checks the anchors without running Apalache. The full injection, which needs
# a verify per fault, is run by hand: see the README.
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
echo "verified: every mutation still finds its anchor"
