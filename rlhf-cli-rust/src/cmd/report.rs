use super::Ctx;
use anyhow::{anyhow, Result};
use clap::Subcommand;
use std::fmt::Write as _;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum ReportCmd {
    /// Markdown leaderboard joining eval runs to their parent training runs.
    Leaderboard {
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    /// Detailed markdown report for a single run (id or prefix).
    Run { id: String },
    /// Render a markdown report as standalone HTML.
    Html {
        /// What to render: `leaderboard` or `run`.
        #[arg(long, default_value = "leaderboard")]
        kind: String,
        /// Run id (or prefix) — required when kind=run.
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value_t = 20)]
        last: usize,
        /// Destination path; prints to stdout if omitted.
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: ReportCmd) -> Result<()> {
    match cmd {
        ReportCmd::Leaderboard { last } => {
            print!("{}", leaderboard_md(ctx, last)?);
            Ok(())
        }
        ReportCmd::Run { id } => {
            print!("{}", run_md(ctx, &id)?);
            Ok(())
        }
        ReportCmd::Html {
            kind,
            id,
            last,
            out,
        } => {
            let md = match kind.as_str() {
                "leaderboard" => leaderboard_md(ctx, last)?,
                "run" => {
                    let id = id.ok_or_else(|| anyhow!("--id is required when kind=run"))?;
                    run_md(ctx, &id)?
                }
                other => return Err(anyhow!("unknown report kind: {other}")),
            };
            let html = render_html(&md, &kind);
            match out {
                Some(p) => {
                    std::fs::write(&p, &html)?;
                    println!("wrote {} ({} bytes)", p.display(), html.len());
                }
                None => print!("{html}"),
            }
            Ok(())
        }
    }
}

fn leaderboard_md(ctx: &Ctx, last: usize) -> Result<String> {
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
    let rows: Vec<(
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        Option<f64>,
        Option<f64>,
    )> = stmt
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
    let mut out = String::new();
    writeln!(out, "# Eval leaderboard\n")?;
    writeln!(
        out,
        "| Eval run | Status | Parent | Tag | Accuracy | Top-1 | Started |"
    )?;
    writeln!(out, "|---|---|---|---|---:|---:|---|")?;
    for (id, _kind, status, started, parent, tag, acc, top1) in rows {
        writeln!(
            out,
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            short_id(&id),
            status,
            parent
                .as_deref()
                .map(short_id)
                .unwrap_or_else(|| "—".into()),
            if tag.is_empty() {
                "—".into()
            } else {
                format!("`{tag}`")
            },
            acc.map(|v| format!("{v:.4}")).unwrap_or_else(|| "—".into()),
            top1.map(|v| format!("{v:.4}"))
                .unwrap_or_else(|| "—".into()),
            started,
        )?;
    }
    Ok(out)
}

fn run_md(ctx: &Ctx, id_in: &str) -> Result<String> {
    let id = crate::cmd::run::resolve_id(ctx, id_in)?;
    let conn = ctx.db()?;
    let row: (String, String, String, String, Option<String>, Option<i64>, String, Option<String>) = conn
        .query_row(
            "SELECT kind, status, config_path, artifact_dir, ended_at, exit_code, started_at, parent_run_id FROM runs WHERE id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )?;
    let mut out = String::new();
    writeln!(out, "# Run `{}`\n", id)?;
    writeln!(out, "- **kind**: {}", row.0)?;
    writeln!(out, "- **status**: {}", row.1)?;
    writeln!(out, "- **started**: {}", row.6)?;
    writeln!(out, "- **ended**: {}", row.4.unwrap_or_else(|| "—".into()))?;
    writeln!(
        out,
        "- **exit code**: {}",
        row.5.map(|x| x.to_string()).unwrap_or_else(|| "—".into())
    )?;
    writeln!(out, "- **parent**: {}", row.7.unwrap_or_else(|| "—".into()))?;
    writeln!(out, "- **config**: `{}`", row.2)?;
    writeln!(out, "- **artifacts**: `{}`", row.3)?;
    let mut mstmt = conn.prepare(
        "SELECT name, value, step FROM metrics WHERE run_id=?1 ORDER BY id DESC LIMIT 50",
    )?;
    let metrics: Vec<(String, f64, Option<i64>)> = mstmt
        .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if !metrics.is_empty() {
        writeln!(out, "\n## Metrics\n")?;
        writeln!(out, "| Name | Value | Step |")?;
        writeln!(out, "|---|---:|---:|")?;
        for (name, value, step) in metrics {
            writeln!(
                out,
                "| `{name}` | {value:.4} | {} |",
                step.map(|x| x.to_string()).unwrap_or_else(|| "—".into())
            )?;
        }
    }
    Ok(out)
}

fn render_html(md: &str, title: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    let parser = Parser::new_ext(md, opts);
    let mut body = String::new();
    html::push_html(&mut body, parser);
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Glacier RLHF report — {title}</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; max-width: 960px; margin: 2rem auto; padding: 0 1rem; color: #1a1a1a; }}
  h1, h2, h3 {{ border-bottom: 1px solid #e1e4e8; padding-bottom: .3em; }}
  code {{ background: #f6f8fa; padding: 2px 4px; border-radius: 3px; font-size: 90%; }}
  pre code {{ background: transparent; padding: 0; }}
  pre {{ background: #f6f8fa; padding: 12px; border-radius: 6px; overflow-x: auto; }}
  table {{ border-collapse: collapse; margin: 1em 0; width: 100%; font-size: 90%; }}
  th, td {{ border: 1px solid #e1e4e8; padding: 6px 12px; text-align: left; }}
  th {{ background: #f6f8fa; }}
  tr:nth-child(even) td {{ background: #fafbfc; }}
  td:has(code) {{ font-family: ui-monospace, SFMono-Regular, monospace; }}
  a {{ color: #0366d6; }}
</style>
</head>
<body>
{body}
<footer style="margin-top:3rem;color:#586069;font-size:80%;">Generated by <code>rlhf report html</code></footer>
</body>
</html>
"#
    )
}

fn short_id(s: &str) -> String {
    if s.len() <= 10 {
        s.to_string()
    } else {
        s[..10].to_string()
    }
}
