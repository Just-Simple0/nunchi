#!/bin/sh
# Asks OSV about every version in the dots-bridge install list. One package with known
# vulnerabilities goes along as a control: an answer that misses it is not trusted.
# usage: scripts/audit-dots-bridge.sh [requirements-file [querybatch-url]]
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
list=${1:-$root/.github/dots-bridge-requirements.txt}
url=${2:-https://api.osv.dev/v1/querybatch}
control=jinja2==2.4.1

die() {
  echo "audit-dots-bridge: $1" >&2
  exit 1
}

# Comments and hash lines aside, every line has to be name==version, so none is left out.
packages=$(awk '
  /^[[:space:]]*(#|$)/ || /^[[:space:]]+--hash=/ { next }
  { sub(/[[:space:]]*\\$/, "") }
  /^[A-Za-z0-9._-]+==[A-Za-z0-9.+!_-]+$/ { print; next }
  { print "not name==version: " $0 > "/dev/stderr"; bad = 1 }
  END { exit bad }
' < "$list") || die "cannot read $list"
[ -n "$packages" ] || die "no packages in $list"

query=$(printf '%s\n' "$packages" "$control" |
  jq -Rn '{queries: [inputs | split("==") | {package: {ecosystem: "PyPI", name: .[0]}, version: .[1]}]}') ||
  die "cannot build the query"
asked=$(printf '%s' "$query" | jq '.queries | length')

answer=$(printf '%s' "$query" |
  curl -q --proto =https -fsS --max-time 60 -H 'Content-Type: application/json' -d @- "$url") ||
  die "request to $url failed"

printf '%s' "$answer" | jq -se '
  length == 1 and (.[0] |
    type == "object" and (keys - ["results"]) == [] and (.results | type == "array" and all(.[];
      type == "object" and (keys - ["next_page_token", "vulns"]) == [] and
      ((has("vulns") | not) or
        (.vulns | type == "array" and all(.[]; type == "object" and
          (.id | type == "string" and test("\\A[A-Za-z0-9][A-Za-z0-9-]*\\z"))))))))
' >/dev/null || die "malformed answer from $url"
answered=$(printf '%s' "$answer" | jq '.results | length')
echo "asked $asked (the last is the control $control), answered $answered"
[ "$answered" -eq "$asked" ] || die "the answers do not match the questions"

printf '%s' "$answer" | jq -e '.results[-1].vulns | length > 0' >/dev/null ||
  die "the control $control was not reported, so the answer proves nothing"

# A next_page_token means OSV did not finish a list, so that answer does not count, the
# control's included. Its vulnerabilities are expected and not listed.
found=$(printf '%s' "$answer" | jq -r --argjson query "$query" '
  [$query.queries, .results] | transpose | (length - 1) as $control |
  to_entries[] | .key as $i | .value as [$asked, $result] |
  ((if $i == $control then [] else [$result.vulns // [] | .[].id] end) +
    (if $result | has("next_page_token") then ["(answer incomplete)"] else [] end)) as $why |
  select($why != []) | "\($asked.package.name) \($asked.version): \($why | join(" "))"
') || die "cannot read the answer"
if [ -n "$found" ]; then
  printf '%s\n' "$found"
  die "known vulnerabilities, or answers that are not complete"
fi
echo "no known vulnerabilities in $((asked - 1)) packages"
