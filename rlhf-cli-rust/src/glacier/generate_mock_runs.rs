//! `glacier generate-mock-runs --all-prompts | --prompt-id <id>` — fan every
//! selected prompt across the 5 base video models, producing one deterministic
//! `mock_runs` row per `(prompt, model)` pair.
//!
//! Architecture (per CLAUDE.md "CLI/SQLite contract"):
//!
//! 1. Rust builds a per-batch `artifacts/glacier/runs/<ulid>/` directory plus a
//!    tiny `config.yaml` carrying `db_path` and the selector.
//! 2. Rust spawns `python -m rlhf.workers.glacier.mock_gen` with that config.
//!    The worker opens SQLite **read-only**, enumerates (prompt × model) pairs,
//!    samples a deterministic cost/latency/quality per pair, and emits one
//!    `mock_run` event per pair to `events.jsonl`.
//! 3. After the worker exits cleanly, Rust reads `events.jsonl` and is the sole
//!    writer to `mock_runs` (per the only-Rust-writes contract). `UNIQUE(prompt_id,
//!    model_id)` makes the writes idempotent across re-runs.

use crate::cmd::Ctx;
use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use rusqlite::params;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Command;
use ulid::Ulid;

/// Which prompts to fan across the 5 base models.
#[derive(Debug, Clone)]
pub enum Selector {
    All,
    Prompt(String),
}

/// Entry point — wired from `src/bin/glacier.rs`.
pub fn run(ctx: &Ctx, selector: Selector) -> Result<()> {
    let batch_id = Ulid::new().to_string();

    // 1. Provision the per-batch artifact dir + config.yaml.
    let artifact_dir = ctx
        .root
        .join("artifacts")
        .join("glacier")
        .join("runs")
        .join(&batch_id);
    std::fs::create_dir_all(&artifact_dir)
        .with_context(|| format!("creating {}", artifact_dir.display()))?;

    let db_path = ctx.db_path();
    let db_path_str = db_path
        .to_str()
        .ok_or_else(|| anyhow!("db_path is not UTF-8: {}", db_path.display()))?;

    let config_path = artifact_dir.join("config.yaml");
    let mut cfg_yaml = String::new();
    cfg_yaml.push_str(&format!("db_path: {}\n", yaml_scalar(db_path_str)));
    match &selector {
        Selector::All => {
            cfg_yaml.push_str("selector:\n  kind: all\n");
        }
        Selector::Prompt(id) => {
            cfg_yaml.push_str("selector:\n  kind: prompt_id\n");
            cfg_yaml.push_str(&format!("  value: {}\n", yaml_scalar(id)));
        }
    }
    {
        let mut f = std::fs::File::create(&config_path)
            .with_context(|| format!("creating {}", config_path.display()))?;
        f.write_all(cfg_yaml.as_bytes())?;
    }

    // 2. Resolve Python interpreter — prefer the project venv if it exists.
    let py = {
        let venv = ctx.root.join("rlhf/.venv/bin/python");
        if venv.exists() {
            venv
        } else {
            PathBuf::from("python3")
        }
    };

    // 3. Stream stdout/stderr to the user's terminal so progress is visible.
    println!(
        "glacier generate-mock-runs: batch={} python={} cfg={}",
        batch_id,
        py.display(),
        config_path.display()
    );
    let status = Command::new(&py)
        .arg("-m")
        .arg("rlhf.workers.glacier.mock_gen")
        .arg("--run-id")
        .arg(&batch_id)
        .arg("--config")
        .arg(&config_path)
        .arg("--artifact-dir")
        .arg(&artifact_dir)
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawning {} -m rlhf.workers.glacier.mock_gen", py.display()))?;

    if !status.success() {
        bail!(
            "mock_gen worker exited with code {} (events: {})",
            status.code().unwrap_or(-1),
            artifact_dir.join("events.jsonl").display()
        );
    }

    // 4. Replay events.jsonl into `mock_runs` — Rust is the only writer.
    let events_path = artifact_dir.join("events.jsonl");
    let file = std::fs::File::open(&events_path)
        .with_context(|| format!("opening {}", events_path.display()))?;
    let reader = BufReader::new(file);

    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO mock_runs
            (run_id, prompt_id, model_id, mock_video_url,
             cost, latency_ms, quality, reliability_ok, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;

    let mut seen: u64 = 0;
    let mut inserted: u64 = 0;
    let now = Utc::now().to_rfc3339();

    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let line = line_res
            .with_context(|| format!("reading {} line {}", events_path.display(), line_no))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
            anyhow!(
                "{} line {}: invalid JSON: {}",
                events_path.display(),
                line_no,
                e
            )
        })?;
        let kind = row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if kind != "mock_run" {
            continue;
        }
        seen += 1;

        let prompt_id = require_str(&row, "prompt_id", line_no, &events_path)?;
        let model_id = require_str(&row, "model_id", line_no, &events_path)?;
        let mock_video_url = row
            .get("mock_video_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let cost = require_f64(&row, "cost", line_no, &events_path)?;
        let latency_ms = require_f64(&row, "latency_ms", line_no, &events_path)?;
        let quality = require_f64(&row, "quality", line_no, &events_path)?;
        let reliability_ok = row
            .get("reliability_ok")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| {
                anyhow!(
                    "{} line {}: missing/invalid 'reliability_ok'",
                    events_path.display(),
                    line_no
                )
            })?;

        // Per-row ULID — `UNIQUE(prompt_id, model_id)` guarantees idempotency
        // even though each row gets a fresh id on every invocation.
        let run_id = Ulid::new().to_string();
        let n = stmt.execute(params![
            run_id,
            prompt_id,
            model_id,
            mock_video_url,
            cost,
            latency_ms,
            quality,
            reliability_ok,
            now,
        ])?;
        if n > 0 {
            inserted += 1;
        }
    }

    let skipped = seen.saturating_sub(inserted);
    println!(
        "generated {} runs ({} new, {} skipped duplicates), run_id={}",
        seen, inserted, skipped, batch_id
    );
    Ok(())
}

fn require_str(
    row: &serde_json::Value,
    key: &str,
    line_no: usize,
    path: &std::path::Path,
) -> Result<String> {
    row.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            anyhow!(
                "{} line {}: missing/invalid string field '{}'",
                path.display(),
                line_no,
                key
            )
        })
}

fn require_f64(
    row: &serde_json::Value,
    key: &str,
    line_no: usize,
    path: &std::path::Path,
) -> Result<f64> {
    row.get(key).and_then(|v| v.as_f64()).ok_or_else(|| {
        anyhow!(
            "{} line {}: missing/invalid number field '{}'",
            path.display(),
            line_no,
            key
        )
    })
}

/// Emit a YAML scalar safely. Single-quoted form escapes embedded single quotes
/// by doubling. Sufficient for our two scalar slots (db_path, prompt_id).
fn yaml_scalar(s: &str) -> String {
    let escaped = s.replace('\'', "''");
    format!("'{}'", escaped)
}
