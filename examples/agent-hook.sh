#!/usr/bin/env sh
# Suzu recipe 3: coding agent lifecycle hook (running / waiting for approval / done).
#
# Tool-specific parsing stays right here beside the producer; approval decisions
# remain strictly inside your coding agent.
#
# Usage:
#   sh examples/agent-hook.sh --sample
#   sh examples/agent-hook.sh start "Refactoring parser"
#   sh examples/agent-hook.sh wait  "Approve shell command?"
#   sh examples/agent-hook.sh resume "Applying patch"
#   sh examples/agent-hook.sh done  "Patch applied"
#   sh examples/agent-hook.sh fail  "Tests failed"
#   sh examples/agent-hook.sh clear
#
# Or pipe a single JSON hook payload on stdin:
#   echo '{"event":"waiting","prompt":"Approve migration?"}' | sh examples/agent-hook.sh --stdin

set -eu

SUZU_URL="${SUZU_URL:-http://127.0.0.1:7899/api/v1/cmd}"
AGENT_ID="${SUZU_AGENT_ID:-agent}"

# Keep identifiers separate from command text.
export LC_ALL=C
case "$AGENT_ID" in
    [!a-z0-9]*|*[!a-z0-9._-]*) exit 2 ;;
esac
[ "${#AGENT_ID}" -le 64 ] || exit 2

suzu_send() {
    line="$1"
    if command -v suzu >/dev/null 2>&1; then
        printf '%s\n' "$line" | suzu - >/dev/null 2>&1 || true
    elif command -v curl >/dev/null 2>&1; then
        curl -fsS --max-time 1 -H "Content-Type: text/plain" \
            --data-binary "$line" "$SUZU_URL" >/dev/null 2>&1 || true
    fi
}

dispatch() {
    action="$1"
    # Keep explicit labels on a single line. Discard incomplete UTF-8 at the limit.
    label="$(printf '%s' "${2:-}" | tr '[:cntrl:]' ' ' | cut -b 1-96)"
    if command -v iconv >/dev/null 2>&1; then
        label="$(printf '%s' "$label" | iconv -c -f UTF-8 -t UTF-8 2>/dev/null || true)"
    else
        label="$(printf '%s' "$label" | tr -c '[:print:]' '?')"
    fi
    case "$action" in
        start|resume|running)
            case "$label" in
                "") label=Working ;;
                *) label="Working $label" ;;
            esac
            suzu_send "progress ${AGENT_ID} $label"
            ;;
        wait|waiting|approval)
            suzu_send "progress ${AGENT_ID} wait ${label:-Waiting for approval}"
            ;;
        done|complete)
            suzu_send "progress ${AGENT_ID} done ${label:-Task complete}"
            ;;
        fail|error)
            suzu_send "progress ${AGENT_ID} fail ${label:-Task failed}"
            ;;
        renew)
            suzu_send "renew $AGENT_ID"
            ;;
        clear|stop)
            suzu_send "progress ${AGENT_ID} clear"
            ;;
        *)
            echo "unknown action: $action" >&2
            exit 2
            ;;
    esac
}

case "${1:-}" in
    --sample|"")
        trap 'dispatch clear; exit 130' INT
        trap 'dispatch clear; exit 143' TERM
        dispatch start "Inspecting workspace"
        sleep 0.4 2>/dev/null || sleep 1
        dispatch wait "Approve file edit?"
        sleep 0.6 2>/dev/null || sleep 1
        dispatch resume "Running tests"
        sleep 0.4 2>/dev/null || sleep 1
        dispatch done "Ready for review"
        echo "Sample agent hook lifecycle complete."
        ;;
    --stdin)
        # Accept an event-first, single-line envelope. Never forward prompt text.
        event="$(sed -n '1s/^[[:space:]]*{[[:space:]]*"event"[[:space:]]*:[[:space:]]*"\([a-z]*\)"[[:space:]]*[,}].*/\1/p')"
        case "$event" in
            start|running|resume|wait|waiting|approval|done|complete|fail|error|renew|clear|stop) dispatch "$event" ;;
        esac
        ;;
    *)
        action="$1"
        shift
        dispatch "$action" "$*"
        ;;
esac
