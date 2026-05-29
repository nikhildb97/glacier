use super::Ctx;
use anyhow::{anyhow, Result};
use clap::Subcommand;
use std::io::{BufRead, BufReader};

#[derive(Subcommand)]
pub enum RunCmd {
    /// List runs newest-first.
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    /// Show a run by id or short prefix.
    Show { id: String },
    /// Print events.jsonl + worker.log for a run; --follow tails as new lines arrive.
    Logs {
        id: String,
        #[arg(long)]
        follow: bool,
    },
    /// Request cancellation of a running job (SIGTERM via the daemon).
    Cancel { id: String },
    /// Re-enqueue a copy of a run (same kind + config + lane). Manual retry path.
    Retry {
        id: String,
        /// Override the parent's lane.
        #[arg(long)]
        lane: Option<String>,
    },
    /// Re-enqueue a sft/dpo run with --resume-from pointing at the parent's checkpoint dir.
    /// Other run kinds are rejected (their workers don't honor resume).
    Resume {
        id: String,
        #[arg(long)]
        lane: Option<String>,
    },
    /// Delete artifact dirs for finished, untagged runs older than --older-than days.
    Gc {
        #[arg(long, default_value_t = 14)]
        older_than: i64,
        /// Print what would be deleted without removing anything.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: RunCmd) -> Result<()> {
    match cmd {
        RunCmd::List { status, last } => list(ctx, status.as_deref(), last),
        RunCmd::Show { id } => show(ctx, &id),
        RunCmd::Logs { id, follow } => logs(ctx, &id, follow),
        RunCmd::Cancel { id } => cancel(ctx, &id),
        RunCmd::Retry { id, lane } => retry(ctx, &id, lane.as_deref(), false),
        RunCmd::Resume { id, lane } => retry(ctx, &id, lane.as_deref(), true),
        RunCmd::Gc {
            older_than,
            dry_run,
        } => gc(ctx, older_than, dry_run),
    }
}

fn retry(ctx: &Ctx, id_in: &str, lane_override: Option<&str>, resume: bool) -> Result<()> {
    let parent_id = resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let kind: String = conn.query_row("SELECT kind FROM runs WHERE id=?1", [&parent_id], |r| {
        r.get(0)
    })?;
    if resume && !matches!(kind.as_str(), "sft" | "dpo") {
        return Err(anyhow!(
            "resume is only meaningful for sft/dpo runs; got kind={kind}. Use `run retry` instead."
        ));
    }
    let mut spec = crate::runs::read_enqueue_spec(&conn, &parent_id)?;
    if resume {
        let parent_ckpt = ctx
            .root
            .join("artifacts/runs")
            .join(&parent_id)
            .join("checkpoints");
        if !parent_ckpt.exists() {
            return Err(anyhow!(
                "parent checkpoint dir missing: {}",
                parent_ckpt.display()
            ));
        }
        // Drop any pre-existing --resume-from from the spec, then append a fresh one.
        let mut filtered: Vec<String> = Vec::new();
        let mut skip_next = false;
        for arg in spec.extra_args.drain(..) {
            if skip_next {
                skip_next = false;
                continue;
            }
            if arg == "--resume-from" {
                skip_next = true;
                continue;
            }
            filtered.push(arg);
        }
        filtered.push("--resume-from".into());
        filtered.push(parent_ckpt.to_string_lossy().to_string());
        spec.extra_args = filtered;
    }
    // Snapshot a new run that inherits the (possibly-mutated) spec.
    let note = if resume { "resume of" } else { "retry of" };
    let new_id = enqueue_inherited(ctx, &conn, &parent_id, lane_override, spec, note)?;
    println!(
        "{} {parent_id} -> new run {new_id}",
        if resume { "resume" } else { "retry" }
    );
    Ok(())
}

fn enqueue_inherited(
    ctx: &Ctx,
    conn: &rusqlite::Connection,
    parent_id: &str,
    lane_override: Option<&str>,
    mut spec: crate::runs::EnqueueSpec,
    note_prefix: &str,
) -> Result<String> {
    let (parent_lane, max_retries, retries_used): (String, i64, i64) = conn.query_row(
        "SELECT lane, max_retries, retries_used FROM jobs WHERE id=?1",
        [parent_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let lane = lane_override.unwrap_or(&parent_lane);
    let parent_config = std::path::PathBuf::from(&spec.config_snapshot);
    let new = crate::runs::create(
        conn,
        &ctx.root,
        crate::runs::NewRun {
            kind: &spec.kind,
            config_source: &parent_config,
            parent_run_id: Some(parent_id),
            dataset_hash: None,
            note: Some(&format!("{note_prefix} {parent_id}")),
        },
    )?;
    spec.config_snapshot = new.config_snapshot.to_string_lossy().to_string();
    spec.artifact_dir = new.artifact_dir.to_string_lossy().to_string();
    spec.events_path = new.events_path.to_string_lossy().to_string();
    spec.parent_run_id = Some(parent_id.to_string());
    crate::runs::enqueue(conn, &new.id, lane, &spec, max_retries as u32)?;
    // Carry over retries_used so the daemon respects the same budget.
    conn.execute(
        "UPDATE jobs SET retries_used=?1 WHERE id=?2",
        (retries_used, &new.id),
    )?;
    Ok(new.id)
}

fn cancel(ctx: &Ctx, id_in: &str) -> Result<()> {
    let id = resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    conn.execute("UPDATE jobs SET cancel_requested=1 WHERE id=?1", [&id])?;
    println!("cancellation requested for {id}");
    Ok(())
}

fn gc(ctx: &Ctx, older_than_days: i64, dry_run: bool) -> Result<()> {
    let conn = ctx.db()?;
    // Untagged = run id is not referenced by any models row, and not a parent of one that is.
    let mut stmt = conn.prepare(
        "SELECT id, kind, status, started_at, artifact_dir
         FROM runs
         WHERE status IN ('done', 'failed', 'cancelled')
           AND id NOT IN (SELECT run_id FROM models)
           AND id NOT IN (
               SELECT parent_run_id FROM runs
               WHERE parent_run_id IS NOT NULL
                 AND id IN (SELECT run_id FROM models)
           )
           AND julianday('now') - julianday(started_at) >= ?1",
    )?;
    let rows: Vec<(String, String, String, String, String)> = stmt
        .query_map([older_than_days], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    if rows.is_empty() {
        println!("nothing to gc");
        return Ok(());
    }
    println!(
        "{} {} candidate(s) older than {} days:",
        if dry_run { "would gc" } else { "gc'ing" },
        rows.len(),
        older_than_days
    );
    for (id, kind, status, started, dir) in &rows {
        println!("  {id}  {kind:<8} {status:<10} {started}  {dir}");
        if !dry_run {
            let _ = std::fs::remove_dir_all(dir);
            conn.execute("DELETE FROM runs WHERE id=?1", [id])?;
        }
    }
    Ok(())
}

pub fn resolve_id(ctx: &Ctx, id_or_prefix: &str) -> Result<String> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare("SELECT id FROM runs WHERE id LIKE ?1 || '%'")?;
    let ids: Vec<String> = stmt
        .query_map([id_or_prefix], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;
    match ids.len() {
        0 => Err(anyhow!("no run matching '{id_or_prefix}'")),
        1 => Ok(ids.into_iter().next().unwrap()),
        _ => Err(anyhow!(
            "'{id_or_prefix}' matches {} runs; be more specific",
            ids.len()
        )),
    }
}

fn list(ctx: &Ctx, status: Option<&str>, last: usize) -> Result<()> {
    let conn = ctx.db()?;
    let last_i = last as i64;
    let (sql, rows): (&str, Vec<(String, String, String, String, Option<String>)>) = match status {
        Some(s) => {
            let sql = "SELECT id, kind, status, started_at, ended_at FROM runs WHERE status=?1 ORDER BY started_at DESC LIMIT ?2";
            let mut stmt = conn.prepare(sql)?;
            let v = stmt
                .query_map((s, last_i), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<std::result::Result<_, _>>()?;
            (sql, v)
        }
        None => {
            let sql = "SELECT id, kind, status, started_at, ended_at FROM runs ORDER BY started_at DESC LIMIT ?1";
            let mut stmt = conn.prepare(sql)?;
            let v = stmt
                .query_map([last_i], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<std::result::Result<_, _>>()?;
            (sql, v)
        }
    };
    let _ = sql;
    println!(
        "{:<26} {:<8} {:<10} {:<25} {}",
        "RUN ID", "KIND", "STATUS", "STARTED", "ENDED"
    );
    for (id, kind, status, started, ended) in rows {
        println!(
            "{id:<26} {kind:<8} {status:<10} {started:<25} {}",
            ended.unwrap_or_else(|| "-".into())
        );
    }
    Ok(())
}

fn show(ctx: &Ctx, id_in: &str) -> Result<()> {
    let id = resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let row: (String, String, String, String, Option<String>, Option<i64>, String, Option<String>) = conn
        .query_row(
            "SELECT kind, status, config_path, artifact_dir, ended_at, exit_code, started_at, parent_run_id FROM runs WHERE id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )?;
    println!("id           {id}");
    println!("kind         {}", row.0);
    println!("status       {}", row.1);
    println!("started_at   {}", row.6);
    println!("ended_at     {}", row.4.unwrap_or_else(|| "-".into()));
    println!(
        "exit_code    {}",
        row.5.map(|x| x.to_string()).unwrap_or_else(|| "-".into())
    );
    println!("parent_run   {}", row.7.unwrap_or_else(|| "-".into()));
    println!("config       {}", row.2);
    println!("artifacts    {}", row.3);
    let mut mstmt = conn.prepare(
        "SELECT name, value, step FROM metrics WHERE run_id=?1 ORDER BY id DESC LIMIT 20",
    )?;
    let metrics: Vec<(String, f64, Option<i64>)> = mstmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if !metrics.is_empty() {
        println!("\nmetrics (latest 20):");
        for (name, value, step) in metrics {
            println!(
                "  {name:<24} {value:>10.4}  step={}",
                step.map(|x| x.to_string()).unwrap_or_else(|| "-".into())
            );
        }
    }
    Ok(())
}

fn logs(ctx: &Ctx, id_in: &str, follow: bool) -> Result<()> {
    let id = resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let artifact_dir: String =
        conn.query_row("SELECT artifact_dir FROM runs WHERE id=?1", [&id], |r| {
            r.get(0)
        })?;
    let events_path = std::path::PathBuf::from(&artifact_dir).join("events.jsonl");
    let worker_log = std::path::PathBuf::from(&artifact_dir).join("worker.log");
    print_file(&events_path, "EVT")?;
    print_file(&worker_log, "LOG")?;
    if !follow {
        return Ok(());
    }
    let mut evt_pos = std::fs::metadata(&events_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let mut log_pos = std::fs::metadata(&worker_log).map(|m| m.len()).unwrap_or(0);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let status: String =
            conn.query_row("SELECT status FROM runs WHERE id=?1", [&id], |r| r.get(0))?;
        evt_pos = tail_new(&events_path, evt_pos, "EVT")?;
        log_pos = tail_new(&worker_log, log_pos, "LOG")?;
        if matches!(status.as_str(), "done" | "failed" | "cancelled") {
            break;
        }
    }
    Ok(())
}

fn print_file(p: &std::path::Path, tag: &str) -> Result<()> {
    if !p.exists() {
        return Ok(());
    }
    let f = std::fs::File::open(p)?;
    for line in BufReader::new(f).lines() {
        println!("[{tag}] {}", line?);
    }
    Ok(())
}

fn tail_new(p: &std::path::Path, from: u64, tag: &str) -> Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    if !p.exists() {
        return Ok(from);
    }
    let mut f = std::fs::File::open(p)?;
    let len = f.metadata()?.len();
    if len <= from {
        return Ok(from);
    }
    f.seek(SeekFrom::Start(from))?;
    let mut buf = String::new();
    f.read_to_string(&mut buf)?;
    for line in buf.lines() {
        println!("[{tag}] {line}");
    }
    Ok(len)
}
