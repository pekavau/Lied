#!/usr/bin/env bash
# Checks the licence of every Dart package, transitive ones included, against
# the allowlist in ../deny.toml, so that server and app follow one policy.
set -euo pipefail
cd "$(dirname "$0")/.."

allowed="$(sed -n '/^allow = \[/,/^\]/p' ../deny.toml | grep -oE '"[^" ]+"' | tr -d '"' | paste -sd,)"
[[ -n "$allowed" ]] || { echo "no allowlist found in deny.toml" >&2; exit 1; }

# The checker writes shell completion into ~/.zshrc or ~/.bashrc without
# asking, so it gets a home directory of its own.
export PUB_CACHE="${PUB_CACHE:-$HOME/.pub-cache}"
HOME="$(mktemp -d)"
export HOME
trap 'rm -rf "$HOME"' EXIT

dart pub global activate very_good_cli 1.8.0 >/dev/null
dart pub global run very_good_cli:very_good packages check licenses \
  --dependency-type=direct-main,direct-dev,transitive \
  --allowed="${LIED_ALLOWED_LICENSES:-$allowed}"
