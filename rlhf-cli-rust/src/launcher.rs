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
pub fn enqueue(ctx: &Ctx, spec: Spec, lane: &str) -> Result<String> {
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
    runs::enqueue(&conn, &created.id, lane, &job_spec)?;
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
            tx.execute(
                "UPDATE jobs SET last_heartbeat=?1 WHERE id=?2",
                (&now, id),
            )?;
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
                let _ = crate::events::ingest_file(&mut conn, &run_id, &events_path, &mut events_seen)?;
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
                }
                return Ok(Some(run_id));
            }
            None => {
                let _ = crate::events::ingest_file(&mut conn, &run_id, &events_path, &mut events_seen)?;
                let hb = chrono::Utc::now().to_rfc3339();
                conn.execute("UPDATE jobs SET last_heartbeat=?1 WHERE id=?2", (&hb, &run_id))?;
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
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
                let _ = evt::ingest_file(&mut conn, &created.id, &created.events_path, &mut events_seen)?;
                let code = status.code().unwrap_or(-1);
                runs::finish(&conn, &created.id, code)?;
                println!("run {} finished — exit {}", &created.id, code);
                break code;
            }
            None => {
                let _ = evt::ingest_file(&mut conn, &created.id, &created.events_path, &mut events_seen)?;
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
    };
    Ok((created.id, exit_code))
}
