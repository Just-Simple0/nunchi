#!/bin/sh
# nunchi 설치 스크립트 (macOS 전용)
#
#   curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
#
# NUNCHI_VERSION      설치할 버전 (예: 0.1.0). 비우면 최신 릴리스.
# NUNCHI_INSTALL_DIR  설치할 폴더의 절대 경로. 비우면 ~/.local/bin.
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
  msg "설치하지 못했어: $1" "Install failed: $2" >&2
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

main() {
  set -eu
  repo=Just-Simple0/nunchi
  work=
  staged=

  [ "$(uname -s)" = Darwin ] || fail "macOS에서만 쓸 수 있어." "nunchi only works on macOS."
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

  dir=${NUNCHI_INSTALL_DIR:-}
  if [ -z "$dir" ]; then
    [ -n "${HOME:-}" ] || fail "HOME이 비어 있어. NUNCHI_INSTALL_DIR로 폴더를 정해." "HOME is empty. Set NUNCHI_INSTALL_DIR to choose a folder."
    dir=$HOME/.local/bin
  fi
  case $dir in
    /*) ;;
    *) fail "NUNCHI_INSTALL_DIR은 /로 시작하는 절대 경로여야 해." "NUNCHI_INSTALL_DIR must be an absolute path starting with /." ;;
  esac

  trap cleanup EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  work=$(mktemp -d "${TMPDIR:-/tmp}/nunchi-install.XXXXXX") || fail "임시 폴더를 만들지 못했어." "Could not create a temporary folder."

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
  # For pasting into a shell: inside single quotes only a single quote is special.
  quoted=$(printf '%s\n' "$dir" | sed "s/'/'\\\\''/g")
  if [ "$(command -v nunchi || true)" != "$dir/nunchi" ]; then
    printf '\n'
    msg "터미널에서 nunchi만 쳐서 쓰려면 아래 줄을 ~/.zshrc에 넣고 터미널을 새로 열어." \
      "To run it by typing just nunchi, add the line below to ~/.zshrc and open a new terminal."
    printf "  export PATH='%s':\"\$PATH\"\n" "$quoted"
  fi
  printf '\n'
  msg "자동 실행(nunchi service)을 쓰고 있다면 아직 예전 버전이 돌고 있어." \
    "If you use automatic startup (nunchi service), it is still running the old version."
  msg "공식 경로를 쓰는 비서(pickle, duet, dots)를 모두 적어 다시 실행하면 새 버전으로 바뀌어: '$quoted/nunchi' service install <비서들>" \
    "To switch to the new version, run service install again and list every assistant on an official route (pickle, duet, dots): '$quoted/nunchi' service install <assistants>"
}

main "$@"
}
