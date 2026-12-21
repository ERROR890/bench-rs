#!/bin/sh
# Changelog for a release, built from the commit subjects since the previous v* tag.
#
#   sh .github/changelog.sh [tag-or-commit]     (default: HEAD)
#
# Commits are grouped by their first word. Merge commits are left out.
set -eu

ref=${1:-HEAD}
previous=$(git describe --first-parent --tags --abbrev=0 --match 'v*' "$ref^" 2>/dev/null || true)
if [ -n "$previous" ]; then
  set -- "$previous..$ref"
  heading="Changes since $previous"
else
  # No earlier tag to compare with: listing the whole history would bury the release.
  set -- --max-count=40 "$ref"
  heading="Recent changes"
fi

git log --first-parent --no-merges --format='%s (%h)' "$@" | awk -v heading="$heading" '
  /^(Add|Create|Introduce|Support|Allow)/ { added = added "- " $0 "\n"; next }
  /^(Fix|Repair|Restore|Silence|Prevent)/ { fixed = fixed "- " $0 "\n"; next }
  { changed = changed "- " $0 "\n" }
  END {
    print "## " heading
    if (added != "")   printf "\n### Added\n\n%s", added
    if (fixed != "")   printf "\n### Fixed\n\n%s", fixed
    if (changed != "") printf "\n### Changed\n\n%s", changed
    if (added fixed changed == "") print "\nNo changes."
  }'
