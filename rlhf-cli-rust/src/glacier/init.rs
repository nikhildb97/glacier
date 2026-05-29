use crate::cmd::Ctx;
use anyhow::Result;
use tracing::info;

/// `glacier init` — opens `state/glacier.db` (which triggers `apply_migrations`
/// and the glacier schema + seed via `db::open`), then ensures the glacier
/// artifact directories exist. Idempotent: re-running is a no-op.
pub fn run(ctx: &Ctx) -> Result<()> {
    // Touching ctx.db() applies SCHEMA + SCHEMA_GLACIER + seed + migrations.
    let _ = ctx.db()?;
    for sub in [
        "data/glacier",
        "artifacts/glacier/runs",
        "artifacts/glacier/reports",
    ] {
        std::fs::create_dir_all(ctx.root.join(sub))?;
    }
    info!("glacier initialized at {}", ctx.root.display());
    println!("ok: glacier ready");
    Ok(())
}
