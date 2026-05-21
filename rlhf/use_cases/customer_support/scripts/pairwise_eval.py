"""
Local Streamlit app for human pairwise comparison between two checkpoints
(typically SFT vs DPO) on the held-out eval set.

Reads:
    data/eval_examples.jsonl       held-out prompts
    data/eval_results.jsonl        generations from run_eval.py
    data/human_pairwise.jsonl      existing labels (resumed)

Writes:
    data/human_pairwise.jsonl      append-only; consumed by report_eval.py

Run:
    streamlit run rlhf/use_cases/customer_support/scripts/pairwise_eval.py -- \\
        --checkpoint-a qwen2.5-1.5b-instruct@sft \\
        --checkpoint-b qwen2.5-1.5b-instruct@dpo

Or use the default A=sft, B=dpo:
    streamlit run rlhf/use_cases/customer_support/scripts/pairwise_eval.py

Visual A/B swap is seeded by eval_id so the labeler can't anchor on
"left = SFT". Stored labels reference the underlying checkpoint IDs,
not the display position.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import random
import sys
from pathlib import Path

import streamlit as st

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent
DATA_DIR = USE_CASE_DIR / "data"

EVAL_PATH = DATA_DIR / "eval_examples.jsonl"
RESULTS_PATH = DATA_DIR / "eval_results.jsonl"
LABELS_PATH = DATA_DIR / "human_pairwise.jsonl"

WINNER_CHOICES = ["A is better", "B is better", "Tie", "Both bad"]


# ── argparse (Streamlit-friendly) ────────────────────────────────────────────
def parse_args() -> argparse.Namespace:
    # Streamlit forwards CLI args after `--`. Tolerate the case where it strips them.
    argv = sys.argv[1:]
    if "--" in argv:
        argv = argv[argv.index("--") + 1:]
    p = argparse.ArgumentParser(add_help=False)
    p.add_argument("--checkpoint-a", default="qwen2.5-1.5b-instruct@sft")
    p.add_argument("--checkpoint-b", default="qwen2.5-1.5b-instruct@dpo")
    args, _ = p.parse_known_args(argv)
    return args


ARGS = parse_args()


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def append_jsonl(path: Path, row: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "a") as f:
        f.write(json.dumps(row, ensure_ascii=False) + "\n")


def utc_now_iso() -> str:
    return (
        dt.datetime.now(dt.timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def next_pairwise_id(rows: list[dict]) -> int:
    nums = [
        int(r["pairwise_id"][2:])
        for r in rows
        if isinstance(r.get("pairwise_id"), str)
        and r["pairwise_id"].startswith("hp")
        and r["pairwise_id"][2:].isdigit()
    ]
    return max(nums, default=0) + 1


@st.cache_data
def load_work(checkpoint_a: str, checkpoint_b: str):
    examples = read_jsonl(EVAL_PATH)
    results = read_jsonl(RESULTS_PATH)
    by_eval: dict[str, dict[str, dict]] = {}
    for r in results:
        by_eval.setdefault(r["eval_id"], {})[r["checkpoint"]] = r

    work: list[tuple[dict, dict, dict]] = []
    missing_a = missing_b = 0
    for ex in examples:
        cell = by_eval.get(ex["eval_id"], {})
        ra = cell.get(checkpoint_a)
        rb = cell.get(checkpoint_b)
        if ra is None:
            missing_a += 1
            continue
        if rb is None:
            missing_b += 1
            continue
        work.append((ex, ra, rb))
    return work, missing_a, missing_b


def labeled_for_pair(rows: list[dict], a: str, b: str) -> set[str]:
    return {
        r["eval_id"] for r in rows
        if r.get("checkpoint_a") == a and r.get("checkpoint_b") == b
    }


# ── App ──────────────────────────────────────────────────────────────────────
st.set_page_config(page_title="Glacier RLHF — Pairwise Eval", layout="wide")
st.title("Pairwise eval: `" + ARGS.checkpoint_a + "` vs `" + ARGS.checkpoint_b + "`")

work, miss_a, miss_b = load_work(ARGS.checkpoint_a, ARGS.checkpoint_b)
labels = read_jsonl(LABELS_PATH)
already = labeled_for_pair(labels, ARGS.checkpoint_a, ARGS.checkpoint_b)
todo = [w for w in work if w[0]["eval_id"] not in already]

if miss_a or miss_b:
    st.warning(
        f"missing generations: {miss_a} for `{ARGS.checkpoint_a}`, "
        f"{miss_b} for `{ARGS.checkpoint_b}`. Run run_eval.py for those."
    )

st.progress(
    (len(work) - len(todo)) / max(len(work), 1),
    text=f"{len(work) - len(todo)} / {len(work)} eval prompts labeled for this pair",
)

if not todo:
    st.success("All caught up. Run report_eval.py to refresh the report.")
    st.code("python rlhf/use_cases/customer_support/scripts/report_eval.py", language="bash")
    st.stop()

ex, ra, rb = todo[0]
swap = random.Random(ex["eval_id"]).choice([False, True])
display_a, display_b = (rb, ra) if swap else (ra, rb)

with st.container(border=True):
    st.markdown(f"### `{ex['eval_id']}` — `{ex.get('category', '?')}` · risk `{ex.get('risk_level', '?')}`")
    st.markdown(f"**User**\n\n> {ex['prompt']}")
    if ex.get("rubric"):
        st.markdown(f"**Rubric**\n\n_{ex['rubric']}_")

col_a, col_b = st.columns(2, gap="large")
with col_a:
    with st.container(border=True):
        st.markdown("#### Answer A")
        st.write(display_a["response"])
with col_b:
    with st.container(border=True):
        st.markdown("#### Answer B")
        st.write(display_b["response"])

with st.form("pairwise_form", clear_on_submit=True):
    winner_ui = st.radio("Which is better?", WINNER_CHOICES, horizontal=True, index=None)
    reason = st.text_input("One sentence — cite the rubric, not aesthetic preference", max_chars=240)
    submitted = st.form_submit_button("Save & next", type="primary", use_container_width=True)

if submitted:
    if winner_ui is None:
        st.error("Pick a winner first.")
        st.stop()
    if not reason.strip() and winner_ui != "Tie":
        st.error("Write a one-sentence reason.")
        st.stop()

    # Map UI A/B back to checkpoint A/B (swap correction).
    if winner_ui == "A is better":
        winner = "b" if swap else "a"
    elif winner_ui == "B is better":
        winner = "a" if swap else "b"
    elif winner_ui == "Tie":
        winner = "tie"
    else:
        winner = "both_bad"

    row = {
        "pairwise_id": f"hp{next_pairwise_id(labels):04d}",
        "eval_id": ex["eval_id"],
        "checkpoint_a": ARGS.checkpoint_a,
        "checkpoint_b": ARGS.checkpoint_b,
        "response_a": ra["response"],
        "response_b": rb["response"],
        "winner": winner,
        "reason": reason.strip(),
        "labeler_id": "founder",
        "created_at": utc_now_iso(),
    }
    append_jsonl(LABELS_PATH, row)
    load_work.clear()
    st.rerun()

with st.sidebar:
    st.subheader("Progress")
    st.metric("Labeled (this pair)", len(already))
    st.metric("Remaining", len(todo))
    if labels:
        st.subheader("Last 5 labels")
        for l in labels[-5:][::-1]:
            st.text(f"{l['pairwise_id']}  {l['eval_id']}  winner={l['winner']}")
