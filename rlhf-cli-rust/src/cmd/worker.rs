use super::Ctx;
use crate::launcher;
use anyhow::Result;
use clap::Args;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Args)]
pub struct WorkerCmd {
    /// Lane to claim queued jobs from.
    #[arg(long, default_value = "default")]
    pub lane: String,
    /// Python interpreter override; default = rlhf/.venv/bin/python or python3.
    #[arg(long)]
    pub python: Option<PathBuf>,
    /// Idle poll interval in seconds.
    #[arg(long, default_value_t = 2)]
    pub poll_seconds: u64,
    /// Mark running jobs as failed after this many seconds without a heartbeat.
    /// 0 disables the reaper.
    #[arg(long, default_value_t = 60)]
    pub stale_after_seconds: u64,
    /// Exit after N idle polls instead of running forever (for tests/smoke).
    #[arg(long)]
    pub max_idle: Option<u64>,
}

pub fn dispatch(ctx: &Ctx, cmd: WorkerCmd) -> Result<()> {
    println!(
        "worker daemon — lane={}  poll={}s  reaper={}s  python={}",
        cmd.lane,
        cmd.poll_seconds,
        cmd.stale_after_seconds,
        cmd.python
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<auto>".into())
    );
    let mut idle = 0u64;
    loop {
        // Reaper first — catches jobs orphaned by a prior daemon crash.
        if cmd.stale_after_seconds > 0 {
            match launcher::reap_stale(ctx, cmd.stale_after_seconds as i64) {
                Ok(ids) if !ids.is_empty() => {
                    for id in ids {
                        println!("[lane={}] reaped stale run {id}", cmd.lane);
                    }
                }
                Ok(_) => {}
                Err(e) => println!("[lane={}] reaper error: {e}", cmd.lane),
            }
        }
        match launcher::run_one_queued(ctx, &cmd.lane, cmd.python.clone())? {
            Some(id) => {
                idle = 0;
                println!("[lane={}] finished run {id}", cmd.lane);
            }
            None => {
                idle += 1;
                if let Some(max) = cmd.max_idle {
                    if idle >= max {
                        println!("[lane={}] idle limit reached ({max}); exiting", cmd.lane);
                        return Ok(());
                    }
                }
                std::thread::sleep(Duration::from_secs(cmd.poll_seconds));
            }
        }
    }
}
