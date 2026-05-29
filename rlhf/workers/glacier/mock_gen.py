"""Glacier mock-run generator.

Invoked by the `glacier generate-mock-runs` Rust launcher:

    python -m rlhf.workers.glacier.mock_gen \
        --run-id <ulid> --config <yaml> --artifact-dir <dir>

Contract (per /Users/Glacier/Developer/glacier/CLAUDE.md):

- This worker opens `state/glacier.db` in **read-only** mode to enumerate
  (prompt x model) pairs. It MUST NOT INSERT/UPDATE any SQLite row.
- It emits one `mock_run` event per pair to `<artifact_dir>/events.jsonl`
  via the shared `EventEmitter` from `rlhf.workers.common`.
- The Rust launcher reads the events file after exit and is the sole writer
  to the `mock_runs` table.

Determinism contract (Step 4 of the Glacier plan):

    seed         = int.from_bytes(sha256(prompt_id + "|" + model_id).digest()[:8], "big")
    rng          = random.Random(seed)
    cost         = clamp(base_cost       * (1 + 0.10 * gauss(0,1)), [0.5x, 2.0x])
    latency_ms   = clamp(base_latency_ms * (1 + 0.20 * gauss(0,1)), [0.5x, 2.0x])
    quality      = clamp(base_quality    * (1 + 0.05 * gauss(0,1)), [0.0, 10.0])
    reliability_ok = 0 if "fail" in prompt.lower() else 1  # matches apps/worker-rust
    mock_video_url = f"mock://{model_id}/{prompt_id}.mp4"

A fresh `random.Random(seed)` is used per pair so the global RNG is never
touched and ordering of pairs cannot leak across them.

Only stdlib + sqlite3 + PyYAML are imported. No numpy / torch / transformers.
"""
from __future__ import annotations

import hashlib
import random
import sqlite3
import sys
from pathlib import Path

from rlhf.workers.common import EventEmitter, WorkerArgs, load_config


# 5 video models live in `model_priors` with use_case='__base__'. We always fan
# every selected prompt across every base model row — count is derived from
# the table, not hard-coded.
_BASE_USE_CASE = "__base__"


def _seed_for(prompt_id: str, model_id: str) -> int:
    h = hashlib.sha256(f"{prompt_id}|{model_id}".encode("utf-8")).digest()
    return int.from_bytes(h[:8], "big")


def _clamp(v: float, lo: float, hi: float) -> float:
    if v < lo:
        return lo
    if v > hi:
        return hi
    return v


def _reliability_ok(prompt_text: str) -> int:
    # Port from apps/worker-rust/src/main.rs: case-insensitive substring check.
    # CLAUDE.md notes "failsafe" also triggers — both fall out of this substring rule.
    return 0 if "fail" in (prompt_text or "").lower() else 1


def _open_ro(db_path: Path) -> sqlite3.Connection:
    # SQLite read-only URI mode. Workers MUST NOT mutate state.
    uri = f"file:{db_path}?mode=ro"
    return sqlite3.connect(uri, uri=True)


def _select_prompts(conn: sqlite3.Connection, selector: dict) -> list[tuple[str, str, str]]:
    kind = (selector or {}).get("kind", "all")
    if kind == "all":
        cur = conn.execute(
            "SELECT id, prompt, COALESCE(use_case, '__base__') FROM prompts"
        )
        return [(r[0], r[1], r[2]) for r in cur.fetchall()]
    if kind == "prompt_id":
        value = selector.get("value")
        if not value:
            raise ValueError("selector.kind=prompt_id requires selector.value")
        cur = conn.execute(
            "SELECT id, prompt, COALESCE(use_case, '__base__') FROM prompts WHERE id = ?",
            (value,),
        )
        return [(r[0], r[1], r[2]) for r in cur.fetchall()]
    raise ValueError(f"unknown selector.kind: {kind!r}")


def _select_models(conn: sqlite3.Connection) -> list[tuple[str, float, float, float, float]]:
    cur = conn.execute(
        "SELECT model_id, base_cost, base_latency_ms, base_quality, base_reliability "
        "FROM model_priors WHERE use_case = ?",
        (_BASE_USE_CASE,),
    )
    out: list[tuple[str, float, float, float, float]] = []
    for r in cur.fetchall():
        out.append((r[0], float(r[1]), float(r[2]), float(r[3]), float(r[4])))
    return out


def main() -> int:
    args = WorkerArgs.parse()
    cfg = load_config(args.config_path)
    db_path = cfg.get("db_path")
    if not db_path:
        print("[mock_gen] config missing db_path", file=sys.stderr)
        return 2
    selector = cfg.get("selector") or {"kind": "all"}

    events_path = args.artifact_dir / "events.jsonl"
    em = EventEmitter(events_path)
    try:
        em.emit(
            "start",
            run_id=args.run_id,
            worker="glacier_mock_gen",
            config=str(args.config_path),
        )
        em.log(f"db_path={db_path} selector={selector}")
        conn = _open_ro(Path(db_path))
        try:
            prompts = _select_prompts(conn, selector)
            models = _select_models(conn)
        finally:
            conn.close()

        if not models:
            raise RuntimeError(
                "no base models found in model_priors (use_case='__base__'); "
                "did `glacier init` seed run?"
            )
        em.log(f"prompts={len(prompts)} models={len(models)}")

        rows = 0
        for prompt_id, prompt_text, _use_case in prompts:
            rel_ok = _reliability_ok(prompt_text)
            for model_id, base_cost, base_lat, base_q, _base_rel in models:
                rng = random.Random(_seed_for(prompt_id, model_id))
                cost = _clamp(
                    base_cost * (1.0 + 0.10 * rng.gauss(0.0, 1.0)),
                    base_cost * 0.5,
                    base_cost * 2.0,
                )
                latency_ms = _clamp(
                    base_lat * (1.0 + 0.20 * rng.gauss(0.0, 1.0)),
                    base_lat * 0.5,
                    base_lat * 2.0,
                )
                quality = _clamp(
                    base_q * (1.0 + 0.05 * rng.gauss(0.0, 1.0)),
                    0.0,
                    10.0,
                )
                mock_url = f"mock://{model_id}/{prompt_id}.mp4"
                em.emit(
                    "mock_run",
                    prompt_id=prompt_id,
                    model_id=model_id,
                    cost=float(cost),
                    latency_ms=float(latency_ms),
                    quality=float(quality),
                    reliability_ok=int(rel_ok),
                    mock_video_url=mock_url,
                )
                rows += 1

        em.emit("end", status="ok", rows=rows)
    except BaseException as exc:  # noqa: BLE001 — record then re-raise
        em.emit("end", status="failed", error=repr(exc))
        em.close()
        raise
    em.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
