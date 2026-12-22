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
    label="${2:-}"
    case "$action" in
        start|resume|running)
            suzu_send "progress ${AGENT_ID} ${label:-Working}"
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
        payload="$(cat)"
        # Minimal zero-dependency extraction of "event" and "prompt"/"label" fields.
        event="$(printf '%s' "$payload" | sed -n 's/.*"event"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')"
        prompt="$(printf '%s' "$payload" | sed -n 's/.*"prompt"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')"
        if [ -z "$prompt" ]; then
            prompt="$(printf '%s' "$payload" | sed -n 's/.*"label"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')"
        fi
        dispatch "${event:-running}" "$prompt"
        ;;
    *)
        action="$1"
        shift
        dispatch "$action" "$*"
        ;;
esac
