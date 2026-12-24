#!/usr/bin/env bash
# Writes the file the app reads to find updates (crates/app/src/updates/github.rs).
#
# usage: latest-json.sh <version> <download-url> <public-key-file> <mac-package> <windows-package>
#
# Each package needs its .sig beside it. Fails if one was not signed with the key that is built into
# the app, because installed copies would then refuse this update and the ones after it.
set -euo pipefail

version=$1 url=$2 public_key=$3 mac=$4 windows=$5

# Keys and signatures are Base64 of a minisign file, whose second line is Base64 again: two bytes
# naming the algorithm, then the eight of the key's ID.
key_id() {
  base64 -d <"$1" | sed -n 2p | base64 -d | od -An -tx1 -v -j2 -N8 | tr -d ' \n'
}

expected=$(key_id "$public_key")
for package in "$mac" "$windows"; do
  if [ "${#expected}" != 16 ] || [ "$(key_id "$package.sig")" != "$expected" ]; then
    echo "$package was not signed with the key in $public_key" >&2
    exit 1
  fi
done

jq -n \
  --arg version "$version" --arg url "$url" \
  --arg mac "$(basename "$mac")" --rawfile mac_sig "$mac.sig" \
  --arg windows "$(basename "$windows")" --rawfile windows_sig "$windows.sig" \
  '{
    version: $version,
    platforms: {
      "macos-aarch64": {url: "\($url)/\($mac)", signature: ($mac_sig | rtrimstr("\n")), format: "app"},
      "windows-x86_64": {url: "\($url)/\($windows)", signature: ($windows_sig | rtrimstr("\n")), format: "nsis"}
    }
  }'
