//! `glacier eval` — stub eval runner that delegates to the Python stub at
//! `workers/python/eval_models.py`. The Python stub validates an `EvalCase`
//! JSONL against a `RoutingStats` JSONL and prints coverage / alignment
//! numbers. **No model inference runs** — the real eval will land later when
//! we wire `glacier recommend` per case.
//!
//! Module-named `eval_phase2` to avoid collision with `schemas/eval.rs`.

use crate::cmd::Ctx;
use crate::launcher;
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

/// Public entry point — wired from `bin/glacier.rs`.
pub fn run(ctx: &Ctx, dataset: &Path, stats: &Path, dry_run: bool) -> Result<()> {
    if !dry_run {
        bail!("real eval is not implemented; pass --dry-run");
    }

    let py = launcher::resolve_python(ctx, None);
    let script = ctx.root.join("workers/python/eval_models.py");
    if !script.exists() {
        bail!("worker not found: {}", script.display());
    }

    let abs_dataset = if dataset.is_absolute() {
        dataset.to_path_buf()
    } else {
        ctx.root.join(dataset)
    };
    let abs_stats = if stats.is_absolute() {
        stats.to_path_buf()
    } else {
        ctx.root.join(stats)
    };

    let mut cmd = Command::new(&py);
    cmd.arg(&script)
        .arg("--dataset")
        .arg(&abs_dataset)
        .arg("--stats")
        .arg(&abs_stats)
        .arg("--dry-run")
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string());

    let status = cmd
        .status()
        .with_context(|| format!("spawning {} {}", py.display(), script.display()))?;

    if !status.success() {
        bail!(
            "eval worker exited with code {}",
            status.code().unwrap_or(-1)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ctx_for(root: PathBuf) -> Ctx {
        Ctx::new(root).expect("ctx")
    }

    #[test]
    fn dry_run_required_for_now() {
        let tmp =
            std::env::temp_dir().join(format!("glacier-eval-phase2-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).ok();
        let ctx = ctx_for(tmp.clone());
        let dataset = tmp.join("does-not-need-to-exist.jsonl");
        let stats = tmp.join("does-not-need-to-exist-stats.jsonl");
        let err = run(&ctx, &dataset, &stats, false).expect_err("must refuse non-dry-run");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not implemented") || msg.contains("--dry-run"),
            "expected refusal message, got {msg}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
