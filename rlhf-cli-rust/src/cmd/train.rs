use super::Ctx;
use crate::launcher;
use anyhow::Result;
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum TrainCmd {
    /// Supervised fine-tune (TRL SFTTrainer + PEFT LoRA).
    Sft {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        python: Option<PathBuf>,
        /// Optional human-readable note recorded on the run row.
        #[arg(long)]
        note: Option<String>,
        /// Enqueue for a background `rlhf worker --lane …` to pick up instead of running inline.
        #[arg(long, default_value_t = false)]
        queue: bool,
        #[arg(long, default_value = "default")]
        lane: String,
        /// Worker daemon auto-retries up to N times on non-zero exit. Only effective with --queue.
        #[arg(long, default_value_t = 0)]
        max_retries: u32,
    },
    /// Preference fine-tune (TRL DPOTrainer + PEFT LoRA) — links to a parent SFT run.
    Dpo {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        python: Option<PathBuf>,
        /// Run id (or prefix) of the SFT adapter this DPO builds on.
        #[arg(long = "from-sft")]
        from_sft: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long, default_value_t = false)]
        queue: bool,
        #[arg(long, default_value = "default")]
        lane: String,
        #[arg(long, default_value_t = 0)]
        max_retries: u32,
    },
    /// Reward-model head trainer (sentence-transformer + tiny MLP, DPO-style loss).
    Reward {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        python: Option<PathBuf>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long, default_value_t = false)]
        queue: bool,
        #[arg(long, default_value = "default")]
        lane: String,
        #[arg(long, default_value_t = 0)]
        max_retries: u32,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: TrainCmd) -> Result<()> {
    match cmd {
        TrainCmd::Sft {
            config,
            python,
            note,
            queue,
            lane,
            max_retries,
        } => fire(
            ctx,
            "sft",
            "rlhf.workers.sft",
            &config,
            python,
            None,
            note.as_deref(),
            vec![],
            queue,
            &lane,
            max_retries,
        ),
        TrainCmd::Dpo {
            config,
            python,
            from_sft,
            note,
            queue,
            lane,
            max_retries,
        } => {
            let (parent_id, extra_args) = match from_sft {
                Some(id_in) => {
                    let parent = crate::cmd::run::resolve_id(ctx, &id_in)?;
                    let adapter = ctx
                        .root
                        .join("artifacts/runs")
                        .join(&parent)
                        .join("checkpoints");
                    let extras = vec![
                        "--parent-adapter".into(),
                        adapter.to_string_lossy().to_string(),
                    ];
                    (Some(parent), extras)
                }
                None => (None, vec![]),
            };
            fire(
                ctx,
                "dpo",
                "rlhf.workers.dpo",
                &config,
                python,
                parent_id.as_deref(),
                note.as_deref(),
                extra_args,
                queue,
                &lane,
                max_retries,
            )
        }
        TrainCmd::Reward {
            config,
            python,
            note,
            queue,
            lane,
            max_retries,
        } => fire(
            ctx,
            "reward",
            "rlhf.workers.reward",
            &config,
            python,
            None,
            note.as_deref(),
            vec![],
            queue,
            &lane,
            max_retries,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn fire(
    ctx: &Ctx,
    kind: &str,
    module: &str,
    config: &std::path::Path,
    python: Option<PathBuf>,
    parent: Option<&str>,
    note: Option<&str>,
    extra_args: Vec<String>,
    queue: bool,
    lane: &str,
    max_retries: u32,
) -> Result<()> {
    let spec = launcher::Spec {
        kind,
        module,
        config,
        python,
        parent_run_id: parent,
        dataset_hash: None,
        note,
        extra_args,
    };
    if queue {
        let id = launcher::enqueue_with_retries(ctx, spec, lane, max_retries)?;
        println!(
            "queued run {id} on lane {lane}  max_retries={max_retries}"
        );
    } else {
        if max_retries > 0 {
            println!("--max-retries is only effective with --queue; ignoring for foreground run");
        }
        launcher::launch(ctx, spec)?;
    }
    Ok(())
}
