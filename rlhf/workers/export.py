"""Export labels into SFT (chat-template), DPO (pairwise), and eval JSONL.

Reads labels from either a JSONL path (config: `labels_jsonl`) or from the SQLite
labels table (config: `source: db`, default). Workers don't write to SQLite, but
read-only queries are fine.

Writes (into <artifact_dir>):
    sft.jsonl   — {"messages": [{"role": "user", ...}, {"role": "assistant", ...}]}
                  rows where usage='training'.
                  Assistant content = ideal_response if set, else chosen.
    dpo.jsonl   — {"prompt": ..., "chosen": ..., "rejected": ...}
                  rows where usage='training' AND chosen + rejected non-empty.
    eval.jsonl  — {"prompt_id": ..., "prompt": ..., "ideal": ...}
                  rows where usage='eval'. ideal = ideal_response if set, else chosen.

Config keys (see configs/experiments/export-v1.yaml):
    source:        "db" (default) | "jsonl"
    labels_jsonl:  path, required when source: jsonl
    db_path:       path to state/glacier.db (default state/glacier.db)
    where:         optional SQL fragment appended to the labels query (no semicolons)
    limit:         optional int
    sft_filename:  default "sft.jsonl"
    dpo_filename:  default "dpo.jsonl"
    eval_filename: default "eval.jsonl"
"""
from __future__ import annotations

import json
import sqlite3
import sys
from pathlib import Path
from typing import Any, Iterable

from rlhf.workers.common import (
    WorkerArgs,
    load_config,
    read_jsonl,
    worker_lifecycle,
)


def _from_db(db_path: Path, where: str | None, limit: int | None) -> Iterable[dict[str, Any]]:
    if not db_path.exists():
        raise FileNotFoundError(f"sqlite db not found at {db_path}")
    where_sql = f" WHERE {where}" if where else ""
    limit_sql = f" LIMIT {int(limit)}" if limit else ""
    sql = (
        "SELECT prompt_id, prompt, chosen_text, rejected_text, "
        "       COALESCE(ideal_response, '') AS ideal, "
        "       COALESCE(usage, 'training') AS usage, "
        "       COALESCE(category, '') AS category "
        f"FROM labels{where_sql} ORDER BY created_at ASC{limit_sql}"
    )
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    try:
        cur = conn.execute(sql)
        for prompt_id, prompt, chosen, rejected, ideal, usage, category in cur:
            yield {
                "prompt_id": prompt_id,
                "prompt": prompt,
                "chosen": chosen,
                "rejected": rejected,
                "ideal_response": ideal or None,
                "usage": usage,
                "category": category,
            }
    finally:
        conn.close()


def _from_jsonl(path: Path) -> Iterable[dict[str, Any]]:
    for row in read_jsonl(path):
        usage = row.get("usage", "training")
        if usage == "skip":
            continue
        yield {
            "prompt_id": row.get("prompt_id", ""),
            "prompt": row.get("prompt", ""),
            "chosen": row.get("chosen", ""),
            "rejected": row.get("rejected", ""),
            "ideal_response": row.get("ideal_response"),
            "usage": usage,
            "category": row.get("category", ""),
        }


def _sft_target(row: dict[str, Any]) -> str:
    """Prefer the reviewer's ideal_response over chosen for SFT output."""
    ideal = row.get("ideal_response")
    if isinstance(ideal, str) and ideal.strip():
        return ideal
    return row.get("chosen", "")


def main() -> int:
    args = WorkerArgs.parse()
    cfg = load_config(args.config_path)

    with worker_lifecycle(args, kind="export") as em:
        em.log(f"config={cfg}")

        source = cfg.get("source", "db")
        if source == "db":
            db_path = Path(cfg.get("db_path", "state/glacier.db"))
            if not db_path.is_absolute():
                db_path = Path.cwd() / db_path
            em.log(f"reading labels from sqlite: {db_path}")
            rows = list(_from_db(db_path, cfg.get("where"), cfg.get("limit")))
        elif source == "jsonl":
            jsonl = Path(cfg["labels_jsonl"])
            if not jsonl.is_absolute():
                jsonl = Path.cwd() / jsonl
            em.log(f"reading labels from jsonl: {jsonl}")
            rows = list(_from_jsonl(jsonl))
        else:
            raise ValueError(f"unknown source: {source!r}; use 'db' or 'jsonl'")

        # Drop skip rows defensively in case the DB query didn't filter them.
        rows = [r for r in rows if r.get("usage") != "skip"]

        if not rows:
            em.log("no usable labels found — emitting empty files", level="warn")

        sft_path = args.artifact_dir / cfg.get("sft_filename", "sft.jsonl")
        dpo_path = args.artifact_dir / cfg.get("dpo_filename", "dpo.jsonl")
        eval_path = args.artifact_dir / cfg.get("eval_filename", "eval.jsonl")

        n_sft = 0
        n_dpo = 0
        n_eval = 0
        with (
            open(sft_path, "w", encoding="utf-8") as fsft,
            open(dpo_path, "w", encoding="utf-8") as fdpo,
            open(eval_path, "w", encoding="utf-8") as fev,
        ):
            for r in rows:
                prompt = r["prompt"]
                usage = r["usage"]
                if usage == "training":
                    assistant = _sft_target(r)
                    if assistant:
                        fsft.write(
                            json.dumps(
                                {
                                    "messages": [
                                        {"role": "user", "content": prompt},
                                        {"role": "assistant", "content": assistant},
                                    ]
                                },
                                ensure_ascii=False,
                            )
                            + "\n"
                        )
                        n_sft += 1
                    if r["chosen"] and r["rejected"]:
                        fdpo.write(
                            json.dumps(
                                {
                                    "prompt": prompt,
                                    "chosen": r["chosen"],
                                    "rejected": r["rejected"],
                                },
                                ensure_ascii=False,
                            )
                            + "\n"
                        )
                        n_dpo += 1
                elif usage == "eval":
                    ideal = _sft_target(r)
                    if ideal:
                        fev.write(
                            json.dumps(
                                {
                                    "prompt_id": r["prompt_id"],
                                    "prompt": prompt,
                                    "ideal": ideal,
                                    "category": r.get("category", ""),
                                },
                                ensure_ascii=False,
                            )
                            + "\n"
                        )
                        n_eval += 1

        em.metric("labels_seen", float(len(rows)))
        em.metric("sft_rows", float(n_sft))
        em.metric("dpo_rows", float(n_dpo))
        em.metric("eval_rows", float(n_eval))
        em.artifact("sft_jsonl", sft_path, format="jsonl", row_count=n_sft)
        em.artifact("dpo_jsonl", dpo_path, format="jsonl", row_count=n_dpo)
        em.artifact("eval_jsonl", eval_path, format="jsonl", row_count=n_eval)
        em.log(f"wrote sft={n_sft} dpo={n_dpo} eval={n_eval}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
