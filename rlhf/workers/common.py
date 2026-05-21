"""Shared worker plumbing: event emitter, config loader, seeding.

Workers are invoked by the Rust CLI as:
    python -m rlhf.workers.<task> --run-id <ulid> --config <yaml> --artifact-dir <dir>

The Rust CLI tails <artifact-dir>/events.jsonl into the SQLite events + metrics
tables. Workers MUST NOT touch SQLite themselves.

Event schema (one JSON object per line in events.jsonl):
    {"ts": ISO-8601, "kind": "start"|"step"|"metric"|"artifact"|"log"|"end", ...}

Metric events should also carry:
    {"kind": "metric", "name": str, "value": float, "step": int|null}
"""
from __future__ import annotations

import argparse
import json
import os
import random
import sys
import time
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

try:
    import yaml  # PyYAML — required for config loading
except ImportError as e:
    print(
        "[rlhf.workers.common] PyYAML missing. Install with: pip install pyyaml",
        file=sys.stderr,
    )
    raise


def iso_now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


@dataclass
class WorkerArgs:
    run_id: str
    config_path: Path
    artifact_dir: Path

    @classmethod
    def parse(cls, argv: list[str] | None = None) -> "WorkerArgs":
        p = argparse.ArgumentParser()
        p.add_argument("--run-id", required=True)
        p.add_argument("--config", required=True, type=Path)
        p.add_argument("--artifact-dir", required=True, type=Path)
        a = p.parse_args(argv)
        return cls(run_id=a.run_id, config_path=a.config, artifact_dir=a.artifact_dir)


class EventEmitter:
    """Line-buffered JSONL writer to <artifact_dir>/events.jsonl.

    Safe to use across multiple workers in the same dir (append mode + line buffering),
    but the Rust CLI assumes one writer per run.

    The first positional argument is the *event kind* (start/step/metric/artifact/log/end);
    payload keys must not collide with the reserved fields `ts` or `kind`.
    """

    _RESERVED = {"ts", "kind"}

    def __init__(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        # Line-buffered so the Rust tailer sees events promptly.
        self._fh = open(path, "a", buffering=1, encoding="utf-8")

    def emit(self, _event_kind: str, /, **payload: Any) -> None:
        clash = self._RESERVED & payload.keys()
        if clash:
            raise ValueError(
                f"payload keys {sorted(clash)} are reserved; rename in caller"
            )
        row = {"ts": iso_now(), "kind": _event_kind, **payload}
        self._fh.write(json.dumps(row, ensure_ascii=False) + "\n")

    def metric(self, name: str, value: float, step: int | None = None) -> None:
        self.emit("metric", name=name, value=float(value), step=step)

    def artifact(self, name: str, path: str | os.PathLike, **extra: Any) -> None:
        self.emit("artifact", name=name, path=str(path), **extra)

    def log(self, message: str, level: str = "info") -> None:
        self.emit("log", level=level, message=message)

    def failure(
        self,
        prompt: str,
        output: str,
        reason: str,
        **meta: Any,
    ) -> None:
        """Record a model-output failure for later inspection via
        ``rlhf experiment failures <run_id>``. ``meta`` accepts any extra
        JSON-able fields (e.g. category, expected, model_id)."""
        self.emit(
            "failure",
            prompt=prompt,
            output=output,
            reason=reason,
            **meta,
        )

    def close(self) -> None:
        try:
            self._fh.flush()
            self._fh.close()
        except Exception:
            pass

    def __enter__(self) -> "EventEmitter":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()


def load_config(path: Path) -> dict[str, Any]:
    with open(path, "r", encoding="utf-8") as f:
        cfg = yaml.safe_load(f) or {}
    if not isinstance(cfg, dict):
        raise ValueError(f"{path} did not parse to a dict")
    return cfg


def seed_all(seed: int) -> None:
    random.seed(seed)
    os.environ["PYTHONHASHSEED"] = str(seed)
    try:
        import numpy as np  # optional
        np.random.seed(seed)
    except ImportError:
        pass
    try:
        import torch  # optional
        torch.manual_seed(seed)
    except ImportError:
        pass


@contextmanager
def worker_lifecycle(args: WorkerArgs, kind: str):
    """Open the event emitter, emit start/end, surface failures.

    Usage:
        args = WorkerArgs.parse()
        with worker_lifecycle(args, kind="eval") as em:
            ...
    """
    events_path = args.artifact_dir / "events.jsonl"
    em = EventEmitter(events_path)
    t0 = time.time()
    em.emit("start", run_id=args.run_id, worker=kind, config=str(args.config_path))
    try:
        yield em
    except BaseException as exc:  # noqa: BLE001 — we want everything
        em.emit("end", status="failed", error=repr(exc), elapsed_s=round(time.time() - t0, 3))
        em.close()
        raise
    else:
        em.emit("end", status="done", elapsed_s=round(time.time() - t0, 3))
        em.close()


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            out.append(json.loads(line))
    return out
