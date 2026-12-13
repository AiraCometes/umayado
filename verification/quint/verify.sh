#!/bin/sh
# Checks the timeline model on a clean machine: the types, the named traces,
# every state reachable within QUINT_MAX_STEPS transitions, and a longer random
# walk through the states the bound does not reach.
#
#   ./verification/quint/verify.sh
#   QUINT_MAX_STEPS=10 ./verification/quint/verify.sh
set -eu
cd "$(dirname "$0")"

: "${QUINT_MAX_STEPS:=8}"
: "${QUINT_VERSION:=0.35.0}"
: "${APALACHE_VERSION:=0.62.4}"

command -v node >/dev/null || { echo "node is needed for quint" >&2; exit 1; }
command -v java >/dev/null || { echo "a JRE 17 or newer is needed for Apalache" >&2; exit 1; }

npm ci --no-audit --no-fund

echo "node     $(node --version)"
echo "java     $(java -version 2>&1 | head -n 1)"
echo "quint    $(npx --no-install quint --version), pinned to $QUINT_VERSION"
echo "apalache $APALACHE_VERSION, downloaded by quint into \$HOME/.quint"

npx --no-install quint typecheck timeline.qnt
npx --no-install quint test timeline.qnt
echo "verifying every state within $QUINT_MAX_STEPS steps"
npx --no-install quint verify \
  --verbosity=0 \
  --max-steps="$QUINT_MAX_STEPS" \
  --apalache-version="$APALACHE_VERSION" \
  --invariant=inv \
  timeline.qnt
echo "verified: no invariant broken within $QUINT_MAX_STEPS steps"
npx --no-install quint run --max-samples=20000 --max-steps=16 --invariant=inv timeline.qnt
