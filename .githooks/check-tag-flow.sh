#!/bin/sh
# Release order for a new tag: vX.Y.Z-beta, then vX.Y.Z-rc1, then vX.Y.Z-rc2, then vX.Y.Z.
# The "-rc.N" spelling counts the same as "-rcN"; a later rcN needs rc(N-1).
# Four-part hotfix tags (vX.Y.Z.N) are exempt. Tags with other suffixes (for example -test.1)
# are not releases and pass.
#
#   sh .githooks/check-tag-flow.sh <tag>
#
# Why: users, links and checksums follow the published sequence, and a stable tag is cut only
# after its release candidates.
set -u

tag=${1:?usage: check-tag-flow.sh <tag>}
tag=${tag#refs/tags/}

if printf '%s\n' "$tag" | grep -qE '^v[0-9]+(\.[0-9]+){3}$'; then exit 0; fi
base=$(printf '%s\n' "$tag" | grep -oE '^v[0-9]+\.[0-9]+\.[0-9]+' || true)
[ -n "$base" ] || exit 0
rest=${tag#"$base"}

has() { [ -n "$(git tag -l "$1")" ]; }

case $rest in
  "") need=rc2 ;;
  -beta | -beta.[0-9]* | -beta[0-9]*) exit 0 ;;
  -rc.* | -rc[0-9]*)
    n=${rest#-rc}
    n=${n#.}
    case $n in "" | *[!0-9]*) exit 0 ;; esac
    if [ "$n" -le 1 ]; then need=beta; else need=rc$((n - 1)); fi ;;
  *) exit 0 ;;
esac

case $need in
  beta) has "$base-beta*" && exit 0 ;;
  rc*) k=${need#rc}; { has "$base-rc$k" || has "$base-rc.$k"; } && exit 0 ;;
esac

echo "tag $tag: release order is beta, rc1, rc2, stable; tag $base-$need first. Four-part vX.Y.Z.N hotfix tags are exempt." >&2
exit 1
