#!/usr/bin/env bash
# Run inside the Linux builder. Only the compressed archive survives a build.
set -euo pipefail
cache=$1
sysroot=$2
digest=$3
shift 3
mkdir -p "$cache"
archive="$cache/base.txz"

verified() {
    printf '%s  %s\n' "$digest" "$1" | sha256sum --check --status
}

fetch_base() {
    tmp=$(mktemp "$cache/base.txz.XXXXXXXX")
    trap 'rm -f "$tmp"' EXIT
    for url in "$@"; do
        echo "==> Fetching $url"
        if ! curl --proto '=https' --fail --silent --show-error --location \
            --connect-timeout 10 --max-time 180 --retry 1 --retry-max-time 30 \
            --output "$tmp" "$url"; then
            continue
        fi
        if ! verified "$tmp"; then
            echo "SHA-256 mismatch for $url" >&2
            continue
        fi
        # The Actions cache runs as the host user, outside this container.
        chmod 0644 "$tmp"
        mv -f "$tmp" "$archive"
        return 0
    done
    echo "No verified FreeBSD base.txz available (expected SHA-256 $digest)" >&2
    return 1
}

if [[ ! -f "$archive" ]] || ! verified "$archive"; then
    fetch_base "$@"
fi

# Always unpack into the fresh container. Old or partial trees cannot mix releases.
mkdir "$sysroot"
tar -xJf "$archive" -C "$sysroot" ./lib ./usr/lib ./usr/include
