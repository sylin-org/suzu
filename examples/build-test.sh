#!/usr/bin/env sh
# Suzu recipe 2: build / test runner progress over loopback.
#
# Usage:
#   sh examples/build-test.sh --sample
#   sh examples/build-test.sh -- <command...>   # uses transparent `suzu run`
#
# If `suzu serve` is offline, commands still run and return their exact exit code.

set -eu

SUZU_URL="${SUZU_URL:-http://127.0.0.1:7899/api/v1/cmd}"

suzu_send() {
    line="$1"
    if command -v suzu >/dev/null 2>&1; then
        printf '%s\n' "$line" | suzu - >/dev/null 2>&1 || true
    elif command -v curl >/dev/null 2>&1; then
        curl -fsS --max-time 1 -H "Content-Type: text/plain" \
            --data-binary "$line" "$SUZU_URL" >/dev/null 2>&1 || true
    fi
}

if [ "${1:-}" = "--" ]; then
    shift
    if [ "$#" -eq 0 ]; then
        echo "usage: $0 -- <command...>" >&2
        exit 2
    fi
    if command -v suzu >/dev/null 2>&1; then
        exec suzu run build -- "$@"
    else
        exec "$@"
    fi
fi

# Multi-stage sample pipeline (format -> lint -> test)
run_stage() {
    pct="$1"
    label="$2"
    shift 2
    suzu_send "progress ci ${pct}% ${label}"
    if ! "$@"; then
        suzu_send "progress ci fail ${label} failed"
        exit 1
    fi
}

if [ "${1:-}" = "--sample" ] || [ "$#" -eq 0 ]; then
    trap 'suzu_send "progress ci clear"; exit 130' INT
    trap 'suzu_send "progress ci clear"; exit 143' TERM
    run_stage 20 "Format check" sh -c 'sleep 0.3 2>/dev/null || sleep 1'
    run_stage 55 "Lint"         sh -c 'sleep 0.3 2>/dev/null || sleep 1'
    run_stage 90 "Unit tests"   sh -c 'sleep 0.3 2>/dev/null || sleep 1'
    suzu_send "progress ci done All checks passed"
    echo "Sample build & test pipeline passed."
else
    # Run custom command via `suzu run` when available
    if command -v suzu >/dev/null 2>&1; then
        exec suzu run build -- "$@"
    else
        exec "$@"
    fi
fi
