//! Model registry — tag a run, then move it through approval and deployment.
//!
//! State machine:
//!
//!   approval_status:   unreviewed → approved | rejected     (any → archived)
//!   deployment_status: staged    → active   → retired       (any → retired)
//!
//! `deploy` requires `approval_status='approved'`. It atomically rotates
//! `artifacts/models/active` to point at the new tag and retires whichever
//! tag was active before, stamping `rollback_parent` so `rollback` can undo
//! the swap in one step.

use super::Ctx;
use anyhow::{anyhow, Result};
use chrono::Utc;
use clap::Subcommand;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum ModelCmd {
    /// Tag a run as a named, stable model. Creates artifacts/models/<tag> symlink.
    /// Auto-populates model_type from runs.kind and adapter_path from the run dir.
    Tag {
        run_id: String,
        tag: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// List tagged models with their full registry state.
    List,
    /// Detail view: lineage, paths, approval + deployment state, eval scores.
    Show { tag: String },
    /// Move a tag to approval_status='approved'. Required before `deploy`.
    Approve {
        tag: String,
        #[arg(long)]
        by: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Move a tag to approval_status='rejected'.
    Reject {
        tag: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Promote an approved tag to deployment_status='active'. Retires the previous active.
    Deploy { tag: String },
    /// Swap the current active model with its rollback_parent (one step).
    Rollback,
    /// Move a tag out of the active rotation (deployment_status='retired').
    Retire { tag: String },
}

pub fn dispatch(ctx: &Ctx, cmd: ModelCmd) -> Result<()> {
    match cmd {
        ModelCmd::Tag { run_id, tag, note } => tag_run(ctx, &run_id, &tag, note.as_deref()),
        ModelCmd::List => list(ctx),
        ModelCmd::Show { tag } => show(ctx, &tag),
        ModelCmd::Approve { tag, by, note } => approve(ctx, &tag, by.as_deref(), note.as_deref()),
        ModelCmd::Reject { tag, note } => reject(ctx, &tag, note.as_deref()),
        ModelCmd::Deploy { tag } => deploy(ctx, &tag),
        ModelCmd::Rollback => rollback(ctx),
        ModelCmd::Retire { tag } => retire(ctx, &tag),
    }
}

fn tag_run(ctx: &Ctx, run_id_in: &str, tag: &str, note: Option<&str>) -> Result<()> {
    let id = crate::cmd::run::resolve_id(ctx, run_id_in)?;
    let conn = ctx.db()?;
    let (artifact_dir, kind): (String, String) = conn.query_row(
        "SELECT artifact_dir, kind FROM runs WHERE id=?1",
        [&id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let checkpoints = Path::new(&artifact_dir).join("checkpoints");
    if !checkpoints.exists() {
        return Err(anyhow!("no checkpoints at {}", checkpoints.display()));
    }
    let models_dir = ctx.root.join("artifacts").join("models");
    std::fs::create_dir_all(&models_dir)?;
    let link = models_dir.join(tag);
    replace_symlink(&link, &checkpoints)?;

    let now = Utc::now().to_rfc3339();
    let model_type = derive_model_type(&kind);
    conn.execute(
        "INSERT INTO models (tag, run_id, created_at, note, model_type, adapter_path,
                             approval_status, deployment_status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'unreviewed', 'staged')
         ON CONFLICT(tag) DO UPDATE SET
             run_id=excluded.run_id,
             created_at=excluded.created_at,
             note=excluded.note,
             model_type=excluded.model_type,
             adapter_path=excluded.adapter_path",
        (
            tag,
            &id,
            &now,
            note,
            model_type,
            checkpoints.to_string_lossy().to_string(),
        ),
    )?;
    println!("tagged {tag} -> {id}  type={model_type}  approval=unreviewed deployment=staged");
    println!("  -> {} -> {}", link.display(), checkpoints.display());
    Ok(())
}

fn derive_model_type(run_kind: &str) -> &'static str {
    match run_kind {
        "sft" => "sft",
        "dpo" => "dpo",
        "reward" => "reward",
        _ => "other",
    }
}

fn replace_symlink(link: &Path, target: &Path) -> Result<()> {
    if link.exists() || link.symlink_metadata().is_ok() {
        std::fs::remove_file(link).ok();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)?;
        Ok(())
    }
    #[cfg(not(unix))]
    Err(anyhow!(
        "symlinks unsupported on this platform; copy manually"
    ))
}

fn list(ctx: &Ctx) -> Result<()> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT tag, COALESCE(model_type, '?'), run_id, approval_status, deployment_status,
                created_at, COALESCE(note, '')
         FROM models ORDER BY created_at DESC",
    )?;
    let rows: Vec<(String, String, String, String, String, String, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<std::result::Result<_, _>>()?;
    println!(
        "{:<22} {:<8} {:<26} {:<11} {:<10} {:<25} NOTE",
        "TAG", "TYPE", "RUN ID", "APPROVAL", "DEPLOY", "CREATED"
    );
    for (t, mt, rid, ap, dp, c, n) in rows {
        println!("{t:<22} {mt:<8} {rid:<26} {ap:<11} {dp:<10} {c:<25} {n}");
    }
    let active: Option<String> = conn
        .query_row(
            "SELECT tag FROM models WHERE deployment_status='active' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    if let Some(t) = active {
        println!("\nactive: {t}");
    }
    Ok(())
}

fn show(ctx: &Ctx, tag: &str) -> Result<()> {
    let conn = ctx.db()?;
    let row: (
        String,         // run_id
        Option<String>, // model_type
        Option<String>, // adapter_path
        Option<String>, // merged_path
        String,         // approval_status
        String,         // deployment_status
        Option<String>, // rollback_parent
        Option<String>, // approved_by
        Option<String>, // approved_at
        Option<String>, // deployed_at
        String,         // created_at
        Option<String>, // note
    ) = conn.query_row(
        "SELECT run_id, model_type, adapter_path, merged_path,
                approval_status, deployment_status, rollback_parent,
                approved_by, approved_at, deployed_at, created_at, note
         FROM models WHERE tag=?1",
        [tag],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
            ))
        },
    )?;
    let (
        run_id,
        model_type,
        adapter_path,
        merged_path,
        approval,
        deployment,
        rb_parent,
        approved_by,
        approved_at,
        deployed_at,
        created_at,
        note,
    ) = row;
    println!("# Model `{tag}`");
    println!();
    println!("- **type**: {}", model_type.as_deref().unwrap_or("?"));
    println!("- **run_id**: `{run_id}`");
    println!(
        "- **approval**: {approval}  ({} {})",
        approved_by.as_deref().unwrap_or("—"),
        approved_at.as_deref().unwrap_or("")
    );
    println!(
        "- **deployment**: {deployment}  ({})",
        deployed_at.as_deref().unwrap_or("—")
    );
    if let Some(p) = rb_parent.as_deref() {
        println!("- **rollback_parent**: `{p}`");
    }
    println!("- **created**: {created_at}");
    println!(
        "- **adapter_path**: `{}`",
        adapter_path.as_deref().unwrap_or("—")
    );
    if let Some(m) = merged_path.as_deref() {
        println!("- **merged_path**: `{m}`");
    }
    if let Some(n) = note.as_deref() {
        if !n.is_empty() {
            println!("- **note**: {n}");
        }
    }

    // Lineage walk via runs.parent_run_id.
    let mut chain: Vec<(String, String)> = Vec::new(); // (run_id, kind)
    let mut cursor: Option<String> = Some(run_id.clone());
    while let Some(rid) = cursor {
        let row = conn.query_row(
            "SELECT kind, parent_run_id FROM runs WHERE id=?1",
            [&rid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        );
        match row {
            Ok((kind, parent)) => {
                chain.push((rid.clone(), kind));
                cursor = parent;
                if chain.len() >= 10 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if !chain.is_empty() {
        println!("\n## Lineage\n");
        for (rid, kind) in &chain {
            println!("  ↳ {kind:<6} `{rid}`");
        }
    }

    // Eval scores: child eval runs of this run_id.
    let mut estmt = conn.prepare(
        "SELECT e.id,
                (SELECT value FROM metrics WHERE run_id=e.id AND name='holdout_accuracy' ORDER BY id DESC LIMIT 1),
                (SELECT value FROM metrics WHERE run_id=e.id AND name='top1_hit_rate'     ORDER BY id DESC LIMIT 1)
         FROM runs e WHERE e.parent_run_id=?1 AND e.kind='eval'
         ORDER BY e.started_at DESC LIMIT 5",
    )?;
    let evals: Vec<(String, Option<f64>, Option<f64>)> = estmt
        .query_map([&run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if !evals.is_empty() {
        println!("\n## Eval scores\n");
        println!("| Eval run | Accuracy | Top-1 |");
        println!("|---|---:|---:|");
        for (eid, acc, top1) in evals {
            println!(
                "| `{}` | {} | {} |",
                short(&eid),
                acc.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
                top1.map(|v| format!("{v:.4}"))
                    .unwrap_or_else(|| "—".into()),
            );
        }
    }
    Ok(())
}

fn approve(ctx: &Ctx, tag: &str, by: Option<&str>, note: Option<&str>) -> Result<()> {
    let conn = ctx.db()?;
    assert_exists(&conn, tag)?;
    let now = Utc::now().to_rfc3339();
    let affected = conn.execute(
        "UPDATE models SET approval_status='approved', approved_by=?1, approved_at=?2,
                            note=COALESCE(?3, note)
         WHERE tag=?4",
        (by, &now, note, tag),
    )?;
    if affected == 0 {
        return Err(anyhow!("no row updated for tag '{tag}'"));
    }
    println!("approved {tag}  by={} at={now}", by.unwrap_or("—"));
    Ok(())
}

fn reject(ctx: &Ctx, tag: &str, note: Option<&str>) -> Result<()> {
    let conn = ctx.db()?;
    assert_exists(&conn, tag)?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE models SET approval_status='rejected', approved_at=?1,
                            note=COALESCE(?2, note)
         WHERE tag=?3",
        (&now, note, tag),
    )?;
    println!("rejected {tag}  at={now}");
    Ok(())
}

fn deploy(ctx: &Ctx, tag: &str) -> Result<()> {
    let conn = ctx.db()?;
    let (approval, current_deployment, adapter_path): (String, String, Option<String>) = conn
        .query_row(
            "SELECT approval_status, deployment_status, adapter_path FROM models WHERE tag=?1",
            [tag],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
    if approval != "approved" {
        return Err(anyhow!(
            "cannot deploy '{tag}' — approval_status='{approval}'. Run `rlhf model approve {tag}` first."
        ));
    }
    if current_deployment == "active" {
        println!("{tag} is already active — nothing to do");
        return Ok(());
    }
    let now = Utc::now().to_rfc3339();
    // Snapshot the currently-active tag (if any), then atomic-swap.
    let previous: Option<String> = conn
        .query_row(
            "SELECT tag FROM models WHERE deployment_status='active' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    if let Some(ref prev_tag) = previous {
        conn.execute(
            "UPDATE models SET deployment_status='retired' WHERE tag=?1",
            [prev_tag],
        )?;
    }
    conn.execute(
        "UPDATE models SET deployment_status='active', deployed_at=?1, rollback_parent=?2 WHERE tag=?3",
        (&now, previous.as_deref(), tag),
    )?;

    // Rotate artifacts/models/active to point at this tag's symlink (or its target).
    let active_link = ctx.root.join("artifacts/models/active");
    let target = adapter_path
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.root.join("artifacts/models").join(tag));
    swap_active_symlink(&active_link, &target)?;

    println!(
        "deployed {tag}  rollback_parent={}",
        previous.as_deref().unwrap_or("—")
    );
    println!("  active -> {}", target.display());
    Ok(())
}

fn rollback(ctx: &Ctx) -> Result<()> {
    let conn = ctx.db()?;
    let (active_tag, parent): (String, Option<String>) = conn.query_row(
        "SELECT tag, rollback_parent FROM models WHERE deployment_status='active' LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let Some(prev_tag) = parent else {
        return Err(anyhow!(
            "current active model '{active_tag}' has no rollback_parent — nothing to roll back to"
        ));
    };
    let now = Utc::now().to_rfc3339();
    // The currently-active becomes retired, the previous becomes active again.
    // We also stamp the resurrected model's rollback_parent so the chain can
    // walk further back on the next rollback.
    let two_back: Option<String> = conn
        .query_row(
            "SELECT rollback_parent FROM models WHERE tag=?1",
            [&prev_tag],
            |r| r.get(0),
        )
        .unwrap_or(None);
    conn.execute(
        "UPDATE models SET deployment_status='retired' WHERE tag=?1",
        [&active_tag],
    )?;
    conn.execute(
        "UPDATE models SET deployment_status='active', deployed_at=?1, rollback_parent=?2 WHERE tag=?3",
        (&now, two_back.as_deref(), &prev_tag),
    )?;
    // Re-point artifacts/models/active.
    let target: String = conn
        .query_row(
            "SELECT adapter_path FROM models WHERE tag=?1",
            [&prev_tag],
            |r| r.get::<_, Option<String>>(0),
        )?
        .ok_or_else(|| anyhow!("no adapter_path recorded for {prev_tag}"))?;
    let active_link = ctx.root.join("artifacts/models/active");
    swap_active_symlink(&active_link, Path::new(&target))?;
    println!("rolled back: {active_tag} -> {prev_tag}");
    println!("  active -> {target}");
    Ok(())
}

fn retire(ctx: &Ctx, tag: &str) -> Result<()> {
    let conn = ctx.db()?;
    assert_exists(&conn, tag)?;
    let was_active: bool = conn
        .query_row(
            "SELECT deployment_status='active' FROM models WHERE tag=?1",
            [tag],
            |r| r.get(0),
        )
        .unwrap_or(false);
    conn.execute(
        "UPDATE models SET deployment_status='retired' WHERE tag=?1",
        [tag],
    )?;
    if was_active {
        let active_link = ctx.root.join("artifacts/models/active");
        let _ = std::fs::remove_file(&active_link);
        println!("retired {tag} (was active) — `artifacts/models/active` symlink removed");
    } else {
        println!("retired {tag}");
    }
    Ok(())
}

fn assert_exists(conn: &Connection, tag: &str) -> Result<()> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM models WHERE tag=?1", [tag], |r| {
        r.get(0)
    })?;
    if n == 0 {
        return Err(anyhow!("no tag named '{tag}'"));
    }
    Ok(())
}

fn swap_active_symlink(link: &Path, target: &Path) -> Result<()> {
    // Atomic rename trick: write to a temp symlink, then rename(2) it onto the live one.
    let parent = link
        .parent()
        .ok_or_else(|| anyhow!("active link has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".active.tmp.{}", std::process::id()));
    if tmp.exists() || tmp.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(&tmp);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &tmp)?;
    #[cfg(not(unix))]
    return Err(anyhow!("symlinks unsupported on this platform"));
    std::fs::rename(&tmp, link)?;
    Ok(())
}

fn short(s: &str) -> String {
    if s.len() <= 10 {
        s.to_string()
    } else {
        s[..10].to_string()
    }
}
