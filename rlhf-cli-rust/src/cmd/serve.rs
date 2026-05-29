use super::Ctx;
use crate::launcher;
use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use std::path::PathBuf;
use std::process::Command;

#[derive(Subcommand)]
pub enum ServeCmd {
    /// Foreground FastAPI reward-model server (uvicorn rlhf.server:app on :8090).
    Reward {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8090)]
        port: u16,
        #[arg(long)]
        python: Option<PathBuf>,
    },
    /// Long-lived online updater — polls routing_feedback, SGD step, hot-reloads server.
    Online {
        #[arg(long)]
        python: Option<PathBuf>,
    },
    /// Streamlit eval dashboard (read-only) on :8502.
    Dashboard {
        #[arg(long, default_value_t = 8502)]
        port: u16,
        #[arg(long)]
        python: Option<PathBuf>,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: ServeCmd) -> Result<()> {
    match cmd {
        ServeCmd::Reward { host, port, python } => reward(ctx, &host, port, python),
        ServeCmd::Online { python } => online(ctx, python),
        ServeCmd::Dashboard { port, python } => dashboard(ctx, port, python),
    }
}

fn dashboard(ctx: &Ctx, port: u16, python: Option<PathBuf>) -> Result<()> {
    let py = launcher::resolve_python(ctx, python);
    let app = ctx.root.join("rlhf/workers/dashboard.py");
    if !app.exists() {
        return Err(anyhow!("dashboard app missing: {}", app.display()));
    }
    println!("launching dashboard on :{port}");
    println!("  app: {}", app.display());
    let status = Command::new(&py)
        .arg("-m")
        .arg("streamlit")
        .arg("run")
        .arg(&app)
        .arg("--server.port")
        .arg(port.to_string())
        .arg("--server.headless")
        .arg("true")
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawn {}", py.display()))?;
    if !status.success() {
        return Err(anyhow!("streamlit exited with {:?}", status.code()));
    }
    Ok(())
}

fn reward(ctx: &Ctx, host: &str, port: u16, python: Option<PathBuf>) -> Result<()> {
    let py = launcher::resolve_python(ctx, python);
    println!(
        "starting reward server: {} -m uvicorn rlhf.server:app --host {host} --port {port}",
        py.display()
    );
    let status = Command::new(&py)
        .arg("-m")
        .arg("uvicorn")
        .arg("rlhf.server:app")
        .arg("--host")
        .arg(host)
        .arg("--port")
        .arg(port.to_string())
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawn {}", py.display()))?;
    if !status.success() {
        return Err(anyhow!("uvicorn exited with {:?}", status.code()));
    }
    Ok(())
}

fn online(ctx: &Ctx, python: Option<PathBuf>) -> Result<()> {
    let py = launcher::resolve_python(ctx, python);
    let script = ctx.root.join("rlhf/scripts/03_online_update.py");
    if !script.exists() {
        return Err(anyhow!("script not found: {}", script.display()));
    }
    println!(
        "starting online updater: {} {}",
        py.display(),
        script.display()
    );
    let status = Command::new(&py)
        .arg(&script)
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawn {}", py.display()))?;
    if !status.success() {
        return Err(anyhow!("online updater exited with {:?}", status.code()));
    }
    Ok(())
}
