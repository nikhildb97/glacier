use super::Ctx;
use anyhow::Result;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ReportCmd {
    /// Markdown leaderboard joining eval runs to their parent training runs.
    Leaderboard {
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    /// Detailed markdown report for a single run (id or prefix).
    Run { id: String },
}

pub fn dispatch(ctx: &Ctx, cmd: ReportCmd) -> Result<()> {
    match cmd {
        ReportCmd::Leaderboard { last } => leaderboard(ctx, last),
        ReportCmd::Run { id } => run(ctx, &id),
    }
}

fn leaderboard(ctx: &Ctx, last: usize) -> Result<()> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT r.id, r.kind, r.status, r.started_at, r.parent_run_id,
                COALESCE(m.tag, '') AS parent_tag,
                (SELECT value FROM metrics WHERE run_id=r.id AND name='holdout_accuracy' ORDER BY id DESC LIMIT 1) AS acc,
                (SELECT value FROM metrics WHERE run_id=r.id AND name='top1_hit_rate'     ORDER BY id DESC LIMIT 1) AS top1
         FROM runs r
         LEFT JOIN models m ON m.run_id = r.parent_run_id
         WHERE r.kind='eval'
         ORDER BY r.started_at DESC
         LIMIT ?1",
    )?;
    let rows: Vec<(String, String, String, String, Option<String>, String, Option<f64>, Option<f64>)> = stmt
        .query_map([last as i64], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?
        .collect::<std::result::Result<_, _>>()?;
    println!("# Eval leaderboard");
    println!();
    println!("| Eval run | Status | Parent | Tag | Accuracy | Top-1 | Started |");
    println!("|---|---|---|---|---:|---:|---|");
    for (id, _kind, status, started, parent, tag, acc, top1) in rows {
        println!(
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            short_id(&id),
            status,
            parent
                .as_deref()
                .map(short_id)
                .unwrap_or_else(|| "—".into()),
            if tag.is_empty() { "—".into() } else { format!("`{tag}`") },
            acc.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
            top1.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
            started,
        );
    }
    Ok(())
}

fn run(ctx: &Ctx, id_in: &str) -> Result<()> {
    let id = crate::cmd::run::resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let row: (String, String, String, String, Option<String>, Option<i64>, String, Option<String>) = conn
        .query_row(
            "SELECT kind, status, config_path, artifact_dir, ended_at, exit_code, started_at, parent_run_id FROM runs WHERE id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )?;
    println!("# Run `{}`", id);
    println!();
    println!("- **kind**: {}", row.0);
    println!("- **status**: {}", row.1);
    println!("- **started**: {}", row.6);
    println!("- **ended**: {}", row.4.unwrap_or_else(|| "—".into()));
    println!(
        "- **exit code**: {}",
        row.5.map(|x| x.to_string()).unwrap_or_else(|| "—".into())
    );
    println!(
        "- **parent**: {}",
        row.7.unwrap_or_else(|| "—".into())
    );
    println!("- **config**: `{}`", row.2);
    println!("- **artifacts**: `{}`", row.3);

    let mut mstmt = conn.prepare(
        "SELECT name, value, step FROM metrics WHERE run_id=?1 ORDER BY id DESC LIMIT 50",
    )?;
    let metrics: Vec<(String, f64, Option<i64>)> = mstmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if !metrics.is_empty() {
        println!("\n## Metrics\n");
        println!("| Name | Value | Step |");
        println!("|---|---:|---:|");
        for (name, value, step) in metrics {
            println!(
                "| `{name}` | {value:.4} | {} |",
                step.map(|x| x.to_string()).unwrap_or_else(|| "—".into())
            );
        }
    }
    Ok(())
}

fn short_id(s: &str) -> String {
    if s.len() <= 10 {
        s.to_string()
    } else {
        s[..10].to_string()
    }
}
