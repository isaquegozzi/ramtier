#!/usr/bin/env bash
set -euo pipefail

# Reproducible safe benchmark suite runner for ramtier v0.2.0.
# Runs rootless cgroup v2 pressure chamber, rootless memory.reclaim proof,
# and independent 4 KiB algorithm shootout without modifying system settings.

BIN="${RAMTIER_BIN:-./target/release/ramtier}"
SIZE_MB="${RAMTIER_SIZE_MB:-256}"
HIGH_MB="${RAMTIER_HIGH_MB:-96}"
MAX_MB="${RAMTIER_MAX_MB:-128}"
ROUNDS="${RAMTIER_ROUNDS:-2}"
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
  echo "- Chamber: ${SIZE_MB} MiB inside MemoryHigh=${HIGH_MB}M / MemoryMax=${MAX_MB}M (${ROUNDS} rounds)"
  echo
  echo "## 1. System Audit Snapshot"
  echo '```text'
  "$BIN" audit
  echo '```'
  echo
  echo "## 2. Rootless Proactive memory.reclaim Proof"
  echo
  "$BIN" bench-reclaim --profile browser --size-mb "$SIZE_MB" --reclaim-mb 220 --markdown
  "$BIN" bench-reclaim --profile mixed   --size-mb "$SIZE_MB" --reclaim-mb 220 --markdown --no-header
  "$BIN" bench-reclaim --profile ai      --size-mb "$SIZE_MB" --reclaim-mb 220 --markdown --no-header
  echo
  echo "## 3. Isolated Cgroup v2 Swap Pressure Chamber"
  echo
  "$BIN" bench --profile browser --size-mb "$SIZE_MB" --rounds "$ROUNDS" --cgroup-high-mb "$HIGH_MB" --cgroup-max-mb "$MAX_MB" --markdown
  "$BIN" bench --profile mixed   --size-mb "$SIZE_MB" --rounds "$ROUNDS" --cgroup-high-mb "$HIGH_MB" --cgroup-max-mb "$MAX_MB" --markdown --no-header
  "$BIN" bench --profile ai      --size-mb "$SIZE_MB" --rounds "$ROUNDS" --cgroup-high-mb "$HIGH_MB" --cgroup-max-mb "$MAX_MB" --markdown --no-header
  echo
  echo "## 4. Independent 4 KiB Page Algorithm Shootout"
  echo
  "$BIN" bench-algos --profile browser --size-mb 32 --markdown
  "$BIN" bench-algos --profile mixed   --size-mb 32 --markdown --no-header
  "$BIN" bench-algos --profile ai      --size-mb 32 --markdown --no-header
} | tee "$REPORT"

echo "Saved report to: $REPORT"
