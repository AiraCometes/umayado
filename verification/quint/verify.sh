#!/bin/sh
#   ./verification/quint/verify.sh
#   QUINT_MAX_STEPS=10 ./verification/quint/verify.sh
set -eu
cd "$(dirname "$0")"

: "${QUINT_MAX_STEPS:=8}"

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
echo "verifying every state within $QUINT_MAX_STEPS steps"
npx --no-install quint verify \
  --verbosity=0 \
  --max-steps="$QUINT_MAX_STEPS" \
  --apalache-version="$APALACHE_VERSION" \
  --invariant=inv \
  timeline.qnt
echo "verified: no invariant broken within $QUINT_MAX_STEPS steps"
npx --no-install quint run --backend=typescript --max-samples=20000 --max-steps=16 --invariant=inv timeline.qnt
