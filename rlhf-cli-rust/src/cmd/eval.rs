use super::Ctx;
use crate::launcher;
use anyhow::Result;
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum EvalCmd {
    /// Launch the Python eval worker for a config and tail events until exit.
    Run {
        #[arg(long)]
        config: PathBuf,
        /// Python interpreter to use; defaults to rlhf/.venv/bin/python if present, else python3.
        #[arg(long)]
        python: Option<PathBuf>,
        /// Tag the eval against a parent training run.
        #[arg(long)]
        parent: Option<String>,
        /// Print eval.json at the end.
        #[arg(long, default_value_t = false)]
        show_report: bool,
        /// Enqueue for `rlhf worker --lane …` instead of running inline.
        #[arg(long, default_value_t = false)]
        queue: bool,
        #[arg(long, default_value = "default")]
        lane: String,
        /// Daemon auto-retries up to N times on non-zero exit. Only effective with --queue.
        #[arg(long, default_value_t = 0)]
        max_retries: u32,
    },
    /// Render eval leaderboard from runs/metrics tables.
    Report {
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: EvalCmd) -> Result<()> {
    match cmd {
        EvalCmd::Run {
            config,
            python,
            parent,
            show_report,
            queue,
            lane,
            max_retries,
        } => run(
            ctx,
            &config,
            python,
            parent.as_deref(),
            show_report,
            queue,
            &lane,
            max_retries,
        ),
        EvalCmd::Report { last } => report(ctx, last),
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    ctx: &Ctx,
    config: &std::path::Path,
    python: Option<PathBuf>,
    parent: Option<&str>,
    show_report: bool,
    queue: bool,
    lane: &str,
    max_retries: u32,
) -> Result<()> {
    let parent_resolved = match parent {
        Some(p) => Some(crate::cmd::run::resolve_id(ctx, p)?),
        None => None,
    };
    let spec = launcher::Spec {
        kind: "eval",
        module: "rlhf.workers.eval",
        config,
        python,
        parent_run_id: parent_resolved.as_deref(),
        dataset_hash: None,
        note: None,
        extra_args: vec![],
    };
    if queue {
        let id = launcher::enqueue_with_retries(ctx, spec, lane, max_retries)?;
        println!("queued eval run {id} on lane {lane}  max_retries={max_retries}");
        return Ok(());
    }
    let (run_id, _code) = launcher::launch(ctx, spec)?;
    if show_report {
        let report_path = ctx
            .root
            .join("artifacts")
            .join("runs")
            .join(&run_id)
            .join("eval.json");
        if report_path.exists() {
            println!(
                "--- eval.json ---\n{}",
                std::fs::read_to_string(report_path)?
            );
        }
    }
    Ok(())
}

fn report(ctx: &Ctx, last: usize) -> Result<()> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT r.id, r.kind, r.status, r.started_at,
                (SELECT value FROM metrics WHERE run_id=r.id AND name='holdout_accuracy' ORDER BY id DESC LIMIT 1) AS acc,
                (SELECT value FROM metrics WHERE run_id=r.id AND name='top1_hit_rate'     ORDER BY id DESC LIMIT 1) AS top1
         FROM runs r
         WHERE r.kind='eval'
         ORDER BY r.started_at DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map([last as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<f64>>(4)?,
            r.get::<_, Option<f64>>(5)?,
        ))
    })?;
    println!(
        "{:<26} {:<8} {:<10} {:<25} {:>12} {:>12}",
        "RUN ID", "KIND", "STATUS", "STARTED", "ACC", "TOP1"
    );
    for r in rows {
        let (id, kind, status, started, acc, top1) = r?;
        println!(
            "{id:<26} {kind:<8} {status:<10} {started:<25} {:>12} {:>12}",
            acc.map(|v| format!("{v:.4}")).unwrap_or_else(|| "-".into()),
            top1.map(|v| format!("{v:.4}"))
                .unwrap_or_else(|| "-".into())
        );
    }
    Ok(())
}
