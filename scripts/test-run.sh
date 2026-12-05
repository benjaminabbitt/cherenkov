#!/usr/bin/env bash
# Tests the `_run` recipe, through which every gate of `just check` (and so
# of lefthook's pre-push) runs: the command's output goes to a log, a pass
# prints one `ok` line, a failure one `FAIL` line naming the log, and the
# exit code is the command's own. Run: scripts/test-run.sh
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0
export GATE_LOG_DIR="$tmp/logs"

# run_gate NAME STEP SCOPE COMMAND...: stdout to $tmp/out, stderr to $tmp/err,
# the exit code to $status.
run_gate() {
    shift 1
    just --justfile "$root/justfile" _run "$@" > "$tmp/out" 2> "$tmp/err"
    status=$?
}
check() {
    local name=$1 ok=$2
    if [ "$ok" = 1 ]; then
        echo "ok   $name"
    else
        echo "FAIL $name: exit $status; stdout: $(cat "$tmp/out"); stderr: $(cat "$tmp/err")"
        fail=1
    fi
}
lines() { grep -c '' "$1"; }

run_gate test_a_pass_prints_one_ok_line pass-step the-scope sh -c 'echo noisy-output; exit 0'
ok=0
[ "$status" = 0 ] && [ "$(lines "$tmp/out")" = 1 ] && [ ! -s "$tmp/err" ] &&
    grep -Eq '^ok   pass-step \(the-scope\) [0-9]+\.[0-9]s$' "$tmp/out" &&
    grep -q noisy-output "$GATE_LOG_DIR/pass-step.log" && ok=1
check test_a_pass_prints_one_ok_line $ok

run_gate test_a_failure_prints_one_fail_line_and_keeps_the_code fail-step the-scope \
    sh -c 'echo "error: boom"; echo more-output; exit 7'
ok=0
[ "$status" = 7 ] && [ ! -s "$tmp/out" ] && [ "$(lines "$tmp/err")" = 1 ] &&
    [ "$(cat "$tmp/err")" = "FAIL fail-step: error: boom (full log: $GATE_LOG_DIR/fail-step.log)" ] &&
    grep -q more-output "$GATE_LOG_DIR/fail-step.log" && ok=1
check test_a_failure_prints_one_fail_line_and_keeps_the_code $ok

run_gate test_a_failure_with_no_error_line_says_its_exit code-step the-scope sh -c 'echo quiet; exit 3'
ok=0
[ "$status" = 3 ] && [ "$(cat "$tmp/err")" = "FAIL code-step: exit 3 (full log: $GATE_LOG_DIR/code-step.log)" ] && ok=1
check test_a_failure_with_no_error_line_says_its_exit $ok

run_gate test_a_failing_test_is_named test-step the-scope \
    sh -c 'printf "running 2 tests\ntest a::passes ... ok\ntest a::breaks ... FAILED\n"; exit 101'
ok=0
[ "$status" = 101 ] && [ "$(cat "$tmp/err")" = "FAIL test-step: test a::breaks ... FAILED (full log: $GATE_LOG_DIR/test-step.log)" ] && ok=1
check test_a_failing_test_is_named $ok

exit "$fail"
