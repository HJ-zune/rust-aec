#!/usr/bin/env bash
# QUICK check: run before every commit to the work branch.
#   1. cargo test for the platform-neutral code
#   2. a type-check of the Windows-only code (scripts/wincheck.sh), where it can run
#   3. the item's own scripted check, if one is passed as arguments
#   4. a scan that no private audio, private detail, working document, secret or
#      unexpected workflow file is staged or tracked
# Usage: scripts/quick.sh [item check command ...]
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== QUICK 1/4: cargo test --locked"
cargo test --locked

echo "== QUICK 2/4: Windows-only code type-check"
scripts/wincheck.sh || { code=$?; [ "$code" -eq 3 ] || exit "$code"; }

if [ "$#" -gt 0 ]; then
    echo "== QUICK 3/4: item check: $*"
    "$@"
else
    echo "== QUICK 3/4: no item check given"
fi

echo "== QUICK 4/4: privacy and policy scan"
fail=0
# Everything git would commit or already tracks.
files=$( { git diff --cached --name-only --diff-filter=ACMR; git ls-files; } | sort -u)

# Private recordings and measurements never enter the repo.
if echo "$files" | grep -E '^testdata/private/' ; then
    echo "FAIL: files under testdata/private/ are staged or tracked"; fail=1
fi
# This repository is public. Working documents (briefs, status logs, notes
# on who works how and on which machine) are kept somewhere private.
if echo "$files" | grep -Ei '(^|/)(STATUS|NOTES|TODO|HANDOFF)[^/]*\.md$|brief[^/]*\.md$|(^|/)(internal|notes)/' ; then
    echo "FAIL: a working document is staged or tracked; those stay out of this repository"; fail=1
fi
# Private details: machine names, local folders, people, equipment. The
# list of words is private too, so it is not in the repository: one word
# or phrase per line in the file named by RUST_AEC_PRIVATE_WORDS (default:
# ../internal/rust-aec/private-words.txt). Tracked files, file names and
# commit messages not yet pushed are all searched, for whole words.
words=${RUST_AEC_PRIVATE_WORDS:-../internal/rust-aec/private-words.txt}
if [ -f "$words" ]; then
    list=$(mktemp); grep -v -E '^[[:space:]]*(#|$)' "$words" > "$list" || true
    if [ -s "$list" ]; then
        if git grep --cached -n -i -I -w -F -f "$list" -- . ':!vendor' ':!Cargo.lock' ; then
            echo "FAIL: a private detail is in a staged or tracked file"; fail=1
        fi
        if echo "$files" | grep -i -w -F -f "$list" ; then
            echo "FAIL: a private detail is in a file name"; fail=1
        fi
        if git log --format='%h %s%n%b' '@{upstream}..HEAD' 2>/dev/null | grep -i -w -F -f "$list" ; then
            echo "FAIL: a private detail is in a commit message that is not pushed yet"; fail=1
        fi
    fi
    rm -f "$list"
else
    echo "note: no private word list at $words; the private-detail scan was skipped"
fi
# Audio outside the synthetic test data folder is suspicious by default.
if echo "$files" | grep -Ei '\.(wav|flac|mp3|ogg|m4a|aiff?|mdat|frd)$' | grep -Ev '^testdata/synthetic/' ; then
    echo "FAIL: audio or measurement file outside testdata/synthetic/"; fail=1
fi
# One workflow is allowed: the Windows build
# and draft release. Any other workflow file is refused.
if echo "$files" | grep -E '^\.github/workflows/' | grep -Ev '^\.github/workflows/windows\.yml$' ; then
    echo "FAIL: a workflow file other than .github/workflows/windows.yml is staged or tracked"; fail=1
fi
# The notices file names the libraries inside the programs with their
# versions: a dependency update must update it too.
while IFS='|' read -r _ name version _; do
    name=$(echo "$name" | tr -d ' `'); version=$(echo "$version" | tr -d ' ')
    if ! grep -A1 "^name = \"$name\"$" Cargo.lock | grep -q "^version = \"$version\"$"; then
        echo "FAIL: THIRD-PARTY-NOTICES.md lists $name $version, which is not in Cargo.lock"; fail=1
    fi
done < <(grep -E '^\| `[a-z0-9_-]+` \| [0-9]' THIRD-PARTY-NOTICES.md)
# Obvious secrets in staged text.
if git diff --cached -U0 | grep -E '^\+' | grep -Ei '(ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|-----BEGIN [A-Z ]*PRIVATE KEY-----|(api[_-]?key|secret|password|token)[[:space:]]*[:=][[:space:]]*["'"'"'][^"'"'"']{12,})' ; then
    echo "FAIL: something that looks like a secret is staged"; fail=1
fi
if [ "$fail" -ne 0 ]; then
    echo "QUICK: FAILED"; exit 1
fi
echo "QUICK: PASS"
