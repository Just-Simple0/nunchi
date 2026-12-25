#!/bin/sh
# Tests install.sh with a fake curl that serves local files. No network, no release.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
all=$(mktemp -d)
trap 'chmod -R u+w "$all"; rm -rf "$all"' EXIT
name=nunchi-aarch64-apple-darwin
count=0

mkdir "$all/bin"
cat >"$all/bin/curl" <<'EOF'
#!/bin/sh
[ "$1" = -q ] || exit 90
case " $* " in *" --proto =https --proto-redir =https "*) ;; *) exit 91 ;; esac
while [ $# -gt 1 ]; do
  [ "$1" != -o ] || out=$2
  shift
done
echo "$1" >>"$CASE/urls"
case $1 in https://github.com/Just-Simple0/nunchi/releases/*) ;; *) exit 92 ;; esac
[ ! -e "$CASE/interrupt" ] || kill -TERM "$PPID"
[ -e "$CASE/www/${1##*/}" ] || exit 22
cp "$CASE/www/${1##*/}" "$out"
EOF
cat >"$all/bin/uname" <<'EOF'
#!/bin/sh
case $1 in -s) echo "${FAKE_OS:-Darwin}" ;; -m) echo "${FAKE_ARCH:-arm64}" ;; esac
EOF
cat >"$all/bin/sysctl" <<'EOF'
#!/bin/sh
echo "${FAKE_ARM64:-1}"
EOF
chmod +x "$all/bin/"*

begin() {
  count=$((count + 1))
  title=$1
  CASE=$all/$count
  export CASE
  mkdir -p "$CASE/www" "$CASE/home" "$CASE/tmp" "$CASE/pack/$name"
  dir=$CASE/home/.local/bin
  printf '#!/bin/sh\necho "nunchi 9.9.9"\n' >"$CASE/pack/$name/nunchi"
  chmod +x "$CASE/pack/$name/nunchi"
}

old_binary() {
  mkdir -p "$dir"
  echo old >"$dir/nunchi"
}

sums() { (cd "$CASE/www" && /usr/bin/shasum -a 256 ./*.tar.gz | sed 's|\./||' >SHA256SUMS); }

pack() {
  /usr/bin/tar -czf "$CASE/www/$name.tar.gz" -C "$CASE/pack" "$name"
  sums
}

broken() {
  printf 'FAIL: %s: %s\n' "$title" "$1" >&2
  cat "$CASE/log" >&2
  exit 1
}

# run <expected exit code> [VAR=value ...]: the script comes from stdin, as in curl | sh.
run() {
  want=$1
  shift
  got=0
  env -u NUNCHI_VERSION -u NUNCHI_INSTALL_DIR HOME="$CASE/home" TMPDIR="$CASE/tmp" \
    PATH="$all/bin:/usr/bin:/bin" "$@" /bin/sh <"${script:-$root/install.sh}" >"$CASE/log" 2>&1 || got=$?
  [ "$got" = "$want" ] || broken "exit $got, expected $want"
  [ -z "$(ls -A "$CASE/tmp")" ] || broken "temporary files left behind"
  [ -z "$(find "$CASE/home" -name '.nunchi.*')" ] || broken "staged file left behind"
}

says() { grep -qF -- "$1" "$CASE/log" || broken "does not say: $1"; }
fetched() { grep -qxF "https://github.com/Just-Simple0/nunchi/releases/$1" "$CASE/urls" || broken "did not fetch $1"; }
offline() { [ ! -e "$CASE/urls" ] || broken "used the network"; }
kept() { [ "$(cat "$dir/nunchi")" = old ] || broken "the old binary changed"; }
absent() { [ ! -e "$1" ] && [ ! -L "$1" ] || broken "$1 exists"; }
passed() { printf 'ok: %s\n' "$title"; }

begin "installs the latest release and changes nothing else"
pack
run 0
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not installed"
[ "$(find "$CASE/home" -type f)" = "$dir/nunchi" ] || broken "wrote other files"
fetched "latest/download/$name.tar.gz"
says "nunchi 9.9.9"
says "export PATH=\"$dir:\$PATH\""
says "service install"
passed

begin "replaces an old binary, with a chosen version and directory"
dir="$CASE/home/my tools"
old_binary
pack
run 0 NUNCHI_VERSION=v9.9.9 NUNCHI_INSTALL_DIR="$dir" PATH="$all/bin:$dir:/usr/bin:/bin"
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not replaced"
fetched "download/v9.9.9/$name.tar.gz"
! grep -q 'export PATH' "$CASE/log" || broken "PATH hint without need"
passed

begin "picks Apple Silicon under Rosetta"
pack
run 0 FAKE_ARCH=x86_64
fetched "latest/download/$name.tar.gz"
passed

begin "picks Intel on an Intel Mac"
run 1 FAKE_ARCH=x86_64 FAKE_ARM64=0
fetched "latest/download/SHA256SUMS"
says "x86_64-apple-darwin"
passed

begin "refuses a wrong checksum"
old_binary
pack
echo tampered >>"$CASE/www/$name.tar.gz"
run 1
says "체크섬이 달라"
kept
passed

begin "refuses a missing checksum entry"
old_binary
pack
sed "s/$name/other/" "$CASE/www/SHA256SUMS" >"$CASE/sums"
mv "$CASE/sums" "$CASE/www/SHA256SUMS"
run 1
says "SHA256SUMS"
kept
passed

for file in SHA256SUMS "$name.tar.gz"; do
  begin "keeps the old binary when $file cannot be downloaded"
  old_binary
  pack
  mv "$CASE/www/$file" "$CASE/"
  run 1
  says "받지 못했어"
  kept
  passed
done

begin "cleans up when interrupted"
old_binary
pack
touch "$CASE/interrupt"
run 143
kept
passed

begin "refuses another operating system"
run 1 FAKE_OS=Linux
says "macOS에서만"
offline
passed

begin "refuses bad versions"
for bad in latest 1.2 1.2.3/../../x '1.2.3;id' "1.2.3
4.5.6" -1.2.3; do
  run 1 NUNCHI_VERSION="$bad"
  says "NUNCHI_VERSION"
done
offline
passed

begin "refuses a release that holds another version"
old_binary
pack
run 1 NUNCHI_VERSION=1.0.0
kept
passed

begin "refuses a relative directory"
run 1 NUNCHI_INSTALL_DIR=bin
offline
passed

begin "keeps the old binary in an unwritable directory"
old_binary
pack
chmod 555 "$dir"
run 1
says "쓸 수 없어"
kept
passed

begin "refuses an absolute path in the archive"
old_binary
/usr/bin/tar -P -s "|^$name/nunchi\$|$CASE/home/evil|" -czf "$CASE/www/$name.tar.gz" -C "$CASE/pack" "$name/nunchi"
/usr/bin/tar -tPzf "$CASE/www/$name.tar.gz" | grep -qx "$CASE/home/evil" || broken "bad fixture"
sums
run 1
absent "$CASE/home/evil"
kept
passed

begin "refuses .. in the archive"
old_binary
/usr/bin/tar -P -s "|^$name/nunchi\$|$name/../../../home/evil|" -czf "$CASE/www/$name.tar.gz" -C "$CASE/pack" "$name/nunchi"
/usr/bin/tar -tPzf "$CASE/www/$name.tar.gz" | grep -qF ../ || broken "bad fixture"
sums
run 1
absent "$CASE/home/evil"
kept
passed

begin "refuses a symlink in place of the binary"
old_binary
ln -sf /bin/ls "$CASE/pack/$name/nunchi"
pack
run 1
says "일반 파일이 아니거나"
kept
passed

begin "refuses a binary that does not start"
old_binary
printf '#!/bin/sh\nexit 1\n' >"$CASE/pack/$name/nunchi"
pack
run 1
says "실행되지 않아"
kept
passed

begin "does nothing when the script is cut off"
old_binary
pack
size=$(wc -c <"$root/install.sh")
last=$(tail -n 1 "$root/install.sh" | wc -c)
end=$((size - last))
script=$CASE/cut.sh
at=1
while [ "$at" -lt "$end" ]; do
  head -c "$at" "$root/install.sh" >"$script"
  env HOME="$CASE/home" TMPDIR="$CASE/tmp" PATH="$all/bin:/usr/bin:/bin" /bin/sh <"$script" >"$CASE/log" 2>&1 || true
  at=$((at + 61))
done
head -c "$end" "$root/install.sh" >"$script"
run 0
offline
kept
passed

printf '%s install tests passed\n' "$count"
