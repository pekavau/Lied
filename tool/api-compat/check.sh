#!/usr/bin/env bash
# Fails if docs/openapi.json breaks a client that was written for an older
# version of it (#156): an installed reader app cannot be fixed from here.
#
#   check.sh <base.json> <new.json> [exceptions.txt]
#
# Prints what broke. levels.txt holds what counts as breaking for Lied.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
base="$1" new="$2" exceptions="${3:-$here/exceptions.txt}"

# Apache-2.0, used only for this check, never shipped. By digest, so that it
# changes only on purpose; this is v1.46.0.
image="tufin/oasdiff@sha256:67581554d27e2ea46d16723da327be473d4d5480541f57dabb91fee8a7ae06cf"

# An exception is a line of the tool's own output, with the reason above it.
if ! awk '/^[[:space:]]*$/ { reason = 0; next } /^#/ { reason = 1; next }
          !reason { print "no reason above: " $0; bad = 1 } { reason = 0 } END { exit bad }' "$exceptions"; then
  echo "Write the reason for each exception above it, starting with #." >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# The tool lets a deprecated thing go after its sunset date. An installed app does
# not read such announcements, so they are left out.
unannounced='walk(if type == "object" then del(."x-sunset")
  | if .deprecated == true then del(.deprecated) else . end else . end)'
jq "$unannounced" "$base" >"$work/base.json"
jq "$unannounced" "$new" >"$work/new.json"
cp "$here/levels.txt" "$work/levels.txt"
grep -vE '^[[:space:]]*(#|$)' "$exceptions" >"$work/exceptions.txt" || true
chmod -R a+rX "$work"

docker run --rm --network none -v "$work:/work:ro" -w /work "$image" \
  breaking base.json new.json --fail-on WARN --format singleline --color never \
  --severity-levels levels.txt \
  --err-ignore exceptions.txt --warn-ignore exceptions.txt
