use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

pub const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS runs (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,            -- sft|dpo|reward|eval|generate
    status          TEXT NOT NULL,            -- queued|running|done|failed|cancelled
    config_path     TEXT NOT NULL,            -- snapshotted config inside the run dir
    artifact_dir    TEXT NOT NULL,            -- artifacts/runs/<id>
    parent_run_id   TEXT,
    dataset_hash    TEXT,
    started_at      TEXT NOT NULL,
    ended_at        TEXT,
    exit_code       INTEGER,
    note            TEXT,
    FOREIGN KEY (parent_run_id) REFERENCES runs(id)
);
CREATE INDEX IF NOT EXISTS runs_status_idx ON runs(status);
CREATE INDEX IF NOT EXISTS runs_kind_idx ON runs(kind);
CREATE INDEX IF NOT EXISTS runs_started_idx ON runs(started_at DESC);

CREATE TABLE IF NOT EXISTS jobs (
    id              TEXT PRIMARY KEY,         -- same id as runs.id
    lane            TEXT NOT NULL DEFAULT 'default',
    pid             INTEGER,
    last_heartbeat  TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (id) REFERENCES runs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id          TEXT NOT NULL,
    ts              TEXT NOT NULL,
    kind            TEXT NOT NULL,            -- start|step|metric|artifact|log|end
    payload         TEXT NOT NULL,            -- raw JSON
    FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS events_run_idx ON events(run_id, id);

CREATE TABLE IF NOT EXISTS metrics (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id          TEXT NOT NULL,
    ts              TEXT NOT NULL,
    step            INTEGER,
    name            TEXT NOT NULL,
    value           REAL NOT NULL,
    FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS metrics_run_name_idx ON metrics(run_id, name);

CREATE TABLE IF NOT EXISTS datasets (
    name            TEXT NOT NULL,
    version         TEXT NOT NULL,
    path            TEXT NOT NULL,
    sha256          TEXT NOT NULL,
    row_count       INTEGER NOT NULL,
    schema          TEXT,                     -- free-form: 'prompt-response' | 'pairwise' | 'eval'
    registered_at   TEXT NOT NULL,
    PRIMARY KEY (name, version)
);

CREATE TABLE IF NOT EXISTS models (
    tag             TEXT PRIMARY KEY,
    run_id          TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    note            TEXT,
    FOREIGN KEY (run_id) REFERENCES runs(id)
);
"#;

pub fn open(db_path: &Path) -> Result<Connection> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(db_path)?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}
