use crate::{cmd::Ctx, events as evt, runs};
use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tracing::info;

pub struct Spec<'a> {
    pub kind: &'a str,
    pub module: &'a str,
    pub config: &'a Path,
    pub python: Option<PathBuf>,
    pub parent_run_id: Option<&'a str>,
    pub dataset_hash: Option<&'a str>,
    pub note: Option<&'a str>,
    pub extra_args: Vec<String>,
}

/// Create a run + jobs row without launching. The worker daemon picks it up later.
#[allow(dead_code)]
pub fn enqueue(ctx: &Ctx, spec: Spec, lane: &str) -> Result<String> {
    enqueue_with_retries(ctx, spec, lane, 0)
}

/// Enqueue with a retry budget — the worker daemon will re-enqueue on failure
/// up to `max_retries` times.
pub fn enqueue_with_retries(ctx: &Ctx, spec: Spec, lane: &str, max_retries: u32) -> Result<String> {
    if !spec.config.exists() {
        return Err(anyhow!("config not found: {}", spec.config.display()));
    }
    let conn = ctx.db()?;
    let created = runs::create(
        &conn,
        &ctx.root,
        runs::NewRun {
            kind: spec.kind,
            config_source: spec.config,
            parent_run_id: spec.parent_run_id,
            dataset_hash: spec.dataset_hash,
            note: spec.note,
        },
    )?;
    let job_spec = runs::EnqueueSpec {
        kind: spec.kind.to_string(),
        module: spec.module.to_string(),
        config_snapshot: created.config_snapshot.to_string_lossy().to_string(),
        artifact_dir: created.artifact_dir.to_string_lossy().to_string(),
        events_path: created.events_path.to_string_lossy().to_string(),
        parent_run_id: spec.parent_run_id.map(|s| s.to_string()),
        extra_args: spec.extra_args.clone(),
    };
    runs::enqueue(&conn, &created.id, lane, &job_spec, max_retries)?;
    Ok(created.id)
}

/// Spawn one queued job (claim → spawn → tail → finalize). Used by the worker daemon.
pub fn run_one_queued(ctx: &Ctx, lane: &str, python: Option<PathBuf>) -> Result<Option<String>> {
    let mut conn = ctx.db()?;
    let now = chrono::Utc::now().to_rfc3339();
    let claimed: Option<String> = {
        let tx = conn.transaction()?;
        let id: Option<String> = tx
            .query_row(
                "SELECT j.id FROM jobs j
                 JOIN runs r ON r.id=j.id
                 WHERE r.status='queued' AND j.lane=?1
                 ORDER BY r.started_at ASC LIMIT 1",
                [lane],
                |row| row.get(0),
            )
            .ok();
        if let Some(ref id) = id {
            tx.execute("UPDATE runs SET status='running' WHERE id=?1", [id])?;
            tx.execute("UPDATE jobs SET last_heartbeat=?1 WHERE id=?2", (&now, id))?;
        }
        tx.commit()?;
        id
    };
    let Some(run_id) = claimed else {
        return Ok(None);
    };
    let spec = runs::read_enqueue_spec(&conn, &run_id)?;
    let py = resolve_python(ctx, python);
    let worker_log = std::path::PathBuf::from(&spec.artifact_dir).join("worker.log");
    let log_file = std::fs::File::create(&worker_log)?;
    let log_clone = log_file.try_clone()?;
    let mut cmd = Command::new(&py);
    cmd.arg("-m")
        .arg(&spec.module)
        .arg("--run-id")
        .arg(&run_id)
        .arg("--config")
        .arg(&spec.config_snapshot)
        .arg("--artifact-dir")
        .arg(&spec.artifact_dir);
    for a in &spec.extra_args {
        cmd.arg(a);
    }
    let mut child = cmd
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_clone))
        .spawn()
        .with_context(|| format!("spawn {}", py.display()))?;
    conn.execute(
        "UPDATE jobs SET pid=?1 WHERE id=?2",
        (child.id() as i64, &run_id),
    )?;
    let mut events_seen = 0usize;
    let events_path = std::path::PathBuf::from(&spec.events_path);
    loop {
        let cancel: i64 = conn
            .query_row(
                "SELECT cancel_requested FROM jobs WHERE id=?1",
                [&run_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if cancel == 1 {
            let _ = child.kill();
        }
        match child.try_wait()? {
            Some(status) => {
                let _ =
                    crate::events::ingest_file(&mut conn, &run_id, &events_path, &mut events_seen)?;
                let code = status.code().unwrap_or(-1);
                if cancel == 1 {
                    runs::set_status(&conn, &run_id, "cancelled")?;
                    let ended = chrono::Utc::now().to_rfc3339();
                    conn.execute(
                        "UPDATE runs SET ended_at=?1, exit_code=?2 WHERE id=?3",
                        (&ended, code, &run_id),
                    )?;
                } else {
                    runs::finish(&conn, &run_id, code)?;
                    // Auto-retry on failure if there's budget left.
                    if code != 0 {
                        let (max_retries, retries_used): (i64, i64) = conn
                            .query_row(
                                "SELECT max_retries, retries_used FROM jobs WHERE id=?1",
                                [&run_id],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .unwrap_or((0, 0));
                        if retries_used < max_retries {
                            match runs::enqueue_retry(&conn, &ctx.root, &run_id, "auto-retry of") {
                                Ok(new_id) => {
                                    println!(
                                        "[lane={lane}] auto-retry: {new_id} (attempt {}/{})",
                                        retries_used + 2,
                                        max_retries + 1,
                                    );
                                }
                                Err(e) => {
                                    println!("[lane={lane}] could not auto-retry {run_id}: {e}");
                                }
                            }
                        }
                    }
                }
                return Ok(Some(run_id));
            }
            None => {
                let _ =
                    crate::events::ingest_file(&mut conn, &run_id, &events_path, &mut events_seen)?;
                let hb = chrono::Utc::now().to_rfc3339();
                conn.execute(
                    "UPDATE jobs SET last_heartbeat=?1 WHERE id=?2",
                    (&hb, &run_id),
                )?;
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
}

/// Mark runs as failed when their job heartbeat is older than `stale_secs`.
/// Returns the ids that were reaped.
pub fn reap_stale(ctx: &Ctx, stale_secs: i64) -> Result<Vec<String>> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT j.id FROM jobs j
         JOIN runs r ON r.id=j.id
         WHERE r.status='running'
           AND j.last_heartbeat IS NOT NULL
           AND (julianday('now') - julianday(j.last_heartbeat)) * 86400 > ?1",
    )?;
    let ids: Vec<String> = stmt
        .query_map([stale_secs], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);
    let now = chrono::Utc::now().to_rfc3339();
    for id in &ids {
        conn.execute(
            "UPDATE runs SET status='failed', ended_at=?1, exit_code=COALESCE(exit_code, -1),
                              note=COALESCE(note, '') || '\nREAPED: stale heartbeat'
             WHERE id=?2",
            (&now, id),
        )?;
    }
    Ok(ids)
}

pub fn resolve_python(ctx: &Ctx, override_path: Option<PathBuf>) -> PathBuf {
    if let Some(p) = override_path {
        return p;
    }
    let venv = ctx.root.join("rlhf/.venv/bin/python");
    if venv.exists() {
        venv
    } else {
        PathBuf::from("python3")
    }
}

/// Spawn a Python worker, tail events.jsonl into SQLite, finalize the run row.
/// Returns the created run id and exit code.
pub fn launch(ctx: &Ctx, spec: Spec) -> Result<(String, i32)> {
    if !spec.config.exists() {
        return Err(anyhow!("config not found: {}", spec.config.display()));
    }
    let mut conn = ctx.db()?;
    let created = runs::create(
        &conn,
        &ctx.root,
        runs::NewRun {
            kind: spec.kind,
            config_source: spec.config,
            parent_run_id: spec.parent_run_id,
            dataset_hash: spec.dataset_hash,
            note: spec.note,
        },
    )?;
    info!("created run {}", &created.id);

    let py = resolve_python(ctx, spec.python);
    let worker_log = created.artifact_dir.join("worker.log");
    let log_file = std::fs::File::create(&worker_log)?;
    let log_clone = log_file.try_clone()?;

    runs::set_status(&conn, &created.id, "running")?;
    let mut cmd = Command::new(&py);
    cmd.arg("-m")
        .arg(spec.module)
        .arg("--run-id")
        .arg(&created.id)
        .arg("--config")
        .arg(&created.config_snapshot)
        .arg("--artifact-dir")
        .arg(&created.artifact_dir);
    for a in &spec.extra_args {
        cmd.arg(a);
    }
    let mut child = cmd
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_clone))
        .spawn()
        .with_context(|| format!("spawn {}", py.display()))?;

    println!("run {} started — pid {}", &created.id, child.id());
    println!("  artifacts: {}", created.artifact_dir.display());

    let mut events_seen = 0usize;
    let exit_code = loop {
        match child.try_wait()? {
            Some(status) => {
                let _ = evt::ingest_file(
                    &mut conn,
                    &created.id,
                    &created.events_path,
                    &mut events_seen,
                )?;
                let code = status.code().unwrap_or(-1);
                runs::finish(&conn, &created.id, code)?;
                println!("run {} finished — exit {}", &created.id, code);
                break code;
            }
            None => {
                let _ = evt::ingest_file(
                    &mut conn,
                    &created.id,
                    &created.events_path,
                    &mut events_seen,
                )?;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
    };
    Ok((created.id, exit_code))
}
