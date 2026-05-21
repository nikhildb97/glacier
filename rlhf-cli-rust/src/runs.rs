use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use ulid::Ulid;

pub struct NewRun<'a> {
    pub kind: &'a str,
    pub config_source: &'a Path,
    pub parent_run_id: Option<&'a str>,
    pub dataset_hash: Option<&'a str>,
    pub note: Option<&'a str>,
}

pub struct Created {
    pub id: String,
    pub artifact_dir: PathBuf,
    pub config_snapshot: PathBuf,
    pub events_path: PathBuf,
}

/// Allocate a run id, snapshot the config into the run dir, insert a queued row.
pub fn create(conn: &Connection, root: &Path, new: NewRun) -> Result<Created> {
    let id = Ulid::new().to_string();
    let artifact_dir = root.join("artifacts").join("runs").join(&id);
    std::fs::create_dir_all(artifact_dir.join("checkpoints"))?;
    let config_snapshot = artifact_dir.join("config.yaml");
    std::fs::copy(new.config_source, &config_snapshot)
        .with_context(|| format!("snapshot config from {}", new.config_source.display()))?;
    let events_path = artifact_dir.join("events.jsonl");
    std::fs::File::create(&events_path)?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO runs (id, kind, status, config_path, artifact_dir, parent_run_id, dataset_hash, started_at, note)
         VALUES (?1, ?2, 'queued', ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            &id,
            new.kind,
            config_snapshot.to_string_lossy().to_string(),
            artifact_dir.to_string_lossy().to_string(),
            new.parent_run_id,
            new.dataset_hash,
            &now,
            new.note,
        ),
    )?;
    Ok(Created {
        id,
        artifact_dir,
        config_snapshot,
        events_path,
    })
}

pub fn set_status(conn: &Connection, id: &str, status: &str) -> Result<()> {
    conn.execute("UPDATE runs SET status=?1 WHERE id=?2", (status, id))?;
    Ok(())
}

pub fn finish(conn: &Connection, id: &str, exit_code: i32) -> Result<()> {
    let status = if exit_code == 0 { "done" } else { "failed" };
    let ended = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE runs SET status=?1, ended_at=?2, exit_code=?3 WHERE id=?4",
        (status, &ended, exit_code, id),
    )?;
    Ok(())
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct EnqueueSpec {
    pub kind: String,
    pub module: String,
    pub config_snapshot: String,
    pub artifact_dir: String,
    pub events_path: String,
    pub parent_run_id: Option<String>,
    pub extra_args: Vec<String>,
}

/// Insert a jobs row that links the run to a lane and stores the worker spec.
pub fn enqueue(
    conn: &Connection,
    run_id: &str,
    lane: &str,
    spec: &EnqueueSpec,
    max_retries: u32,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let spec_json = serde_json::to_string(spec)?;
    conn.execute(
        "INSERT INTO jobs (id, lane, pid, last_heartbeat, cancel_requested, max_retries, retries_used)
         VALUES (?1, ?2, NULL, NULL, 0, ?3, 0)
         ON CONFLICT(id) DO UPDATE SET lane=excluded.lane, max_retries=excluded.max_retries",
        (run_id, lane, max_retries as i64),
    )?;
    // Stash the worker spec in the run note so the worker daemon can spawn it.
    conn.execute(
        "UPDATE runs SET status='queued', note=COALESCE(note, '') || ?1 WHERE id=?2",
        (format!("\nSPEC: {spec_json}\n@{now}"), run_id),
    )?;
    Ok(())
}

/// Create a fresh run that inherits a failed parent's worker spec, link it as
/// parent_run_id=<parent>, and enqueue it on the parent's lane with retries_used
/// = parent.retries_used + 1.
pub fn enqueue_retry(
    conn: &Connection,
    root: &Path,
    parent_id: &str,
    note_prefix: &str,
) -> Result<String> {
    let (parent_lane, max_retries, retries_used): (String, i64, i64) = conn.query_row(
        "SELECT lane, max_retries, retries_used FROM jobs WHERE id=?1",
        [parent_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let parent_kind: String = conn.query_row(
        "SELECT kind FROM runs WHERE id=?1",
        [parent_id],
        |r| r.get(0),
    )?;
    let mut spec = read_enqueue_spec(conn, parent_id)?;
    // The original config snapshot lives inside the parent's artifact dir; we
    // need to snapshot it again for the new run so paths are self-contained.
    let parent_config = std::path::PathBuf::from(&spec.config_snapshot);
    let new = create(
        conn,
        root,
        NewRun {
            kind: &parent_kind,
            config_source: &parent_config,
            parent_run_id: Some(parent_id),
            dataset_hash: None,
            note: Some(&format!("{note_prefix} {parent_id}")),
        },
    )?;
    // Re-target the spec at the new run dir.
    spec.config_snapshot = new.config_snapshot.to_string_lossy().to_string();
    spec.artifact_dir = new.artifact_dir.to_string_lossy().to_string();
    spec.events_path = new.events_path.to_string_lossy().to_string();
    spec.parent_run_id = Some(parent_id.to_string());

    let spec_json = serde_json::to_string(&spec)?;
    conn.execute(
        "INSERT INTO jobs (id, lane, pid, last_heartbeat, cancel_requested, max_retries, retries_used)
         VALUES (?1, ?2, NULL, NULL, 0, ?3, ?4)",
        (
            &new.id,
            &parent_lane,
            max_retries,
            retries_used + 1,
        ),
    )?;
    let stamp = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE runs SET note=COALESCE(note, '') || ?1 WHERE id=?2",
        (format!("\nSPEC: {spec_json}\n@{stamp}"), &new.id),
    )?;
    Ok(new.id)
}

/// Pull the most recent embedded SPEC: line from a run's note.
pub fn read_enqueue_spec(conn: &Connection, run_id: &str) -> Result<EnqueueSpec> {
    let note: String = conn.query_row(
        "SELECT COALESCE(note, '') FROM runs WHERE id=?1",
        [run_id],
        |r| r.get(0),
    )?;
    let line = note
        .lines()
        .rev()
        .find(|l| l.starts_with("SPEC: "))
        .ok_or_else(|| anyhow::anyhow!("no SPEC: line on run {run_id}"))?;
    let json = &line["SPEC: ".len()..];
    let spec: EnqueueSpec = serde_json::from_str(json)?;
    Ok(spec)
}
