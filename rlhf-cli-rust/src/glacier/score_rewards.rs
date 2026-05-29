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
use crate::glacier::schemas::reward::RewardScore;
use crate::glacier::schemas::Validate;
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::params;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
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

// ---------------------------------------------------------------------------
// v2 mode — composite_v2 scorer that drives `workers/python/score_rewards.py`.
//
// The v1 path above is untouched: it runs against SQLite + `mock_runs.reward`
// and remains the target of `make glacier-smoke`. The v2 path is JSONL-only
// (inputs and outputs), no SQLite writes — Rust just orchestrates, validates
// the output, and prints a summary.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct V2Inputs {
    pub runs: Option<PathBuf>,
    pub user_feedback: Option<PathBuf>,
    pub operator_feedback: Option<PathBuf>,
    pub models: Option<PathBuf>,
    pub prompts: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    V1,
    V2,
}

/// Mode detection. The four input JSONLs must be all-or-nothing — passing
/// some but not others is a user error, since the v1 path can't take them
/// at all and the v2 path needs every one.
pub fn detect_mode(inputs: &V2Inputs) -> Result<Mode> {
    let flags = [
        ("--runs", inputs.runs.is_some()),
        ("--user-feedback", inputs.user_feedback.is_some()),
        ("--operator-feedback", inputs.operator_feedback.is_some()),
        ("--models", inputs.models.is_some()),
    ];
    let set: Vec<&str> = flags.iter().filter(|(_, v)| *v).map(|(n, _)| *n).collect();
    let missing: Vec<&str> = flags.iter().filter(|(_, v)| !*v).map(|(n, _)| *n).collect();
    match set.len() {
        0 => {
            if inputs.out.is_some() || inputs.prompts.is_some() || inputs.method.is_some() {
                bail!(
                    "v2 score-rewards requires all four of --runs, --user-feedback, \
                     --operator-feedback, --models when --out / --prompts / --method is set"
                );
            }
            Ok(Mode::V1)
        }
        4 => Ok(Mode::V2),
        _ => bail!(
            "v2 score-rewards needs all four input flags or none; \
             provided: [{}]; missing: [{}]",
            set.join(", "),
            missing.join(", "),
        ),
    }
}

/// Dispatch from `bin/glacier.rs` — switches between v1 (SQLite) and v2
/// (JSONL) based on which flags are present.
pub fn run_dispatch(ctx: &Ctx, inputs: V2Inputs) -> Result<()> {
    match detect_mode(&inputs)? {
        Mode::V1 => run(ctx),
        Mode::V2 => run_v2(ctx, inputs),
    }
}

fn resolve_python(ctx: &Ctx) -> PathBuf {
    let venv = ctx.root.join("rlhf/.venv/bin/python");
    if venv.exists() {
        venv
    } else {
        PathBuf::from("python3")
    }
}

fn ensure_non_empty_file(label: &str, path: &Path) -> Result<()> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("{}: missing input file {}", label, path.display()))?;
    if meta.len() == 0 {
        bail!("{}: input file {} is empty", label, path.display());
    }
    Ok(())
}

fn count_lines(path: &Path) -> Result<usize> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("counting lines in {}", path.display()))?;
    let mut n = 0;
    for line in BufReader::new(file).lines() {
        let line = line?;
        if !line.trim().is_empty() {
            n += 1;
        }
    }
    Ok(n)
}

fn run_v2(ctx: &Ctx, inputs: V2Inputs) -> Result<()> {
    let runs_path = inputs.runs.as_ref().expect("guarded by detect_mode");
    let user_path = inputs.user_feedback.as_ref().expect("guarded");
    let op_path = inputs.operator_feedback.as_ref().expect("guarded");
    let models_path = inputs.models.as_ref().expect("guarded");

    ensure_non_empty_file("--runs", runs_path)?;
    ensure_non_empty_file("--user-feedback", user_path)?;
    ensure_non_empty_file("--operator-feedback", op_path)?;
    ensure_non_empty_file("--models", models_path)?;
    if let Some(p) = &inputs.prompts {
        ensure_non_empty_file("--prompts", p)?;
    }

    let batch_id = Ulid::new().to_string();
    let out_path = match &inputs.out {
        Some(p) => p.clone(),
        None => ctx
            .root
            .join("artifacts/glacier/rewards")
            .join(format!("scores-{batch_id}.jsonl")),
    };
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }

    let method = inputs
        .method
        .clone()
        .unwrap_or_else(|| "composite_v2".to_string());

    let py = resolve_python(ctx);
    println!(
        "glacier score-rewards (v2): batch={} python={} out={}",
        batch_id,
        py.display(),
        out_path.display()
    );

    let script = ctx.root.join("workers/python/score_rewards.py");
    if !script.exists() {
        bail!("worker not found: {}", script.display());
    }
    let mut cmd = Command::new(&py);
    cmd.arg(&script)
        .arg("--runs")
        .arg(runs_path)
        .arg("--user-feedback")
        .arg(user_path)
        .arg("--operator-feedback")
        .arg(op_path)
        .arg("--models")
        .arg(models_path)
        .arg("--out")
        .arg(&out_path)
        .arg("--run-id")
        .arg(&batch_id)
        .arg("--method")
        .arg(&method)
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string());
    if let Some(p) = &inputs.prompts {
        cmd.arg("--prompts").arg(p);
    }
    let status = cmd
        .status()
        .with_context(|| format!("spawning {} {}", py.display(), script.display()))?;
    if !status.success() {
        bail!(
            "v2 worker exited with code {} (out: {})",
            status.code().unwrap_or(-1),
            out_path.display()
        );
    }

    // Parse + validate the output, then render the Rust-side summary block.
    let file = std::fs::File::open(&out_path)
        .with_context(|| format!("opening {}", out_path.display()))?;
    let mut rows: Vec<RewardScore> = Vec::new();
    for (idx, line_res) in BufReader::new(file).lines().enumerate() {
        let line =
            line_res.with_context(|| format!("reading {} line {}", out_path.display(), idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: RewardScore = serde_json::from_str(trimmed).map_err(|e| {
            anyhow!(
                "{} line {}: invalid RewardScore JSON: {}",
                out_path.display(),
                idx + 1,
                e
            )
        })?;
        if let Err(errs) = row.validate() {
            bail!(
                "{} line {} failed schema validation: {}",
                out_path.display(),
                idx + 1,
                errs.join("; ")
            );
        }
        rows.push(row);
    }

    let input_counts = (
        count_lines(runs_path)?,
        count_lines(user_path)?,
        count_lines(op_path)?,
        count_lines(models_path)?,
    );
    let summary = render_v2_summary(&rows, input_counts, &out_path);
    print!("{summary}");
    Ok(())
}

/// Render the Rust-side summary block. Pure function over `rows` + a few
/// counters so tests can golden-string against it.
pub fn render_v2_summary(
    rows: &[RewardScore],
    input_counts: (usize, usize, usize, usize),
    out_path: &Path,
) -> String {
    let n = rows.len();
    let (mut sum, mut lo, mut hi) = (0.0f64, f64::INFINITY, f64::NEG_INFINITY);
    for r in rows {
        sum += r.reward;
        if r.reward < lo {
            lo = r.reward;
        }
        if r.reward > hi {
            hi = r.reward;
        }
    }
    let avg = if n > 0 { sum / n as f64 } else { 0.0 };

    // Per-model aggregates, BTreeMap so the ordering is deterministic when
    // multiple models tie on avg reward (and so the golden test is stable).
    let mut by_model: BTreeMap<String, (f64, usize)> = BTreeMap::new();
    for r in rows {
        let key = r
            .model_id
            .as_ref()
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let entry = by_model.entry(key).or_insert((0.0, 0));
        entry.0 += r.reward;
        entry.1 += 1;
    }
    let mut leaderboard: Vec<(String, f64, usize)> = by_model
        .into_iter()
        .map(|(k, (s, c))| (k, if c > 0 { s / c as f64 } else { 0.0 }, c))
        .collect();
    leaderboard.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    // Bucket explanations by the dominant signal source. Heuristic:
    //  - "operator-driven" if every per-axis source string starts with "operator".
    //  - "user+operator hybrid" if at least one operator(...) and one rating/
    //    rlhf_score/thumbs source appears.
    //  - "feedback-poor" otherwise (fallbacks dominate).
    let mut operator_only = 0usize;
    let mut hybrid = 0usize;
    let mut feedback_poor = 0usize;
    for r in rows {
        let e = r.explanation.as_deref().unwrap_or("");
        let axes: Vec<&str> = e.split(';').map(|s| s.trim()).collect();
        let has_operator = axes.iter().any(|a| a.contains("operator("));
        let has_user_sig = axes
            .iter()
            .any(|a| a.contains("rating(") || a.contains("thumbs(") || a.contains("rlhf_score("));
        let all_operator = axes
            .iter()
            .filter(|a| !a.is_empty())
            .all(|a| a.contains("operator("));
        if all_operator && !axes.is_empty() {
            operator_only += 1;
        } else if has_operator && has_user_sig {
            hybrid += 1;
        } else {
            feedback_poor += 1;
        }
    }

    let mut out = String::new();
    out.push_str("glacier score-rewards (v2)\n");
    out.push_str(&format!(
        "  inputs:    runs={}, user_fb={}, operator_fb={}, models={}\n",
        input_counts.0, input_counts.1, input_counts.2, input_counts.3,
    ));
    out.push_str(&format!(
        "  scored:    {} rows  ->  {}\n",
        n,
        out_path.display()
    ));
    out.push_str(&format!(
        "  avg reward {:.4} (range {:.2}..{:.2})\n",
        avg,
        if lo.is_finite() { lo } else { 0.0 },
        if hi.is_finite() { hi } else { 0.0 },
    ));
    out.push_str("  top models by avg reward:\n");
    for (i, (m, a, c)) in leaderboard.iter().take(5).enumerate() {
        out.push_str(&format!(
            "    {}. {:<24} {:.2}  ({} rows)\n",
            i + 1,
            m,
            a,
            c
        ));
    }
    out.push_str("  explanation traces (rolled up):\n");
    out.push_str(&format!(
        "    operator-driven (full operator scores):  {operator_only}\n"
    ));
    out.push_str(&format!(
        "    user+operator hybrid:                    {hybrid}\n"
    ));
    out.push_str(&format!(
        "    feedback-poor (fallbacks dominate):      {feedback_poor}\n"
    ));
    out
}

/// Re-expose the v2 8-axis formula in pure Rust for the Python<->Rust
/// equivalence test. Mirrors `workers/python/score_rewards.py::total_reward`.
#[allow(dead_code)]
pub(crate) fn v2_total(scores: [f64; 8]) -> f64 {
    crate::glacier::schemas::reward::v2_total(scores)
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

    // ---- v2 dispatch tests -----------------------------------------------

    fn v2_inputs_all() -> V2Inputs {
        V2Inputs {
            runs: Some(PathBuf::from("runs.jsonl")),
            user_feedback: Some(PathBuf::from("user.jsonl")),
            operator_feedback: Some(PathBuf::from("op.jsonl")),
            models: Some(PathBuf::from("models.jsonl")),
            prompts: None,
            out: None,
            method: None,
        }
    }

    #[test]
    fn v2_mode_detection_all_four_flags() {
        let m = detect_mode(&v2_inputs_all()).expect("v2 mode");
        assert_eq!(m, Mode::V2);
    }

    #[test]
    fn v2_mode_detection_none() {
        let m = detect_mode(&V2Inputs::default()).expect("v1 mode");
        assert_eq!(m, Mode::V1);
    }

    #[test]
    fn v2_mode_detection_mixed_errors() {
        let mut i = v2_inputs_all();
        i.models = None;
        let err = detect_mode(&i).expect_err("mixed flags must error");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("--models"),
            "error must name --models, got {msg}"
        );
    }

    fn make_row(model_id: &str, reward: f64, explanation: &str) -> RewardScore {
        use crate::glacier::schemas::reward::{
            METHOD_COMPOSITE_V2, V2_W_COST, V2_W_LATENCY, V2_W_USER_SAT,
        };
        use crate::glacier::schemas::{FeedbackId, ModelId, PromptId, RewardId, RunId};
        RewardScore {
            schema_version: "v1".to_string(),
            reward_id: RewardId::new("01HZX2Y3K4M5N6P7Q8R9S0T1RZ"),
            run_id: RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V0"),
            feedback_id: Some(FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1FZ")),
            reward,
            rlhf_component: reward,
            latency_component: reward,
            cost_component: reward,
            rlhf_weight: V2_W_USER_SAT,
            latency_weight: V2_W_LATENCY,
            cost_weight: V2_W_COST,
            use_case: None,
            method: METHOD_COMPOSITE_V2.to_string(),
            computed_at: "2026-05-29T00:00:00.000Z".to_string(),
            prompt_id: Some(PromptId::new("p1")),
            model_id: Some(ModelId::new(model_id)),
            total_reward: Some(reward),
            user_satisfaction_score: Some(reward),
            prompt_adherence_score: Some(reward),
            visual_quality_score: Some(reward),
            motion_quality_score: Some(reward),
            cost_efficiency_score: Some(reward),
            latency_score: Some(reward),
            reliability_score: Some(reward),
            safety_score: Some(reward),
            explanation: Some(explanation.to_string()),
        }
    }

    #[test]
    fn v2_summary_aggregates_correctly() {
        let rows = vec![
            // Two fully-operator-driven rows on `alpha`.
            make_row(
                "alpha",
                0.80,
                "user_satisfaction=operator(0.80); prompt_adherence=operator(0.80); \
                 visual_quality=operator(0.80); motion_quality=operator(0.80); \
                 cost_efficiency=operator(0.80); latency=operator(0.80); \
                 reliability=operator(0.80); safety=operator(0.80)",
            ),
            make_row(
                "alpha",
                0.60,
                "user_satisfaction=operator(0.60); prompt_adherence=operator(0.60); \
                 visual_quality=operator(0.60); motion_quality=operator(0.60); \
                 cost_efficiency=operator(0.60); latency=operator(0.60); \
                 reliability=operator(0.60); safety=operator(0.60)",
            ),
            // One feedback-poor row on `beta`.
            make_row(
                "beta",
                0.40,
                "user_satisfaction=baseline(0.50); prompt_adherence=run.outcome=success(0.70); \
                 visual_quality=run.quality/10; motion_quality=baseline(0.70); \
                 cost_efficiency=min-max(3 prompt runs); latency=baseline(0.70); \
                 reliability=model.base(0.90); safety=baseline(0.95)",
            ),
        ];
        let out_path = PathBuf::from("/tmp/test-summary.jsonl");
        let s = render_v2_summary(&rows, (3, 2, 2, 2), &out_path);
        let expected = "glacier score-rewards (v2)\n  \
                        inputs:    runs=3, user_fb=2, operator_fb=2, models=2\n  \
                        scored:    3 rows  ->  /tmp/test-summary.jsonl\n  \
                        avg reward 0.6000 (range 0.40..0.80)\n  \
                        top models by avg reward:\n    \
                        1. alpha                    0.70  (2 rows)\n    \
                        2. beta                     0.40  (1 rows)\n  \
                        explanation traces (rolled up):\n    \
                        operator-driven (full operator scores):  2\n    \
                        user+operator hybrid:                    0\n    \
                        feedback-poor (fallbacks dominate):      1\n";
        assert_eq!(
            s, expected,
            "summary block drifted from golden:\n--- got ---\n{s}\n--- expected ---\n{expected}\n"
        );
    }

    #[test]
    fn v2_total_matches_python_formula_on_fixed_input() {
        // All axes 0.5 -> total 0.5; mirrors Python's
        // `total_reward(dict.fromkeys(..., 0.5))`.
        assert!((v2_total([0.5; 8]) - 0.5).abs() < 1e-12);
        // Asymmetric input: hand-computed against the v2 weight vector.
        // 0.9*0.25 + 0.8*0.20 + 0.7*0.15 + 0.6*0.10 + 0.5*0.10 + 0.4*0.10
        //   + 0.3*0.05 + 0.2*0.05
        //   = 0.225 + 0.16 + 0.105 + 0.06 + 0.05 + 0.04 + 0.015 + 0.01
        //   = 0.665
        let t = v2_total([0.9, 0.8, 0.7, 0.6, 0.5, 0.4, 0.3, 0.2]);
        assert!((t - 0.665).abs() < 1e-12, "got {t}");
    }
}
