#!/usr/bin/env bash
# Release notes for the CI release job: commits since the previous v* tag.
# Usage: bash scripts/release-notes.sh <tag> <version> > release-notes.md
# Prints to stdout. TAG is unused except as documentation; the range is
# derived from the previous tag reachable from HEAD.
set -euo pipefail

TAG="${1:?usage: release-notes.sh <tag> <version>}"
VERSION="${2:?usage: release-notes.sh <tag> <version>}"

PREV="$(git describe --tags --abbrev=0 --match 'v*' HEAD 2>/dev/null || true)"

echo "## Watt $VERSION"
echo
echo "### Changes"
echo
if [ -n "$PREV" ]; then
  git log --no-merges --pretty=format:'- %s (`%h`)' "$PREV..HEAD"
else
  git log --no-merges --pretty=format:'- %s (`%h`)'
fi
echo
