//! `glacier report leaderboard` / `glacier report html` — read-only renderers
//! over `model_priors` (+ optional historical recompute for the `--since`
//! delta column).
//!
//! This is the *demo* report surface: it is intentionally separate from the
//! training report in `cmd/report.rs`. The training one talks about eval
//! runs; this one talks about per-(model, use_case) routing priors.
//!
//! Layout, in render order:
//!
//! 1. `# Glacier Routing Leaderboard` + a one-line `_Generated …_` stamp.
//! 2. One `## use_case: <name>` section per non-`__base__` use_case in the
//!    DB (alphabetical, `general` pushed last if present).
//! 3. `## Catalog (no-history fallback)` footer with the 5 `__base__` rows.
//!
//! Each per-use_case table is rank-sorted by `avg_reward DESC`. Rank 1 gets
//! a leading `★`. NULLable cells render as `—`, never `0.0000`.
//!
//! `--since <ISO8601>` adds a leading `Δ Avg` column whose "before" value is
//! computed in-memory from `mock_runs JOIN feedback` filtered to
//! `feedback.created_at < since`. The `model_priors` table is never mutated
//! by this command.

use crate::cmd::Ctx;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Public entry point — markdown to stdout.
pub fn leaderboard(ctx: &Ctx, use_case: Option<&str>, since: Option<DateTime<Utc>>) -> Result<()> {
    let conn = ctx.db()?;
    let md = build_markdown(&conn, use_case, since)?;
    print!("{md}");
    Ok(())
}

/// Public entry point — HTML report.
///
/// Output path resolution:
/// * `--out <path>` → write there and print the absolute path.
/// * default       → `artifacts/glacier/reports/leaderboard-<UTC ts>.html`,
///   created under the repo root, absolute path printed.
pub fn html(
    ctx: &Ctx,
    use_case: Option<&str>,
    since: Option<DateTime<Utc>>,
    out: Option<PathBuf>,
) -> Result<()> {
    let conn = ctx.db()?;
    let md = build_markdown(&conn, use_case, since)?;
    let html = render_html(&md);
    let out_path = match out {
        Some(p) => {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).with_context(|| {
                        format!("creating output directory {}", parent.display())
                    })?;
                }
            }
            p
        }
        None => {
            let dir = ctx.root.join("artifacts").join("glacier").join("reports");
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("creating reports directory {}", dir.display()))?;
            let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
            dir.join(format!("leaderboard-{stamp}.html"))
        }
    };
    std::fs::write(&out_path, &html)
        .with_context(|| format!("writing report to {}", out_path.display()))?;
    let abs = std::fs::canonicalize(&out_path).unwrap_or(out_path);
    println!("{}", abs.display());
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Markdown body
// ─────────────────────────────────────────────────────────────────────────────

/// Build the leaderboard markdown body. Factored out of `leaderboard`/`html`
/// so both subcommands share one source of truth.
pub(crate) fn build_markdown(
    conn: &Connection,
    use_case: Option<&str>,
    since: Option<DateTime<Utc>>,
) -> Result<String> {
    let priors = load_priors(conn)?;
    let catalog = load_catalog(conn)?;

    // Non-base distinct use_cases, alphabetical with `general` last if present.
    let mut use_cases: Vec<String> = priors
        .iter()
        .map(|r| r.use_case.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if let Some(idx) = use_cases.iter().position(|u| u == "general") {
        let g = use_cases.remove(idx);
        use_cases.push(g);
    }

    let before_map = if since.is_some() {
        Some(compute_before_avg(conn, since.unwrap())?)
    } else {
        None
    };

    let total_scored = priors.len();
    let total_recs: i64 = conn
        .query_row("SELECT COUNT(*) FROM recommendations", [], |r| r.get(0))
        .unwrap_or(0);
    let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    let mut out = String::new();
    writeln!(out, "# Glacier Routing Leaderboard")?;
    writeln!(out)?;
    writeln!(
        out,
        "_Generated {stamp}; total models scored: {total_scored}; total recs: {total_recs}_"
    )?;
    writeln!(out)?;

    let want_uc = use_case.map(|s| s.to_string());
    for uc in &use_cases {
        if let Some(filter) = &want_uc {
            if uc != filter {
                continue;
            }
        }
        let mut section: Vec<&PriorRow> = priors.iter().filter(|r| &r.use_case == uc).collect();
        // Stable rank sort: avg_reward DESC, NULLs last, ties broken by model_id ASC.
        section.sort_by(|a, b| match (a.avg_reward, b.avg_reward) {
            (Some(x), Some(y)) => y
                .partial_cmp(&x)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.model_id.cmp(&b.model_id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.model_id.cmp(&b.model_id),
        });

        writeln!(out, "## use_case: {uc}")?;
        writeln!(out)?;
        if before_map.is_some() {
            writeln!(
                out,
                "| Rank | Δ Avg | Model | Avg Reward | Count | Drift | Recent | Baseline | Cost ($) | Latency (s) | Reliability |"
            )?;
            writeln!(
                out,
                "|---:|:---:|---|---:|---:|---:|---:|---:|---:|---:|---:|"
            )?;
        } else {
            writeln!(
                out,
                "| Rank | Model | Avg Reward | Count | Drift | Recent | Baseline | Cost ($) | Latency (s) | Reliability |"
            )?;
            writeln!(out, "|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|")?;
        }
        for (i, r) in section.iter().enumerate() {
            let rank = i + 1;
            let star = if rank == 1 { "star " } else { "" };
            let model_label = format!(
                "{}{}",
                if rank == 1 { "\u{2605} " } else { "" },
                r.name.clone().unwrap_or_else(|| r.model_id.clone())
            );
            let _ = star; // keep variable usage explicit; star prefix already in model_label
            let cost = r
                .base_cost
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "\u{2014}".into());
            let latency = r
                .base_latency_ms
                .map(|v| format!("{:.1}", v / 1000.0))
                .unwrap_or_else(|| "\u{2014}".into());
            let reliab = r
                .base_reliability
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "\u{2014}".into());
            if let Some(bef) = &before_map {
                let cur = r.avg_reward;
                let key = (r.model_id.clone(), r.use_case.clone());
                let delta_cell = match (cur, bef.get(&key).copied()) {
                    (Some(c), Some(b)) => {
                        let d = c - b;
                        format!("{} {:+.4}", delta_glyph(d), d)
                    }
                    _ => "\u{2014}".into(),
                };
                writeln!(
                    out,
                    "| {rank} | {delta} | {model} | {avg} | {count} | {drift} | {recent} | {baseline} | {cost} | {latency} | {reliab} |",
                    delta = delta_cell,
                    model = model_label,
                    avg = format_or_dash(r.avg_reward),
                    count = r.count,
                    drift = format_or_dash(r.drift_score),
                    recent = format_or_dash(r.recent_window_mean),
                    baseline = format_or_dash(r.baseline_window_mean),
                )?;
            } else {
                writeln!(
                    out,
                    "| {rank} | {model} | {avg} | {count} | {drift} | {recent} | {baseline} | {cost} | {latency} | {reliab} |",
                    model = model_label,
                    avg = format_or_dash(r.avg_reward),
                    count = r.count,
                    drift = format_or_dash(r.drift_score),
                    recent = format_or_dash(r.recent_window_mean),
                    baseline = format_or_dash(r.baseline_window_mean),
                )?;
            }
        }
        writeln!(out)?;
    }

    // Catalog footer — always rendered, even when scoping to one use_case,
    // so the audience always sees the underlying capability matrix.
    writeln!(out, "## Catalog (no-history fallback)")?;
    writeln!(out)?;
    writeln!(
        out,
        "| Model | Base Quality | Cost ($) | Latency (s) | Reliability |"
    )?;
    writeln!(out, "|---|---:|---:|---:|---:|")?;
    for c in &catalog {
        writeln!(
            out,
            "| {name} | {bq} | {cost} | {lat} | {rel} |",
            name = c.name.clone().unwrap_or_else(|| c.model_id.clone()),
            bq = format_or_dash(c.base_quality),
            cost = c
                .base_cost
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "\u{2014}".into()),
            lat = c
                .base_latency_ms
                .map(|v| format!("{:.1}", v / 1000.0))
                .unwrap_or_else(|| "\u{2014}".into()),
            rel = c
                .base_reliability
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "\u{2014}".into()),
        )?;
    }
    writeln!(out)?;
    Ok(out)
}

/// Compute pre-`since` per-(model_id, use_case) avg rewards from raw rows.
///
/// Mirrors the SQL the live aggregator uses, minus the windowing / drift —
/// we just need a single avg over rows whose feedback timestamp is strictly
/// less than `since`. Used only as the "before" anchor for the delta column.
pub(crate) fn compute_before_avg(
    conn: &Connection,
    since: DateTime<Utc>,
) -> Result<HashMap<(String, String), f64>> {
    let mut stmt = conn.prepare(
        "SELECT mr.model_id, p.use_case, mr.reward
         FROM mock_runs mr
         JOIN feedback f ON f.run_id = mr.run_id
         JOIN prompts p ON p.id = mr.prompt_id
         WHERE mr.reward IS NOT NULL
           AND p.use_case IS NOT NULL
           AND TRIM(p.use_case) <> ''
           AND f.created_at < ?1",
    )?;
    let since_s = since.to_rfc3339();
    let rows = stmt.query_map([&since_s], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
        ))
    })?;
    let mut sums: HashMap<(String, String), (f64, usize)> = HashMap::new();
    for row in rows {
        let (m, u, v) = row.context("reading before-row")?;
        let e = sums.entry((m, u)).or_insert((0.0, 0));
        e.0 += v;
        e.1 += 1;
    }
    Ok(sums
        .into_iter()
        .map(|(k, (sum, n))| (k, sum / n as f64))
        .collect())
}

// ─────────────────────────────────────────────────────────────────────────────
// Tiny formatting helpers (carved out so the unit tests can pin them)
// ─────────────────────────────────────────────────────────────────────────────

/// 4-decimal rendering with an em-dash for NULL — never collapse NULL to 0.
pub(crate) fn format_or_dash(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{x:.4}"),
        None => "\u{2014}".into(),
    }
}

/// Direction glyph for the Δ Avg column.
pub(crate) fn delta_glyph(d: f64) -> &'static str {
    if d > 0.0 {
        "\u{2191}" // ↑
    } else if d < 0.0 {
        "\u{2193}" // ↓
    } else {
        "\u{2192}" // →
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Row reading
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct PriorRow {
    model_id: String,
    use_case: String,
    avg_reward: Option<f64>,
    count: i64,
    drift_score: Option<f64>,
    recent_window_mean: Option<f64>,
    baseline_window_mean: Option<f64>,
    name: Option<String>,
    base_cost: Option<f64>,
    base_latency_ms: Option<f64>,
    base_reliability: Option<f64>,
}

#[derive(Debug, Clone)]
struct CatalogRow {
    model_id: String,
    name: Option<String>,
    base_cost: Option<f64>,
    base_latency_ms: Option<f64>,
    base_quality: Option<f64>,
    base_reliability: Option<f64>,
}

fn load_priors(conn: &Connection) -> Result<Vec<PriorRow>> {
    let mut stmt = conn.prepare(
        "SELECT model_id, use_case, avg_reward, count, drift_score,
                recent_window_mean, baseline_window_mean,
                name, base_cost, base_latency_ms, base_reliability
         FROM model_priors
         WHERE use_case <> '__base__'",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(PriorRow {
            model_id: r.get(0)?,
            use_case: r.get(1)?,
            avg_reward: r.get(2)?,
            count: r.get(3)?,
            drift_score: r.get(4)?,
            recent_window_mean: r.get(5)?,
            baseline_window_mean: r.get(6)?,
            name: r.get(7)?,
            base_cost: r.get(8)?,
            base_latency_ms: r.get(9)?,
            base_reliability: r.get(10)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.context("reading model_priors row")?);
    }
    Ok(out)
}

fn load_catalog(conn: &Connection) -> Result<Vec<CatalogRow>> {
    let mut stmt = conn.prepare(
        "SELECT model_id, name, base_cost, base_latency_ms, base_quality, base_reliability
         FROM model_priors
         WHERE use_case = '__base__'
         ORDER BY model_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(CatalogRow {
            model_id: r.get(0)?,
            name: r.get(1)?,
            base_cost: r.get(2)?,
            base_latency_ms: r.get(3)?,
            base_quality: r.get(4)?,
            base_reliability: r.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.context("reading catalog row")?);
    }
    Ok(out)
}

// ─────────────────────────────────────────────────────────────────────────────
// HTML wrapper — self-contained doc, inline CSS, no external links.
// ─────────────────────────────────────────────────────────────────────────────

fn render_html(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let parser = Parser::new_ext(md, opts);
    let mut body = String::new();
    html::push_html(&mut body, parser);
    // Cheap post-processing: tag rows whose first cell after rank starts with
    // the ★ glyph (we put it in the Model cell) by adding a CSS class. This
    // is intentionally a string-replace, not a real HTML rewrite — the input
    // is our own markdown so the surface is small.
    let body = body.replace("<td>\u{2605} ", "<td class=\"rank1\">\u{2605} ");
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Glacier Routing Leaderboard</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Helvetica Neue", Helvetica, system-ui, sans-serif; color: #1a1a1a; margin: 2rem auto; max-width: 1100px; padding: 0 1rem; }}
  h1 {{ margin-bottom: 0.25rem; }}
  h2 {{ margin-top: 2rem; border-bottom: 1px solid #e1e4e8; padding-bottom: 0.25rem; }}
  table {{ border-collapse: collapse; margin: 1rem 0; width: 100%; font-size: 92%; }}
  th, td {{ border: 1px solid #cccccc; padding: 4px 8px; text-align: left; }}
  th {{ background: #f0f0f0; }}
  td.rank1 {{ background: #fff7d6; font-weight: 600; }}
  em {{ color: #586069; }}
</style>
</head>
<body>
{body}
</body>
</html>
"#
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn seed_minimal_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA_GLACIER).unwrap();
        // Two models, one use_case, plus catalog rows. avg_reward differs
        // so rank-1 is deterministic.
        conn.execute_batch(
            r#"
            INSERT INTO model_priors (model_id, use_case, name, base_cost, base_latency_ms, base_quality, base_reliability, count)
            VALUES
                ('fal_kling_video',    '__base__', 'Kling Video 1', 72.0, 90000.0, 8.7, 0.94, 0),
                ('replicate_veo_lite', '__base__', 'Veo Lite',      98.0, 125000.0, 9.1, 0.90, 0);

            INSERT INTO model_priors (model_id, use_case, name, base_cost, base_latency_ms, base_quality, base_reliability,
                                      avg_reward, count, variance, recent_window_mean, baseline_window_mean, drift_score, updated_at)
            VALUES
                ('fal_kling_video',    'product_ad', 'Kling Video 1', 72.0, 90000.0, 8.7, 0.94,
                 0.81, 4, 0.01, 0.85, 0.78, 0.0897, '2026-05-21T18:00:00Z'),
                ('replicate_veo_lite', 'product_ad', 'Veo Lite',      98.0, 125000.0, 9.1, 0.90,
                 0.74, 3, 0.02, NULL, 0.70, NULL,   '2026-05-21T18:00:00Z');
            "#,
        ).unwrap();
        conn
    }

    fn seed_for_before(conn: &Connection) {
        // Two prompts so we can have two (model, use_case) rows without
        // tripping the (prompt_id, model_id) uniqueness on mock_runs. One
        // feedback row lands before the cutoff, the other after.
        conn.execute_batch(
            r#"
            INSERT INTO prompts (id, prompt, use_case, imported_at)
            VALUES
              ('p1', 'pick something', 'product_ad', '2026-05-21T15:00:00Z'),
              ('p2', 'pick something else', 'product_ad', '2026-05-21T15:00:00Z');

            INSERT INTO mock_runs (run_id, prompt_id, model_id, reliability_ok, reward, created_at)
            VALUES
              ('r-a', 'p1', 'fal_kling_video', 1, 0.40, '2026-05-21T16:00:00Z'),
              ('r-b', 'p2', 'fal_kling_video', 1, 0.90, '2026-05-21T17:30:00Z');

            INSERT INTO feedback (run_id, rating, source, created_at)
            VALUES
              ('r-a', 5, 'fixture-before', '2026-05-21T16:30:00Z'),
              ('r-b', 5, 'fixture-after',  '2026-05-21T17:45:00Z');
            "#,
        )
        .unwrap();
    }

    #[test]
    fn delta_glyph_directional() {
        assert_eq!(delta_glyph(0.05), "\u{2191}");
        assert_eq!(delta_glyph(-0.02), "\u{2193}");
        assert_eq!(delta_glyph(0.0), "\u{2192}");
    }

    #[test]
    fn format_or_dash_handles_some_and_none() {
        assert_eq!(format_or_dash(Some(0.1234)), "0.1234");
        assert_eq!(format_or_dash(None), "\u{2014}");
    }

    #[test]
    fn build_markdown_renders_use_case_and_catalog() {
        let conn = seed_minimal_db();
        let md = build_markdown(&conn, None, None).unwrap();
        assert!(
            md.contains("## use_case: product_ad"),
            "expected product_ad section, got:\n{md}"
        );
        assert!(
            md.contains("## Catalog (no-history fallback)"),
            "expected catalog footer, got:\n{md}"
        );
        // Rank-1 row carries the star prefix.
        let rank1_line = md
            .lines()
            .find(|l| l.starts_with("| 1 |"))
            .expect("rank-1 line present");
        assert!(
            rank1_line.contains("\u{2605}"),
            "rank-1 should contain star, got: {rank1_line}"
        );
        // NULL cells render as em-dash, not 0.0000.
        let rank2_line = md
            .lines()
            .find(|l| l.starts_with("| 2 |"))
            .expect("rank-2 line present");
        assert!(
            rank2_line.contains("\u{2014}"),
            "rank-2 row should have em-dash for NULL drift/recent, got: {rank2_line}"
        );
    }

    #[test]
    fn build_markdown_use_case_filter_scopes_section() {
        let conn = seed_minimal_db();
        let md = build_markdown(&conn, Some("product_ad"), None).unwrap();
        // Filter doesn't add other sections, but catalog still renders.
        assert!(md.contains("## use_case: product_ad"));
        assert!(md.contains("## Catalog"));
    }

    #[test]
    fn compute_before_avg_filters_by_since() {
        let conn = seed_minimal_db();
        seed_for_before(&conn);
        // Cutoff between the two feedback rows → only the 0.40 row qualifies.
        let cutoff = DateTime::parse_from_rfc3339("2026-05-21T17:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let before = compute_before_avg(&conn, cutoff).unwrap();
        let v = before
            .get(&("fal_kling_video".to_string(), "product_ad".to_string()))
            .copied()
            .expect("before-avg present");
        assert!((v - 0.40).abs() < 1e-9, "expected before-avg 0.40, got {v}");
    }

    #[test]
    fn build_markdown_with_since_adds_delta_column() {
        let conn = seed_minimal_db();
        seed_for_before(&conn);
        let cutoff = DateTime::parse_from_rfc3339("2026-05-21T17:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let md = build_markdown(&conn, Some("product_ad"), Some(cutoff)).unwrap();
        assert!(md.contains("| Rank | \u{0394} Avg | Model |"));
        // The kling row has a before value → an arrow glyph appears somewhere.
        assert!(
            md.contains("\u{2191}") || md.contains("\u{2193}") || md.contains("\u{2192}"),
            "delta glyph expected in body, got:\n{md}"
        );
    }
}
