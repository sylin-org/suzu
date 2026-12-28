#!/usr/bin/env sh
# Suzu recipe 1: report incremental backup progress over loopback.
#
# Usage:
#   sh examples/backup-progress.sh --sample
#   sh examples/backup-progress.sh <file1> <file2> ...   # copies into $BACKUP_DEST (default: ./backup-out)
#
# Works with `suzu` on PATH or raw curl -> http://127.0.0.1:7899/api/v1/cmd.
# Never fails the backup if `suzu serve` is offline, and auto-expires in 30s
# even if killed with SIGKILL.

set -eu

SUZU_URL="${SUZU_URL:-http://127.0.0.1:7899/api/v1/cmd}"
DEST="${BACKUP_DEST:-./backup-out}"
FINISHED=0

suzu_send() {
    line="$1"
    if command -v suzu >/dev/null 2>&1; then
        printf '%s\n' "$line" | suzu - >/dev/null 2>&1 || true
    elif command -v curl >/dev/null 2>&1; then
        curl -fsS --max-time 1 -H "Content-Type: text/plain" \
            --data-binary "$line" "$SUZU_URL" >/dev/null 2>&1 || true
    fi
}

on_exit() {
    rc=$?
    if [ "$FINISHED" -eq 0 ]; then
        if [ "$rc" -eq 0 ]; then
            suzu_send "progress backup done Backup complete"
        else
            suzu_send "progress backup fail Backup failed (exit $rc)"
        fi
    fi
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [ "${1:-}" = "--sample" ] || [ "$#" -eq 0 ]; then
    set -- "docs" "photos" "configs" "projects"
    SAMPLE=1
else
    SAMPLE=0
    mkdir -p -- "$DEST"
fi

total=$#
idx=0
for item in "$@"; do
    idx=$((idx + 1))
    pct=$((idx * 100 / total))
    suzu_send "progress backup ${pct}% Backing up item ${idx} of ${total}"
    if [ "$SAMPLE" -eq 1 ]; then
        sleep 0.4 2>/dev/null || sleep 1
    else
        cp -R -- "$item" "$DEST/"
    fi
done

FINISHED=1
suzu_send "progress backup done Backed up ${total} item(s)"
printf 'Backup complete (%d item(s)).\n' "$total"
