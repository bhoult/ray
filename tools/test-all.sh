#!/usr/bin/env bash
# Everything that checks ray, in order, with a line each:
#   lint        the linter (cargo clippy on every target, any finding a
#               failure; left out, with a line saying so, where clippy is not
#               installed)
#   unit        the unit tests (cargo test: some minutes on two cores once the GPU's
#               shaders are cached; with a GPU they include the
#               CPU-against-GPU comparison)
#   parity      the CPU against the GPU on every saved scene (tools/parity.sh)
#   generators  every scene generator (tools/generators-check.sh)
#   mcp         the MCP server against a headless viewer (tools/mcp-check.sh)
#   gui         the interface, headless (tools/gui-check.sh: a few minutes)
# and then which checks failed, by name, and which could not be judged, the
# machine being too slow for them (which is no failure, and no pass either: a
# step with any of those says slow, not ok).
# Exit 1 when any failed, 2 when none did but some were not judged: then each
# one's output is kept in the folder named at the end, with results.txt, a line
# for every check. When all passed the folder is removed (a run's output is some megabytes, the comparison's
# pictures most of it, and /tmp kept every run's); RAY_KEEP_LOGS=1 keeps it
# then too, and --logs says where. Nothing is written to saves/ or the user's
# home folders.
#   tools/test-all.sh [--quick] [--only step,step] [--logs dir]
#     --quick: without the interface's checks
#   tools/test-all.sh --compare before after
#     two such folders: which checks fail in one and not in the other
# RAY_BIN=path tests another build of the program, with this folder's checks:
# those of the source (lint, unit) are left out. So, whether a change broke
# something or the machine is only busy:
#   RAY_BIN=old/ray tools/test-all.sh --logs /tmp/before
#   tools/test-all.sh --logs /tmp/after
#   tools/test-all.sh --compare /tmp/before /tmp/after
# RAY_GATE=command puts that before each step (what keeps heavy work in a
# queue, say), and before every few sections of the interface's checks, for
# others to have their turns between. Where it ends with 75 (it did not run
# the command) what it was given is not judged.
set -uo pipefail
[ -z "${RAY_BIN:-}" ] || RAY_BIN=$(realpath "$RAY_BIN") || exit 2
cd "$(dirname "$0")/.."
steps=lint,unit,parity,generators,mcp,gui
[ -z "${RAY_BIN:-}" ] || steps=parity,generators,mcp,gui
logs=
while [ $# -gt 0 ]; do
  case "$1" in
    --compare) exec tools/results.py compare "${2:?two folders to compare}" "${3:?two folders to compare}" ;;
    --quick) steps=${steps%,gui} ;;
    --only) steps=${2:?--only which steps?}; shift ;;
    --logs) logs=${2:?--logs where?}; shift ;;
    *) echo "test-all: no option $1 (the head of tools/test-all.sh has them)"; exit 2 ;;
  esac
  shift
done
if [ -n "$logs" ]; then
  RAY_KEEP_LOGS=1
  mkdir -p "$logs"
  logs=$(cd "$logs" && pwd)
else
  logs=$(mktemp -d -t ray-test-all-XXXX)
fi
: > "$logs/results.txt"
gate() { ${RAY_GATE:-} "$@"; }
if [ -z "${RAY_BIN:-}" ]; then
  gate cargo build --release > "$logs/build.log" 2>&1 || { echo "FAIL build (see $logs/build.log)"; exit 1; }
fi
failed=0 unjudged=0
step() {
  local name=$1 how=ok n code=0
  shift
  [[ ",$steps," == *",$name,"* ]] || return
  local t0=$SECONDS
  "$@" > "$logs/$name.log" 2>&1 || code=$?
  tools/results.py collect "$name" "$logs/$name.log" > "$logs/part.txt"
  n=$(grep -c "^slow" "$logs/part.txt")
  # (one that says nothing of single checks, or ended before it could; 2 is
  # for checks not judged, and is an error where none says so)
  if [ $code = 75 ]; then
    printf 'slow\t%s\tall of it\tnot judged: not run (%s)\n' "$name" "$(grep -v '^ *$' "$logs/$name.log" | tail -1 | tr '\t' ' ')" >> "$logs/part.txt"
  elif [ $code != 0 ] && ! { [ $code = 2 ] && [ "$n" -gt 0 ]; } && ! grep -q "^FAIL" "$logs/part.txt"; then
    printf 'FAIL\t%s\tended with an error\t%s\n' "$name" "$(grep -v '^ *$' "$logs/$name.log" | tail -1 | tr '\t' ' ')" >> "$logs/part.txt"
  elif [ $code = 0 ] && ! [ -s "$logs/part.txt" ]; then
    printf 'ok\t%s\tpassed\t\n' "$name" >> "$logs/part.txt"
  fi
  cat "$logs/part.txt" >> "$logs/results.txt"
  n=$(grep -c "^slow" "$logs/part.txt")
  if grep -q "^FAIL" "$logs/part.txt"; then how=FAIL; elif [ "$n" -gt 0 ]; then how=slow; fi
  printf '%-4s %-12s %4ds  %s of %s passed%s%s\n' $how "$name" $((SECONDS - t0)) "$(grep -c "^ok" "$logs/part.txt")" "$(wc -l < "$logs/part.txt")" "$([ "$n" = 0 ] || echo ", $n not judged")" "$([ $how = ok ] || echo "  see $logs/$name.log")"
  rm -f "$logs/part.txt"
  case $how in FAIL) failed=$((failed + 1)) ;; slow) unjudged=$((unjudged + 1)) ;; esac
}
gui() {
  [ -n "${RAY_GATE:-}" ] || { tools/gui-check.sh; return; }
  local bad=0 some code
  while read -r some; do
    # shellcheck disable=SC2086
    gate tools/gui-check.sh $some < /dev/null
    code=$?
    case $code in
      0) ;;
      2) [ $bad = 1 ] || bad=2 ;;
      75) echo "slow the sections $some | not judged: not run"; [ $bad = 1 ] || bad=2 ;;
      *) bad=1 ;;
    esac
  done < <(tools/gui-check.sh --list | xargs -n 4)
  return $bad
}
if cargo clippy --version > /dev/null 2>&1; then
  step lint gate cargo clippy --release --all-targets -- -D warnings
elif [[ ",$steps," == *,lint,* ]]; then
  echo "skip lint (cargo clippy is not installed)"
fi
# (what the tests that pass print is shown too: one may say what it could not
# judge)
step unit gate cargo test --release -- --show-output
step parity gate tools/parity.sh "$logs/parity"
step generators gate tools/generators-check.sh
step mcp gate tools/mcp-check.sh
step gui gui
echo
tools/results.py summary "$logs"
if [ $((failed + unjudged)) -eq 0 ] && [ -z "${RAY_KEEP_LOGS:-}" ]; then
  rm -rf "$logs"
else
  echo "logs: $logs"
fi
[ $failed = 0 ] || exit 1
[ $unjudged = 0 ] || exit 2
