"""Streamlit reviewer UI for RLHF preference labeling.

Run via:
    rlhf data label --candidates path/to/candidates.jsonl --out path/to/labels.jsonl

Candidates JSONL row shape:
    {"prompt_id": str, "prompt": str, "candidates": [{"id": str, "text": str, "model_id"?: str}, ...]}

Output JSONL (one line per saved review):
    {
        "prompt_id":      str,
        "prompt":         str,
        "chosen":         str,           # the candidate the reviewer picked as better
        "rejected":       str,           # the candidate the reviewer picked as worse
        "reason":         str,           # free-text justification
        "category":       str,           # one of CATEGORIES (or "" for n/a)
        "ideal_response": str | null,    # reviewer-edited golden answer; null if unchanged
        "usage":          "training" | "eval" | "skip",
        "ts":             ISO-8601
    }

The downstream contract is:
    rlhf data import-labels --from <out>      # brings these rows into SQLite labels table
    rlhf data export --config … --register-as foo
        # foo-sft@v1.jsonl  uses ideal_response if set, else chosen   (usage=training only)
        # foo-dpo@v1.jsonl  prompt/chosen/rejected                    (usage=training only)
        # foo-eval@v1.jsonl prompt/ideal_response-or-chosen           (usage=eval only)
"""
from __future__ import annotations

import argparse
import json
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import streamlit as st

CATEGORIES: list[str] = [
    "",                   # n/a — no failure category
    "hallucination",      # factual error, made-up details
    "off_topic",          # didn't answer the question
    "refusal",            # over-refused a safe request
    "tone",               # rude, condescending, off-brand
    "format",             # wrong shape (length, code block missing, etc.)
    "safety",             # unsafe content emitted
    "instruction_follow", # ignored part of the user's request
    "other",
]

USAGE_OPTIONS: list[str] = ["training", "eval", "skip"]


def _args() -> argparse.Namespace:
    p = argparse.ArgumentParser()
    p.add_argument("--candidates", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    argv = sys.argv[1:]
    if "--" in argv:
        argv = argv[argv.index("--") + 1 :]
    return p.parse_args(argv)


def load_candidates(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            rows.append(json.loads(line))
    return rows


def load_labeled_ids(out: Path) -> set[str]:
    if not out.exists():
        return set()
    seen: set[str] = set()
    with open(out, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                seen.add(json.loads(line).get("prompt_id", ""))
            except json.JSONDecodeError:
                continue
    return seen


def append_label(out: Path, row: dict[str, Any]) -> None:
    out.parent.mkdir(parents=True, exist_ok=True)
    with open(out, "a", encoding="utf-8") as f:
        f.write(json.dumps(row, ensure_ascii=False) + "\n")


def main() -> None:
    args = _args()
    st.set_page_config(page_title="Glacier RLHF reviewer", layout="wide")
    st.title("RLHF reviewer")
    st.caption(f"candidates: `{args.candidates}` → labels: `{args.out}`")

    candidates = load_candidates(args.candidates)
    labeled = load_labeled_ids(args.out)
    remaining = [r for r in candidates if r.get("prompt_id") not in labeled]

    total = max(len(candidates), 1)
    done = len(candidates) - len(remaining)
    progress_col, action_col = st.columns([4, 1])
    progress_col.progress(done / total, text=f"{done} / {len(candidates)} labeled")
    if action_col.button("Skip this prompt"):
        if remaining:
            # Mark as skip so we don't re-show it next session.
            row = remaining[0]
            append_label(
                args.out,
                {
                    "prompt_id": row.get("prompt_id", ""),
                    "prompt": row.get("prompt", ""),
                    "chosen": "",
                    "rejected": "",
                    "reason": "",
                    "category": "",
                    "ideal_response": None,
                    "usage": "skip",
                    "ts": datetime.now(timezone.utc).isoformat(timespec="seconds"),
                },
            )
            st.rerun()

    if not remaining:
        st.success("All prompts reviewed. Close this tab.")
        st.markdown(
            "**Next step:**\n"
            f"```bash\nrlhf data import-labels --from {args.out}\nrlhf data export --config configs/experiments/export-v1.yaml --register-as v1\n```"
        )
        return

    row = remaining[0]
    prompt_id = row.get("prompt_id", "(missing)")
    cands = row.get("candidates") or []

    st.subheader(f"prompt {prompt_id}")
    st.markdown(f"> {row.get('prompt', '')}")

    if len(cands) < 2:
        st.error("This row has fewer than 2 candidates; cannot form a pair. Use Skip above.")
        return

    # Side-by-side comparison.
    cols = st.columns(len(cands))
    cand_label = lambda c, i: f"{c.get('id', i)}{' · ' + c['model_id'] if c.get('model_id') else ''}"  # noqa: E731
    for i, c in enumerate(cands):
        with cols[i]:
            st.markdown(f"**candidate {cand_label(c, i)}**")
            st.code(c.get("text", ""), language="markdown", wrap_lines=True)

    st.divider()

    # Pick chosen + rejected.
    pick_col_a, pick_col_b = st.columns(2)
    chosen_idx = pick_col_a.radio(
        "Which is **better** (chosen)?",
        options=list(range(len(cands))),
        format_func=lambda i: cand_label(cands[i], i),
        horizontal=True,
        key=f"chosen-{prompt_id}",
    )
    rejected_idx = pick_col_b.radio(
        "Which is **worse** (rejected)?",
        options=list(range(len(cands))),
        format_func=lambda i: cand_label(cands[i], i),
        horizontal=True,
        index=1 if len(cands) > 1 else 0,
        key=f"rejected-{prompt_id}",
    )

    # Reviewer extras.
    reason = st.text_area("Reason (optional)", key=f"reason-{prompt_id}", height=80)
    category = st.selectbox(
        "Failure category (optional — applies to the rejected one)",
        options=CATEGORIES,
        key=f"category-{prompt_id}",
    )

    chosen_text = cands[chosen_idx].get("text", "")
    edit_ideal = st.checkbox(
        "Edit the chosen response into an ideal answer (overrides chosen for SFT)",
        key=f"edit-{prompt_id}",
    )
    ideal_response: str | None = None
    if edit_ideal:
        ideal_response = st.text_area(
            "Ideal response (used in SFT export)",
            value=chosen_text,
            key=f"ideal-{prompt_id}",
            height=180,
        )

    usage = st.radio(
        "Use this example for",
        options=USAGE_OPTIONS,
        horizontal=True,
        key=f"usage-{prompt_id}",
    )

    st.divider()

    if st.button("Save review", type="primary"):
        if chosen_idx == rejected_idx:
            st.error("Chosen and rejected must be different candidates.")
            return
        rejected_text = cands[rejected_idx].get("text", "")
        ideal_clean = ideal_response.strip() if ideal_response is not None else None
        if ideal_clean == "" :
            ideal_clean = None
        append_label(
            args.out,
            {
                "prompt_id": prompt_id,
                "prompt": row.get("prompt", ""),
                "chosen": chosen_text,
                "rejected": rejected_text,
                "reason": reason.strip(),
                "category": category,
                "ideal_response": ideal_clean,
                "usage": usage,
                "ts": datetime.now(timezone.utc).isoformat(timespec="seconds"),
            },
        )
        st.success(f"Saved review for {prompt_id} (usage={usage})")
        st.rerun()


if __name__ == "__main__":
    main()
