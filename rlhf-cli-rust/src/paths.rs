use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};

pub fn resolve_root(arg: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = arg {
        return Ok(p.canonicalize()?);
    }
    if let Ok(env) = std::env::var("GLACIER_ROOT") {
        return Ok(PathBuf::from(env).canonicalize()?);
    }
    // Walk up from CWD looking for a Cargo.toml that mentions rlhf-cli-rust.
    let mut cur = std::env::current_dir()?;
    loop {
        let marker = cur.join("Cargo.toml");
        if marker.exists() {
            let txt = std::fs::read_to_string(&marker).unwrap_or_default();
            if txt.contains("rlhf-cli-rust") {
                return Ok(cur);
            }
        }
        if !cur.pop() {
            break;
        }
    }
    Err(anyhow!(
        "could not locate repo root; pass --root or set GLACIER_ROOT"
    ))
}
