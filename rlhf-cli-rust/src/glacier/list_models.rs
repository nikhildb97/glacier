//! `glacier list-models [--with-stats]` — read-only listing of the
//! `model_priors` table.
//!
//! Default: the 5-row `__base__` catalog. With `--with-stats`, also one
//! section per non-base `use_case`, sorted by `avg_reward DESC`. Read-only.

use crate::cmd::Ctx;
use anyhow::{Context, Result};
use rusqlite::Connection;
use tracing::info;

#[derive(Debug, Clone)]
struct CatalogRow {
    model_id: String,
    name: String,
    base_cost: Option<f64>,
    base_latency_ms: Option<f64>,
    base_quality: Option<f64>,
    base_reliability: Option<f64>,
}

#[derive(Debug, Clone)]
struct StatsRow {
    model_id: String,
    avg_reward: Option<f64>,
    count: i64,
    drift_score: Option<f64>,
}

/// Run `glacier list-models`.
pub fn run(ctx: &Ctx, with_stats: bool) -> Result<()> {
    info!(with_stats, "listing models (with_stats={with_stats})…");
    let conn = ctx.db().context("opening state/glacier.db")?;

    let catalog = load_catalog(&conn)?;
    if catalog.is_empty() {
        println!("(no models seeded — run `glacier init`)");
        info!(count = 0, "list-models complete (empty)");
        return Ok(());
    }

    println!("## Catalog");
    println!("| Model ID                | Name                  | Cost    | Latency (s) | Quality | Reliability | Status |");
    println!("|-------------------------|-----------------------|---------|-------------|---------|-------------|--------|");
    for row in &catalog {
        println!(
            "| {:<23} | {:<21} | {:>7} | {:>11} | {:>7} | {:>11} | active |",
            row.model_id,
            row.name,
            fmt_opt_f64(row.base_cost, 2),
            fmt_opt_f64(row.base_latency_ms.map(|ms| ms / 1000.0), 1),
            fmt_opt_f64(row.base_quality, 2),
            fmt_opt_f64(row.base_reliability, 2),
        );
    }

    let mut sections = 0_usize;
    if with_stats {
        let use_cases = list_non_base_use_cases(&conn)?;
        for uc in use_cases {
            let rows = load_stats_for_use_case(&conn, &uc)?;
            if rows.is_empty() {
                continue;
            }
            sections += 1;
            println!();
            println!("## use_case: {uc}");
            println!("| Rank | Model                   | Avg Reward | Count | Drift  |");
            println!("|------|-------------------------|------------|-------|--------|");
            for (i, r) in rows.iter().enumerate() {
                println!(
                    "| {:>4} | {:<23} | {:>10} | {:>5} | {:>6} |",
                    i + 1,
                    r.model_id,
                    fmt_opt_f64(r.avg_reward, 4),
                    r.count,
                    fmt_opt_f64(r.drift_score, 4),
                );
            }
        }
    }

    info!(
        catalog_rows = catalog.len(),
        stats_sections = sections,
        "list-models complete"
    );
    Ok(())
}

fn load_catalog(conn: &Connection) -> Result<Vec<CatalogRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT model_id, name, base_cost, base_latency_ms, base_quality, base_reliability
             FROM model_priors
             WHERE use_case = '__base__'
             ORDER BY model_id ASC",
        )
        .context("preparing catalog query")?;
    let rows = stmt
        .query_map([], |r| {
            let model_id: String = r.get(0)?;
            let name: Option<String> = r.get(1)?;
            let base_cost: Option<f64> = r.get(2)?;
            let base_latency_ms: Option<f64> = r.get(3)?;
            let base_quality: Option<f64> = r.get(4)?;
            let base_reliability: Option<f64> = r.get(5)?;
            Ok(CatalogRow {
                model_id: model_id.clone(),
                name: name.unwrap_or(model_id),
                base_cost,
                base_latency_ms,
                base_quality,
                base_reliability,
            })
        })
        .context("executing catalog query")?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn list_non_base_use_cases(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT use_case FROM model_priors
             WHERE use_case != '__base__'
             ORDER BY use_case ASC",
        )
        .context("preparing use_cases query")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn load_stats_for_use_case(conn: &Connection, use_case: &str) -> Result<Vec<StatsRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT model_id, avg_reward, count, drift_score
             FROM model_priors
             WHERE use_case = ?1
             ORDER BY avg_reward DESC NULLS LAST, model_id ASC",
        )
        .context("preparing stats query")?;
    let rows = stmt.query_map([use_case], |r| {
        Ok(StatsRow {
            model_id: r.get(0)?,
            avg_reward: r.get(1)?,
            count: r.get(2)?,
            drift_score: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Format an optional f64 to `precision` decimal places, or `—` when `None`.
pub(crate) fn fmt_opt_f64(v: Option<f64>, precision: usize) -> String {
    match v {
        None => "—".to_string(),
        Some(x) => format!("{:.*}", precision, x),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_none_is_em_dash() {
        assert_eq!(fmt_opt_f64(None, 4), "—");
    }

    #[test]
    fn fmt_some_uses_precision() {
        assert_eq!(fmt_opt_f64(Some(0.1234), 4), "0.1234");
        assert_eq!(fmt_opt_f64(Some(0.1234), 2), "0.12");
    }

    #[test]
    fn fmt_zero_round_trip() {
        assert_eq!(fmt_opt_f64(Some(0.0), 2), "0.00");
    }

    #[test]
    fn fmt_negative_value() {
        assert_eq!(fmt_opt_f64(Some(-0.5), 1), "-0.5");
    }
}
