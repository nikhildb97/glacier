use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use rlhf_cli_rust::{cmd, glacier, paths};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "glacier",
    about = "Glacier video-routing RLHF CLI (local-first, SQLite-backed)",
    version
)]
struct Cli {
    /// Path to repo root (defaults to current dir or $GLACIER_ROOT).
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Initialize state/glacier.db schema + artifacts/glacier tree.
    Init,
    /// Print an operator-readable summary of the feedback table.
    FeedbackSummary {
        #[arg(long)]
        source: Option<String>,
    },
    /// Import a JSONL of prompts into the prompts table.
    ImportPrompts {
        #[arg(long = "from", visible_alias = "input")]
        from: PathBuf,
    },
    /// Generate deterministic mock runs across the 5-model catalog.
    GenerateMockRuns {
        #[arg(long)]
        all_prompts: bool,
        #[arg(long)]
        prompt_id: Option<String>,
    },
    /// Ingest a JSONL of feedback rows referencing existing mock runs.
    IngestFeedback {
        #[arg(long = "from", visible_alias = "input")]
        from: PathBuf,
    },
    /// Ingest a JSONL of `OperatorFeedback` rows with row-level reject quarantine.
    IngestOperatorFeedback {
        #[arg(long = "from", visible_alias = "input")]
        from: PathBuf,
    },
    /// Ingest a JSONL of `UserFeedback` rows with row-level reject quarantine.
    IngestUserFeedback {
        #[arg(long = "from", visible_alias = "input")]
        from: PathBuf,
    },
    /// List ingested feedback rows (markdown table).
    ListFeedback {
        #[arg(long)]
        source: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// List the seeded video-model catalog (and per-use-case priors with --with-stats).
    ListModels {
        #[arg(long)]
        with_stats: bool,
    },
    /// List imported prompts, newest first.
    ListPrompts {
        #[arg(long)]
        use_case: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Compute composite rewards from feedback + run telemetry.
    ///
    /// Default mode (no flags) runs the v1 SQLite-backed path. Passing all
    /// four input JSONL paths flips to the v2 composite worker — see
    /// `workers/python/score_rewards.py` for the formula.
    ScoreRewards {
        #[arg(long)]
        runs: Option<PathBuf>,
        #[arg(long = "user-feedback")]
        user_feedback: Option<PathBuf>,
        #[arg(long = "operator-feedback")]
        operator_feedback: Option<PathBuf>,
        #[arg(long)]
        models: Option<PathBuf>,
        #[arg(long)]
        prompts: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        method: Option<String>,
    },
    /// Generate a deterministic hand-crafted demo dataset (prompts + models + runs).
    SeedDemoData {
        #[arg(long)]
        output_dir: Option<PathBuf>,
        #[arg(long)]
        force: bool,
    },
    /// Roll mock_runs into per-(model, use_case) priors with drift windows.
    ///
    /// Default mode (no input flags) runs the v1 SQLite path. Passing all
    /// four input JSONL paths flips to the v2 deterministic aggregator —
    /// see `workers/python/aggregate_routing_stats.py`.
    UpdateRoutingStats {
        #[arg(long)]
        simulated_now: Option<String>,
        #[arg(long)]
        runs: Option<PathBuf>,
        #[arg(long)]
        rewards: Option<PathBuf>,
        #[arg(long)]
        prompts: Option<PathBuf>,
        #[arg(long)]
        models: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Pick the best model for a prompt via UCB + drift adjustment (v1) or
    /// cost-mode aware ranking (v2, when `--stats` is set).
    Recommend {
        /// Positional prompt — kept for back-compat. Optional when `--prompt`
        /// is used instead.
        prompt: Option<String>,
        #[arg(long)]
        use_case: Option<String>,
        #[arg(long)]
        simulated_now: Option<String>,
        /// v2: cost-aware ranking mode.
        #[arg(long, value_parser = ["cheapest", "balanced", "premium"], default_value = "balanced")]
        cost_mode: String,
        /// v2: when present, triggers the v2 deterministic ranker over the
        /// `RoutingStats` JSONL at this path.
        #[arg(long)]
        stats: Option<PathBuf>,
        /// Visible alias for the positional prompt.
        #[arg(long = "prompt")]
        prompt_flag: Option<String>,
        /// v2: JSONL output path; defaults to stdout (one JSON line).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Reports: leaderboard markdown / standalone HTML.
    ///
    /// Run with no subcommand to invoke the Python markdown report generator
    /// at `workers/python/generate_report.py` (writes to
    /// `data/reports/glacier_routing_report.md` by default).
    Report {
        #[command(subcommand)]
        sub: Option<ReportSub>,
    },
    /// Launch the Streamlit demo dashboard at http://localhost:<port>.
    Dashboard {
        #[arg(long, default_value_t = 8501)]
        port: u16,
        #[arg(long)]
        no_open: bool,
    },
    /// Phase 2 RLHF: run eval cases over a `RoutingStats` JSONL and emit metrics.
    Eval {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        stats: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Phase 2 RLHF: export a DPO preference-pair JSONL from `UserFeedback`.
    ExportDpo {
        #[arg(long, default_value = "data/glacier/seed/user_feedback.jsonl")]
        user_feedback: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/runs.jsonl")]
        runs: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/prompts.jsonl")]
        prompts: PathBuf,
        #[arg(long)]
        recommendations: Option<PathBuf>,
        #[arg(long, default_value = "data/glacier/training/dpo.jsonl")]
        out: PathBuf,
    },
    /// Phase 2 RLHF: export an `EvalCase` JSONL from `OperatorFeedback`.
    ExportEvals {
        #[arg(long, default_value = "data/glacier/seed/operator_feedback.jsonl")]
        operator_feedback: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/runs.jsonl")]
        runs: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/prompts.jsonl")]
        prompts: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/models.jsonl")]
        models: PathBuf,
        #[arg(long, default_value = "data/glacier/training/eval.jsonl")]
        out: PathBuf,
    },
    /// Phase 2 RLHF: export an SFT JSONL from `OperatorFeedback` above `--min-score`.
    ExportSft {
        #[arg(long, default_value = "data/glacier/seed/operator_feedback.jsonl")]
        operator_feedback: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/runs.jsonl")]
        runs: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/prompts.jsonl")]
        prompts: PathBuf,
        #[arg(long, default_value = "data/glacier/seed/models.jsonl")]
        models: PathBuf,
        #[arg(long, default_value = "data/glacier/training/sft.jsonl")]
        out: PathBuf,
        #[arg(long, default_value_t = 0.80)]
        min_score: f64,
    },
    /// Phase 2 RLHF: train a DPO preference model from a DPO JSONL.
    TrainDpo {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Phase 2 RLHF: supervised fine-tune from an SFT JSONL.
    TrainSft {
        #[arg(long)]
        dataset: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Print a tight read-only status block for the local glacier state.
    Status,
    /// Validate every example-<schema>.jsonl under <dir> against its schema.
    Validate {
        #[arg(long, default_value = "data/glacier")]
        dir: PathBuf,
        #[arg(long)]
        strict: bool,
    },
}

#[derive(Subcommand)]
enum ReportSub {
    /// Markdown leaderboard of model_priors ordered by avg_reward.
    Leaderboard {
        /// Scope the output to a single use_case section.
        #[arg(long)]
        use_case: Option<String>,
        /// Prepend a Δ Avg column comparing now vs the snapshot at/just before <ISO8601>.
        #[arg(long)]
        since: Option<String>,
    },
    /// Standalone HTML report written to artifacts/glacier/reports/.
    Html {
        #[arg(long)]
        out: Option<PathBuf>,
        /// Scope the output to a single use_case section.
        #[arg(long)]
        use_case: Option<String>,
        /// Prepend a Δ Avg column comparing now vs the snapshot at/just before <ISO8601>.
        #[arg(long)]
        since: Option<String>,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    let root = paths::resolve_root(cli.root.as_deref())?;
    let ctx = cmd::Ctx::new(root)?;

    match cli.command {
        Cmd::Init => glacier::init::run(&ctx),
        Cmd::ImportPrompts { from } => glacier::import_prompts::run(&ctx, &from),
        Cmd::GenerateMockRuns {
            all_prompts,
            prompt_id,
        } => {
            let selector = match (all_prompts, prompt_id) {
                (true, None) => glacier::generate_mock_runs::Selector::All,
                (false, Some(id)) => glacier::generate_mock_runs::Selector::Prompt(id),
                _ => bail!("specify exactly one of --all-prompts or --prompt-id"),
            };
            glacier::generate_mock_runs::run(&ctx, selector)
        }
        Cmd::IngestFeedback { from } => glacier::ingest_feedback::run(&ctx, &from),
        Cmd::IngestUserFeedback { from } => {
            glacier::feedback_cli::ingest_user_feedback(&ctx, &from).map(|_| ())
        }
        Cmd::IngestOperatorFeedback { from } => {
            glacier::feedback_cli::ingest_operator_feedback(&ctx, &from).map(|_| ())
        }
        Cmd::ListFeedback { source, limit } => {
            glacier::feedback_cli::list_feedback(&ctx, source.as_deref(), limit)
        }
        Cmd::FeedbackSummary { source } => {
            glacier::feedback_cli::feedback_summary(&ctx, source.as_deref())
        }
        Cmd::ScoreRewards {
            runs,
            user_feedback,
            operator_feedback,
            models,
            prompts,
            out,
            method,
        } => glacier::score_rewards::run_dispatch(
            &ctx,
            glacier::score_rewards::V2Inputs {
                runs,
                user_feedback,
                operator_feedback,
                models,
                prompts,
                out,
                method,
            },
        ),
        Cmd::SeedDemoData { output_dir, force } => glacier::seed_demo_data::run(
            &ctx,
            output_dir
                .unwrap_or_else(|| PathBuf::from("data/glacier/seed"))
                .as_path(),
            force,
        ),
        Cmd::UpdateRoutingStats {
            simulated_now,
            runs,
            rewards,
            prompts,
            models,
            out,
        } => {
            let sim = simulated_now
                .as_deref()
                .map(|s| {
                    chrono::DateTime::parse_from_rfc3339(s).map(|d| d.with_timezone(&chrono::Utc))
                })
                .transpose()
                .map_err(|e| anyhow::anyhow!("invalid --simulated-now: {}", e))?;
            glacier::update_routing_stats::run_dispatch(
                &ctx,
                sim,
                glacier::update_routing_stats::V2Inputs {
                    runs,
                    rewards,
                    prompts,
                    models,
                    out,
                },
            )
        }
        Cmd::Recommend {
            prompt,
            use_case,
            simulated_now,
            cost_mode,
            stats,
            prompt_flag,
            out,
        } => {
            // Resolve prompt: --prompt wins over positional if both supplied.
            let resolved_prompt = match (&prompt_flag, &prompt) {
                (Some(p), Some(_)) => {
                    tracing::warn!("both positional prompt and --prompt supplied; using --prompt");
                    p.clone()
                }
                (Some(p), None) => p.clone(),
                (None, Some(p)) => p.clone(),
                (None, None) => bail!("must supply a prompt (positional or --prompt)"),
            };
            if let Some(stats_path) = stats {
                if simulated_now.is_some() {
                    tracing::warn!("--simulated-now is ignored in v2 mode");
                }
                glacier::recommend::run_v2(
                    &ctx,
                    glacier::recommend::V2Inputs {
                        prompt: resolved_prompt,
                        cost_mode,
                        stats: stats_path,
                        out,
                        use_case_override: use_case,
                    },
                )
            } else {
                // v1 path — silently ignore --cost-mode (warn if explicitly different).
                if cost_mode != "balanced" {
                    tracing::warn!(
                        "--cost-mode={} ignored in v1 mode (no --stats provided)",
                        cost_mode
                    );
                }
                if out.is_some() {
                    tracing::warn!("--out ignored in v1 mode (no --stats provided)");
                }
                let sim = simulated_now
                    .as_deref()
                    .map(|s| {
                        chrono::DateTime::parse_from_rfc3339(s)
                            .map(|d| d.with_timezone(&chrono::Utc))
                    })
                    .transpose()
                    .map_err(|e| anyhow::anyhow!("invalid --simulated-now: {}", e))?;
                glacier::recommend::run(&ctx, &resolved_prompt, use_case.as_deref(), sim)
            }
        }
        Cmd::ListModels { with_stats } => glacier::list_models::run(&ctx, with_stats),
        Cmd::ListPrompts { use_case, limit } => {
            glacier::list_prompts::run(&ctx, use_case.as_deref(), limit)
        }
        Cmd::Status => glacier::status::run(&ctx),
        Cmd::Validate { dir, strict } => glacier::validate::run(&ctx, &dir, strict),
        Cmd::Report { sub } => match sub {
            None => run_python_report(&ctx),
            Some(ReportSub::Leaderboard { use_case, since }) => {
                let since = since
                    .as_deref()
                    .map(|s| {
                        chrono::DateTime::parse_from_rfc3339(s)
                            .map(|d| d.with_timezone(&chrono::Utc))
                    })
                    .transpose()
                    .map_err(|e| anyhow::anyhow!("invalid --since: {}", e))?;
                glacier::report::leaderboard(&ctx, use_case.as_deref(), since)
            }
            Some(ReportSub::Html {
                out,
                use_case,
                since,
            }) => {
                let since = since
                    .as_deref()
                    .map(|s| {
                        chrono::DateTime::parse_from_rfc3339(s)
                            .map(|d| d.with_timezone(&chrono::Utc))
                    })
                    .transpose()
                    .map_err(|e| anyhow::anyhow!("invalid --since: {}", e))?;
                glacier::report::html(&ctx, use_case.as_deref(), since, out)
            }
        },
        Cmd::Dashboard { port, no_open } => glacier::dashboard::run(&ctx, port, no_open),
        Cmd::Eval {
            dataset,
            stats,
            dry_run,
        } => glacier::eval_phase2::run(&ctx, &dataset, &stats, dry_run),
        Cmd::ExportDpo {
            user_feedback,
            runs,
            prompts,
            recommendations,
            out,
        } => glacier::export_dpo::run(
            &ctx,
            &user_feedback,
            &runs,
            &prompts,
            recommendations.as_deref(),
            &out,
        ),
        Cmd::ExportEvals {
            operator_feedback,
            runs,
            prompts,
            models,
            out,
        } => glacier::export_evals::run(&ctx, &operator_feedback, &runs, &prompts, &models, &out),
        Cmd::ExportSft {
            operator_feedback,
            runs,
            prompts,
            models,
            out,
            min_score,
        } => glacier::export_sft::run(
            &ctx,
            &operator_feedback,
            &runs,
            &prompts,
            &models,
            &out,
            min_score,
        ),
        Cmd::TrainDpo { dataset, dry_run } => glacier::train_dpo::run(&ctx, &dataset, dry_run),
        Cmd::TrainSft { dataset, dry_run } => glacier::train_sft::run(&ctx, &dataset, dry_run),
    }
}

/// Invoke the Python markdown report generator. Streams its stdout/stderr to
/// the user's terminal and prints the absolute path of the written report.
fn run_python_report(ctx: &rlhf_cli_rust::cmd::Ctx) -> Result<()> {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    let venv_py = ctx.root.join("rlhf/.venv/bin/python");
    let py = if venv_py.exists() {
        venv_py
    } else {
        PathBuf::from("python3")
    };
    let script = ctx.root.join("workers/python/generate_report.py");
    if !script.exists() {
        bail!("report generator not found at {}", script.display());
    }
    let out = ctx.root.join("data/reports/glacier_routing_report.md");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let status = Command::new(&py)
        .arg(&script)
        .arg("--out")
        .arg(&out)
        .arg("--include-recommendations")
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()?;
    if !status.success() {
        bail!("generate_report.py exited with {:?}", status.code());
    }
    let abs = std::fs::canonicalize(&out).unwrap_or(out);
    println!("{}", abs.display());
    Ok(())
}
