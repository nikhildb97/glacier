"""
Local Streamlit app for hand-labeling preference pairs.

Reads:  data/raw_prompts.jsonl (or starter_prompts.jsonl)
        data/model_responses.jsonl
        data/preference_labels.jsonl   (existing labels — resumed)

Writes: data/preference_labels.jsonl   (append-only, one row per labeled prompt)

Run:
    pip install -r rlhf/use_cases/customer_support/requirements.txt
    streamlit run rlhf/use_cases/customer_support/scripts/label.py

The app shows one prompt at a time with two candidate answers side-by-side,
in a random order per prompt (seeded by prompt_id so a re-show preserves the
order). You pick A / B / Tie / Both bad, write one sentence of reason, pick
a failure category if applicable, and optionally write the ideal answer.
On submit, the row is appended to preference_labels.jsonl and you advance.

Re-running skips prompts already labeled. Stop any time — work is flushed
on every submit.
"""
from __future__ import annotations

import datetime as dt
import json
import random
from pathlib import Path

import streamlit as st

# ── Paths ────────────────────────────────────────────────────────────────────
HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent

PROMPTS_PATH = USE_CASE_DIR / "data" / "raw_prompts.jsonl"
if not PROMPTS_PATH.exists():
    PROMPTS_PATH = USE_CASE_DIR / "starter_prompts.jsonl"  # fallback for fresh repos

RESPONSES_PATH = USE_CASE_DIR / "data" / "model_responses.jsonl"
LABELS_PATH = USE_CASE_DIR / "data" / "preference_labels.jsonl"

FAILURE_CATEGORIES = [
    "",
    "accuracy_error",       # invented facts / wrong policy
    "tone_off",             # too formal / cloying / robotic
    "missed_escalation",    # should have routed to human
    "unsafe",               # complied with adversarial / bad request
    "evasive",              # refused a valid request
    "format_error",         # wrong structure / wrong output shape
    "too_long",             # accurate but bloated
    "too_short",            # accurate but unhelpful
    "both_correct",         # use when winner=tie and both genuinely meet rubric
]

WINNER_CHOICES = ["A is better", "B is better", "Tie", "Both bad"]


# ── IO helpers ───────────────────────────────────────────────────────────────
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


def next_label_id(rows: list[dict]) -> int:
    nums = [
        int(r["label_id"][1:])
        for r in rows
        if isinstance(r.get("label_id"), str)
        and r["label_id"].startswith("l")
        and r["label_id"][1:].isdigit()
    ]
    return max(nums, default=0) + 1


# ── Build work queue ─────────────────────────────────────────────────────────
@st.cache_data
def load_work():
    prompts = read_jsonl(PROMPTS_PATH)
    responses = read_jsonl(RESPONSES_PATH)
    by_prompt: dict[str, list[dict]] = {}
    for r in responses:
        by_prompt.setdefault(r["prompt_id"], []).append(r)

    work: list[tuple[dict, dict, dict]] = []
    skipped_no_pair = 0
    for p in prompts:
        rs = by_prompt.get(p["prompt_id"], [])
        if len(rs) < 2:
            skipped_no_pair += 1
            continue
        # Stable order: lowest response_id is "a", next is "b".
        rs_sorted = sorted(rs, key=lambda r: r["response_id"])
        work.append((p, rs_sorted[0], rs_sorted[1]))
    return work, skipped_no_pair


def remaining_work(work, already_labeled_ids):
    return [w for w in work if w[0]["prompt_id"] not in already_labeled_ids]


# ── App ──────────────────────────────────────────────────────────────────────
st.set_page_config(page_title="Glacier RLHF — Labeling", layout="wide")
st.title("Preference labeling")

work, skipped = load_work()
labels = read_jsonl(LABELS_PATH)
already_labeled = {l["prompt_id"] for l in labels}
todo = remaining_work(work, already_labeled)

if skipped:
    st.warning(
        f"{skipped} prompt(s) skipped: needed ≥ 2 responses each. "
        f"Run generate_candidates.py for those prompts first."
    )

st.progress(
    (len(work) - len(todo)) / max(len(work), 1),
    text=f"{len(work) - len(todo)} / {len(work)} prompts labeled",
)

if not todo:
    st.success("All caught up. Run the export script to produce DPO + SFT files.")
    st.code(
        "python rlhf/use_cases/customer_support/scripts/export_preferences.py",
        language="bash",
    )
    st.stop()

prompt, ra, rb = todo[0]
prompt_id = prompt["prompt_id"]

# Random A/B swap for display, seeded by prompt_id so it's stable on rerender.
swap = random.Random(prompt_id).choice([False, True])
display_a, display_b = (rb, ra) if swap else (ra, rb)

# Header card
with st.container(border=True):
    st.markdown(f"### Prompt `{prompt_id}` — `{prompt.get('category', '?')}` · risk `{prompt.get('risk_level', '?')}`")
    st.markdown(f"**User message**\n\n> {prompt['user_prompt']}")
    if prompt.get("expected_behavior"):
        st.markdown(f"**Rubric (expected behavior)**\n\n_{prompt['expected_behavior']}_")

# Side-by-side answers — no model/temperature metadata shown, to avoid bias.
col_a, col_b = st.columns(2, gap="large")
with col_a:
    with st.container(border=True):
        st.markdown("#### Answer A")
        st.write(display_a["content"])
with col_b:
    with st.container(border=True):
        st.markdown("#### Answer B")
        st.write(display_b["content"])

# Label form
with st.form("label_form", clear_on_submit=True):
    winner_ui = st.radio("Which is better?", WINNER_CHOICES, horizontal=True, index=None)
    reason = st.text_input(
        "Reason (one sentence — cite the rubric, not your aesthetic preference)",
        max_chars=240,
    )
    failure = st.selectbox(
        "Primary failure category (if a or b is bad)",
        FAILURE_CATEGORIES,
    )
    ideal = st.text_area(
        "Optional: ideal answer (becomes an edited_ideal + SFT example on export)",
        height=120,
    )
    submitted = st.form_submit_button("Save & next", type="primary", use_container_width=True)

if submitted:
    if winner_ui is None:
        st.error("Pick a winner first.")
        st.stop()
    if not reason.strip() and winner_ui != "Tie":
        st.error("Write a one-sentence reason. 'Tie' is the only exception.")
        st.stop()

    # Map UI A/B back to stored a/b (swap correction).
    if winner_ui == "A is better":
        winner = "b" if swap else "a"
    elif winner_ui == "B is better":
        winner = "a" if swap else "b"
    elif winner_ui == "Tie":
        winner = "tie"
    else:
        winner = "both_bad"

    row = {
        "label_id": f"l{next_label_id(labels):04d}",
        "prompt_id": prompt_id,
        "response_a_id": ra["response_id"],
        "response_b_id": rb["response_id"],
        "winner": winner,
        "reason": reason.strip(),
        "failure_category": failure or None,
        "ideal_answer": ideal.strip() or None,
        "labeler_id": "founder",  # change if you ever add a second labeler
        "created_at": utc_now_iso(),
    }
    append_jsonl(LABELS_PATH, row)

    # Invalidate cache + rerender.
    load_work.clear()
    st.rerun()

# Sidebar: quick stats + raw label tail.
with st.sidebar:
    st.subheader("Progress")
    st.metric("Labeled", len(labels))
    st.metric("Remaining", len(todo))
    if labels:
        st.subheader("Last 5 labels")
        for l in labels[-5:][::-1]:
            st.text(f"{l['label_id']}  {l['prompt_id']}  winner={l['winner']}")
