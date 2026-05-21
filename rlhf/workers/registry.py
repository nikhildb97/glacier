"""Python-side model registry helper.

The Rust CLI is the only writer to SQLite, so this module shells out instead of
talking to the DB directly. Training scripts call ``register_model(run_id, tag)``
right after they finish saving the adapter, and the Rust CLI does the actual
upsert into the ``models`` table + creates the symlink.

Usage from inside a worker:

    from rlhf.workers.registry import register_model
    register_model(args.run_id, tag="sft-v1", note="first usable adapter")

The CLI binary is resolved in this order:
    1. $RLHF_CLI environment variable, if set
    2. ./target/debug/rlhf (relative to CWD or repo root)
    3. ./target/release/rlhf
    4. whichever `rlhf` is on PATH
"""
from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path
from typing import Iterable


def _resolve_cli() -> str:
    if env := os.environ.get("RLHF_CLI"):
        if Path(env).is_file():
            return env
    for candidate in ("target/debug/rlhf", "target/release/rlhf"):
        p = Path.cwd() / candidate
        if p.is_file():
            return str(p)
    on_path = shutil.which("rlhf")
    if on_path:
        return on_path
    raise FileNotFoundError(
        "could not locate the rlhf CLI binary. Set $RLHF_CLI or run from the repo root after `cargo build -p rlhf-cli-rust`."
    )


def _run(args: Iterable[str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [_resolve_cli(), *args],
        capture_output=True,
        text=True,
        check=False,
    )


def register_model(run_id: str, tag: str, *, note: str | None = None) -> None:
    """Tag a completed training run as a named model.

    Raises RuntimeError if the CLI returns non-zero — failures should not be
    swallowed because the run dir still exists and re-running is cheap.
    """
    args = ["model", "tag", run_id, tag]
    if note:
        args += ["--note", note]
    result = _run(args)
    if result.returncode != 0:
        raise RuntimeError(
            f"rlhf model tag failed ({result.returncode}):\n{result.stderr or result.stdout}"
        )


def approve_model(tag: str, *, by: str | None = None, note: str | None = None) -> None:
    """Mark a tagged model as approved-for-deployment."""
    args = ["model", "approve", tag]
    if by:
        args += ["--by", by]
    if note:
        args += ["--note", note]
    result = _run(args)
    if result.returncode != 0:
        raise RuntimeError(
            f"rlhf model approve failed ({result.returncode}):\n{result.stderr or result.stdout}"
        )


def deploy_model(tag: str) -> None:
    """Promote an approved tag to active (`artifacts/models/active` → this tag)."""
    result = _run(["model", "deploy", tag])
    if result.returncode != 0:
        raise RuntimeError(
            f"rlhf model deploy failed ({result.returncode}):\n{result.stderr or result.stdout}"
        )
