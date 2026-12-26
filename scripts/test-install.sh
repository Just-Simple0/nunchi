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
# Like the real one, it knows no such key on an Intel Mac.
cat >"$all/bin/sysctl" <<'EOF'
#!/bin/sh
[ "${FAKE_ARM64:-1}" = 1 ] && echo 1
EOF
chmod +x "$all/bin/"*
# install.sh calls sysctl by its full path, so only this copy can reach the fake.
grep -qF '/usr/sbin/sysctl -n' "$root/install.sh" || { echo 'FAIL: install.sh must call /usr/sbin/sysctl' >&2; exit 1; }
installer=$all/install.sh
sed "s|/usr/sbin/sysctl|$all/bin/sysctl|" "$root/install.sh" >"$installer"

begin() {
  count=$((count + 1))
  title=$1
  CASE=$all/$count
  export CASE
  mkdir -p "$CASE/www" "$CASE/home" "$CASE/tmp" "$CASE/pack/$name"
  dir=$CASE/home/.local/bin
  binary "$CASE/pack/$name/nunchi" "nunchi 9.9.9"
  locale=LANG=ko_KR.UTF-8
}

# binary <path> <--version output>
binary() {
  printf '#!/bin/sh\necho "%s"\n' "$2" >"$1"
  chmod +x "$1"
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

# installer_sh [VAR=value ...]: sh with the case's home and only the locale the case chose,
# never the developer's.
installer_sh() {
  env -u NUNCHI_VERSION -u NUNCHI_INSTALL_DIR -u LC_ALL -u LC_MESSAGES -u LANG HOME="$CASE/home" TMPDIR="$CASE/tmp" \
    PATH="$all/bin:/usr/bin:/bin" $locale "$@" /bin/sh
}

# run <expected exit code> [VAR=value ...]: the script comes from stdin, as in curl | sh.
run() {
  want=$1
  shift
  got=0
  installer_sh "$@" <"$installer" >"$CASE/log" 2>&1 || got=$?
  [ "$got" = "$want" ] || broken "exit $got, expected $want"
  [ -z "$(ls -A "$CASE/tmp")" ] || broken "temporary files left behind"
  [ -z "$(find "$CASE/home" -name '.nunchi.*')" ] || broken "staged file left behind"
}

says() { grep -qF -- "$1" "$CASE/log" || broken "does not say: $1"; }
# Stricter than "no Hangul": the English output of these cases is plain ASCII.
ascii() { ! LC_ALL=C grep -q '[^ -~]' "$CASE/log" || broken "not plain English"; }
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
says "export PATH='$dir':\"\$PATH\""
says "service install"
passed

begin "speaks English when no locale is set"
locale=
pack
run 0
says "Downloading nunchi"
says "Installed nunchi 9.9.9."
says "service install <assistants>"
ascii
binary "$dir/nunchi" "nunchi 10.0.0"
run 0
says "NUNCHI_VERSION=9.9.9"
ascii
passed

begin "explains a failure in English"
old_binary
pack
echo tampered >>"$CASE/www/$name.tar.gz"
run 1 LANG=en_US.UTF-8
says "Install failed: The checksum does not match."
ascii
kept
passed

begin "follows LC_ALL, then LC_MESSAGES, then LANG"
locale=
run 1 FAKE_OS=Linux LANG=en_US.UTF-8
says "only works on macOS"
run 1 FAKE_OS=Linux LANG=ko_KR.UTF-8
says "macOS에서만"
run 1 FAKE_OS=Linux LC_ALL=en_US.UTF-8 LANG=ko_KR.UTF-8
says "only works on macOS"
run 1 FAKE_OS=Linux LC_ALL= LANG=ko_KR.UTF-8
says "macOS에서만"
run 1 FAKE_OS=Linux LC_MESSAGES=ko_KR.UTF-8 LANG=en_US.UTF-8
says "macOS에서만"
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

name=nunchi-x86_64-apple-darwin
begin "installs the Intel binary on an Intel Mac"
pack
run 0 FAKE_ARCH=x86_64 FAKE_ARM64=0
fetched "latest/download/$name.tar.gz"
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not installed"
passed
name=nunchi-aarch64-apple-darwin

begin "orders versions the SemVer way"
sed 's/^main /is_newer /' "$installer" >"$CASE/compare.sh"
: >"$CASE/log"
while read -r low high; do
  /bin/sh "$CASE/compare.sh" "$high" "$low" || broken "$high should be newer than $low"
  ! /bin/sh "$CASE/compare.sh" "$low" "$high" || broken "$low should not be newer than $high"
  ! /bin/sh "$CASE/compare.sh" "$low" "$low" || broken "$low should not be newer than itself"
done <<'EOF'
0.9.0 0.10.0
0.9.0 1.0.0-rc.1
0.2.0-rc.1 0.2.0
0.2.0-rc.2 0.2.0-rc.10
0.2.0-rc.1 0.2.0-rc.1.1
0.2.0-1 0.2.0-rc
0.2.0-alpha 0.2.0-beta
EOF
passed

begin "never downgrades unless a version is chosen"
mkdir -p "$dir"
pack
binary "$dir/nunchi" "nunchi 10.0.0-rc.1"
run 0
[ "$("$dir/nunchi")" = "nunchi 10.0.0-rc.1" ] || broken "downgraded"
says "NUNCHI_VERSION=9.9.9"
run 0 NUNCHI_VERSION=9.9.9
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "a chosen version did not replace a newer one"
passed

begin "replaces an older version"
mkdir -p "$dir"
pack
binary "$dir/nunchi" "nunchi 9.9.9-rc.1"
run 0
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not replaced"
passed

begin "replaces an old binary whose version cannot be read"
mkdir -p "$dir"
pack
for line in 'echo "nunchi 10.0.0 build"' 'echo "nunchi 10.0.0"; exit 1'; do
  printf '#!/bin/sh\n%s\n' "$line" >"$dir/nunchi"
  chmod +x "$dir/nunchi"
  run 0
  [ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not replaced"
done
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

begin "refuses a duplicate checksum entry"
old_binary
pack
cat "$CASE/www/SHA256SUMS" "$CASE/www/SHA256SUMS" >"$CASE/sums"
mv "$CASE/sums" "$CASE/www/SHA256SUMS"
run 1
says "하나만"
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

begin "refuses a directory in place of the old binary"
mkdir -p "$dir/nunchi"
pack
run 1
says "폴더라서"
[ -z "$(ls -A "$dir/nunchi")" ] || broken "wrote into the directory"
passed

begin "replaces a symlink and leaves the file behind it alone"
mkdir -p "$dir"
echo old >"$CASE/home/target"
ln -s "$CASE/home/target" "$dir/nunchi"
pack
run 0
[ ! -L "$dir/nunchi" ] || broken "still a symlink"
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not replaced"
[ "$(cat "$CASE/home/target")" = old ] || broken "wrote through the symlink"
passed

begin "prints a PATH line that is safe to paste"
pack
odd="$CASE/home/a\$HOME\`id\`\"b'c"
run 0 NUNCHI_INSTALL_DIR="$odd"
line=$(grep 'export PATH=' "$CASE/log")
[ "$(PATH=/usr/bin:/bin /bin/sh -c "$line; command -v nunchi")" = "$odd/nunchi" ] || broken "the line names another directory"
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

begin "refuses a program that is not nunchi"
old_binary
for output in "other 9.9.9" "nunchi is not here"; do
  binary "$CASE/pack/$name/nunchi" "$output"
  pack
  run 1
  says "nunchi가 아니야"
  kept
done
passed

begin "does nothing when the script is cut off"
old_binary
pack
# Every function has a namesake on PATH that records that it ran.
mkdir "$CASE/fake"
names=$(sed -n 's/^\([a-z_]*\)() {.*/\1/p' "$installer")
for f in $names; do
  printf '#!/bin/sh\necho %s >>"$CASE/ran"\n' "$f" >"$CASE/fake/$f"
  chmod +x "$CASE/fake/$f"
done
# Right after each function name, and right after "main" and the whole line that calls it.
cuts=$(LC_ALL=C awk '
  /^[a-z_]+\(\) \{/ { print at + index($0, "(") - 1 }
  /^main "\$@"$/ { print at + 4; print at + length($0); print at + length($0) + 1 }
  { at += length($0) + 1 }' "$installer")
[ "$(echo $cuts | wc -w)" -eq "$(($(echo $names | wc -w) + 3))" ] || broken "boundaries not found"
# Where the last line starts: just before the closing brace.
end=$(($(wc -c <"$installer") - $(tail -n 1 "$installer" | wc -c)))
: >"$CASE/log"
for at in $(seq 1 61 "$end") $cuts "$end"; do
  head -c "$at" "$installer" >"$CASE/cut.sh"
  installer_sh PATH="$CASE/fake:$all/bin:/usr/bin:/bin" <"$CASE/cut.sh" >"$CASE/log" 2>&1 || true
done
[ ! -e "$CASE/ran" ] || broken "ran from PATH: $(sort -u "$CASE/ran" | tr '\n' ' ')"
offline
kept
passed

printf '%s install tests passed\n' "$count"
