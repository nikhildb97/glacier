#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

GLACIER=${GLACIER:-target/debug/glacier}
STATS=${STATS:-/tmp/glacier-v2-stats.jsonl}
SCORES=${SCORES:-/tmp/glacier-v2-scores.jsonl}

step() {
  echo
  echo "==============================================="
  echo "STEP $1 - $2"
  echo "==============================================="
}

[ -x "$GLACIER" ] || cargo build -p rlhf-cli-rust --bin glacier

step 1 "glacier init"
$GLACIER init

step 2 "glacier seed-demo-data"
$GLACIER seed-demo-data --force

step 3 "glacier validate"
$GLACIER validate --strict

step 4 "glacier score-rewards (v2)"
$GLACIER score-rewards \
  --runs              data/glacier/seed/runs.jsonl \
  --user-feedback     data/glacier/seed/user_feedback.jsonl \
  --operator-feedback data/glacier/seed/operator_feedback.jsonl \
  --models            data/glacier/seed/models.jsonl \
  --out               "$SCORES"

step 5 "glacier update-routing-stats (v2)"
$GLACIER update-routing-stats \
  --runs    data/glacier/seed/runs.jsonl \
  --rewards "$SCORES" \
  --prompts data/glacier/seed/prompts.jsonl \
  --models  data/glacier/seed/models.jsonl \
  --out     "$STATS"

step 6 "glacier recommend (premium cost mode)"
$GLACIER recommend \
  --prompt "Create a cinematic product ad for a luxury watch" \
  --cost-mode premium \
  --stats "$STATS"

step 7 "glacier recommend (cheapest cost mode)"
$GLACIER recommend \
  --prompt "Create a low-cost TikTok ad for a new coffee brand" \
  --cost-mode cheapest \
  --stats "$STATS"

step 8 "glacier report"
$GLACIER report

echo
echo "=== demo complete ==="
echo "  scores:  $SCORES"
echo "  stats:   $STATS"
echo "  report:  data/reports/glacier_routing_report.md"
echo "  next:    make dashboard   # opens Streamlit on :8501"
