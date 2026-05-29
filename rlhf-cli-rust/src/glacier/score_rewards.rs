//! `glacier score-rewards` — compute the composite reward for every feedback
//! row and write it back to `mock_runs.reward`.
//!
//! Architecture (mirrors `generate_mock_runs.rs` per CLAUDE.md
//! "CLI/SQLite contract"):
//!
//! 1. Rust provisions `artifacts/glacier/runs/<ulid>/` + a `config.yaml`
//!    carrying `db_path`.
//! 2. Rust spawns `python -m rlhf.workers.glacier.score` with that config.
//!    The worker opens SQLite **read-only**, joins feedback x mock_runs x
//!    prompts, computes per-row `reward` via the formula ported from
//!    `apps/api-go/cmd/api/routing_feedback.go::ComputeRoutingReward`, and
//!    emits one `reward` event per scored row to `events.jsonl`.
//! 3. After the worker exits cleanly, Rust reads `events.jsonl` and is the
//!    sole writer to `mock_runs.reward`. Re-runs are idempotent because the
//!    formula is a pure function of (rlhf_score, rating, latency_ms, cost,
//!    use_case) and the UPDATE overwrites with the same value.
//!
//! The pure math helpers (`latency_comp`, `cost_comp`, `compose_reward`,
//! `rlhf_comp_from`) are pub(crate) and exercised by the in-module tests.

use crate::cmd::Ctx;
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::params;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Command;
use ulid::Ulid;

// ── Reward formula constants (port from Go) ────────────────────────────────
// Must match apps/api-go/cmd/api/routing_feedback.go rewardWeight* constants.
pub(crate) const W_RLHF: f64 = 0.60;
pub(crate) const W_LAT: f64 = 0.20;
pub(crate) const W_COST: f64 = 0.20;

/// Default component value when normalization is degenerate (single row in
/// a use_case). Matches the Go "unknown -> 0.70" fallback.
#[allow(dead_code)]
pub(crate) const DEGEN_COMP: f64 = 0.70;

/// Resolve the rlhf component from the two feedback signals. `None` means
/// "skip this row" — the row has neither an `rlhf_score` nor a `rating` so we
/// cannot produce a meaningful reward.
#[allow(dead_code)]
pub(crate) fn rlhf_comp_from(rlhf_score: Option<f64>, rating: Option<i64>) -> Option<f64> {
    if let Some(s) = rlhf_score {
        return Some(s);
    }
    if let Some(r) = rating {
        // 1 -> 0.0, 5 -> 1.0. Matches the worker's `(rating - 1) / 4.0`.
        return Some((r as f64 - 1.0) / 4.0);
    }
    None
}

/// Per-use_case min-max normalization for latency, inverted so lower latency
/// produces a higher comp. `n` is the number of scored rows in the bucket;
/// `n <= 1` is the degenerate case and falls back to `DEGEN_COMP`.
#[allow(dead_code)]
pub(crate) fn latency_comp(latency_ms: f64, lat_min: f64, lat_max: f64, n: usize) -> f64 {
    if n <= 1 {
        return DEGEN_COMP;
    }
    norm_comp(latency_ms, lat_min, lat_max)
}

/// Per-use_case min-max normalization for cost, inverted so lower cost
/// produces a higher comp. Same degenerate fallback as `latency_comp`.
#[allow(dead_code)]
pub(crate) fn cost_comp(cost: f64, cost_min: f64, cost_max: f64, n: usize) -> f64 {
    if n <= 1 {
        return DEGEN_COMP;
    }
    norm_comp(cost, cost_min, cost_max)
}

/// Compose the final reward from the three components. Clamped to [0, 1] to
/// match the Go `clampF(..., 0, 1)` call on the composite result.
///
/// The launcher itself does not call this — the Python worker already
/// computes the composite and writes it into the `reward` event. The function
/// lives here so the formula port is independently testable from Rust and so
/// any future Rust-side scoring path (e.g. unit-test scaffolding for
/// `recommend`) can re-use the identical math.
#[allow(dead_code)]
pub(crate) fn compose_reward(rlhf: f64, lat: f64, cost: f64) -> f64 {
    clamp(W_RLHF * rlhf + W_LAT * lat + W_COST * cost, 0.0, 1.0)
}

#[allow(dead_code)]
fn norm_comp(value: f64, lo: f64, hi: f64) -> f64 {
    let span = (hi - lo).max(1.0);
    let norm = clamp((value - lo) / span, 0.0, 1.0);
    1.0 - norm
}

#[allow(dead_code)]
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Entry point — wired from `src/bin/glacier.rs`.
pub fn run(ctx: &Ctx) -> Result<()> {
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
    let cfg_yaml = format!("db_path: {}\n", yaml_scalar(db_path_str));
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

    println!(
        "glacier score-rewards: batch={} python={} cfg={}",
        batch_id,
        py.display(),
        config_path.display()
    );
    let status = Command::new(&py)
        .arg("-m")
        .arg("rlhf.workers.glacier.score")
        .arg("--run-id")
        .arg(&batch_id)
        .arg("--config")
        .arg(&config_path)
        .arg("--artifact-dir")
        .arg(&artifact_dir)
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawning {} -m rlhf.workers.glacier.score", py.display()))?;

    if !status.success() {
        bail!(
            "score worker exited with code {} (events: {})",
            status.code().unwrap_or(-1),
            artifact_dir.join("events.jsonl").display()
        );
    }

    // 3. Replay `reward` events into `mock_runs.reward`. Rust is the only
    //    writer. Idempotent: same input -> same reward -> same UPDATE value.
    let events_path = artifact_dir.join("events.jsonl");
    let file = std::fs::File::open(&events_path)
        .with_context(|| format!("opening {}", events_path.display()))?;
    let reader = BufReader::new(file);

    let conn = ctx.db()?;
    let mut stmt = conn.prepare("UPDATE mock_runs SET reward = ?1 WHERE run_id = ?2")?;

    let mut scored: u64 = 0;
    let mut skipped: u64 = 0;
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
        if kind == "end" {
            if let Some(s) = row.get("skipped").and_then(|v| v.as_u64()) {
                skipped = s;
            }
            continue;
        }
        if kind != "reward" {
            continue;
        }

        let run_id = row
            .get("run_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow!(
                    "{} line {}: reward event missing 'run_id'",
                    events_path.display(),
                    line_no
                )
            })?
            .to_string();
        let reward = row.get("reward").and_then(|v| v.as_f64()).ok_or_else(|| {
            anyhow!(
                "{} line {}: reward event missing numeric 'reward'",
                events_path.display(),
                line_no
            )
        })?;

        stmt.execute(params![reward, run_id])?;
        scored += 1;
    }

    println!(
        "scored {} runs (skipped {}), batch run_id={}",
        scored, skipped, batch_id
    );
    Ok(())
}

/// Emit a YAML scalar safely. Single-quoted form escapes embedded single
/// quotes by doubling. Sufficient for our one scalar slot (db_path).
fn yaml_scalar(s: &str) -> String {
    let escaped = s.replace('\'', "''");
    format!("'{}'", escaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All assertions in this module use this tolerance to match "within 1e-9
    /// of what the Go formula would produce."
    const EPS: f64 = 1e-9;

    fn approx_eq(a: f64, b: f64) {
        assert!(
            (a - b).abs() < EPS,
            "expected {} ~= {} (diff {})",
            a,
            b,
            (a - b).abs()
        );
    }

    // 1. Pure rlhf, both normalizations are degenerate (single row in bucket)
    // → both comps fall back to 0.70.
    #[test]
    fn degenerate_single_row_falls_back_to_default_comp() {
        let rlhf = rlhf_comp_from(Some(0.80), None).unwrap();
        let lat = latency_comp(123.0, 0.0, 0.0, 1);
        let cost = cost_comp(7.5, 0.0, 0.0, 1);
        approx_eq(lat, DEGEN_COMP);
        approx_eq(cost, DEGEN_COMP);
        let r = compose_reward(rlhf, lat, cost);
        // 0.60*0.80 + 0.20*0.70 + 0.20*0.70 = 0.48 + 0.14 + 0.14 = 0.76
        approx_eq(r, 0.76);
    }

    // 2. Multi-row latency normalization with clear min/max. Min row has
    // best (= highest) latency comp; max row has worst (= 0.0).
    #[test]
    fn multi_row_latency_min_max() {
        let n = 3;
        let lo = 1_000.0;
        let hi = 5_000.0;
        approx_eq(latency_comp(lo, lo, hi, n), 1.0);
        approx_eq(latency_comp(hi, lo, hi, n), 0.0);
        // midpoint -> 0.5
        approx_eq(latency_comp(3_000.0, lo, hi, n), 0.5);
        // below lo clamps to comp=1; above hi clamps to comp=0
        approx_eq(latency_comp(0.0, lo, hi, n), 1.0);
        approx_eq(latency_comp(99_999.0, lo, hi, n), 0.0);
    }

    // 3. Multi-row cost normalization, same shape. Note: the per-use_case
    // span has a floor of 1.0 per the plan spec
    // (`max(cost_max - cost_min, 1.0)`), so for cost values whose absolute
    // spread is sub-unit, the effective denominator is 1.0 and the comp at
    // `hi` lands above zero. This matches the Go formula's behavior because
    // Go's cost path uses an absolute reference (`costRefUSD = 5.0`), not a
    // per-batch min-max — both formulas are intentionally insensitive to
    // tiny price deltas.
    #[test]
    fn multi_row_cost_min_max() {
        let n = 4;
        let lo = 0.10;
        let hi = 0.90;
        // span = max(0.80, 1.0) = 1.0
        approx_eq(cost_comp(lo, lo, hi, n), 1.0);
        // (0.90 - 0.10) / 1.0 = 0.80  ->  comp = 0.20
        approx_eq(cost_comp(hi, lo, hi, n), 0.20);
        // (0.50 - 0.10) / 1.0 = 0.40  ->  comp = 0.60
        approx_eq(cost_comp(0.50, lo, hi, n), 0.60);
        // Sanity: when the spread is wide enough to clear the floor, the
        // normalization behaves like ordinary min-max.
        approx_eq(cost_comp(3.0, 1.0, 5.0, n), 0.5);
        approx_eq(cost_comp(5.0, 1.0, 5.0, n), 0.0);
    }

    // 4. Both norms multi-row, blended composite. Reproduce the Go formula
    // by hand: 0.60*rlhf + 0.20*(1-lat_norm) + 0.20*(1-cost_norm).
    // Latency span is large enough to clear the 1.0 floor; cost span isn't
    // (matching what the smoke fixture sees in practice), so we exercise
    // both regimes in one composite.
    #[test]
    fn multi_row_blended_composite() {
        let rlhf = rlhf_comp_from(Some(0.75), None).unwrap();
        // latency: value=2000, range=[1000, 5000] -> norm=0.25, comp=0.75
        let lat = latency_comp(2_000.0, 1_000.0, 5_000.0, 3);
        approx_eq(lat, 0.75);
        // cost: value=0.30, range=[0.10, 0.90] -> span floored at 1.0,
        //        norm = (0.30 - 0.10) / 1.0 = 0.20, comp = 0.80
        let cost = cost_comp(0.30, 0.10, 0.90, 3);
        approx_eq(cost, 0.80);
        let r = compose_reward(rlhf, lat, cost);
        // 0.60*0.75 + 0.20*0.75 + 0.20*0.80 = 0.45 + 0.15 + 0.16 = 0.76
        approx_eq(r, 0.76);
    }

    // 5. rlhf_score=None, rating=5 -> derived 1.0; sanity-check composite
    // matches the all-multi-row blend.
    #[test]
    fn rating_five_yields_unity_rlhf_comp() {
        let rlhf = rlhf_comp_from(None, Some(5)).unwrap();
        approx_eq(rlhf, 1.0);
        // rating=1 -> 0.0, rating=3 -> 0.5.
        approx_eq(rlhf_comp_from(None, Some(1)).unwrap(), 0.0);
        approx_eq(rlhf_comp_from(None, Some(3)).unwrap(), 0.5);
        // Blend it with both comps degenerate to lock the composite math.
        let lat = latency_comp(0.0, 0.0, 0.0, 1);
        let cost = cost_comp(0.0, 0.0, 0.0, 1);
        let r = compose_reward(rlhf, lat, cost);
        // 0.60*1.0 + 0.20*0.70 + 0.20*0.70 = 0.60 + 0.14 + 0.14 = 0.88
        approx_eq(r, 0.88);
    }

    // 6. rlhf_score=None AND rating=None -> Option::None -> skip signal.
    #[test]
    fn no_signal_returns_none() {
        assert!(rlhf_comp_from(None, None).is_none());
    }

    // Extra: composite is clamped to [0, 1]. Defensive — matches the Go
    // `clampF(..., 0, 1)` on the composite, even though with comps in [0, 1]
    // it's unreachable.
    #[test]
    fn composite_is_clamped() {
        assert!(compose_reward(2.0, 2.0, 2.0) <= 1.0);
        assert!(compose_reward(-1.0, -1.0, -1.0) >= 0.0);
    }
}
