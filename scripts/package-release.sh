#!/bin/bash
# Packs a built nunchi with every licence text it has to ship with.
#   CARGO_ABOUT=/path/to/cargo-about scripts/package-release.sh <target> <output directory>
# Expects target/<target>/release/nunchi. Prints the archive path.
set -euo pipefail

target=$1
mkdir -p "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")/.."
name=nunchi-$target
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stage=$work/$name
mkdir "$stage"

cp "target/$target/release/nunchi" LICENSE THIRD_PARTY_NOTICES.md "$stage/"

# deny.toml stays the only list of allowed licences.
{
  sed -n '/^allow = \[/,/^\]/p' deny.toml | sed 's/^allow/accepted/'
  printf 'targets = ["%s"]\n' "$target"
  cat about.toml
} >"$work/about.toml"
grep -q '^accepted = \[' "$work/about.toml"
"$CARGO_ABOUT" generate --locked --fail --format json \
  -m crates/cli/Cargo.toml -c "$work/about.toml" -o "$work/licenses.json"

# cargo-about replaces a text it cannot find with a generic one that names no
# copyright holder, and leaves source_path empty. That must stop the release.
missing=$(jq -r '
  ([.licenses[] | select(.source_path == null) | .used_by[].crate | "\(.name) \(.version)"]
   + ([.crates[].package | "\(.name) \(.version)"]
      - [.licenses[].used_by[].crate | "\(.name) \(.version)"]))
  | unique[]' "$work/licenses.json")
if [ -n "$missing" ]; then
  printf 'No licence text for these crates; add them to about.toml:\n%s\n' "$missing" >&2
  exit 1
fi
jq -er '
  if (.crates | length) == 0 then error("no crates") else . end
  | "Licences of the Rust crates in nunchi",
    (.licenses | group_by(.text)[]
     | "\n" + ("=" * 80),
       ([.[].id] | unique | join(", ")),
       "Used by: " + ([.[].used_by[].crate | "\(.name) \(.version)"] | unique | join(", ")),
       ("=" * 80) + "\n",
       .[0].text)' "$work/licenses.json" >"$stage/LICENSES-CRATES.txt"
# The standard library is linked in too. Rust ships its notices with the toolchain.
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$stage/LICENSES-RUST-STD.html"

# No owner names or macOS metadata in the archive.
COPYFILE_DISABLE=1 /usr/bin/tar --no-xattrs --uid 0 --gid 0 --uname '' --gname '' \
  -czf "$out/$name.tar.gz" -C "$work" "$name"
printf '%s\n' "$out/$name.tar.gz"
