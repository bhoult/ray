#!/usr/bin/env bash
# Everything that checks ray, in order, with a line each:
#   the linter (cargo clippy on every target, any finding a failure; left
#     out, with a line saying so, where clippy is not installed),
#   the unit tests (cargo test: under ten seconds once the GPU's shaders are
#     cached; with a GPU they include the CPU-against-GPU comparison),
#   the CPU-against-GPU comparison of every saved scene (tools/parity.sh),
#   every scene generator (tools/generators-check.sh),
#   the MCP server against a headless viewer (tools/mcp-check.sh),
#   the interface, headless (tools/gui-check.sh: a few minutes).
# Exit 1 when any of them failed: then each one's output is kept in the
# folder named at the end. When all passed the folder is removed (a run's
# output is some megabytes, the comparison's pictures most of it, and /tmp
# kept every run's); RAY_KEEP_LOGS=1 keeps it then too. Nothing is written
# to saves/ or the user's home folders.
#   tools/test-all.sh [--quick]   (--quick: without the interface's checks)
set -uo pipefail
cd "$(dirname "$0")/.."
logs=$(mktemp -d -t ray-test-all-XXXX)
cargo build --release > "$logs/build.log" 2>&1 || { echo "FAIL build (see $logs/build.log)"; exit 1; }
failed=0
step() {
  local name=$1
  shift
  local t0=$SECONDS
  if "$@" > "$logs/$name.log" 2>&1; then
    printf 'ok   %-12s %4ds  %s\n' "$name" $((SECONDS - t0)) "$(grep -E 'test result|passed|all passed' "$logs/$name.log" | tail -1)"
  else
    printf 'FAIL %-12s %4ds  see %s\n' "$name" $((SECONDS - t0)) "$logs/$name.log"
    failed=$((failed + 1))
  fi
}
if cargo clippy --version > /dev/null 2>&1; then
  step lint sh -c 'cargo clippy --release --all-targets -- -D warnings && echo "lint: all passed"'
else
  echo "skip lint (cargo clippy is not installed)"
fi
step unit cargo test --release
step parity tools/parity.sh "$logs/parity"
step generators tools/generators-check.sh
step mcp tools/mcp-check.sh
[ "${1:-}" = --quick ] || step gui tools/gui-check.sh
if [ "$failed" -eq 0 ] && [ -z "${RAY_KEEP_LOGS:-}" ]; then
  rm -rf "$logs"
else
  echo "logs: $logs"
fi
exit $((failed > 0))
