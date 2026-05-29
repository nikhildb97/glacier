//! `glacier update-routing-stats [--simulated-now <ISO8601>]` — roll
//! `mock_runs.reward` into per-(model_id, use_case) priors with recent /
//! baseline window means and a drift score.
//!
//! Pure Rust + SQL; no Python worker (the math is small and the SQL is
//! constant-size).
//!
//! ## Architecture
//!
//! 1. Fetch the 5 catalog rows (`use_case='__base__'`) into a HashMap once
//!    so we can copy `name`, `base_cost`, `base_latency_ms`, `base_quality`,
//!    `base_reliability` onto every aggregated row without a per-row
//!    subquery. The catalog rows themselves are never touched.
//! 2. Run a single JOIN over `mock_runs × feedback × prompts`, filtered to
//!    `reward IS NOT NULL` and `use_case` non-empty, returning one row per
//!    `(model_id, use_case, reward, feedback.created_at)`.
//! 3. In Rust, bucket by `(model_id, use_case)` and compute:
//!    - `count`, `avg_reward`, `variance` (population, two-pass)
//!    - `recent_window_mean` (1h window ending at `now`)
//!    - `baseline_window_mean` (the hour before that)
//!    - `drift_score = |recent − baseline| / max(|baseline|, 0.01)` clamped
//!      to `[0, 1]` — formula ported from
//!      `apps/router-rust/src/drift.rs::normalized_abs_diff`.
//! 4. UPSERT each bucket via `INSERT INTO model_priors(...) ON CONFLICT(...)
//!    DO UPDATE SET ...`. Only the `updated_at` column is allowed to move
//!    on a same-`--simulated-now` re-run; every other column is a pure
//!    function of the inputs.

use crate::cmd::Ctx;
use crate::glacier::schemas::routing::RoutingStats;
use crate::glacier::schemas::Validate;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::params;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use ulid::Ulid;

/// Width of the recent observation window (1 hour). Mirrors
/// `apps/router-rust/src/drift.rs::RECENT_WINDOW_SECS`.
const RECENT_WINDOW_SECS: i64 = 3_600;
/// End of the baseline window (= start of recent). The baseline occupies
/// the hour before that, i.e. `[now-2h, now-1h)`. Mirrors
/// `apps/router-rust/src/drift.rs::BASELINE_WINDOW_SECS`.
const BASELINE_WINDOW_SECS: i64 = 7_200;

/// Normalised absolute difference between two scalar means, clamped to
/// `[0, 1]` with a `0.01` floor on `|baseline|` to avoid divide-by-zero.
///
/// Byte-for-byte port of
/// `apps/router-rust/src/drift.rs::normalized_abs_diff` (lines 35-38). The
/// duplicate lives here so Step 8 (`recommend`) and this aggregator can
/// stay independent of the `router-rust` crate.
pub(crate) fn drift_score(recent: f64, baseline: f64) -> f64 {
    let denom = baseline.abs().max(0.01);
    ((recent - baseline).abs() / denom).clamp(0.0, 1.0)
}

/// Catalog row from the seeded `use_case='__base__'` slice. Copied verbatim
/// onto every aggregated row so Step 8 can read reward stats + catalog data
/// from the same prior in one query.
#[derive(Debug, Clone)]
struct BaseRow {
    name: Option<String>,
    base_cost: Option<f64>,
    base_latency_ms: Option<f64>,
    base_quality: Option<f64>,
    base_reliability: Option<f64>,
}

/// One scored `(mock_run, feedback)` pair. The query joins `prompts` for
/// the `use_case` because `mock_runs` is keyed by `prompt_id`, not the
/// use_case directly.
#[derive(Debug, Clone)]
struct ScoredRow {
    model_id: String,
    use_case: String,
    reward: f64,
    created_at: DateTime<Utc>,
}

/// Per-`(model_id, use_case)` aggregate written to `model_priors`. All
/// window/variance math runs over the rows that were actually returned by
/// the JOIN — rows where `mock_runs.reward IS NULL` are filtered out in
/// SQL, not silently zeroed here.
#[derive(Debug, Clone)]
struct Aggregate {
    count: i64,
    avg_reward: f64,
    variance: f64,
    recent_window_mean: Option<f64>,
    baseline_window_mean: Option<f64>,
    drift_score: Option<f64>,
}

/// Entry point — wired from `src/bin/glacier.rs`.
pub fn run(ctx: &Ctx, simulated_now: Option<DateTime<Utc>>) -> Result<()> {
    let now = simulated_now.unwrap_or_else(Utc::now);
    let conn = ctx.db()?;

    // 1. Catalog snapshot. We tolerate NULL columns defensively — the
    //    seed loads them as concrete numbers, but the schema allows NULL.
    let base = load_base_rows(&conn)?;

    // 2. Pull every scored (model_id, use_case, reward, feedback.created_at)
    //    in one query. Rows where use_case is NULL/empty are skipped at
    //    the SQL layer so the aggregation can assume `use_case` is a real
    //    bucket key.
    let scored = load_scored_rows(&conn)?;

    // 3. Bucket and compute. Stable iteration order over the bucket map is
    //    not required for correctness (UPSERT is order-independent), but
    //    we keep it predictable for log lines.
    let buckets = bucket_and_aggregate(&scored, now);

    // 4. UPSERT each bucket. The `__base__` rows are guarded by the
    //    composite PK — we never write a row with `use_case='__base__'`,
    //    and the ON CONFLICT clause only fires on the same composite key.
    let updated_at = now.to_rfc3339();
    let mut updated = 0usize;
    let mut missing_base: Vec<String> = Vec::new();
    let mut upsert = conn.prepare(
        "INSERT INTO model_priors (
            model_id, use_case, avg_reward, count, variance,
            recent_window_mean, baseline_window_mean, drift_score,
            name, base_cost, base_latency_ms, base_quality, base_reliability,
            updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(model_id, use_case) DO UPDATE SET
            avg_reward           = excluded.avg_reward,
            count                = excluded.count,
            variance             = excluded.variance,
            recent_window_mean   = excluded.recent_window_mean,
            baseline_window_mean = excluded.baseline_window_mean,
            drift_score          = excluded.drift_score,
            name                 = excluded.name,
            base_cost            = excluded.base_cost,
            base_latency_ms      = excluded.base_latency_ms,
            base_quality         = excluded.base_quality,
            base_reliability     = excluded.base_reliability,
            updated_at           = excluded.updated_at",
    )?;
    for ((model_id, use_case), agg) in &buckets {
        // Skip defensive: never write '__base__' through this path.
        if use_case == "__base__" {
            continue;
        }
        let b = match base.get(model_id) {
            Some(b) => b.clone(),
            None => {
                // No catalog row for this model_id — record it but write
                // NULLs for the denorm columns rather than silently
                // dropping the aggregate.
                missing_base.push(model_id.clone());
                BaseRow {
                    name: None,
                    base_cost: None,
                    base_latency_ms: None,
                    base_quality: None,
                    base_reliability: None,
                }
            }
        };
        upsert.execute(params![
            model_id,
            use_case,
            agg.avg_reward,
            agg.count,
            agg.variance,
            agg.recent_window_mean,
            agg.baseline_window_mean,
            agg.drift_score,
            b.name,
            b.base_cost,
            b.base_latency_ms,
            b.base_quality,
            b.base_reliability,
            updated_at,
        ])?;
        updated += 1;
    }

    let total: i64 = conn.query_row("SELECT COUNT(*) FROM model_priors", [], |r| r.get(0))?;
    println!(
        "updated {} (model, use_case) priors; total priors: {} (incl. {} __base__)",
        updated,
        total,
        base.len()
    );
    if !missing_base.is_empty() {
        // Surface but don't fail — an unknown model_id slipping through
        // mock_runs without a __base__ row would be a Step 4 data bug,
        // not a Step 7 problem. Sort+dedup for stable output.
        let mut uniq = missing_base.clone();
        uniq.sort();
        uniq.dedup();
        eprintln!(
            "warning: {} model_id(s) in mock_runs have no __base__ catalog row: {}",
            uniq.len(),
            uniq.join(", ")
        );
    }
    Ok(())
}

fn load_base_rows(conn: &rusqlite::Connection) -> Result<HashMap<String, BaseRow>> {
    let mut stmt = conn.prepare(
        "SELECT model_id, name, base_cost, base_latency_ms, base_quality, base_reliability
         FROM model_priors WHERE use_case = '__base__'",
    )?;
    let mut out = HashMap::new();
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            BaseRow {
                name: r.get::<_, Option<String>>(1)?,
                base_cost: r.get::<_, Option<f64>>(2)?,
                base_latency_ms: r.get::<_, Option<f64>>(3)?,
                base_quality: r.get::<_, Option<f64>>(4)?,
                base_reliability: r.get::<_, Option<f64>>(5)?,
            },
        ))
    })?;
    for row in rows {
        let (k, v) = row.context("reading __base__ row")?;
        out.insert(k, v);
    }
    Ok(out)
}

fn load_scored_rows(conn: &rusqlite::Connection) -> Result<Vec<ScoredRow>> {
    let mut stmt = conn.prepare(
        "SELECT mr.model_id, p.use_case, mr.reward, f.created_at
         FROM mock_runs mr
         JOIN feedback f ON f.run_id = mr.run_id
         JOIN prompts p ON p.id = mr.prompt_id
         WHERE mr.reward IS NOT NULL
           AND p.use_case IS NOT NULL
           AND TRIM(p.use_case) <> ''",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (model_id, use_case, reward, created_at_s) =
            row.context("reading scored mock_run row")?;
        let created_at = DateTime::parse_from_rfc3339(&created_at_s)
            .with_context(|| {
                format!(
                    "parsing feedback.created_at='{}' for model_id={}",
                    created_at_s, model_id
                )
            })?
            .with_timezone(&Utc);
        out.push(ScoredRow {
            model_id,
            use_case,
            reward,
            created_at,
        });
    }
    Ok(out)
}

/// Group the flat scored-row stream by `(model_id, use_case)` and compute
/// the per-bucket aggregate. Population variance uses a two-pass formula
/// (mean, then mean of squared deviations) — for our row counts (≤ 60)
/// the numerical-stability win of Welford is not worth the extra code.
fn bucket_and_aggregate(
    scored: &[ScoredRow],
    now: DateTime<Utc>,
) -> Vec<((String, String), Aggregate)> {
    let recent_start = now - Duration::seconds(RECENT_WINDOW_SECS);
    let baseline_start = now - Duration::seconds(BASELINE_WINDOW_SECS);
    // baseline_end == recent_start, recent_end == now (exclusive upper).

    let mut by_key: HashMap<(String, String), Vec<&ScoredRow>> = HashMap::new();
    for row in scored {
        by_key
            .entry((row.model_id.clone(), row.use_case.clone()))
            .or_default()
            .push(row);
    }

    let mut out: Vec<((String, String), Aggregate)> = Vec::with_capacity(by_key.len());
    for (key, rows) in by_key {
        let n = rows.len();
        if n == 0 {
            continue;
        }
        let sum: f64 = rows.iter().map(|r| r.reward).sum();
        let mean = sum / n as f64;
        let var = if n == 0 {
            0.0
        } else {
            rows.iter().map(|r| (r.reward - mean).powi(2)).sum::<f64>() / n as f64
        };

        let (recent_mean, baseline_mean) = window_means(
            rows.iter().map(|r| (r.created_at, r.reward)),
            recent_start,
            baseline_start,
            now,
        );

        let drift = match (recent_mean, baseline_mean) {
            (Some(r), Some(b)) => Some(drift_score(r, b)),
            _ => None,
        };

        out.push((
            key,
            Aggregate {
                count: n as i64,
                avg_reward: mean,
                variance: var,
                recent_window_mean: recent_mean,
                baseline_window_mean: baseline_mean,
                drift_score: drift,
            },
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Pure-math helper: given an iterator of `(timestamp, value)` and the
/// three window boundaries `[baseline_start, recent_start, now)`, return
/// `(recent_mean, baseline_mean)`. Either side is `None` when no rows fall
/// in its window. Exposed at `pub(crate)` solely so the test module can
/// drive it directly with stub inputs.
pub(crate) fn window_means<I>(
    rows: I,
    recent_start: DateTime<Utc>,
    baseline_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (Option<f64>, Option<f64>)
where
    I: IntoIterator<Item = (DateTime<Utc>, f64)>,
{
    let mut r_sum = 0.0;
    let mut r_n = 0usize;
    let mut b_sum = 0.0;
    let mut b_n = 0usize;
    for (ts, v) in rows {
        // Half-open intervals: [baseline_start, recent_start) for baseline,
        // [recent_start, now) for recent. A row exactly at `recent_start`
        // is recent; a row exactly at `now` is excluded.
        if ts >= recent_start && ts < now {
            r_sum += v;
            r_n += 1;
        } else if ts >= baseline_start && ts < recent_start {
            b_sum += v;
            b_n += 1;
        }
    }
    let r = if r_n > 0 {
        Some(r_sum / r_n as f64)
    } else {
        None
    };
    let b = if b_n > 0 {
        Some(b_sum / b_n as f64)
    } else {
        None
    };
    (r, b)
}

// Silence unused-warning when callers don't use the helper directly.
#[allow(dead_code)]
fn _force_use(_a: &Aggregate) {}

// ---------------------------------------------------------------------------
// v2 mode — JSONL-in / JSONL-out aggregator dispatch.
//
// The v1 path above is untouched: it runs against SQLite + model_priors and
// remains the target of `make glacier-smoke`. The v2 path is JSONL-only —
// Rust orchestrates, validates the output, and prints a summary.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct V2Inputs {
    pub runs: Option<PathBuf>,
    pub rewards: Option<PathBuf>,
    pub prompts: Option<PathBuf>,
    pub models: Option<PathBuf>,
    pub out: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    V1,
    V2,
}

/// All-or-nothing detection on the four input flags. `--out` alone is not
/// enough to trigger v2 (it'd be ambiguous against the v1 path which writes
/// to SQLite only).
pub fn detect_mode(inputs: &V2Inputs) -> Result<Mode> {
    let flags = [
        ("--runs", inputs.runs.is_some()),
        ("--rewards", inputs.rewards.is_some()),
        ("--prompts", inputs.prompts.is_some()),
        ("--models", inputs.models.is_some()),
    ];
    let set: Vec<&str> = flags.iter().filter(|(_, v)| *v).map(|(n, _)| *n).collect();
    let missing: Vec<&str> = flags.iter().filter(|(_, v)| !*v).map(|(n, _)| *n).collect();
    match set.len() {
        0 => {
            if inputs.out.is_some() {
                bail!(
                    "v2 update-routing-stats requires all four of --runs, --rewards, \
                     --prompts, --models when --out is set"
                );
            }
            Ok(Mode::V1)
        }
        4 => Ok(Mode::V2),
        _ => bail!(
            "v2 update-routing-stats needs all four input flags or none; \
             provided: [{}]; missing: [{}]",
            set.join(", "),
            missing.join(", "),
        ),
    }
}

pub fn run_dispatch(
    ctx: &Ctx,
    simulated_now: Option<DateTime<Utc>>,
    inputs: V2Inputs,
) -> Result<()> {
    match detect_mode(&inputs)? {
        Mode::V1 => run(ctx, simulated_now),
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

fn run_v2(ctx: &Ctx, inputs: V2Inputs) -> Result<()> {
    let runs_path = inputs.runs.as_ref().expect("guarded by detect_mode");
    let rewards_path = inputs.rewards.as_ref().expect("guarded");
    let prompts_path = inputs.prompts.as_ref().expect("guarded");
    let models_path = inputs.models.as_ref().expect("guarded");

    ensure_non_empty_file("--runs", runs_path)?;
    ensure_non_empty_file("--rewards", rewards_path)?;
    ensure_non_empty_file("--prompts", prompts_path)?;
    ensure_non_empty_file("--models", models_path)?;

    let batch_id = Ulid::new().to_string();
    let out_path = match &inputs.out {
        Some(p) => p.clone(),
        None => ctx
            .root
            .join("artifacts/glacier/routing")
            .join(format!("stats-{batch_id}.jsonl")),
    };
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }

    let py = resolve_python(ctx);
    println!(
        "glacier update-routing-stats (v2): batch={} python={} out={}",
        batch_id,
        py.display(),
        out_path.display()
    );

    let script = ctx.root.join("workers/python/aggregate_routing_stats.py");
    if !script.exists() {
        bail!("worker not found: {}", script.display());
    }
    let status = Command::new(&py)
        .arg(&script)
        .arg("--runs")
        .arg(runs_path)
        .arg("--rewards")
        .arg(rewards_path)
        .arg("--prompts")
        .arg(prompts_path)
        .arg("--models")
        .arg(models_path)
        .arg("--out")
        .arg(&out_path)
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawning {} {}", py.display(), script.display()))?;
    if !status.success() {
        bail!(
            "v2 aggregator exited with code {} (out: {})",
            status.code().unwrap_or(-1),
            out_path.display()
        );
    }

    // Parse + validate the output, render summary.
    let file = std::fs::File::open(&out_path)
        .with_context(|| format!("opening {}", out_path.display()))?;
    let mut rows: Vec<RoutingStats> = Vec::new();
    for (idx, line_res) in BufReader::new(file).lines().enumerate() {
        let line =
            line_res.with_context(|| format!("reading {} line {}", out_path.display(), idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: RoutingStats = serde_json::from_str(trimmed).map_err(|e| {
            anyhow!(
                "{} line {}: invalid RoutingStats JSON: {}",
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

    print!("{}", render_v2_summary(&rows, &out_path));
    Ok(())
}

/// Render the Rust-side summary block. Pure function so tests can golden it.
pub fn render_v2_summary(rows: &[RoutingStats], out_path: &Path) -> String {
    let mut models: BTreeMap<String, ()> = BTreeMap::new();
    let mut use_cases: BTreeMap<String, ()> = BTreeMap::new();
    // (model_id, use_case) -> (sum_avg_reward, count_of_rows_with_avg_reward).
    let mut by_bucket: BTreeMap<(String, String), (f64, usize)> = BTreeMap::new();
    for r in rows {
        models.insert(r.model_id.as_str().to_string(), ());
        use_cases.insert(r.use_case.clone(), ());
        if let Some(ar) = r.avg_reward {
            let key = (r.model_id.as_str().to_string(), r.use_case.clone());
            let e = by_bucket.entry(key).or_insert((0.0, 0));
            e.0 += ar;
            e.1 += 1;
        }
    }
    let mut leaderboard: Vec<((String, String), f64)> = by_bucket
        .iter()
        .map(|(k, (s, c))| (k.clone(), if *c > 0 { s / *c as f64 } else { 0.0 }))
        .collect();
    leaderboard.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut out = String::new();
    out.push_str("glacier update-routing-stats (v2)\n");
    out.push_str(&format!(
        "  rows:      {} written -> {}\n",
        rows.len(),
        out_path.display()
    ));
    out.push_str(&format!(
        "  coverage:  {} distinct models x {} distinct use_cases\n",
        models.len(),
        use_cases.len()
    ));
    out.push_str("  top 5 (model, use_case) by avg_reward:\n");
    for (i, ((m, uc), avg)) in leaderboard.iter().take(5).enumerate() {
        out.push_str(&format!("    {}. {:<24} {:<24} {:.4}\n", i + 1, m, uc, avg));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-10;

    fn approx_eq(a: f64, b: f64) {
        assert!(
            (a - b).abs() < EPS,
            "expected {} ~= {} (diff {})",
            a,
            b,
            (a - b).abs()
        );
    }

    // ── drift_score — byte-for-byte parity with apps/router-rust/src/drift.rs::normalized_abs_diff ──

    #[test]
    fn drift_score_zero_when_equal() {
        assert_eq!(drift_score(0.8, 0.8), 0.0);
        assert_eq!(drift_score(0.0, 0.0), 0.0);
    }

    #[test]
    fn drift_score_correct_value() {
        // |1.2 - 1.0| / max(|1.0|, 0.01) = 0.20
        let d = drift_score(1.2, 1.0);
        approx_eq(d, 0.2);
    }

    #[test]
    fn drift_score_clamps_to_one() {
        assert_eq!(drift_score(1000.0, 1.0), 1.0);
        assert_eq!(drift_score(0.0, 1000.0), 1.0);
    }

    #[test]
    fn drift_score_near_zero_baseline_uses_floor() {
        // baseline = 0 → denom = 0.01; |1.0|/0.01 = 100 → clamped to 1.0
        assert_eq!(drift_score(1.0, 0.0), 1.0);
        // both zero → 0.0
        assert_eq!(drift_score(0.0, 0.0), 0.0);
    }

    #[test]
    fn drift_score_negative_baseline_uses_abs() {
        // |0.5 - (-0.5)| / max(0.5, 0.01) = 1.0 / 0.5 = 2.0 → clamped 1.0
        assert_eq!(drift_score(0.5, -0.5), 1.0);
        // |(-0.1) - (-0.2)| / 0.2 = 0.5
        approx_eq(drift_score(-0.1, -0.2), 0.5);
    }

    // ── window_means — bucketing helper ───────────────────────────────────

    fn ts(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn window_means_splits_rows_into_recent_and_baseline() {
        let now = ts("2026-05-21T18:00:00Z");
        let recent_start = now - Duration::seconds(RECENT_WINDOW_SECS); // 17:00
        let baseline_start = now - Duration::seconds(BASELINE_WINDOW_SECS); // 16:00

        let rows = vec![
            // baseline: [16:00, 17:00)
            (ts("2026-05-21T16:15:00Z"), 0.40),
            (ts("2026-05-21T16:45:00Z"), 0.60),
            // recent: [17:00, 18:00)
            (ts("2026-05-21T17:05:00Z"), 0.80),
            (ts("2026-05-21T17:55:00Z"), 0.90),
            // out of both windows: dropped
            (ts("2026-05-21T15:30:00Z"), 0.10),
            (ts("2026-05-21T19:00:00Z"), 0.99),
        ];
        let (recent, baseline) = window_means(rows, recent_start, baseline_start, now);
        approx_eq(recent.expect("recent should be Some"), 0.85);
        approx_eq(baseline.expect("baseline should be Some"), 0.50);
    }

    #[test]
    fn window_means_returns_none_for_empty_window() {
        let now = ts("2026-05-21T18:00:00Z");
        let recent_start = now - Duration::seconds(RECENT_WINDOW_SECS);
        let baseline_start = now - Duration::seconds(BASELINE_WINDOW_SECS);
        // Only baseline-window rows.
        let rows = vec![(ts("2026-05-21T16:30:00Z"), 0.5)];
        let (recent, baseline) = window_means(rows, recent_start, baseline_start, now);
        assert!(recent.is_none(), "no recent rows -> None");
        approx_eq(baseline.expect("baseline present"), 0.5);
    }

    #[test]
    fn window_means_boundary_is_recent_not_baseline() {
        // A row exactly at recent_start belongs to recent (closed lower).
        // A row exactly at `now` is excluded (open upper).
        let now = ts("2026-05-21T18:00:00Z");
        let recent_start = now - Duration::seconds(RECENT_WINDOW_SECS);
        let baseline_start = now - Duration::seconds(BASELINE_WINDOW_SECS);
        let rows = vec![
            (recent_start, 0.7),   // -> recent
            (now, 0.99),           // -> excluded
            (baseline_start, 0.3), // -> baseline
        ];
        let (recent, baseline) = window_means(rows, recent_start, baseline_start, now);
        approx_eq(recent.expect("recent at boundary should be Some"), 0.7);
        approx_eq(baseline.expect("baseline at boundary should be Some"), 0.3);
    }

    // ── variance computation ──────────────────────────────────────────────

    #[test]
    fn variance_known_sequence() {
        // Sequence: [0.2, 0.4, 0.6, 0.8]; mean = 0.5;
        // population variance = ((-0.3)^2 + (-0.1)^2 + 0.1^2 + 0.3^2) / 4
        //                     = (0.09 + 0.01 + 0.01 + 0.09) / 4 = 0.05
        let now = ts("2026-05-21T18:00:00Z");
        let rows = vec![
            ScoredRow {
                model_id: "m".into(),
                use_case: "u".into(),
                reward: 0.2,
                created_at: now,
            },
            ScoredRow {
                model_id: "m".into(),
                use_case: "u".into(),
                reward: 0.4,
                created_at: now,
            },
            ScoredRow {
                model_id: "m".into(),
                use_case: "u".into(),
                reward: 0.6,
                created_at: now,
            },
            ScoredRow {
                model_id: "m".into(),
                use_case: "u".into(),
                reward: 0.8,
                created_at: now,
            },
        ];
        let agg = bucket_and_aggregate(&rows, now);
        assert_eq!(agg.len(), 1);
        let (_, a) = &agg[0];
        assert_eq!(a.count, 4);
        approx_eq(a.avg_reward, 0.5);
        approx_eq(a.variance, 0.05);
    }

    #[test]
    fn variance_single_row_is_zero() {
        let now = ts("2026-05-21T18:00:00Z");
        let rows = vec![ScoredRow {
            model_id: "m".into(),
            use_case: "u".into(),
            reward: 0.42,
            created_at: now,
        }];
        let agg = bucket_and_aggregate(&rows, now);
        let (_, a) = &agg[0];
        assert_eq!(a.count, 1);
        approx_eq(a.avg_reward, 0.42);
        approx_eq(a.variance, 0.0);
    }

    // ── v2 mode detection ─────────────────────────────────────────────────

    fn v2_inputs_all() -> V2Inputs {
        V2Inputs {
            runs: Some(PathBuf::from("runs.jsonl")),
            rewards: Some(PathBuf::from("rewards.jsonl")),
            prompts: Some(PathBuf::from("prompts.jsonl")),
            models: Some(PathBuf::from("models.jsonl")),
            out: None,
        }
    }

    #[test]
    fn v2_mode_detection_all_four_flags() {
        let m = detect_mode(&v2_inputs_all()).expect("v2 mode");
        assert_eq!(m, Mode::V2);
    }

    #[test]
    fn v2_mode_detection_none_is_v1() {
        let m = detect_mode(&V2Inputs::default()).expect("v1 mode");
        assert_eq!(m, Mode::V1);
    }

    #[test]
    fn v2_mode_detection_mixed_errors() {
        let mut i = v2_inputs_all();
        i.models = None;
        let err = detect_mode(&i).expect_err("mixed must error");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("--models"),
            "error must name --models, got {msg}"
        );
    }

    #[test]
    fn bucket_groups_by_model_and_use_case() {
        let now = ts("2026-05-21T18:00:00Z");
        let rows = vec![
            ScoredRow {
                model_id: "a".into(),
                use_case: "x".into(),
                reward: 0.5,
                created_at: now,
            },
            ScoredRow {
                model_id: "a".into(),
                use_case: "y".into(),
                reward: 0.6,
                created_at: now,
            },
            ScoredRow {
                model_id: "b".into(),
                use_case: "x".into(),
                reward: 0.7,
                created_at: now,
            },
        ];
        let agg = bucket_and_aggregate(&rows, now);
        assert_eq!(agg.len(), 3);
        // sorted ascending by (model_id, use_case)
        assert_eq!(agg[0].0, ("a".to_string(), "x".to_string()));
        assert_eq!(agg[1].0, ("a".to_string(), "y".to_string()));
        assert_eq!(agg[2].0, ("b".to_string(), "x".to_string()));
    }
}
