use super::Ctx;
use anyhow::{anyhow, Result};
use chrono::Utc;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ModelCmd {
    /// Tag a run as a named, stable model. Creates artifacts/models/<tag> symlink.
    Tag {
        run_id: String,
        tag: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// List tagged models.
    List,
}

pub fn dispatch(ctx: &Ctx, cmd: ModelCmd) -> Result<()> {
    match cmd {
        ModelCmd::Tag { run_id, tag, note } => tag_run(ctx, &run_id, &tag, note.as_deref()),
        ModelCmd::List => list(ctx),
    }
}

fn tag_run(ctx: &Ctx, run_id_in: &str, tag: &str, note: Option<&str>) -> Result<()> {
    let id = crate::cmd::run::resolve_id(ctx, run_id_in)?;
    let conn = ctx.db()?;
    let artifact_dir: String =
        conn.query_row("SELECT artifact_dir FROM runs WHERE id=?1", [&id], |r| r.get(0))?;
    let checkpoints = std::path::Path::new(&artifact_dir).join("checkpoints");
    if !checkpoints.exists() {
        return Err(anyhow!("no checkpoints at {}", checkpoints.display()));
    }
    let models_dir = ctx.root.join("artifacts").join("models");
    std::fs::create_dir_all(&models_dir)?;
    let link = models_dir.join(tag);
    if link.exists() || link.symlink_metadata().is_ok() {
        std::fs::remove_file(&link).ok();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&checkpoints, &link)?;
    #[cfg(not(unix))]
    return Err(anyhow!("symlink not supported on this platform; copy manually"));
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO models (tag, run_id, created_at, note) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(tag) DO UPDATE SET run_id=excluded.run_id, created_at=excluded.created_at, note=excluded.note",
        (tag, &id, &now, note),
    )?;
    println!("tagged {} -> {}", tag, id);
    println!("  -> {} -> {}", link.display(), checkpoints.display());
    Ok(())
}

fn list(ctx: &Ctx) -> Result<()> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT tag, run_id, created_at, COALESCE(note, '') FROM models ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    println!("{:<24} {:<26} {:<25} NOTE", "TAG", "RUN ID", "CREATED");
    for r in rows {
        let (t, id, c, n) = r?;
        println!("{t:<24} {id:<26} {c:<25} {n}");
    }
    Ok(())
}
