#!/bin/sh
# Exercise the public tap without removing pre-existing packages or taps.
set -eu
version=${1:?expected version}
digest=${2:?expected executable SHA-256}
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_AUTOREMOVE=1
export HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_INSTALLED_DEPENDENTS_CHECK=1 HOMEBREW_NO_ENV_HINTS=1
formula=sylin-org/tap/suzu
tmp=$(mktemp -d)
added_tap=no
added_formula=no
inventory() {
    brew list --versions > "$tmp/list" || return 1
    LC_ALL=C sort "$tmp/list"
}
cleanup() {
    status=$?
    trap - EXIT
    if [ "$added_formula" = yes ] && [ -e "$cellar/suzu" ]; then brew uninstall --formula "$formula" || status=1; fi
    if [ "$added_tap" = yes ]; then brew untap sylin-org/tap || status=1; fi
    if [ -f "$tmp/before" ]; then
        inventory > "$tmp/after" && diff -u "$tmp/before" "$tmp/after" || status=1
    fi
    rm -f "$tmp/list" "$tmp/before" "$tmp/after"
    rmdir "$tmp"
    exit "$status"
}
trap cleanup EXIT
inventory > "$tmp/before"
cellar=$(brew --cellar)
if [ -e "$cellar/suzu" ]; then echo "Existing Suzu formula retained" >&2; exit 1; fi
taps=$(brew tap)
if ! printf '%s\n' "$taps" | grep -qx 'sylin-org/tap'; then
    brew tap sylin-org/tap </dev/null
    added_tap=yes
fi
added_formula=yes
brew install --formula "$formula" </dev/null
exe=$(brew --prefix "$formula")/bin/suzu
test "$("$exe" --version)" = "suzu $version"
printf '%s  %s\n' "$digest" "$exe" | sha256sum -c -
brew test "$formula" </dev/null
