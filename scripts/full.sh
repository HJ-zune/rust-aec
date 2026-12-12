#!/usr/bin/env bash
# FULL check (brief section 3): run at each tag.
#   1. every test
#   2. the whole bench on the synthetic room (and on the private recordings
#      when testdata/private/ holds them)
#   3. the result tables regenerated in docs/rust-aec/BENCH.md
#   4. the QUICK privacy and policy scan
# The text of BENCH.md outside the marker comments is kept; a machine without
# the private recordings leaves the private block as it was.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== FULL 1/4: every test"
cargo test --locked

echo "== FULL 2/4 and 3/4: whole bench, tables into docs/rust-aec/BENCH.md"
cargo build --release --locked --bin rust-aec-bench
./target/release/rust-aec-bench sweep --out docs/rust-aec/BENCH.md "$@"

echo "== FULL 4/4: QUICK (tests again on the final tree, then the scan)"
git add -A docs/rust-aec/BENCH.md
scripts/quick.sh
echo "FULL: PASS"
