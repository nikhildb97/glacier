"""Streamlit labeler — pick {chosen, rejected} from candidate completions.

Run via:
    rlhf data label --candidates path/to/candidates.jsonl --out path/to/labels.jsonl

Candidates JSONL row shape:
    {"prompt_id": str, "prompt": str, "candidates": [{"id": str, "text": str}, ...]}

Output JSONL (TRL DPO compatible):
    {"prompt_id": str, "prompt": str, "chosen": str, "rejected": str, "ts": iso8601}
"""
from __future__ import annotations

import argparse
import json
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import streamlit as st


def _args() -> argparse.Namespace:
    p = argparse.ArgumentParser()
    p.add_argument("--candidates", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    # Strip Streamlit's own argv prefix.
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
    st.set_page_config(page_title="Glacier RLHF labeler", layout="wide")
    st.title("Pairwise preference labeler")
    st.caption(f"candidates: `{args.candidates}` → labels: `{args.out}`")

    candidates = load_candidates(args.candidates)
    labeled = load_labeled_ids(args.out)
    remaining = [r for r in candidates if r.get("prompt_id") not in labeled]

    progress_col, action_col = st.columns([4, 1])
    progress_col.progress(
        (len(candidates) - len(remaining)) / max(len(candidates), 1),
        text=f"{len(candidates) - len(remaining)} / {len(candidates)} labeled",
    )
    if action_col.button("Skip first"):
        if remaining:
            remaining.pop(0)
            st.rerun()

    if not remaining:
        st.success("All prompts labeled. Close this tab.")
        return

    row = remaining[0]
    prompt_id = row.get("prompt_id", "(missing)")
    st.subheader(f"prompt {prompt_id}")
    st.markdown(f"> {row.get('prompt', '')}")

    cands = row.get("candidates") or []
    if len(cands) < 2:
        st.error("This row has fewer than 2 candidates; cannot form a pair. Skip with the button above.")
        return

    cols = st.columns(len(cands))
    selected: dict[str, str] = {}
    for i, c in enumerate(cands):
        with cols[i]:
            st.markdown(f"**candidate {c.get('id', i)}**")
            st.code(c.get("text", ""), language="markdown", wrap_lines=True)
            if st.button(f"chosen ✓  ({c.get('id', i)})", key=f"chosen-{i}"):
                selected["chosen"] = c.get("text", "")
                selected["chosen_id"] = str(c.get("id", i))

    st.divider()
    rejected_id = st.selectbox(
        "Which candidate is the worst (rejected)?",
        options=[str(c.get("id", i)) for i, c in enumerate(cands)],
    )
    if st.button("Save pair", type="primary", disabled="chosen" not in selected):
        rejected_text = next(
            (c.get("text", "") for c in cands if str(c.get("id", "")) == rejected_id),
            "",
        )
        if rejected_text == selected.get("chosen"):
            st.error("Chosen and rejected can't be the same candidate.")
            return
        append_label(
            args.out,
            {
                "prompt_id": prompt_id,
                "prompt": row.get("prompt", ""),
                "chosen": selected["chosen"],
                "rejected": rejected_text,
                "ts": datetime.now(timezone.utc).isoformat(timespec="seconds"),
            },
        )
        st.success(f"Saved pair for {prompt_id}")
        st.rerun()


if __name__ == "__main__":
    main()
