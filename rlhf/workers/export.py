"""Export labels into SFT (chat-template) + DPO (pairwise) JSONL.

Reads labels from either a JSONL path (config: `labels_jsonl`) or from the SQLite
labels table (config: `source: db`, default). Workers don't write to SQLite, but
read-only queries are fine.

Writes:
    <artifact_dir>/sft.jsonl   — {"messages": [{"role": "user", ...}, {"role": "assistant", ...}]}
    <artifact_dir>/dpo.jsonl   — {"prompt": ..., "chosen": ..., "rejected": ...}

Config keys (see configs/experiments/export-v1.yaml):
    source:        "db" (default) | "jsonl"
    labels_jsonl:  path, required when source: jsonl
    db_path:       path to state/glacier.db (default state/glacier.db)
    where:         optional SQL fragment appended to the labels query (no semicolons)
    limit:         optional int
    sft_filename:  default "sft.jsonl"
    dpo_filename:  default "dpo.jsonl"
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
        "SELECT prompt_id, prompt, chosen_text, rejected_text "
        f"FROM labels{where_sql} ORDER BY created_at ASC{limit_sql}"
    )
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    try:
        cur = conn.execute(sql)
        for prompt_id, prompt, chosen, rejected in cur:
            yield {
                "prompt_id": prompt_id,
                "prompt": prompt,
                "chosen": chosen,
                "rejected": rejected,
            }
    finally:
        conn.close()


def _from_jsonl(path: Path) -> Iterable[dict[str, Any]]:
    for row in read_jsonl(path):
        if not row.get("chosen") or not row.get("rejected"):
            continue
        yield row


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

        if not rows:
            em.log("no labels found — emitting empty files", level="warn")

        sft_path = args.artifact_dir / cfg.get("sft_filename", "sft.jsonl")
        dpo_path = args.artifact_dir / cfg.get("dpo_filename", "dpo.jsonl")
        with open(sft_path, "w", encoding="utf-8") as fsft, open(dpo_path, "w", encoding="utf-8") as fdpo:
            for r in rows:
                prompt = r["prompt"]
                chosen = r["chosen"]
                rejected = r["rejected"]
                fsft.write(json.dumps({"messages": [
                    {"role": "user", "content": prompt},
                    {"role": "assistant", "content": chosen},
                ]}, ensure_ascii=False) + "\n")
                fdpo.write(json.dumps({
                    "prompt": prompt,
                    "chosen": chosen,
                    "rejected": rejected,
                }, ensure_ascii=False) + "\n")

        em.metric("labels_exported", float(len(rows)))
        em.artifact("sft_jsonl", sft_path, format="jsonl", row_count=len(rows))
        em.artifact("dpo_jsonl", dpo_path, format="jsonl", row_count=len(rows))
        em.log(f"wrote {len(rows)} rows to {sft_path.name} and {dpo_path.name}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
