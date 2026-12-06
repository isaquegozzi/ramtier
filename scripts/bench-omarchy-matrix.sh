#!/usr/bin/env bash
set -euo pipefail

# Reproducible safe benchmark suite runner for ramtier.
# Runs across mixed, browser, and ai-local profiles without modifying system settings.
# To compare Omarchy profiles (Baseline vs 2-stage ZRAM vs Zswap), run this script
# once under each boot/runtime configuration and save outputs under bench-results/.

BIN="${RAMTIER_BIN:-./target/release/ramtier}"
SIZE_MB="${RAMTIER_SIZE_MB:-256}"
ROUNDS="${RAMTIER_ROUNDS:-3}"
LABEL="${1:-baseline}"
OUT_DIR="bench-results"

if [[ ! -x "$BIN" ]]; then
  echo "Building release binary..."
  cargo build --release
fi

mkdir -p "$OUT_DIR"
STAMP="$(date +%Y%m%d-%H%M%S)"
REPORT="$OUT_DIR/${LABEL}-${STAMP}.md"

{
  echo "# ramtier Benchmark Report (${LABEL})"
  echo
  echo "- Date: $(date -Is)"
  echo "- Host kernel: $(uname -r)"
  echo "- Workload size: ${SIZE_MB} MiB x ${ROUNDS} rounds"
  echo
  echo "## System Audit Snapshot"
  echo '```text'
  "$BIN" audit
  echo '```'
  echo
  echo "## Benchmark Results"
  echo
  for profile in mixed browser ai; do
    "$BIN" bench --profile "$profile" --size-mb "$SIZE_MB" --rounds "$ROUNDS" --markdown
    echo
  done
} | tee "$REPORT"

echo "Saved report to: $REPORT"
