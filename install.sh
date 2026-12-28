#!/bin/sh
# nunchi 설치 스크립트 (macOS 전용)
#
#   curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
#   삭제: ... | sh -s -- --uninstall
#
# 설치 폴더가 PATH에 없으면 zsh나 bash의 시작 파일에 nunchi 표시가 붙은 블록을 넣고,
# 삭제할 때 그 블록을 지워.
#
# NUNCHI_VERSION         설치할 버전 (예: 0.1.0). 비우면 최신 릴리스.
# NUNCHI_INSTALL_DIR     설치할 폴더의 절대 경로. 비우면 ~/.local/bin.
# NUNCHI_NO_MODIFY_PATH  1이면 셸 시작 파일을 고치지 않아.
#
# Everything below is one { } group: sh runs none of it until it has read the closing
# brace, so a download that is cut off does nothing.
{

# msg "한국어" "English": prints the one that fits the terminal language.
msg() {
  case ${LC_ALL:-${LC_MESSAGES:-${LANG:-}}} in
    ko | ko_* | ko-* | ko.*) printf '%s\n' "$1" ;;
    *) printf '%s\n' "$2" ;;
  esac
}

fail() {
  msg "$failed_ko: $1" "$failed_en: $2" >&2
  exit 1
}

cleanup() {
  [ -z "$work" ] || rm -rf "$work"
  [ -z "$staged" ] || rm -f "$staged"
}

# -q comes first: it ignores ~/.curlrc, which could turn off certificate checks.
download() {
  curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL \
    --retry 2 --connect-timeout 15 --max-time 600 -o "$2" "$1" ||
    fail "파일을 받지 못했어. 인터넷 연결과 버전을 확인해. 공개된 릴리스가 있는지는 https://github.com/$repo/releases 에서 볼 수 있어. ($1)" \
      "Could not download a file. Check your internet connection and the version. Published releases are listed at https://github.com/$repo/releases ($1)"
}

# A version like 0.1.0 or 0.2.0-rc.1. The first check also rejects line breaks, which
# grep would treat as separate lines.
is_version() {
  case $1 in *[!0-9A-Za-z.-]*) return 1 ;; esac
  printf '%s\n' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'
}

# True when version $1 comes after $2 in SemVer order: 0.2.0-rc.2 < 0.2.0-rc.10 < 0.2.0.
is_newer() {
  LC_ALL=C awk -v a="$1" -v b="$2" 'BEGIN {
    i = index(a "-", "-"); j = index(b "-", "-")
    split(substr(a, 1, i - 1), x, "."); split(substr(b, 1, j - 1), y, ".")
    for (k = 1; k <= 3; k++) if (x[k] + 0 != y[k] + 0) exit !(x[k] + 0 > y[k] + 0)
    a = substr(a, i + 1); b = substr(b, j + 1)
    if (a == "" || b == "") exit !(a == "" && b != "")
    n = split(a, x, "."); m = split(b, y, ".")
    for (k = 1; k <= n && k <= m; k++) {
      p = x[k] ~ /^[0-9]+$/; q = y[k] ~ /^[0-9]+$/
      if (p != q) exit p # A number comes before a word.
      if (p && x[k] + 0 != y[k] + 0) exit !(x[k] + 0 > y[k] + 0)
      if (!p && x[k] "" != y[k] "") exit !(x[k] "" > y[k] "")
    }
    exit !(n > m)
  }'
}

paste_hint() {
  printf '\n'
  msg "터미널에서 nunchi만 쳐서 쓰려면 아래 줄을 셸 설정 파일(zsh는 ~/.zshrc)에 넣고 터미널을 새로 열어." \
    "To run it by typing just nunchi, add the line below to your shell's startup file (~/.zshrc for zsh) and open a new terminal."
  printf '  %s\n' "$line"
}

# The startup file of the login shell. Prints nothing for a shell this script does not edit.
startup_file() {
  case ${HOME:-} in /*) ;; *) return 0 ;; esac
  case ${SHELL:-} in
    */zsh) printf '%s\n' "${ZDOTDIR:-$HOME}/.zshrc" ;;
    */bash)
      # bash reads only the first of these, so a new .bash_profile would hide a .profile.
      for found in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        # A link that leads nowhere counts: bash reads it again once its target is back.
        [ ! -e "$found" ] && [ ! -L "$found" ] || break
        found=
      done
      printf '%s\n' "${found:-$HOME/.bash_profile}"
      ;;
  esac
}

# Prints where the nunchi block of file $1 is: "none", "damaged" (not exactly one block of
# the three lines this script writes, naming one folder), or the number of its first line,
# then "same" when it holds $line and "other" when it names another folder.
find_block() {
  LINE=$line LC_ALL=C awk '
    $0 == "# >>> nunchi >>>" { begins++; from = NR }
    $0 == "# <<< nunchi <<<" { ends++; to = NR }
    from && NR == from + 1 { held = $0 }
    END {
      head = "export PATH=\047"
      tail = "\047:\"$PATH\""
      folder = substr(held, length(head) + 1, length(held) - length(head) - length(tail))
      ours = index(held, head) == 1 && substr(held, length(held) - length(tail) + 1) == tail &&
        folder ~ /^\// && folder !~ /:/
      gsub(/\047\\\047\047/, "", folder) # A quote inside the folder name.
      if (index(folder, "\047")) ours = 0
      if (!begins && !ends) print "none"
      else if (begins != 1 || ends != 1 || to != from + 2 || !ours) print "damaged"
      else print from, (held == ENVIRON["LINE"] ? "same" : "other")
    }' "$1" 2>/dev/null
}

# Prints file $1 with the block that starts on line $2 replaced by stdin. Every other byte
# stays as it was.
splice() {
  { [ "$2" -eq 1 ] || head -n $(($2 - 1)) "$1"; } && cat && tail -n +$(($2 + 3)) "$1"
}

# Puts the content of file $2 into startup file $1 with one rename, so a failure leaves the
# old file whole. A symlink stays a symlink and the permissions are kept. $1 must be a file
# the system can open, or not exist at all: it has then already bounded any chain of links.
save() {
  real=$1
  while [ -L "$real" ]; do
    # $( ) drops trailing line breaks, which would name another file: keep them with a dot
    # and give up on a target that has any line break.
    link=$(readlink -n "$real" && printf .) || return 1
    link=${link%.}
    case $link in
      *'
'*) return 1 ;;
      /*) real=$link ;;
      *) real=${real%/*}/$link ;;
    esac
  done
  [ ! -e "$real" ] || [ -w "$real" ] || return 1
  staged=$(mktemp "$real.nunchi.XXXXXX" 2>/dev/null) || return 1
  if ! { { [ ! -e "$real" ] || cp -p "$real" "$staged"; } && cat "$2" >"$staged" && mv -f "$staged" "$real"; }; then
    rm -f "$staged"
    return 1
  fi
  staged=
}

# Adds the block to startup file $1, or points the one already there at this folder.
# Returns 2 when the block there is damaged.
write_block() {
  at=none
  # -e is false for a link the system cannot resolve, which is not the same as no file.
  if [ -e "$1" ] || [ -L "$1" ]; then
    [ -f "$1" ] && at=$(find_block "$1") || return 1
  fi
  block=$(printf '# >>> nunchi >>>\n%s\n# <<< nunchi <<<' "$line")
  case $at in
    damaged) return 2 ;;
    *same) return 0 ;;
    none)
      {
        if [ -f "$1" ]; then
          cat "$1" && { [ -z "$(tail -c 1 "$1")" ] || echo; }
        fi && printf '%s\n' "$block"
      } >"$work/rc" || return 1
      ;;
    *) printf '%s\n' "$block" | splice "$1" "${at% *}" >"$work/rc" || return 1 ;;
  esac
  save "$1" "$work/rc"
}

# After an install: puts the folder on PATH, or says how to.
set_up_path() {
  case $dir in
    *:*)
      printf '\n'
      msg "폴더 이름에 ':'이 있으면 PATH에 넣을 수 없어. '$quoted/nunchi'처럼 전체 경로로 실행하거나 ':'이 없는 폴더에 다시 설치해." \
        "A folder with ':' in its name cannot be on PATH. Run nunchi by its full path, '$quoted/nunchi', or install to a folder without ':'."
      return 0
      ;;
  esac
  case :$PATH: in
    *":$dir:"* | *":$dir/:"*)
      # Another nunchi that comes first on PATH still needs the line.
      [ "$(command -v nunchi || true)" -ef "$dir/nunchi" ] || paste_hint
      return 0
      ;;
  esac
  file=
  # A folder name with a line break would not fit in the block.
  if [ "${NUNCHI_NO_MODIFY_PATH:-}" != 1 ] && [ "$(printf '%s' "$dir" | wc -l)" -eq 0 ]; then
    file=$(startup_file)
  fi
  case $file in
    /*) ;;
    *)
      paste_hint
      return 0
      ;;
  esac
  result=0
  write_block "$file" || result=$?
  printf '\n'
  case $result in
    0)
      msg "$file 에 PATH를 설정했어. 터미널을 새로 열면 nunchi만 쳐서 쓸 수 있어." \
        "PATH is set in $file. Open a new terminal to run it by typing just nunchi."
      return 0
      ;;
    2)
      msg "$file 의 nunchi 블록이 손상됐거나 바뀌어서 그대로 뒀어." \
        "The nunchi block in $file is damaged or was edited, so the file was left as it is."
      ;;
    *) msg "$file 을 고치지 못했어. 설치는 끝났어." "Could not change $file. nunchi is installed all the same." ;;
  esac
  paste_hint
}

# Takes this folder's block out of startup file $1. $2 is not empty when other programs
# share the folder.
remove_block() {
  [ -e "$1" ] || [ -L "$1" ] || return 0
  if ! { [ -f "$1" ] && at=$(find_block "$1"); }; then
    msg "$1 을 읽지 못해서 확인하지 못했어." "Could not read $1, so it was not checked."
    return 0
  fi
  case $at in
    none) ;;
    damaged)
      msg "$1 의 nunchi 블록이 손상됐거나 바뀌어서 그대로 뒀어. 직접 확인해." \
        "The nunchi block in $1 is damaged or was edited, so the file was left as it is. Please check it."
      ;;
    *other)
      msg "$1 의 nunchi 블록은 다른 폴더를 가리켜서 그대로 뒀어. 그 폴더를 NUNCHI_INSTALL_DIR로 정해 다시 삭제해." \
        "The nunchi block in $1 names another folder, so it was kept. To remove it, uninstall with NUNCHI_INSTALL_DIR set to that folder."
      ;;
    *)
      if [ -n "$2" ]; then
        msg "$dir 에 다른 파일이 있어서 $1 의 PATH 설정은 남겼어. 필요 없으면 '# >>> nunchi >>>'부터 '# <<< nunchi <<<'까지 직접 지워." \
          "$dir holds other files, so the PATH setting in $1 was kept. If you do not need it, delete the lines from '# >>> nunchi >>>' to '# <<< nunchi <<<' yourself."
      elif splice "$1" "${at% *}" </dev/null >"$work/rc" && save "$1" "$work/rc"; then
        msg "$1 에서 PATH 설정을 지웠어. 터미널을 새로 열면 반영돼." \
          "Removed the PATH setting from $1. Open a new terminal for this to take effect."
      else
        msg "$1 을 고치지 못했어. '# >>> nunchi >>>'부터 '# <<< nunchi <<<'까지 직접 지워." \
          "Could not change $1. Delete the lines from '# >>> nunchi >>>' to '# <<< nunchi <<<' yourself."
      fi
      ;;
  esac
}

# Fails when a folder on the way to $1 cannot be searched, so nothing tells what is there.
searchable() {
  up=$1
  while [ ! -e "$up" ]; do
    up=${up%/*}
    up=${up:-/}
  done
  [ ! -d "$up" ] || [ -x "$up" ]
}

uninstall() {
  case ${HOME:-} in
    /*) ;;
    *) fail "HOME이 절대 경로가 아니야." "HOME is not an absolute path." ;;
  esac
  agents=$HOME/Library/LaunchAgents
  searchable "$agents" && { { [ ! -e "$agents" ] && [ ! -L "$agents" ]; } || ls "$agents/" >/dev/null 2>&1; } ||
    fail "$agents 를 읽을 수 없어서 자동 실행이 설치돼 있는지 확인하지 못했어. 권한을 고친 뒤 다시 삭제해." \
      "Cannot read $agents, so automatic startup could not be checked. Fix its permissions, then uninstall again."
  searchable "$dir" && { [ -e "$dir" ] || [ ! -L "$dir" ]; } || fail "$dir 안을 볼 수 없어. 권한을 고친 뒤 다시 삭제해." \
    "Cannot look into $dir. Fix the permissions, then uninstall again."
  # `nunchi service` names its LaunchAgents dev.nunchi.*, with .home-* added for another home.
  for plist in "$agents/dev.nunchi."*.plist; do
    [ ! -e "$plist" ] && [ ! -L "$plist" ] ||
      fail "자동 실행이 설치돼 있어($plist). 공개 주소를 먼저 닫고 '$quoted/nunchi' service uninstall을 실행한 뒤 다시 삭제해. 다른 NUNCHI_HOME으로 설치했다면 같은 값을 지정해. nunchi가 이미 없으면 다시 설치한 뒤에 해." \
        "Automatic startup is installed ($plist). First close your public URLs, then run '$quoted/nunchi' service uninstall, then uninstall again. Set the same NUNCHI_HOME if you installed it with one. If nunchi is already gone, install it again first."
  done

  if [ -L "$dir/nunchi" ] || [ -e "$dir/nunchi" ]; then
    [ -L "$dir/nunchi" ] || [ ! -d "$dir/nunchi" ] ||
      fail "$dir/nunchi 가 폴더라서 지우지 않았어." "$dir/nunchi is a folder, so it was not removed."
    rm -f "$dir/nunchi" || fail "$dir/nunchi 를 지우지 못했어." "Could not remove $dir/nunchi."
    msg "지웠어: $dir/nunchi" "Removed $dir/nunchi."
  else
    msg "$dir/nunchi 는 이미 없어." "$dir/nunchi is already gone."
  fi

  shared=
  if [ -d "$dir" ]; then
    # The dot keeps a file whose name is only line breaks from looking like nothing.
    shared=$(ls -A "$dir" && printf .) || shared=unknown.
    shared=${shared%.}
  fi
  zdot=${ZDOTDIR:-$HOME}
  [ "$zdot" = "$HOME" ] || remove_block "$zdot/.zshrc" "$shared"
  for file in "$HOME/.zshrc" "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
    remove_block "$file" "$shared"
  done
  msg "설정과 기록(~/.nunchi), Keychain의 로그인 값은 남겨 뒀어." \
    "Your config and history (~/.nunchi) and Keychain entries were kept."
}

main() {
  set -eu
  repo=Just-Simple0/nunchi
  work=
  staged=
  failed_ko="설치하지 못했어"
  failed_en="Install failed"
  action=install
  if [ $# -gt 0 ]; then
    [ $# -eq 1 ] && [ "$1" = --uninstall ] ||
      fail "모르는 인자야: $*. 쓸 수 있는 건 --uninstall뿐이야." "Unknown argument: $*. The only one is --uninstall."
    action=uninstall
    failed_ko="삭제하지 못했어"
    failed_en="Uninstall failed"
  fi

  [ "$(uname -s)" = Darwin ] || fail "macOS에서만 쓸 수 있어." "nunchi only works on macOS."
  dir=${NUNCHI_INSTALL_DIR:-}
  if [ -z "$dir" ]; then
    [ -n "${HOME:-}" ] || fail "HOME이 비어 있어. NUNCHI_INSTALL_DIR로 폴더를 정해." "HOME is empty. Set NUNCHI_INSTALL_DIR to choose a folder."
    dir=$HOME/.local/bin
  fi
  case $dir in
    /*) ;;
    *) fail "NUNCHI_INSTALL_DIR은 /로 시작하는 절대 경로여야 해." "NUNCHI_INSTALL_DIR must be an absolute path starting with /." ;;
  esac
  while case $dir in ?*/) true ;; *) false ;; esac do dir=${dir%/}; done
  # For pasting into a shell: inside single quotes only a single quote is special.
  # The dot keeps line breaks at the end of the name, which $( ) would drop.
  quoted=$(printf '%s.' "$dir" | sed "s/'/'\\\\''/g")
  quoted=${quoted%.}
  line="export PATH='$quoted':\"\$PATH\""

  trap cleanup EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  work=$(mktemp -d "${TMPDIR:-/tmp}/nunchi-install.XXXXXX") || fail "임시 폴더를 만들지 못했어." "Could not create a temporary folder."

  if [ "$action" = uninstall ]; then
    uninstall
    exit 0
  fi

  # A shell under Rosetta reports x86_64, so ask the hardware first.
  if [ "$(/usr/sbin/sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
    target=aarch64-apple-darwin
  elif [ "$(uname -m)" = x86_64 ]; then
    target=x86_64-apple-darwin
  else
    fail "지원하지 않는 Mac이야: $(uname -m)" "This Mac is not supported: $(uname -m)"
  fi

  version=${NUNCHI_VERSION:-}
  version=${version#v}
  if [ -z "${NUNCHI_VERSION:-}" ]; then
    base=https://github.com/$repo/releases/latest/download
  else
    is_version "$version" || fail "NUNCHI_VERSION은 0.1.0 같은 모양이어야 해." "NUNCHI_VERSION must look like 0.1.0."
    base=https://github.com/$repo/releases/download/v$version
  fi

  name=nunchi-$target
  archive=$name.tar.gz
  msg "nunchi를 받는 중이야 ($target)" "Downloading nunchi ($target)"
  download "$base/SHA256SUMS" "$work/SHA256SUMS"
  download "$base/$archive" "$work/$archive"

  expected=$(awk -v file="$archive" '$2 == file { print $1; n++ } END { exit n != 1 }' "$work/SHA256SUMS") ||
    fail "SHA256SUMS에 $archive 항목이 하나만 있어야 하는데 그렇지 않아." "SHA256SUMS must have exactly one entry for $archive, but it does not."
  actual=$(/usr/bin/shasum -a 256 "$work/$archive") || fail "체크섬을 계산하지 못했어." "Could not compute the checksum."
  [ "${actual%% *}" = "$expected" ] ||
    fail "체크섬이 달라. 받은 파일이 손상됐거나 바뀌었을 수 있어서 설치하지 않았어." \
      "The checksum does not match. The downloaded file may be damaged or altered, so it was not installed."

  # -O writes that one entry to stdout, so no path or link in the archive reaches the disk.
  /usr/bin/tar -xOzf "$work/$archive" "$name/nunchi" >"$work/nunchi" ||
    fail "압축 파일에서 nunchi를 꺼내지 못했어." "Could not extract nunchi from the archive."
  [ -s "$work/nunchi" ] || fail "압축 파일 안의 nunchi가 일반 파일이 아니거나 비어 있어." "nunchi in the archive is not a regular file or is empty."
  chmod 755 "$work/nunchi"
  installed=$("$work/nunchi" --version </dev/null) ||
    fail "받은 nunchi가 이 Mac에서 실행되지 않아. macOS 11 이상인지 확인해." \
      "The downloaded nunchi does not run on this Mac. Check that you have macOS 11 or later."
  new=${installed#nunchi }
  { [ "$installed" = "nunchi $new" ] && is_version "$new"; } || fail "받은 파일이 nunchi가 아니야." "The downloaded file is not nunchi."
  [ -z "$version" ] || [ "$installed" = "nunchi $version" ] ||
    fail "$version 버전을 골랐는데 받은 파일은 ${installed}(이)야." "You chose version $version, but the downloaded file is $installed."

  # An old binary that does not start or names no version is simply replaced.
  if [ -z "$version" ] && [ -f "$dir/nunchi" ]; then
    old=$("$dir/nunchi" --version </dev/null 2>/dev/null) || old=
    old=${old#nunchi }
    if is_version "$old" && is_newer "$old" "$new"; then
      printf '\n'
      msg "설치된 nunchi ${old}이 최신 릴리스 ${new}보다 새로워서 그대로 뒀어." \
        "The installed nunchi $old is newer than the latest release $new, so it was left as it is."
      msg "위치: $dir/nunchi" "Location: $dir/nunchi"
      msg "그래도 바꾸려면 설치 명령의 sh 앞에 이 값을 붙여서 다시 실행해: NUNCHI_VERSION=$new" \
        "To replace it anyway, run the install command again with this before sh: NUNCHI_VERSION=$new"
      exit 0
    fi
  fi

  mkdir -p "$dir" || fail "$dir 폴더를 만들지 못했어." "Could not create the folder $dir."
  [ ! -d "$dir/nunchi" ] || fail "$dir/nunchi 가 폴더라서 바꿀 수 없어." "Cannot replace $dir/nunchi because it is a folder."
  # Staged next to the old binary: a rename within one directory is atomic.
  staged=$(mktemp "$dir/.nunchi.XXXXXX") || fail "$dir 폴더에 쓸 수 없어. NUNCHI_INSTALL_DIR로 다른 폴더를 정해." \
    "Cannot write to $dir. Set NUNCHI_INSTALL_DIR to choose another folder."
  cp "$work/nunchi" "$staged" || fail "$dir 폴더에 복사하지 못했어." "Could not copy to the folder $dir."
  chmod 755 "$staged"
  mv -f "$staged" "$dir/nunchi" || fail "$dir/nunchi 를 바꾸지 못했어." "Could not replace $dir/nunchi."
  staged=

  printf '\n'
  msg "$installed 설치를 마쳤어." "Installed $installed."
  msg "위치: $dir/nunchi" "Location: $dir/nunchi"
  set_up_path
  printf '\n'
  msg "자동 실행(nunchi service)을 쓰고 있다면 아직 예전 버전이 돌고 있어." \
    "If you use automatic startup (nunchi service), it is still running the old version."
  msg "공식 경로를 쓰는 비서(pickle, duet, dots)를 모두 적어 다시 실행하면 새 버전으로 바뀌어: '$quoted/nunchi' service install <비서들>" \
    "To switch to the new version, run service install again and list every assistant on an official route (pickle, duet, dots): '$quoted/nunchi' service install <assistants>"
}

main "$@"
}
