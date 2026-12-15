#!/bin/sh
# The hive as `setup cloud` deploys it, into dist/: one bundled module and its wasm under fixed
# names, which clio-memory carries inside when built with `--features hive-worker` (the release
# workflow runs this first). deploy.jsonc is the config that goes with them.
set -eu
cd "$(dirname "$0")"
rm -rf dist build
WRANGLER_SEND_METRICS=false npx --yes wrangler@4.169.1 deploy --dry-run --outdir build >/dev/null
mkdir dist
set -- build/*.wasm
[ $# -eq 1 ] || { echo "expected one wasm in build/, found $#" >&2; exit 1; }
cp "$1" dist/hive.wasm
sed "s|\"\./$(basename "$1")\"|\"./hive.wasm\"|" build/worker.js > dist/worker.js
grep -q '"./hive.wasm"' dist/worker.js || { echo "the bundle does not import the wasm by its name" >&2; exit 1; }
