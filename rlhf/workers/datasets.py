"""Read-only dataset resolver for Python workers.

Workers cannot write to SQLite (that's the Rust CLI's job), but they may read
to resolve a logical `name[@version]` into a path and to verify the hash hasn't
drifted under them since registration.

Usage in a worker:

    from rlhf.workers.datasets import open_dataset, lookup
    rows = open_dataset("v2-sft", version="v1")        # list[dict] of JSONL rows
    info = lookup("cs-prompts-train")                  # latest version metadata
    print(info.path, info.sha256, info.row_count)

Both functions accept `name@version` shorthand:
    open_dataset("v2-sft@v1")
"""
from __future__ import annotations

import hashlib
import json
import sqlite3
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class DatasetInfo:
    name: str
    version: str
    path: Path
    sha256: str
    row_count: int
    schema: str
    schema_version: str
    split: str | None
    parent: tuple[str, str] | None
    source: str | None
    notes: str | None


def _split_spec(spec: str, version: str | None) -> tuple[str, str | None]:
    if "@" in spec:
        name, ver = spec.split("@", 1)
        return name, ver
    return spec, version


def _db_path() -> Path:
    """Best-effort: look for state/glacier.db in CWD or one parent up."""
    candidates = [Path.cwd() / "state/glacier.db", Path.cwd().parent / "state/glacier.db"]
    for p in candidates:
        if p.exists():
            return p
    raise FileNotFoundError(
        "could not find state/glacier.db; run from the repo root or set GLACIER_ROOT"
    )


def lookup(name_or_spec: str, version: str | None = None, db_path: Path | None = None) -> DatasetInfo:
    name, ver = _split_spec(name_or_spec, version)
    db = db_path or _db_path()
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        if ver is None:
            row = conn.execute(
                "SELECT name, version, path, sha256, row_count, schema, "
                "       COALESCE(schema_version, '1.0'), split, parent_name, parent_version, source, notes "
                "FROM datasets WHERE name=? ORDER BY registered_at DESC LIMIT 1",
                (name,),
            ).fetchone()
        else:
            row = conn.execute(
                "SELECT name, version, path, sha256, row_count, schema, "
                "       COALESCE(schema_version, '1.0'), split, parent_name, parent_version, source, notes "
                "FROM datasets WHERE name=? AND version=?",
                (name, ver),
            ).fetchone()
    finally:
        conn.close()
    if not row:
        raise KeyError(f"dataset not found: {name}@{ver or '<latest>'}")
    parent = (row[8], row[9]) if row[8] and row[9] else None
    return DatasetInfo(
        name=row[0],
        version=row[1],
        path=Path(row[2]),
        sha256=row[3],
        row_count=int(row[4]),
        schema=row[5],
        schema_version=row[6],
        split=row[7],
        parent=parent,
        source=row[10],
        notes=row[11],
    )


def _hash_file(p: Path) -> str:
    h = hashlib.sha256()
    with open(p, "rb") as f:
        # Match the Rust ingest convention: hash line-by-line with a trailing newline
        # so the digests align byte-for-byte.
        for line in f:
            h.update(line.rstrip(b"\n") if line.endswith(b"\n") else line)
            h.update(b"\n")
    return h.hexdigest()


def open_dataset(
    name_or_spec: str,
    version: str | None = None,
    *,
    verify_hash: bool = False,
    db_path: Path | None = None,
) -> list[dict]:
    """Resolve a registered dataset and return its rows as a list of dicts.

    Set verify_hash=True to recompute the SHA256 and raise if the file has
    drifted from what was registered.
    """
    info = lookup(name_or_spec, version, db_path=db_path)
    if not info.path.exists():
        raise FileNotFoundError(f"registered path missing: {info.path}")
    if verify_hash:
        observed = _hash_file(info.path)
        if observed != info.sha256:
            raise RuntimeError(
                f"hash mismatch for {info.name}@{info.version}: "
                f"registered={info.sha256[:12]}  observed={observed[:12]}"
            )
    rows: list[dict] = []
    with open(info.path, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            rows.append(json.loads(line))
    return rows
