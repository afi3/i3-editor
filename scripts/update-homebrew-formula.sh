#!/bin/sh
# Regenerate packaging/homebrew/Formula/i3-editor.rb from a GitHub release.
#
#   scripts/update-homebrew-formula.sh 0.2.7
#
# Requires `gh` with access to the release. The generated formula targets a
# custom tap; publishing under homebrew-core needs a source build and notability
# review.

set -eu

version="${1:-}"
[ -n "$version" ] || {
    echo "usage: $0 <version without leading v>" >&2
    exit 1
}
repo="${HOMEBREW_REPO:-afi3/i3-editor}"
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
template="$root/packaging/homebrew/Formula/i3-editor.rb.tmpl"
output="$root/packaging/homebrew/Formula/i3-editor.rb"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

gh release download "v$version" --repo "$repo" -p '*.sha256' -D "$tmp"

sha() {
    awk -v name="$1" '$2 == name { print $1 }' "$tmp"/*.sha256
}

mac_arm=$(sha i3-editor-aarch64-apple-darwin.tar.gz)
mac_intel=$(sha i3-editor-x86_64-apple-darwin.tar.gz)
linux_arm=$(sha i3-editor-aarch64-unknown-linux-gnu.tar.gz)
linux_intel=$(sha i3-editor-x86_64-unknown-linux-gnu.tar.gz)

for value in "$mac_arm" "$mac_intel" "$linux_arm" "$linux_intel"; do
    [ -n "$value" ] || {
        echo "missing checksum for v$version" >&2
        exit 1
    }
done

sed \
    -e "s|@REPO@|$repo|g" \
    -e "s|@VERSION@|$version|g" \
    -e "s|@MAC_ARM@|$mac_arm|g" \
    -e "s|@MAC_INTEL@|$mac_intel|g" \
    -e "s|@LINUX_ARM@|$linux_arm|g" \
    -e "s|@LINUX_INTEL@|$linux_intel|g" \
    "$template" > "$output"

echo "wrote $output for v$version"
