//! Experiment-tracking facade — read-only joins across runs/metrics/hyperparams/datasets/models/events.
//!
//! There is *no* `experiments` table. An "experiment" is a row in `runs` with
//! `kind in ('sft', 'dpo', 'reward')` plus its derived joins:
//!   - hyperparams via run_id
//!   - parent dataset via parent_run_id (export run that produced its dataset)
//!   - eval scores via metrics joined on child eval runs
//!   - model tag via models.run_id
//!   - failure examples via events where kind='failure'
//!
//! Adding a separate experiments table would duplicate state and force a writer
//! contract on every worker; the join approach keeps the source of truth in the
//! existing tables.

use super::Ctx;
use anyhow::{anyhow, Result};
use clap::Subcommand;
use std::collections::BTreeMap;

#[derive(Subcommand)]
pub enum ExperimentCmd {
    /// Table of training experiments (sft/dpo/reward) with their headline metadata.
    List {
        #[arg(long, default_value_t = 30)]
        last: usize,
        /// Only show a specific kind: sft|dpo|reward.
        #[arg(long)]
        kind: Option<String>,
    },
    /// Detail view: identity, lineage, hyperparams, latest metrics, eval scores, failures.
    Show { id: String },
    /// Side-by-side compare of two runs' hyperparams + metrics.
    Compare { a: String, b: String },
    /// Wide table joining every tracked field — for export to markdown.
    Summary {
        #[arg(long, default_value_t = 30)]
        last: usize,
    },
    /// Print the failure events captured during a run (em.failure(...) calls).
    Failures {
        id: String,
        #[arg(long, default_value_t = 50)]
        last: usize,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: ExperimentCmd) -> Result<()> {
    match cmd {
        ExperimentCmd::List { last, kind } => list(ctx, last, kind.as_deref()),
        ExperimentCmd::Show { id } => show(ctx, &id),
        ExperimentCmd::Compare { a, b } => compare(ctx, &a, &b),
        ExperimentCmd::Summary { last } => summary(ctx, last),
        ExperimentCmd::Failures { id, last } => failures(ctx, &id, last),
    }
}

const TRAINING_KINDS: &[&str] = &["sft", "dpo", "reward"];

fn list(ctx: &Ctx, last: usize, kind_filter: Option<&str>) -> Result<()> {
    let conn = ctx.db()?;
    let filter_clause = match kind_filter {
        Some(k) if TRAINING_KINDS.contains(&k) => format!("AND r.kind = '{k}'"),
        Some(_) => return Err(anyhow!("kind must be one of {TRAINING_KINDS:?}")),
        None => format!("AND r.kind IN ('sft', 'dpo', 'reward')"),
    };
    let sql = format!(
        "SELECT r.id, r.kind, r.status, r.started_at, r.git_commit,
                (SELECT value FROM hyperparams WHERE run_id=r.id AND key='base_model') AS base_model,
                (SELECT tag   FROM models      WHERE run_id=r.id ORDER BY created_at DESC LIMIT 1) AS tag,
                (SELECT MAX(m.value) FROM metrics m
                   JOIN runs e ON e.id = m.run_id
                   WHERE e.parent_run_id = r.id AND m.name = 'holdout_accuracy') AS best_acc
         FROM runs r
         WHERE 1=1 {filter_clause}
         ORDER BY r.started_at DESC
         LIMIT {last}",
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<f64>>(7)?,
        ))
    })?;
    println!(
        "{:<26} {:<6} {:<10} {:<19} {:<14} {:<28} {:<14} {:>10}",
        "RUN ID", "KIND", "STATUS", "STARTED", "GIT", "BASE MODEL", "TAG", "BEST ACC"
    );
    for r in rows {
        let (id, kind, status, started, git, base, tag, acc) = r?;
        println!(
            "{id:<26} {kind:<6} {status:<10} {:<19} {:<14} {:<28} {:<14} {:>10}",
            &started.get(..19).unwrap_or(&started),
            git.as_deref().unwrap_or("-"),
            base.as_deref().unwrap_or("-"),
            tag.as_deref().unwrap_or("-"),
            acc.map(|v| format!("{v:.4}")).unwrap_or_else(|| "-".into()),
        );
    }
    Ok(())
}

fn show(ctx: &Ctx, id_in: &str) -> Result<()> {
    let id = crate::cmd::run::resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let (kind, status, started, ended, git, parent, note, artifact_dir): (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
    ) = conn.query_row(
        "SELECT kind, status, started_at, ended_at, git_commit, parent_run_id, note, artifact_dir FROM runs WHERE id=?1",
        [&id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
    )?;
    println!("# Experiment `{id}`");
    println!();
    println!("- **kind**: {kind}");
    println!("- **status**: {status}");
    println!("- **started**: {started}");
    println!("- **ended**: {}", ended.unwrap_or_else(|| "—".into()));
    println!("- **git_commit**: {}", git.unwrap_or_else(|| "—".into()));
    println!("- **parent_run**: {}", parent.unwrap_or_else(|| "—".into()));
    println!("- **artifacts**: `{artifact_dir}`");
    if let Some(n) = note.as_deref() {
        let cleaned = strip_spec_lines(n);
        if !cleaned.trim().is_empty() {
            println!("- **note**: {}", cleaned.trim());
        }
    }
    let tag: Option<String> = conn
        .query_row(
            "SELECT tag FROM models WHERE run_id=?1 ORDER BY created_at DESC LIMIT 1",
            [&id],
            |r| r.get(0),
        )
        .ok();
    if let Some(t) = tag {
        println!("- **model tag**: `{t}`");
    }

    // Hyperparams.
    let mut hp_stmt =
        conn.prepare("SELECT key, value FROM hyperparams WHERE run_id=?1 ORDER BY key")?;
    let hparams: Vec<(String, String)> = hp_stmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if !hparams.is_empty() {
        println!("\n## Hyperparameters\n");
        println!("| Key | Value |");
        println!("|---|---|");
        for (k, v) in &hparams {
            println!("| `{k}` | `{v}` |");
        }
    }

    // Latest metrics on the run itself.
    let metrics = latest_metrics(&conn, &id)?;
    if !metrics.is_empty() {
        println!("\n## Metrics (this run)\n");
        println!("| Name | Value | Step |");
        println!("|---|---:|---:|");
        for (name, value, step) in metrics {
            println!(
                "| `{name}` | {value:.4} | {} |",
                step.map(|x| x.to_string()).unwrap_or_else(|| "—".into())
            );
        }
    }

    // Eval scores from child eval runs.
    let mut ev_stmt = conn.prepare(
        "SELECT e.id,
                (SELECT value FROM metrics WHERE run_id=e.id AND name='holdout_accuracy' ORDER BY id DESC LIMIT 1),
                (SELECT value FROM metrics WHERE run_id=e.id AND name='top1_hit_rate'     ORDER BY id DESC LIMIT 1)
         FROM runs e
         WHERE e.parent_run_id=?1 AND e.kind='eval'
         ORDER BY e.started_at DESC LIMIT 10",
    )?;
    let evals: Vec<(String, Option<f64>, Option<f64>)> = ev_stmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if !evals.is_empty() {
        println!("\n## Eval scores (child eval runs)\n");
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

    // Failure example count.
    let n_failures: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM events WHERE run_id=?1 AND kind='failure'",
            [&id],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if n_failures > 0 {
        println!("\n## Failure examples\n");
        println!(
            "{n_failures} failure event(s) recorded. Run `rlhf experiment failures {}` to view.",
            short(&id)
        );
    }
    Ok(())
}

fn compare(ctx: &Ctx, a_in: &str, b_in: &str) -> Result<()> {
    let a = crate::cmd::run::resolve_id(ctx, a_in)?;
    let b = crate::cmd::run::resolve_id(ctx, b_in)?;
    let conn = ctx.db()?;

    let mut stmt_a = conn.prepare("SELECT key, value FROM hyperparams WHERE run_id=?1")?;
    let hp_a: BTreeMap<String, String> = stmt_a
        .query_map([&a], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt_a);
    let mut stmt_b = conn.prepare("SELECT key, value FROM hyperparams WHERE run_id=?1")?;
    let hp_b: BTreeMap<String, String> = stmt_b
        .query_map([&b], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt_b);
    let all_keys: std::collections::BTreeSet<&String> = hp_a.keys().chain(hp_b.keys()).collect();

    println!("# Compare `{}` vs `{}`", short(&a), short(&b));
    println!();
    println!("## Hyperparameters (diff only)\n");
    println!("| Key | {} | {} |", short(&a), short(&b));
    println!("|---|---|---|");
    let mut differing = 0usize;
    for k in &all_keys {
        let va = hp_a.get(*k).map(|s| s.as_str()).unwrap_or("—");
        let vb = hp_b.get(*k).map(|s| s.as_str()).unwrap_or("—");
        if va != vb {
            println!("| `{k}` | `{va}` | `{vb}` |");
            differing += 1;
        }
    }
    if differing == 0 {
        println!("| — | _hyperparams identical_ | |");
    }

    // Metric comparison — latest value per metric name on each run.
    let mut metric_stmt =
        conn.prepare("SELECT DISTINCT name FROM metrics WHERE run_id IN (?1, ?2)")?;
    let metric_names: std::collections::BTreeSet<String> = metric_stmt
        .query_map((&a, &b), |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;
    drop(metric_stmt);
    if !metric_names.is_empty() {
        println!("\n## Metrics (latest)\n");
        println!("| Name | {} | {} |", short(&a), short(&b));
        println!("|---|---:|---:|");
        for name in metric_names {
            let va: Option<f64> = conn
                .query_row(
                    "SELECT value FROM metrics WHERE run_id=?1 AND name=?2 ORDER BY id DESC LIMIT 1",
                    (&a, &name),
                    |r| r.get(0),
                )
                .ok();
            let vb: Option<f64> = conn
                .query_row(
                    "SELECT value FROM metrics WHERE run_id=?1 AND name=?2 ORDER BY id DESC LIMIT 1",
                    (&b, &name),
                    |r| r.get(0),
                )
                .ok();
            println!(
                "| `{name}` | {} | {} |",
                va.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
                vb.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
            );
        }
    }
    Ok(())
}

fn summary(ctx: &Ctx, last: usize) -> Result<()> {
    let conn = ctx.db()?;
    let sql = format!(
        "SELECT r.id, r.kind, r.status, r.started_at, r.git_commit,
                (SELECT value FROM hyperparams WHERE run_id=r.id AND key='base_model') AS base_model,
                (SELECT value FROM hyperparams WHERE run_id=r.id AND key='dataset') AS dataset,
                (SELECT value FROM hyperparams WHERE run_id=r.id AND key='learning_rate') AS lr,
                (SELECT value FROM hyperparams WHERE run_id=r.id AND key='epochs') AS epochs,
                (SELECT tag FROM models WHERE run_id=r.id ORDER BY created_at DESC LIMIT 1) AS tag,
                (SELECT MAX(value) FROM metrics m
                   JOIN runs e ON e.id = m.run_id
                   WHERE e.parent_run_id = r.id AND m.name='holdout_accuracy') AS best_acc,
                COALESCE((SELECT COUNT(*) FROM events WHERE run_id=r.id AND kind='failure'), 0)
         FROM runs r
         WHERE r.kind IN ('sft', 'dpo', 'reward')
         ORDER BY r.started_at DESC
         LIMIT {last}",
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<f64>,
        i64,
    )> = stmt
        .query_map([], |r| {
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
        })?
        .collect::<std::result::Result<_, _>>()?;
    println!("# Experiment summary\n");
    println!("| Run | Kind | Status | Started | Git | Base | Dataset | LR | Epochs | Tag | Best acc | Failures |");
    println!("|---|---|---|---|---|---|---|---:|---:|---|---:|---:|");
    for (id, kind, status, started, git, base, dataset, lr, epochs, tag, acc, failures) in rows {
        println!(
            "| `{}` | {kind} | {status} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            short(&id),
            &started.get(..19).unwrap_or(&started),
            git.as_deref().unwrap_or("—"),
            base.as_deref().unwrap_or("—"),
            dataset.as_deref().unwrap_or("—"),
            lr.as_deref().unwrap_or("—"),
            epochs.as_deref().unwrap_or("—"),
            tag.as_deref()
                .map(|t| format!("`{t}`"))
                .unwrap_or_else(|| "—".into()),
            acc.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
            failures,
        );
    }
    Ok(())
}

fn failures(ctx: &Ctx, id_in: &str, last: usize) -> Result<()> {
    let id = crate::cmd::run::resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT ts, payload FROM events
         WHERE run_id=?1 AND kind='failure'
         ORDER BY id DESC LIMIT ?2",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map((&id, last as i64), |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if rows.is_empty() {
        println!("no failure events for {id}");
        return Ok(());
    }
    println!("# Failure examples — `{}`", short(&id));
    println!();
    for (i, (ts, payload)) in rows.iter().enumerate() {
        let parsed: serde_json::Value =
            serde_json::from_str(payload).unwrap_or(serde_json::Value::Null);
        let prompt = parsed
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("(no prompt)");
        let output = parsed
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or("(no output)");
        let reason = parsed
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("(no reason)");
        println!("## {}. {ts}", rows.len() - i);
        println!("**reason**: {reason}");
        println!("\n**prompt**\n```\n{prompt}\n```\n");
        println!("**output**\n```\n{output}\n```\n");
    }
    Ok(())
}

fn latest_metrics(
    conn: &rusqlite::Connection,
    id: &str,
) -> Result<Vec<(String, f64, Option<i64>)>> {
    let mut stmt = conn.prepare(
        "SELECT m1.name, m1.value, m1.step
         FROM metrics m1
         JOIN (SELECT name, MAX(id) AS mid FROM metrics WHERE run_id=?1 GROUP BY name) latest
           ON latest.mid = m1.id
         ORDER BY m1.name",
    )?;
    let rows = stmt
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

fn short(s: &str) -> String {
    if s.len() <= 10 {
        s.to_string()
    } else {
        s[..10].to_string()
    }
}

/// Strip the embedded "SPEC: …" and "@…" lines workers stash in note so the
/// reviewer sees only the human-readable part.
fn strip_spec_lines(s: &str) -> String {
    s.lines()
        .filter(|l| !l.starts_with("SPEC: ") && !l.starts_with("@"))
        .collect::<Vec<_>>()
        .join("\n")
}
