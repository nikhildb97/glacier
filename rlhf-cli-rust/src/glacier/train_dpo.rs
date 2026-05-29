//! `glacier train-dpo` — dry-run trainer entry that delegates to the Python
//! stub at `workers/python/train_dpo.py`.
//!
//! Real DPO training is intentionally **not** implemented here. The Python stub
//! validates the dataset shape, prints a config block describing what a real
//! training run would do, and exits 0. When `--dry-run` is absent (or set to
//! false) this module errors out cleanly — we will land real DPO only after
//! the SFT-tuned base model exists, the PyTorch/TRL stack is wired, and we
//! have ≥ 500 preference pairs for a stable DPO signal.
//!
//! DPO comes *after* SFT in the bridge plan, never before — see `export_sft`
//! + `train_sft` for the SFT side. The Python stub here also surfaces the
//! "starting checkpoint should be the SFT-tuned adapter" expectation in its
//! config block so a future runner picks up `Qwen2.5-0.5B-SFT` (the SFT
//! output of train_sft) rather than reinitializing from the base model.

use crate::cmd::Ctx;
use crate::launcher;
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::Command;

/// Public entry point — wired from `bin/glacier.rs`.
pub fn run(ctx: &Ctx, dataset: &Path, dry_run: bool) -> Result<()> {
    if !dry_run {
        bail!("real DPO training is not implemented; pass --dry-run");
    }

    let py = launcher::resolve_python(ctx, None);
    let script = ctx.root.join("workers/python/train_dpo.py");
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
            "train-dpo worker exited with code {}",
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
            std::env::temp_dir().join(format!("glacier-train-dpo-test-{}", std::process::id()));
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
