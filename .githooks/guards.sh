#!/bin/sh
# Repository guards, shared by the git hooks in this folder and by CI.
#
#   sh .githooks/guards.sh staged       pre-commit: checks what is about to be committed
#   sh .githooks/guards.sh tree         CI: checks every tracked file
#   sh .githooks/guards.sh range A..B   CI: checks the emails and trailers of new commits
#
# Why: pushed history cannot be cleaned without a force push, so personal data, tokens and
# wrong license fields are stopped before they are committed or merged.
#
# Personal paths: set PII_REGEX (an extended regex; a CI secret) or `git config guards.piiRegex`.
# Outside CI the current user's home folder (Users/<name> or home/<name>) is checked as well.
# Messages name the file and line, never the matched text.
set -u

mode=${1:-staged}
fail=0

EM=$(printf '\342\200\224')
TOKENS='(^|[^A-Za-z0-9_])(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|(^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|-----BEGIN [A-Z ]*PRIVATE KEY-----'
MAIL='[A-Za-z0-9._%+-]+@(gmail|googlemail|outlook|hotmail|live|msn|yahoo|ymail|aol|icloud|me|mac|proton|protonmail|pm|gmx|yandex)\.[A-Za-z]{2,}'
NOTES='(^|/)([Rr]elease[-_ ]?[Nn]otes|RELEASE[-_ ]?NOTES|[Aa]nnouncements?)(/|\.|$)|CHANGELOG|[Cc]hangelog'

pii=${PII_REGEX:-}
[ -n "$pii" ] || pii=$(git config --get guards.piiRegex 2>/dev/null || true)
if [ -z "${CI:-}" ]; then
  u=$(printf '%s' "${USERPROFILE:-${HOME:-}}" | tr '\\' '/')
  u=${u%/}
  u=${u##*/}
  if [ -n "$u" ]; then
    u=$(printf '%s' "$u" | sed 's/[][\.*^$+?(){}|]/\\&/g')
    own="([Uu]sers|home)[\\/]+$u([^A-Za-z0-9_.-]|\$)"
    pii=${pii:+$pii|}$own
  fi
fi

tmp=$(mktemp "${TMPDIR:-/tmp}/guards.XXXXXX") || exit 1
trap 'rm -f "$tmp" "$tmp.rows" "$tmp.files"' EXIT

say() { echo "guards: $*" >&2; fail=1; }

# Report "path:line" for each row of $tmp (path<TAB>line<TAB>text) whose text matches $2.
scan_added() {
  [ -n "$2" ] || return 0
  cut -f3- "$tmp" | grep -nE -e "$2" | cut -d: -f1 > "$tmp.rows" || true
  [ -s "$tmp.rows" ] || return 0
  awk -F '\t' 'NR == FNR { want[$1] = 1; next } (FNR in want) { print $1 ":" $2 }' "$tmp.rows" "$tmp" |
    while IFS= read -r where; do echo "guards: $1 in added line $where" >&2; done
  fail=1
}

license_bad() { grep -E '^[[:space:]]*license[[:space:]]*=' | grep -vqE '"GPL-3\.0-only"'; }

staged() {
  for v in GIT_AUTHOR_IDENT GIT_COMMITTER_IDENT; do
    addr=$(git var "$v" 2>/dev/null | sed -n 's/.*<\(.*\)>.*/\1/p')
    case $addr in
      *@users.noreply.github.com) ;;
      *) say "$v email is not a users.noreply.github.com address; set git config user.email <id>+<login>@users.noreply.github.com" ;;
    esac
  done

  git diff --cached --no-color --no-ext-diff -U0 --diff-filter=ACMR | awk '
    /^diff --git / { hdr = 1; next }
    hdr && /^\+\+\+ / { f = substr($0, 7); sub(/\t$/, "", f); hdr = 0; next }
    /^@@/ { hdr = 0; split($3, a, ","); n = substr(a[1], 2) + 0; next }
    !hdr && /^\+/ { print f "\t" n "\t" substr($0, 2); n++ }
  ' > "$tmp"

  scan_added "token or private key" "$TOKENS"
  scan_added "personal email address" "$MAIL"
  scan_added "personal path" "$pii"

  git diff --cached --name-only --diff-filter=ACMR > "$tmp.files"
  while IFS= read -r f; do
    case $f in
      Cargo.toml | */Cargo.toml)
        if git show ":$f" | license_bad; then say "$f: license must be \"GPL-3.0-only\""; fi ;;
    esac
    if printf '%s\n' "$f" | grep -qE "$NOTES" && git show ":$f" | grep -q "$EM"; then
      say "$f: release notes must not contain an em dash"
    fi
    case $f in
      *[Pp]resent[Mm]on.exe)
        d=$(dirname "$f")
        if ! git ls-files --cached --error-unmatch -- "$d/PresentMon-LICENSE.txt" > /dev/null 2>&1; then
          say "$f: ship PresentMon-LICENSE.txt (MIT notice) in the same folder"
        fi ;;
    esac
  done < "$tmp.files"
}

tree() {
  git grep -nE '^[[:space:]]*license[[:space:]]*=' -- '*Cargo.toml' | grep -vE '"GPL-3\.0-only"' | cut -d: -f1,2 |
    while IFS= read -r where; do echo "guards: license must be \"GPL-3.0-only\" at $where" >&2; done
  if git grep -nE '^[[:space:]]*license[[:space:]]*=' -- '*Cargo.toml' | grep -vqE '"GPL-3\.0-only"'; then fail=1; fi

  if git grep -qIE -e "$TOKENS"; then
    git grep -nIE -e "$TOKENS" | cut -d: -f1,2 | while IFS= read -r where; do echo "guards: token or private key at $where" >&2; done
    fail=1
  fi
  if [ -n "$pii" ] && git grep -qIE -e "$pii"; then
    git grep -nIE -e "$pii" | cut -d: -f1,2 | while IFS= read -r where; do echo "guards: personal path at $where" >&2; done
    fail=1
  fi

  git ls-files > "$tmp.files"
  while IFS= read -r f; do
    if printf '%s\n' "$f" | grep -qE "$NOTES" && [ -f "$f" ] && grep -q "$EM" "$f"; then
      say "$f: release notes must not contain an em dash ($(grep -c "$EM" "$f") lines)"
    fi
    case $f in
      *[Pp]resent[Mm]on.exe)
        d=$(dirname "$f")
        if ! git ls-files --error-unmatch -- "$d/PresentMon-LICENSE.txt" > /dev/null 2>&1; then
          say "$f: ship PresentMon-LICENSE.txt (MIT notice) in the same folder"
        fi ;;
    esac
  done < "$tmp.files"
}

range() {
  [ -n "${1:-}" ] || { echo "usage: guards.sh range A..B" >&2; exit 2; }
  git log --format='%h %ae %ce' "$1" > "$tmp" || exit 2
  while read -r h a c; do
    for addr in "$a" "$c"; do
      case $addr in
        *@users.noreply.github.com | noreply@github.com) ;;
        *) say "commit $h: author or committer email is not a GitHub noreply address" ; break ;;
      esac
    done
  done < "$tmp"
  for h in $(git rev-list "$1"); do
    if git show -s --format=%B "$h" | grep -qiE '^[[:space:]]*co-authored-by:|generated with \[claude'; then
      say "commit $(git rev-parse --short "$h"): attribution trailer or 'Generated with' line"
    fi
  done
}

case $mode in
  staged) staged ;;
  tree) tree ;;
  range) range "${2:-}" ;;
  *) echo "usage: guards.sh staged | tree | range A..B" >&2; exit 2 ;;
esac

if [ "$fail" -ne 0 ]; then
  echo "guards: blocked. Fix the lines above; do not bypass the hook." >&2
  exit 1
fi
exit 0
