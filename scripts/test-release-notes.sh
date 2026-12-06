#!/usr/bin/env bash
# Tests for scripts/release-notes.sh. Builds throwaway git repos under a
# mktemp directory; no network, no app, no real tags touched.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
NOTES="$SCRIPT_DIR/release-notes.sh"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/watt-release-notes-test.XXXXXX")"
cleanup() {
  chmod -R u+w "$TMP" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

PASS_COUNT=0
FAIL_COUNT=0

pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  echo "PASS $1"
}

fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  echo "FAIL $1"
}

commit() {
  git commit -q --allow-empty -m "$1"
}

make_repo() {
  rm -rf "$TMP/repo"
  mkdir -p "$TMP/repo"
  cd "$TMP/repo"
  git init -q
  git config user.email "test@example.com"
  git config user.name "watt test"
  git config commit.gpgsign false
}

# Previous-tag range: only commits after the last v* tag are listed.
make_repo
commit "first"
commit "second"
git tag "v0.1.0"
commit "third"
commit "fourth"
OUT="$(bash "$NOTES" "v0.2.0" "0.2.0")"
if echo "$OUT" | grep -q "^- third (\`[0-9a-f][0-9a-f]*\`)$" \
  && echo "$OUT" | grep -q "^- fourth (\`[0-9a-f][0-9a-f]*\`)$" \
  && ! echo "$OUT" | grep -q "first" \
  && ! echo "$OUT" | grep -q "second"; then
  pass "previous-tag range"
else
  fail "previous-tag range"
  echo "$OUT"
fi

# First-release fallback: with no previous tag, all history is listed.
make_repo
commit "alpha"
commit "beta"
OUT="$(bash "$NOTES" "v0.1.0" "0.1.0")"
if echo "$OUT" | grep -q "^- beta (\`[0-9a-f][0-9a-f]*\`)$" \
  && echo "$OUT" | grep -q "^- alpha (\`[0-9a-f][0-9a-f]*\`)$"; then
  pass "first-release fallback"
else
  fail "first-release fallback"
  echo "$OUT"
fi

# Format: every change line is `- subject (`sha`)`.
make_repo
commit "a change with spaces"
git tag "v0.1.0"
commit "another change"
OUT="$(bash "$NOTES" "v0.2.0" "0.2.0")"
CHANGES="$(echo "$OUT" | grep "^- " || true)"
if [ -n "$CHANGES" ] \
  && [ -z "$(echo "$CHANGES" | grep -v -E '^- .+ \(`[0-9a-f]+`\)$' || true)" ]; then
  pass "bullet format"
else
  fail "bullet format"
  echo "$OUT"
fi

echo "pass=$PASS_COUNT fail=$FAIL_COUNT"
if [ "$FAIL_COUNT" -ne 0 ]; then
  exit 1
fi
