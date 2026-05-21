"""Shared Postgres helpers for the rlhf scripts. Matches the style of
db/seeds/002_adaptive_history.py: dotenv + psycopg2 + `with conn:` pattern."""
from __future__ import annotations

import os
from contextlib import contextmanager
from pathlib import Path
from typing import Iterator

import psycopg2
import psycopg2.extras
from dotenv import load_dotenv

REPO_ROOT = Path(__file__).resolve().parent.parent


def _ensure_env_loaded() -> None:
    env_path = REPO_ROOT / ".env"
    if env_path.exists():
        load_dotenv(env_path)


def database_url() -> str:
    _ensure_env_loaded()
    url = os.environ.get("DATABASE_URL")
    if url:
        return url
    user = os.environ.get("POSTGRES_USER", "glacier")
    pw = os.environ.get("POSTGRES_PASSWORD", "glacier")
    host = os.environ.get("POSTGRES_HOST", "localhost")
    port = os.environ.get("POSTGRES_PORT", "5432")
    db = os.environ.get("POSTGRES_DB", "glacier")
    return f"postgres://{user}:{pw}@{host}:{port}/{db}?sslmode=disable"


@contextmanager
def connect() -> Iterator[psycopg2.extensions.connection]:
    conn = psycopg2.connect(database_url())
    try:
        yield conn
    finally:
        conn.close()
