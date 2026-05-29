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

CREATE TABLE IF NOT EXISTS responses (
    id              TEXT PRIMARY KEY,        -- ULID
    prompt_id       TEXT NOT NULL,
    prompt          TEXT NOT NULL,
    candidate_id    TEXT NOT NULL,           -- original candidate id within the source JSONL row
    text            TEXT NOT NULL,
    model_id        TEXT,                    -- e.g. "qwen2.5-1.5b-instruct@base", nullable
    source_path     TEXT,                    -- file we imported it from
    source_run_id   TEXT,                    -- generate run that produced it, if known
    created_at      TEXT NOT NULL,
    FOREIGN KEY (source_run_id) REFERENCES runs(id)
);
CREATE INDEX IF NOT EXISTS responses_prompt_idx ON responses(prompt_id);
CREATE UNIQUE INDEX IF NOT EXISTS responses_pcid_idx
    ON responses(prompt_id, candidate_id, COALESCE(model_id, ''));

CREATE TABLE IF NOT EXISTS hyperparams (
    run_id          TEXT NOT NULL,
    key             TEXT NOT NULL,            -- dot-notation for nested keys, e.g. "lora.r"
    value           TEXT NOT NULL,            -- stringified leaf value; cast at read time
    PRIMARY KEY (run_id, key),
    FOREIGN KEY (run_id) REFERENCES runs(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS hyperparams_run_idx ON hyperparams(run_id);
CREATE INDEX IF NOT EXISTS hyperparams_key_idx ON hyperparams(key);

CREATE TABLE IF NOT EXISTS labels (
    id                   TEXT PRIMARY KEY,   -- ULID
    prompt_id            TEXT NOT NULL,
    prompt               TEXT NOT NULL,
    chosen_text          TEXT NOT NULL,
    rejected_text        TEXT NOT NULL,
    chosen_response_id   TEXT,               -- resolved by (prompt_id, text), nullable
    rejected_response_id TEXT,
    labeler              TEXT NOT NULL DEFAULT 'human',
    source_path          TEXT,               -- file we imported it from
    created_at           TEXT NOT NULL,
    FOREIGN KEY (chosen_response_id)   REFERENCES responses(id),
    FOREIGN KEY (rejected_response_id) REFERENCES responses(id)
);
CREATE INDEX IF NOT EXISTS labels_prompt_idx ON labels(prompt_id);
"#;

/// Glacier video-routing schema: prompts, mock_runs, feedback, model_priors, recommendations.
/// Lives alongside the existing RLHF training schema in the same `state/glacier.db`.
/// Applied unconditionally; all blocks are `CREATE TABLE IF NOT EXISTS` so re-runs are no-ops.
pub const SCHEMA_GLACIER: &str = r#"
CREATE TABLE IF NOT EXISTS prompts (
    id              TEXT PRIMARY KEY,           -- sha256 of trimmed prompt text
    prompt          TEXT NOT NULL,
    use_case        TEXT,
    features        TEXT,                       -- json blob of extracted features
    source          TEXT,                       -- import source path / tag
    imported_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mock_runs (
    run_id          TEXT PRIMARY KEY,           -- ULID
    prompt_id       TEXT NOT NULL,
    model_id        TEXT NOT NULL,
    mock_video_url  TEXT,
    cost            REAL,
    latency_ms      REAL,
    quality         REAL,
    reliability_ok  INTEGER NOT NULL,
    reward          REAL,
    created_at      TEXT NOT NULL,
    UNIQUE(prompt_id, model_id),
    FOREIGN KEY (prompt_id) REFERENCES prompts(id)
);
CREATE INDEX IF NOT EXISTS mock_runs_prompt_idx ON mock_runs(prompt_id);
CREATE INDEX IF NOT EXISTS mock_runs_model_idx ON mock_runs(model_id);

CREATE TABLE IF NOT EXISTS feedback (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id          TEXT NOT NULL,
    rlhf_comment    TEXT,
    rlhf_score      REAL,
    rating          INTEGER,
    source          TEXT,                       -- e.g. 'fixture', 'cli', 'web'
    created_at      TEXT NOT NULL,
    UNIQUE(run_id, source),
    FOREIGN KEY (run_id) REFERENCES mock_runs(run_id)
);
CREATE INDEX IF NOT EXISTS feedback_run_idx ON feedback(run_id);

CREATE TABLE IF NOT EXISTS model_priors (
    model_id              TEXT NOT NULL,
    use_case              TEXT NOT NULL,         -- '__base__' for bootstrap seed rows
    avg_reward            REAL,
    count                 INTEGER NOT NULL DEFAULT 0,
    variance              REAL,
    recent_window_mean    REAL,
    baseline_window_mean  REAL,
    drift_score           REAL,
    base_cost             REAL,
    base_latency_ms       REAL,
    base_quality          REAL,
    base_reliability      REAL,
    name                  TEXT,
    updated_at            TEXT,
    PRIMARY KEY (model_id, use_case)
);

CREATE TABLE IF NOT EXISTS recommendations (
    rec_id              TEXT PRIMARY KEY,         -- ULID
    prompt              TEXT NOT NULL,
    use_case            TEXT,
    chosen_model_id     TEXT NOT NULL,
    fallback_model_id   TEXT,
    confidence          REAL,
    explanation         TEXT,
    created_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS recommendations_created_idx ON recommendations(created_at DESC);
"#;

/// Bootstrap rows for `model_priors` covering the 5 video models. Values copied from
/// `db/seeds/001_seed.sql::INSERT INTO model_registry`. `use_case='__base__'` marks these
/// as catalog defaults; per-use-case rows are written by `update-routing-stats` once feedback
/// arrives. `INSERT OR IGNORE` keeps re-init idempotent.
const SEED_GLACIER_MODEL_PRIORS: &str = r#"
INSERT OR IGNORE INTO model_priors
    (model_id, use_case, base_cost, base_latency_ms, base_quality, base_reliability, name, count)
VALUES
    ('fal_kling_video',     '__base__', 72.0,  90000.0,  8.7, 0.94, 'Kling Video 1',      0),
    ('replicate_veo_lite',  '__base__', 98.0,  125000.0, 9.1, 0.90, 'Veo Lite',           0),
    ('runpod_wan_budget',   '__base__', 41.0,  165000.0, 7.4, 0.86, 'Wan Worker Budget',  0),
    ('fal_fast_reel',       '__base__', 79.0,  60000.0,  8.0, 0.88, 'Fast Reel Gen',      0),
    ('replicate_animatrix', '__base__', 65.0,  110000.0, 8.3, 0.82, 'Animatrix Stylized', 0);
"#;

pub fn open(db_path: &Path) -> Result<Connection> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(db_path)?;
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(SCHEMA_GLACIER)?;
    conn.execute_batch(SEED_GLACIER_MODEL_PRIORS)?;
    apply_migrations(&conn)?;
    Ok(conn)
}

/// Idempotent post-schema migrations. Each step inspects the live table layout
/// before mutating, so applying twice is safe.
fn apply_migrations(conn: &Connection) -> Result<()> {
    let add_if_missing = |table: &str, column: &str, ddl: &str| -> Result<()> {
        let cols = list_columns(conn, table)?;
        if !cols.iter().any(|c| c == column) {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"), [])?;
        }
        Ok(())
    };
    // labels: reviewer-facing extensions added in v0.2.
    add_if_missing("labels", "reason", "reason TEXT")?;
    add_if_missing("labels", "category", "category TEXT")?;
    add_if_missing("labels", "ideal_response", "ideal_response TEXT")?;
    add_if_missing("labels", "usage", "usage TEXT NOT NULL DEFAULT 'training'")?;
    // datasets: lineage + reviewer notes added in v0.3.
    add_if_missing("datasets", "source", "source TEXT")?;
    add_if_missing("datasets", "notes", "notes TEXT")?;
    add_if_missing("datasets", "parent_name", "parent_name TEXT")?;
    add_if_missing("datasets", "parent_version", "parent_version TEXT")?;
    add_if_missing(
        "datasets",
        "schema_version",
        "schema_version TEXT NOT NULL DEFAULT '1.0'",
    )?;
    add_if_missing("datasets", "split", "split TEXT")?;
    // jobs: retry budget added in v0.4.
    add_if_missing(
        "jobs",
        "max_retries",
        "max_retries INTEGER NOT NULL DEFAULT 0",
    )?;
    add_if_missing(
        "jobs",
        "retries_used",
        "retries_used INTEGER NOT NULL DEFAULT 0",
    )?;
    // runs: experiment provenance added in v0.5.
    add_if_missing("runs", "git_commit", "git_commit TEXT")?;
    // models: registry workflow added in v0.6.
    add_if_missing("models", "model_type", "model_type TEXT")?;
    add_if_missing("models", "adapter_path", "adapter_path TEXT")?;
    add_if_missing("models", "merged_path", "merged_path TEXT")?;
    add_if_missing(
        "models",
        "approval_status",
        "approval_status TEXT NOT NULL DEFAULT 'unreviewed'",
    )?;
    add_if_missing(
        "models",
        "deployment_status",
        "deployment_status TEXT NOT NULL DEFAULT 'staged'",
    )?;
    add_if_missing("models", "rollback_parent", "rollback_parent TEXT")?;
    add_if_missing("models", "approved_by", "approved_by TEXT")?;
    add_if_missing("models", "approved_at", "approved_at TEXT")?;
    add_if_missing("models", "deployed_at", "deployed_at TEXT")?;
    Ok(())
}

fn list_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(cols)
}
