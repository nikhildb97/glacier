use super::Ctx;
use anyhow::Result;
use tracing::info;

pub fn run(ctx: &Ctx) -> Result<()> {
    for sub in [
        "state",
        "state/backups",
        "artifacts/runs",
        "artifacts/models",
        "data/raw",
        "data/labeled",
        "data/splits",
        "configs/experiments",
    ] {
        std::fs::create_dir_all(ctx.root.join(sub))?;
    }
    let _ = ctx.db()?; // applies schema
    info!("initialized at {}", ctx.root.display());
    println!("ok: state/glacier.db ready, artifacts/ and data/ scaffolded");
    Ok(())
}
