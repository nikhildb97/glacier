//! `glacier dashboard` — launch the Streamlit demo dashboard.
//!
//! Shells out to `python -m streamlit run workers/python/dashboard.py` using
//! the same Python interpreter resolution as the score-rewards/update-routing-stats
//! workers (prefer `rlhf/.venv/bin/python`, else `python3`).
//!
//! This is intentionally separate from `rlhf serve dashboard`, which serves the
//! *training* control-plane dashboard at `rlhf/workers/dashboard.py` on port
//! 8502. The two surfaces don't overlap — keep them independent.

use crate::cmd::Ctx;
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn resolve_python(ctx: &Ctx) -> PathBuf {
    let venv = ctx.root.join("rlhf/.venv/bin/python");
    if venv.exists() {
        venv
    } else {
        PathBuf::from("python3")
    }
}

/// Returns true if `<py> -c "import streamlit"` succeeds with exit 0.
fn streamlit_available(py: &std::path::Path) -> bool {
    Command::new(py)
        .args(["-c", "import streamlit"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Launch the Streamlit dashboard. Streams stdout/stderr to the user's terminal.
/// Exit code is the streamlit child's exit code.
pub fn run(ctx: &Ctx, port: u16, no_open: bool) -> Result<()> {
    let py = resolve_python(ctx);
    if !streamlit_available(&py) {
        bail!(
            "streamlit not installed in {}. Install with: {} -m pip install streamlit pandas altair",
            py.display(),
            py.display()
        );
    }

    let script = ctx.root.join("workers/python/dashboard.py");
    if !script.exists() {
        bail!("dashboard script not found at {}", script.display());
    }

    println!(
        "Glacier dashboard starting at http://localhost:{port} (script: {})",
        script.display()
    );

    let mut cmd = Command::new(&py);
    cmd.arg("-m")
        .arg("streamlit")
        .arg("run")
        .arg(&script)
        .arg("--server.port")
        .arg(port.to_string())
        .arg("--server.headless")
        .arg("true")
        .arg("--server.runOnSave")
        .arg("true");
    if no_open {
        // Streamlit auto-opens a browser unless --browser.gatherUsageStats false
        // and --server.headless true are set. We already set headless true; this
        // is just a defensive belt-and-suspenders for environments that override it.
        cmd.arg("--browser.gatherUsageStats").arg("false");
    }

    let mut child = cmd
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .spawn()
        .with_context(|| format!("spawn {}", py.display()))?;

    let status = child.wait().with_context(|| "waiting on streamlit")?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}
