#!/bin/sh
set -eu
: "${1:?usage: hash.sh SSH_DESTINATION}"
payload=$(mktemp)
trap 'rm -f "$payload"' EXIT
dd if=/dev/urandom of="$payload" bs=1048576 count=48 2>/dev/null
expected=$(sha256sum <"$payload")
received=$(ssh -- "$1" sha256sum <"$payload")
[ "$received" = "$expected" ] || { echo "SHA-256 mismatch" >&2; exit 1; }
echo "48 MiB inbound SHA-256 matched"
