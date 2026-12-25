#!/bin/bash
# Checks one release binary: version, minimum macOS, and an echo round trip in a
# temporary home.
#   scripts/smoke-release.sh <path to nunchi> <version>
set -euo pipefail

bin=$1
version=$2
[ "$("$bin" --version)" = "nunchi $version" ]
minimum=$(vtool -show-build "$bin" | awk '$1 == "minos" || $1 == "version" { print $2; exit }')
[ "$minimum" = 11.0 ] || {
  printf 'minimum macOS is %s, expected 11.0\n' "$minimum" >&2
  exit 1
}

work=$(mktemp -d)
pid=
trap '[ -z "$pid" ] || kill "$pid" 2>/dev/null || true; rm -rf "$work"' EXIT
export NUNCHI_HOME=$work/home
mkdir -m 700 "$NUNCHI_HOME"
mkfifo "$work/out"
RUST_LOG=info "$bin" daemon >"$work/out" &
pid=$!
exec 3<"$work/out"
ready=
while IFS= read -r -t 60 line <&3; do
  case $line in *"nunchi daemon listening"*) ready=1; break ;; esac
done
[ -n "$ready" ] || { echo 'the daemon did not start' >&2; exit 1; }
answer=$("$bin" ask --wait echo "안녕" --timeout 60)
printf '%s\n' "$answer"
case $answer in *completed*안녕*) ;; *) echo 'the echo round trip failed' >&2; exit 1 ;; esac
kill -TERM "$pid"
wait "$pid"
pid=
printf 'ok: nunchi %s, macOS %s or later\n' "$version" "$minimum"
