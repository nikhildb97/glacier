//! `glacier train-sft` — dry-run trainer entry that delegates to the Python
//! stub at `workers/python/train_sft.py`.
//!
//! Real fine-tuning is intentionally **not** implemented here. The Python stub
//! validates the dataset shape, prints a config block describing what a real
//! training run would do, and exits 0. When `--dry-run` is absent (or set to
//! false) this module errors out cleanly — we will land real training only
//! after we have GPU/MPS, the PyTorch stack, and ≥ 1k SFT rows.

use crate::cmd::Ctx;
use crate::launcher;
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

/// Public entry point — wired from `bin/glacier.rs`.
pub fn run(ctx: &Ctx, dataset: &Path, dry_run: bool) -> Result<()> {
    if !dry_run {
        bail!("real SFT training is not implemented; pass --dry-run");
    }

    let py = launcher::resolve_python(ctx, None);
    let script = ctx.root.join("workers/python/train_sft.py");
    if !script.exists() {
        bail!("worker not found: {}", script.display());
    }

    let abs_dataset = if dataset.is_absolute() {
        dataset.to_path_buf()
    } else {
        ctx.root.join(dataset)
    };

    let mut cmd = Command::new(&py);
    cmd.arg(&script)
        .arg("--dataset")
        .arg(&abs_dataset)
        .arg("--dry-run")
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string());

    let status = cmd
        .status()
        .with_context(|| format!("spawning {} {}", py.display(), script.display()))?;

    if !status.success() {
        bail!(
            "train-sft worker exited with code {}",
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
        // `dry_run = false` must error before touching Python.
        let tmp =
            std::env::temp_dir().join(format!("glacier-train-sft-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).ok();
        let ctx = ctx_for(tmp.clone());
        let dataset = tmp.join("does-not-need-to-exist.jsonl");
        let err = run(&ctx, &dataset, false).expect_err("must refuse non-dry-run");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("not implemented") || msg.contains("--dry-run"),
            "expected refusal message, got {msg}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
