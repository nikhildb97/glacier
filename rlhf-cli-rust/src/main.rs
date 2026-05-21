use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

mod cmd;
mod db;
mod events;
mod launcher;
mod paths;
mod runs;
mod schemas;

#[derive(Parser)]
#[command(name = "rlhf", about = "Glacier RLHF control plane", version)]
struct Cli {
    /// Path to repo root (defaults to current dir or $GLACIER_ROOT).
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Dataset operations: ingest, split, list.
    Data {
        #[command(subcommand)]
        sub: cmd::data::DataCmd,
    },
    /// Run operations: list, show, logs, cancel, gc.
    Run {
        #[command(subcommand)]
        sub: cmd::run::RunCmd,
    },
    /// Evaluation: run, report.
    Eval {
        #[command(subcommand)]
        sub: cmd::eval::EvalCmd,
    },
    /// Training: sft, dpo, reward.
    Train {
        #[command(subcommand)]
        sub: cmd::train::TrainCmd,
    },
    /// Long-running services: reward server, online updater.
    Serve {
        #[command(subcommand)]
        sub: cmd::serve::ServeCmd,
    },
    /// Model tags: tag a run, list, resolve.
    Model {
        #[command(subcommand)]
        sub: cmd::model::ModelCmd,
    },
    /// Markdown reports: leaderboard, run detail.
    Report {
        #[command(subcommand)]
        sub: cmd::report::ReportCmd,
    },
    /// Experiment tracking: list, show, compare, summary, failures.
    Experiment {
        #[command(subcommand)]
        sub: cmd::experiment::ExperimentCmd,
    },
    /// Long-lived job runner — claims queued jobs from a lane and spawns workers.
    Worker(cmd::worker::WorkerCmd),
    /// Initialize state/glacier.db and the artifacts/ tree.
    Init,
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
        Cmd::Init => cmd::init::run(&ctx),
        Cmd::Data { sub } => cmd::data::dispatch(&ctx, sub),
        Cmd::Run { sub } => cmd::run::dispatch(&ctx, sub),
        Cmd::Eval { sub } => cmd::eval::dispatch(&ctx, sub),
        Cmd::Train { sub } => cmd::train::dispatch(&ctx, sub),
        Cmd::Serve { sub } => cmd::serve::dispatch(&ctx, sub),
        Cmd::Model { sub } => cmd::model::dispatch(&ctx, sub),
        Cmd::Report { sub } => cmd::report::dispatch(&ctx, sub),
        Cmd::Experiment { sub } => cmd::experiment::dispatch(&ctx, sub),
        Cmd::Worker(cmd_args) => cmd::worker::dispatch(&ctx, cmd_args),
    }
}
