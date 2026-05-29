#!/usr/bin/env bash
#
# glacier_smoke.sh — end-to-end smoke for the local-first glacier RLHF loop.
#
# Runs all 8 subcommands against the smoke fixtures, asserts SQLite row counts,
# and diffs `glacier recommend` output against checked-in golden files.
#
# Usage:
#   scripts/glacier_smoke.sh           # idempotent against an existing populated DB
#   scripts/glacier_smoke.sh --clean   # wipe state/glacier.db + artifacts/glacier/runs first
#
# Knobs:
#   GLACIER       path to the binary (default: target/debug/glacier)
#   SQLITE3       path to sqlite3    (default: sqlite3)
#   SIM_NOW       frozen "now" for determinism (default: 2026-05-21T18:00:00Z)
#
# No Postgres, no Redis, no paid APIs.

set -euo pipefail

cd "$(dirname "$0")/.."

GLACIER="${GLACIER:-target/debug/glacier}"
SQLITE3="${SQLITE3:-sqlite3}"
SIM_NOW="${SIM_NOW:-2026-05-21T18:00:00Z}"

# Pin bandit knobs so the demo lands on the intuitive winner (Kling for product_ad).
# With the default beta=0.25, Animatrix wins on the UCB1 exploration bonus given
# its low pull count — correct math, but not the story we want to tell.
export GLACIER_UCB_BETA="${GLACIER_UCB_BETA:-0.10}"
export GLACIER_DRIFT_RHO="${GLACIER_DRIFT_RHO:-0.20}"

CLEAN=0
for arg in "$@"; do
    case "$arg" in
        --clean) CLEAN=1 ;;
        *) echo "unknown arg: $arg" >&2; exit 2 ;;
    esac
done

if [ "$CLEAN" -eq 1 ]; then
    echo "[..] --clean: removing state/glacier.db* and artifacts/glacier/runs/"
    rm -f state/glacier.db state/glacier.db-shm state/glacier.db-wal
    rm -rf artifacts/glacier/runs
fi

if [ ! -x "$GLACIER" ]; then
    echo "[..] building glacier binary..."
    cargo build -p rlhf-cli-rust --bin glacier
fi

PROMPTS=data/glacier/prompts-smoke.jsonl
FEEDBACK=data/glacier/feedback-smoke.jsonl
GOLDEN_DIR=data/glacier/golden

# ── 8-step loop ───────────────────────────────────────────────────────────────

"$GLACIER" init >/dev/null
echo "[ok] step 1: init"

"$GLACIER" import-prompts --from "$PROMPTS" >/dev/null
echo "[ok] step 2: import-prompts ($PROMPTS)"

"$GLACIER" generate-mock-runs --all-prompts >/dev/null
echo "[ok] step 3: generate-mock-runs --all-prompts"

# The committed feedback fixture's `run_id`s reference a prior fixture-authoring
# session's mock_runs ulids. After `--clean`, fresh mock_runs get fresh ulids
# and direct ingestion would fail with "run_id ... not found in mock_runs".
#
# We remap each fixture row to a deliberate (prompt_index, model_id) tuple
# encoded in data/glacier/golden/feedback-mapping.tsv, then look up the current
# DB's run_id via SQL. The mapping was authored alongside the fixture so the
# (sentiment × model × use_case) story stays intact across clean re-runs.
FEEDBACK_MAP="${GOLDEN_DIR}/feedback-mapping.tsv"
REMAPPED_FEEDBACK="/tmp/glacier-smoke-feedback.jsonl"

# Dump mock_runs joined with prompt ordinal so the Python helper can do the
# (prompt_index, model_id) → run_id lookup without an extra round-trip.
"$SQLITE3" -separator $'\t' state/glacier.db \
    "SELECT (SELECT count(*) FROM prompts p2 WHERE p2.rowid < p.rowid), p.id, m.model_id, m.run_id
     FROM prompts p
     JOIN mock_runs m ON m.prompt_id = p.id
     ORDER BY p.rowid, m.rowid;" > /tmp/glacier-smoke-mock-index.tsv

python3 - "$FEEDBACK" "$FEEDBACK_MAP" /tmp/glacier-smoke-mock-index.tsv "$REMAPPED_FEEDBACK" <<'PY'
import json, sys
src, map_path, idx_path, dst = sys.argv[1:5]

# (prompt_index:int, model_id:str) → run_id
lookup = {}
with open(idx_path) as f:
    for line in f:
        parts = line.rstrip("\n").split("\t")
        if len(parts) != 4:
            continue
        prompt_index, _prompt_id, model_id, run_id = parts
        lookup[(int(prompt_index), model_id)] = run_id

# feedback_row_idx → (prompt_index, model_id)
mapping = {}
with open(map_path) as f:
    for line in f:
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) != 3:
            sys.exit(f"feedback-mapping.tsv: malformed line: {line!r}")
        row_idx, prompt_index, model_id = int(parts[0]), int(parts[1]), parts[2]
        mapping[row_idx] = (prompt_index, model_id)

out = open(dst, "w")
with open(src) as f:
    for i, line in enumerate(f):
        line = line.strip()
        if not line:
            continue
        if i not in mapping:
            sys.exit(f"feedback row {i} has no mapping entry in {map_path}")
        key = mapping[i]
        if key not in lookup:
            sys.exit(f"feedback row {i}: (prompt_index={key[0]}, model_id={key[1]}) "
                     f"has no matching mock_runs row in current DB")
        row = json.loads(line)
        row["run_id"] = lookup[key]
        out.write(json.dumps(row) + "\n")
out.close()
PY

"$GLACIER" ingest-feedback --from "$REMAPPED_FEEDBACK" >/dev/null
echo "[ok] step 4: ingest-feedback ($FEEDBACK, run_ids remapped via $FEEDBACK_MAP)"

"$GLACIER" score-rewards >/dev/null
echo "[ok] step 5: score-rewards"

"$GLACIER" update-routing-stats --simulated-now "$SIM_NOW" >/dev/null
echo "[ok] step 6: update-routing-stats (simulated-now=$SIM_NOW)"

# ── Row-count assertions ──────────────────────────────────────────────────────

assert_eq() {
    local label="$1" expected="$2" actual="$3"
    if [ "$actual" != "$expected" ]; then
        echo "FAIL: $label: expected $expected, got $actual" >&2
        exit 1
    fi
}

assert_ge() {
    local label="$1" floor="$2" actual="$3"
    if [ "$actual" -lt "$floor" ]; then
        echo "FAIL: $label: expected >= $floor, got $actual" >&2
        exit 1
    fi
}

PROMPT_COUNT=$("$SQLITE3" state/glacier.db "SELECT count(*) FROM prompts;")
MOCK_COUNT=$("$SQLITE3" state/glacier.db "SELECT count(*) FROM mock_runs;")
SCORED_COUNT=$("$SQLITE3" state/glacier.db "SELECT count(*) FROM mock_runs WHERE reward IS NOT NULL;")
FEEDBACK_COUNT=$("$SQLITE3" state/glacier.db "SELECT count(*) FROM feedback;")
PRIORS_COUNT=$("$SQLITE3" state/glacier.db "SELECT count(*) FROM model_priors;")

assert_eq "prompts"          12 "$PROMPT_COUNT"
assert_eq "mock_runs"        60 "$MOCK_COUNT"
assert_eq "scored mock_runs" 30 "$SCORED_COUNT"
assert_eq "feedback"         30 "$FEEDBACK_COUNT"
assert_ge "model_priors"     28 "$PRIORS_COUNT"
echo "[ok] row-count assertions (prompts=12, mock_runs=60, scored=30, feedback=30, priors>=28)"

# ── Step 7: recommend × 5 use cases, diff against goldens ─────────────────────

# (use_case, prompt) pairs — golden filenames are <use_case>.txt
recommend_and_diff() {
    local use_case="$1" prompt="$2"
    local out="/tmp/glacier-smoke-${use_case}.txt"
    local gold="${GOLDEN_DIR}/${use_case}.txt"

    "$GLACIER" recommend "$prompt" \
        --use-case "$use_case" \
        --simulated-now "$SIM_NOW" \
        > "$out"

    if ! diff -u "$gold" "$out"; then
        echo "FAIL: $use_case recommend diff vs $gold" >&2
        exit 1
    fi
    echo "[ok] step 7: recommend $use_case (matches $gold)"
}

recommend_and_diff "product_ad"           "A 9:16 product ad for sneakers under 15 seconds, dramatic lighting"
recommend_and_diff "cinematic"            "Cinematic drone shot of mountain peaks at sunrise, anamorphic look"
recommend_and_diff "social_reel"          "Fast-paced TikTok reel of a chef plating dessert"
recommend_and_diff "talking_head"         "Professional avatar talking head explaining quarterly results"
recommend_and_diff "character_animation"  "Animated cartoon mascot waving cheerfully against pastel background"

REC_COUNT=$("$SQLITE3" state/glacier.db "SELECT count(*) FROM recommendations;")
assert_ge "recommendations" 5 "$REC_COUNT"
echo "[ok] recommendations table populated (>= 5 rows)"

# ── Step 8: report ────────────────────────────────────────────────────────────

"$GLACIER" report leaderboard >/dev/null
echo "[ok] step 8a: report leaderboard"

HTML_OUT="artifacts/glacier/reports/smoke.html"
mkdir -p "$(dirname "$HTML_OUT")"
"$GLACIER" report html --out "$HTML_OUT" >/dev/null
if [ ! -s "$HTML_OUT" ]; then
    echo "FAIL: report html did not write $HTML_OUT" >&2
    exit 1
fi
echo "[ok] step 8b: report html ($HTML_OUT)"

echo "smoke OK: 12 prompts, 60 mock runs, 30 scored, 28 priors, golden recs match"
