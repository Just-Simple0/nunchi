#!/bin/sh
# Tests install.sh with a fake curl that serves local files. No network, no release.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
all=$(mktemp -d)
trap 'chmod -R u+rwx "$all"; rm -rf "$all"' EXIT
name=nunchi-aarch64-apple-darwin
count=0
nl='
'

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
  args=
  rc=$CASE/home/.zshrc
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
# never the developer's, nor their shell or ZDOTDIR.
installer_sh() {
  env -u NUNCHI_VERSION -u NUNCHI_INSTALL_DIR -u NUNCHI_NO_MODIFY_PATH -u ZDOTDIR -u LC_ALL -u LC_MESSAGES -u LANG \
    HOME="$CASE/home" SHELL=/bin/zsh TMPDIR="$CASE/tmp" PATH="$all/bin:/usr/bin:/bin" $locale "$@" /bin/sh -s -- $args
}

# run <expected exit code> [VAR=value ...]: the script comes from stdin, as in curl | sh.
run() {
  want=$1
  shift
  got=0
  installer_sh "$@" <"$installer" >"$CASE/log" 2>&1 || got=$?
  [ "$got" = "$want" ] || broken "exit $got, expected $want"
  [ -z "$(ls -A "$CASE/tmp")" ] || broken "temporary files left behind"
  [ -z "$(find "$CASE/home" \( -name '*.nunchi.*' -o -name '.nunchi.*' \) ! -name '*.plist')" ] || broken "staged file left behind"
}

# uninstall <expected exit code> [VAR=value ...], which must not use the network.
uninstall() {
  rm -f "$CASE/urls"
  args=--uninstall
  run "$@"
  args=
  offline
}

# block <folder>: what the installer writes for a folder without quotes in its name.
block() { printf "# >>> nunchi >>>\nexport PATH='%s':\"\$PATH\"\n# <<< nunchi <<<\n" "$1"; }
same() { cmp -s "$1" "$2" || broken "$2 is not as expected"; }
mode() { /usr/bin/stat -f %Lp "$1"; }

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
[ "$(find "$CASE/home" -type f | sort)" = "$dir/nunchi
$rc" ] || broken "wrote other files"
block "$dir" >"$CASE/want"
same "$CASE/want" "$rc"
fetched "latest/download/$name.tar.gz"
says "nunchi 9.9.9"
says "$rc 에 PATH를 설정했어"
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
absent "$rc"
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

begin "writes and prints a PATH line that is safe for an odd folder"
pack
odd="$CASE/home/a\$HOME\`id\`\"b'c d"
run 0 NUNCHI_INSTALL_DIR="$odd" NUNCHI_NO_MODIFY_PATH=1
line=$(grep 'export PATH=' "$CASE/log")
[ "$(PATH=/usr/bin:/bin /bin/sh -c "$line; command -v nunchi")" = "$odd/nunchi" ] || broken "the line names another directory"
run 0 NUNCHI_INSTALL_DIR="$odd"
[ "$(PATH=/usr/bin:/bin /bin/sh -c '. "$1"; command -v nunchi' sh "$rc")" = "$odd/nunchi" ] || broken "the block names another directory"
uninstall 0 NUNCHI_INSTALL_DIR="$odd"
[ ! -s "$rc" ] || broken "the block stayed"
passed

begin "changes no shell file when asked not to, or for another shell"
pack
for setting in NUNCHI_NO_MODIFY_PATH=1 SHELL=/usr/local/bin/fish SHELL=; do
  run 0 "$setting"
  says "export PATH='$dir':\"\$PATH\""
  [ "$(find "$CASE/home" -type f)" = "$dir/nunchi" ] || broken "wrote a shell file with $setting"
done
passed

begin "reinstalls without a second block and follows a new folder"
pack
printf 'alias a=b' >"$rc"
run 0
run 0
{ echo 'alias a=b'; block "$dir"; } >"$CASE/want"
same "$CASE/want" "$rc"
printf 'alias c=d' >>"$rc"
run 0 NUNCHI_INSTALL_DIR="$CASE/home/bin/"
{ echo 'alias a=b'; block "$CASE/home/bin"; printf 'alias c=d'; } >"$CASE/want"
same "$CASE/want" "$rc"
uninstall 0 NUNCHI_INSTALL_DIR="$CASE/home/bin"
printf 'alias a=b\nalias c=d' >"$CASE/want"
same "$CASE/want" "$rc"
passed

begin "uses ZDOTDIR for zsh"
pack
mkdir "$CASE/home/z"
run 0 ZDOTDIR="$CASE/home/z"
block "$dir" >"$CASE/want"
same "$CASE/want" "$CASE/home/z/.zshrc"
absent "$rc"
uninstall 0 ZDOTDIR="$CASE/home/z"
[ ! -s "$CASE/home/z/.zshrc" ] || broken "the block stayed"
passed

begin "picks the file bash reads, and finds it again from another shell"
pack
for files in ".bash_profile:" ".profile:.profile" ".bash_login:.bash_login .profile" ".bash_profile:.bash_profile .bash_login .profile"; do
  rm -f "$CASE/home/.bash_profile" "$CASE/home/.bash_login" "$CASE/home/.profile"
  for file in ${files#*:}; do echo '# mine' >"$CASE/home/$file"; done
  run 0 SHELL=/bin/bash
  [ "$(cd "$CASE/home" && grep -l '>>> nunchi' .bash_profile .bash_login .profile 2>/dev/null)" = "${files%:*}" ] ||
    broken "wrong file for: $files"
  uninstall 0
  ! grep -qs nunchi "$CASE/home/.bash_profile" "$CASE/home/.bash_login" "$CASE/home/.profile" || broken "the block stayed"
  for file in ${files#*:}; do [ "$(cat "$CASE/home/$file")" = '# mine' ] || broken "$file changed"; done
done
passed

begin "keeps a symlinked startup file and its permissions"
pack
mkdir "$CASE/home/dotfiles"
echo '# mine' >"$CASE/home/dotfiles/zshrc"
chmod 640 "$CASE/home/dotfiles/zshrc"
ln -s dotfiles/zshrc "$rc"
run 0
[ -L "$rc" ] || broken "not a symlink any more"
grep -qF "$dir" "$CASE/home/dotfiles/zshrc" || broken "did not write through the link"
[ "$(mode "$CASE/home/dotfiles/zshrc")" = 640 ] || broken "permissions changed"
uninstall 0
[ -L "$rc" ] || broken "not a symlink any more"
[ "$(cat "$rc")" = '# mine' ] || broken "the file changed"
[ "$(mode "$CASE/home/dotfiles/zshrc")" = 640 ] || broken "permissions changed"
passed

begin "leaves a chain of links past the system limit alone"
pack
echo 'export KEEP=precious' >"$CASE/home/f0"
cp "$CASE/home/f0" "$CASE/want"
i=0
while [ "$i" -lt 64 ] && [ -e "$CASE/home/f$i" ]; do
  ln -s "f$i" "$CASE/home/f$((i + 1))"
  i=$((i + 1))
done
mv "$CASE/home/f$i" "$rc"
[ -L "$rc" ] && [ ! -e "$rc" ] || broken "bad fixture"
run 0
says "고치지 못했어"
says "export PATH="
[ -x "$dir/nunchi" ] || broken "not installed"
same "$CASE/want" "$CASE/home/f0"
uninstall 0
says "읽지 못해서"
same "$CASE/want" "$CASE/home/f0"
[ -L "$rc" ] || broken "not a symlink any more"
passed

begin "creates nothing behind a startup link that leads nowhere"
pack
ln -s gone "$rc"
ln -s gone "$CASE/home/.bash_profile"
echo '# mine' >"$CASE/home/.profile"
for shell in /bin/zsh /bin/bash; do
  run 0 SHELL=$shell
  says "고치지 못했어"
  says "export PATH="
done
uninstall 0
says "읽지 못해서"
[ -L "$rc" ] && [ -L "$CASE/home/.bash_profile" ] || broken "not a symlink any more"
absent "$CASE/home/gone"
[ "$(cat "$CASE/home/.profile")" = '# mine' ] || broken "wrote a file bash would stop reading"
passed

begin "installs although the startup file cannot be written"
pack
echo '# mine' >"$rc"
chmod 400 "$rc"
run 0
says "고치지 못했어"
says "export PATH="
[ "$("$dir/nunchi")" = "nunchi 9.9.9" ] || broken "not installed"
[ "$(cat "$rc")" = '# mine' ] || broken "the file changed"
chmod 600 "$rc"
run 0
cp "$rc" "$CASE/want"
chmod 400 "$rc"
uninstall 0
says "고치지 못했어"
same "$CASE/want" "$rc"
passed

begin "leaves the startup file whole when replacing it fails"
pack
printf '# mine' >"$rc"
cp "$rc" "$CASE/want"
mkdir "$CASE/fake"
cat >"$CASE/fake/mv" <<'EOF'
#!/bin/sh
case "$*" in *.zshrc*) exit 1 ;; esac
exec /bin/mv "$@"
EOF
chmod +x "$CASE/fake/mv"
run 0 PATH="$CASE/fake:$all/bin:/usr/bin:/bin"
says "고치지 못했어"
same "$CASE/want" "$rc"
passed

begin "leaves a damaged or edited block alone"
pack
start='# >>> nunchi >>>'
stop='# <<< nunchi <<<'
line="export PATH='$dir':\"\$PATH\""
for content in "$start
$line" "$line
$stop" "$stop
$line
$start" "$start
$line
$stop
$start
$line
$stop" "$start
$line
alias mine=1
$stop"; do
  printf '%s\n' "$content" >"$rc"
  cp "$rc" "$CASE/want"
  run 0
  says "손상됐거나"
  says "export PATH="
  same "$CASE/want" "$rc"
  uninstall 0
  says "손상됐거나"
  same "$CASE/want" "$rc"
  absent "$dir/nunchi"
done
passed

begin "leaves a block whose export line was edited alone"
pack
line="export PATH='$dir':\"\$PATH\""
for edited in "$line:/opt/custom/bin" "$line # mine" "export PATH='/a':'/b':\"\$PATH\"" "export PATH='/a:/b':\"\$PATH\""; do
  printf '# >>> nunchi >>>\n%s\n# <<< nunchi <<<\n' "$edited" >"$rc"
  cp "$rc" "$CASE/want"
  run 0
  says "손상됐거나"
  same "$CASE/want" "$rc"
  uninstall 0
  says "손상됐거나"
  same "$CASE/want" "$rc"
done
passed

begin "does not follow a symlink to a name with a line break"
pack
echo '# neighbor' >"$CASE/home/dot"
echo '# target' >"$CASE/home/dot$nl"
ln -s "dot$nl" "$rc"
for content in '# target' "$(echo '# target'; block "$dir")"; do
  printf '%s\n' "$content" >"$CASE/home/dot$nl"
  cp "$CASE/home/dot$nl" "$CASE/want"
  run 0
  same "$CASE/want" "$CASE/home/dot$nl"
  uninstall 0
  same "$CASE/want" "$CASE/home/dot$nl"
  [ "$(cat "$CASE/home/dot")" = '# neighbor' ] || broken "overwrote a neighbor"
  [ -L "$rc" ] || broken "not a symlink any more"
done
passed

begin "does not uninstall when it cannot look for automatic startup"
pack
run 0
cp "$rc" "$CASE/want"
agents=$CASE/home/Library/LaunchAgents
mkdir -p "$agents"
touch "$agents/dev.nunchi.daemon.plist"
for locked in "100 $agents" "400 $agents" "000 $CASE/home/Library"; do
  chmod ${locked%% *} "${locked#* }"
  uninstall 1
  chmod 700 "${locked#* }"
  says "확인하지 못했어"
  [ -x "$dir/nunchi" ] || broken "removed nunchi"
  same "$CASE/want" "$rc"
done
passed

begin "keeps a folder with a colon off PATH"
pack
odd="$CASE/home/bin:tools"
for setting in NUNCHI_NO_MODIFY_PATH= NUNCHI_NO_MODIFY_PATH=1 "PATH=$all/bin:$odd:/usr/bin:/bin"; do
  run 0 NUNCHI_INSTALL_DIR="$odd" "$setting"
  says "PATH에 넣을 수 없어"
  says "'$odd/nunchi'"
  ! grep -q 'export PATH' "$CASE/log" || broken "offers a line that cannot work"
  absent "$rc"
  [ "$("$odd/nunchi")" = "nunchi 9.9.9" ] || broken "not installed"
done
passed

begin "sees a file named only a line break, and does not guess about a hidden folder"
pack
run 0
cp "$rc" "$CASE/want"
touch "$dir/$nl"
uninstall 0
says "다른 파일이 있어서"
same "$CASE/want" "$rc"
rm "$dir/$nl"
chmod 000 "$CASE/home/.local"
uninstall 1
chmod 700 "$CASE/home/.local"
same "$CASE/want" "$rc"
passed

begin "does not uninstall from a folder link that leads nowhere"
pack
run 0 NUNCHI_INSTALL_DIR="$CASE/home/bin"
cp "$rc" "$CASE/want"
mv "$CASE/home/bin" "$CASE/away"
ln -s "$CASE/gone" "$CASE/home/bin"
uninstall 1 NUNCHI_INSTALL_DIR="$CASE/home/bin"
says "안을 볼 수 없어"
same "$CASE/want" "$rc"
passed

begin "does not take a folder that ends in a line break for another one"
pack
run 0 NUNCHI_INSTALL_DIR="$CASE/home/bin"
cp "$rc" "$CASE/want"
uninstall 0 NUNCHI_INSTALL_DIR="$CASE/home/bin$nl"
same "$CASE/want" "$rc"
passed

begin "uninstalls, also when the binary is already gone"
pack
printf '# before\n' >"$rc"
run 0
printf '\n# after' >>"$rc"
uninstall 0
absent "$dir/nunchi"
[ -d "$dir" ] || broken "removed the folder"
printf '# before\n\n# after' >"$CASE/want"
same "$CASE/want" "$rc"
says "~/.nunchi"
says "Keychain"
run 0
rm "$dir/nunchi"
uninstall 0
says "이미 없어"
! grep -q nunchi "$rc" || broken "the block stayed"
uninstall 0 LANG=en_US.UTF-8
ascii
passed

begin "keeps a block that names another folder"
pack
run 0 NUNCHI_INSTALL_DIR="$CASE/home/bin"
cp "$rc" "$CASE/want"
uninstall 0
says "다른 폴더"
same "$CASE/want" "$rc"
[ -x "$CASE/home/bin/nunchi" ] || broken "removed another installation"
passed

begin "keeps PATH for a folder that other programs share"
pack
run 0
touch "$dir/.other"
cp "$rc" "$CASE/want"
uninstall 0
says "다른 파일이 있어서"
says "# <<< nunchi <<<"
absent "$dir/nunchi"
same "$CASE/want" "$rc"
passed

begin "removes only the link when nunchi is a symlink, and refuses a folder"
pack
run 0
cp "$rc" "$CASE/want"
rm "$dir/nunchi"
mkdir "$dir/nunchi"
uninstall 1
says "폴더라서"
same "$CASE/want" "$rc"
rmdir "$dir/nunchi"
echo keep >"$CASE/home/target"
ln -s "$CASE/home/target" "$dir/nunchi"
uninstall 0
absent "$dir/nunchi"
[ "$(cat "$CASE/home/target")" = keep ] || broken "touched the link target"
passed

begin "does not uninstall while automatic startup is installed"
pack
run 0
cp "$rc" "$CASE/want"
mkdir -p "$CASE/home/Library/LaunchAgents"
for label in dev.nunchi.daemon dev.nunchi.inbox.pickle dev.nunchi.bridge.dots.home-0123456789ab; do
  touch "$CASE/home/Library/LaunchAgents/$label.plist"
  uninstall 1
  says "service uninstall"
  says "공개 주소를 먼저 닫고"
  [ -x "$dir/nunchi" ] || broken "removed nunchi"
  same "$CASE/want" "$rc"
  rm "$CASE/home/Library/LaunchAgents/$label.plist"
done
touch "$CASE/home/Library/LaunchAgents/dev.other.plist"
uninstall 0
passed

begin "changes nothing on an unknown argument or a relative folder"
pack
run 0
cp "$rc" "$CASE/want"
rm "$CASE/urls"
for bad in --remove "--uninstall now" "now --uninstall"; do
  args=$bad
  run 1
  says "모르는 인자야"
done
uninstall 1 NUNCHI_INSTALL_DIR=bin
offline
[ -x "$dir/nunchi" ] || broken "removed nunchi"
same "$CASE/want" "$rc"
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
