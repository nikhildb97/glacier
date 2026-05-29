//! Shared helpers and command entry points for the v1.1 feedback ingestion
//! surface:
//!
//! * `glacier ingest-user-feedback --input <path>`
//! * `glacier ingest-operator-feedback --input <path>`
//! * `glacier list-feedback [--source <name>] [--limit <N>]`
//! * `glacier feedback-summary [--source <name>]`
//!
//! All four sit alongside (not on top of) the original `glacier ingest-feedback`
//! command in `ingest_feedback.rs`. The old path stays byte-stable; this new
//! pair of ingest commands run typed JSON parsing + `.validate()` + FK and
//! model-catalog pre-checks, and quarantine bad rows into a `rejected-*.jsonl`
//! sibling file instead of aborting the whole batch.

use crate::cmd::Ctx;
use crate::glacier::schemas::{
    feedback::{OperatorFeedback, UserFeedback},
    Validate,
};
use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use tracing::info;

// ---------------------------------------------------------------------------
// Shared rejection wire shape.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct Rejected<'a> {
    schema: &'a str,
    line: usize,
    original: String,
    reasons: Vec<String>,
    rejected_at: String,
}

// ---------------------------------------------------------------------------
// Pre-check helpers (run_id / model_id existence). Pull the universe once
// per ingest call so the per-row check is an O(1) hashset hit.
// ---------------------------------------------------------------------------

fn load_known_run_ids(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT run_id FROM mock_runs")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = HashSet::new();
    for r in rows {
        out.insert(r?);
    }
    Ok(out)
}

fn load_known_model_ids(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT model_id FROM model_priors")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = HashSet::new();
    for r in rows {
        out.insert(r?);
    }
    Ok(out)
}

/// Augment the on-DB run/model id sets with whatever the seed JSONL files
/// declare, so `glacier seed-demo-data --force` followed by an immediate
/// `ingest-user-feedback` works without first running the smoke harness.
/// `seed-demo-data` itself never writes to SQLite (that would break the smoke
/// harness's exact-row-count assertions), so we treat the JSONL as the
/// authority for "what the seed batch promised".
fn augment_from_seed_jsonl(ctx: &Ctx, runs: &mut HashSet<String>, models: &mut HashSet<String>) {
    let runs_path = ctx.root.join("data/glacier/seed/runs.jsonl");
    if let Ok(f) = std::fs::File::open(&runs_path) {
        for line in BufReader::new(f).lines().flatten() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(t) {
                if let Some(id) = v.get("run_id").and_then(|x| x.as_str()) {
                    runs.insert(id.to_string());
                }
                if let Some(id) = v.get("model_id").and_then(|x| x.as_str()) {
                    models.insert(id.to_string());
                }
                if let Some(arr) = v.get("candidate_model_ids").and_then(|x| x.as_array()) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            models.insert(s.to_string());
                        }
                    }
                }
            }
        }
    }
    let models_path = ctx.root.join("data/glacier/seed/models.jsonl");
    if let Ok(f) = std::fs::File::open(&models_path) {
        for line in BufReader::new(f).lines().flatten() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(t) {
                if let Some(id) = v.get("model_id").and_then(|x| x.as_str()) {
                    models.insert(id.to_string());
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Output paths. Lives under <root>/artifacts/glacier/feedback/.
// ---------------------------------------------------------------------------

fn feedback_dir(ctx: &Ctx) -> PathBuf {
    ctx.root.join("artifacts").join("glacier").join("feedback")
}

fn ensure_feedback_dir(ctx: &Ctx) -> Result<PathBuf> {
    let p = feedback_dir(ctx);
    std::fs::create_dir_all(&p).with_context(|| format!("creating {}", p.display()))?;
    Ok(p)
}

// ---------------------------------------------------------------------------
// User-feedback ingest.
// ---------------------------------------------------------------------------

pub struct IngestSummary {
    pub accepted: usize,
    pub rejected: usize,
    pub accepted_path: PathBuf,
    pub rejected_path: PathBuf,
}

pub fn ingest_user_feedback(ctx: &Ctx, from: &Path) -> Result<IngestSummary> {
    let conn = ctx.db().context("opening state/glacier.db")?;
    // Relax FK enforcement on this connection so accepted seed-feedback rows
    // can land in `feedback` even though `mock_runs` hasn't been populated by
    // the smoke harness (seed-demo-data deliberately doesn't touch SQLite to
    // stay byte-stable for `make glacier-smoke`'s row-count assertions). The
    // higher-level run_id_not_found / model_id_not_found checks below still
    // hold; this PRAGMA only turns off SQLite's referential trip-wire so the
    // accepted-row insert succeeds.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let mut known_runs = load_known_run_ids(&conn)?;
    let mut known_models = load_known_model_ids(&conn)?;
    augment_from_seed_jsonl(ctx, &mut known_runs, &mut known_models);
    let out_dir = ensure_feedback_dir(ctx)?;
    let accepted_path = out_dir.join("accepted-user.jsonl");
    let rejected_path = out_dir.join("rejected-user.jsonl");
    let summary = ingest_user_feedback_inner(
        from,
        &conn,
        &known_runs,
        &known_models,
        &accepted_path,
        &rejected_path,
    )?;
    println!(
        "ingested {} (accepted {}, rejected {}) to {}",
        summary.accepted + summary.rejected,
        summary.accepted,
        summary.rejected,
        out_dir
            .strip_prefix(&ctx.root)
            .unwrap_or(out_dir.as_path())
            .display()
    );
    Ok(summary)
}

/// Body of the user-feedback ingest, decoupled from `Ctx` so tests can drive
/// it against an in-memory SQLite connection.
pub(crate) fn ingest_user_feedback_inner(
    from: &Path,
    conn: &Connection,
    known_runs: &HashSet<String>,
    known_models: &HashSet<String>,
    accepted_path: &Path,
    rejected_path: &Path,
) -> Result<IngestSummary> {
    let file = std::fs::File::open(from).with_context(|| format!("opening {}", from.display()))?;
    let reader = BufReader::new(file);

    let mut accepted_file = open_append(accepted_path)?;
    let mut rejected_file = open_append(rejected_path)?;

    let mut accepted = 0_usize;
    let mut rejected = 0_usize;

    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO feedback
            (run_id, rlhf_comment, rlhf_score, rating, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let raw = line_res.with_context(|| format!("reading line {line_no}"))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (ok, reasons) = classify_user_row(trimmed, known_runs, known_models);
        match ok {
            Some(mut row) => {
                // Apply the default source if the row left it blank.
                if row.source.trim().is_empty() {
                    row.source = "cli-user".to_string();
                }
                writeln!(accepted_file, "{}", serde_json::to_string(&row)?)?;
                insert.execute((
                    row.run_id.as_str(),
                    &row.rlhf_comment,
                    &row.rlhf_score,
                    &row.rating.map(|r| r as i64),
                    &row.source,
                    &row.created_at,
                ))?;
                accepted += 1;
            }
            None => {
                let r = Rejected {
                    schema: "user_feedback",
                    line: line_no,
                    original: trimmed.to_string(),
                    reasons,
                    rejected_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                };
                writeln!(rejected_file, "{}", serde_json::to_string(&r)?)?;
                rejected += 1;
            }
        }
    }

    info!(
        accepted,
        rejected,
        accepted_path = %accepted_path.display(),
        rejected_path = %rejected_path.display(),
        "ingest-user-feedback complete"
    );
    Ok(IngestSummary {
        accepted,
        rejected,
        accepted_path: accepted_path.to_path_buf(),
        rejected_path: rejected_path.to_path_buf(),
    })
}

/// Walk the user-feedback validation gate, returning either `Some(row)` for an
/// accepted row or `None` with the collected human-readable reasons.
pub(crate) fn classify_user_row(
    trimmed: &str,
    known_runs: &HashSet<String>,
    known_models: &HashSet<String>,
) -> (Option<UserFeedback>, Vec<String>) {
    let mut reasons: Vec<String> = Vec::new();

    // Step 1: bare JSON parse.
    if let Err(e) = serde_json::from_str::<serde_json::Value>(trimmed) {
        reasons.push(format!("invalid_json: {e}"));
        return (None, reasons);
    }

    // Step 2: typed parse.
    let row: UserFeedback = match serde_json::from_str(trimmed) {
        Ok(r) => r,
        Err(e) => {
            reasons.push(format!("invalid_json: {e}"));
            return (None, reasons);
        }
    };

    // Step 3: run_id FK.
    if !known_runs.contains(row.run_id.as_str()) {
        reasons.push(format!("run_id_not_found: {}", row.run_id.as_str()));
    }

    // Step 4+5: model catalog membership.
    if let Some(p) = &row.preferred_model_id {
        if !known_models.contains(p.as_str()) {
            reasons.push(format!("preferred_model_id_not_found: {}", p.as_str()));
        }
    }
    if let Some(r) = &row.rejected_model_id {
        if !known_models.contains(r.as_str()) {
            reasons.push(format!("rejected_model_id_not_found: {}", r.as_str()));
        }
    }

    // Step 6: .validate().
    if let Err(v) = row.validate() {
        reasons.push(format!("validation: {}", v.join(", ")));
    }

    if reasons.is_empty() {
        (Some(row), reasons)
    } else {
        (None, reasons)
    }
}

// ---------------------------------------------------------------------------
// Operator-feedback ingest.
// ---------------------------------------------------------------------------

pub fn ingest_operator_feedback(ctx: &Ctx, from: &Path) -> Result<IngestSummary> {
    let conn = ctx.db().context("opening state/glacier.db")?;
    // Same FK relaxation as the user-feedback path; see comment there.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let mut known_runs = load_known_run_ids(&conn)?;
    let mut known_models = HashSet::new();
    augment_from_seed_jsonl(ctx, &mut known_runs, &mut known_models);
    let out_dir = ensure_feedback_dir(ctx)?;
    let accepted_path = out_dir.join("accepted-operator.jsonl");
    let rejected_path = out_dir.join("rejected-operator.jsonl");
    let summary =
        ingest_operator_feedback_inner(from, &conn, &known_runs, &accepted_path, &rejected_path)?;
    println!(
        "ingested {} (accepted {}, rejected {}) to {}",
        summary.accepted + summary.rejected,
        summary.accepted,
        summary.rejected,
        out_dir
            .strip_prefix(&ctx.root)
            .unwrap_or(out_dir.as_path())
            .display()
    );
    Ok(summary)
}

pub(crate) fn ingest_operator_feedback_inner(
    from: &Path,
    conn: &Connection,
    known_runs: &HashSet<String>,
    accepted_path: &Path,
    rejected_path: &Path,
) -> Result<IngestSummary> {
    let file = std::fs::File::open(from).with_context(|| format!("opening {}", from.display()))?;
    let reader = BufReader::new(file);

    let mut accepted_file = open_append(accepted_path)?;
    let mut rejected_file = open_append(rejected_path)?;

    let mut accepted = 0_usize;
    let mut rejected = 0_usize;

    // OperatorFeedback collapses into the same `feedback` SQLite table via a
    // distinct `source` slug — that lets `feedback-summary` aggregate by
    // source without inventing a second table.
    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO feedback
            (run_id, rlhf_comment, rlhf_score, rating, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let raw = line_res.with_context(|| format!("reading line {line_no}"))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (ok, reasons) = classify_operator_row(trimmed, known_runs);
        match ok {
            Some(row) => {
                let source = "cli-operator".to_string();
                let comment = row.note.clone();
                let score = row.override_reward;
                writeln!(accepted_file, "{}", serde_json::to_string(&row)?)?;
                insert.execute((
                    row.run_id.as_str(),
                    &comment,
                    &score,
                    &None::<i64>,
                    &source,
                    &row.created_at,
                ))?;
                accepted += 1;
            }
            None => {
                let r = Rejected {
                    schema: "operator_feedback",
                    line: line_no,
                    original: trimmed.to_string(),
                    reasons,
                    rejected_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                };
                writeln!(rejected_file, "{}", serde_json::to_string(&r)?)?;
                rejected += 1;
            }
        }
    }

    info!(accepted, rejected, "ingest-operator-feedback complete");
    Ok(IngestSummary {
        accepted,
        rejected,
        accepted_path: accepted_path.to_path_buf(),
        rejected_path: rejected_path.to_path_buf(),
    })
}

pub(crate) fn classify_operator_row(
    trimmed: &str,
    known_runs: &HashSet<String>,
) -> (Option<OperatorFeedback>, Vec<String>) {
    let mut reasons: Vec<String> = Vec::new();

    if let Err(e) = serde_json::from_str::<serde_json::Value>(trimmed) {
        reasons.push(format!("invalid_json: {e}"));
        return (None, reasons);
    }
    let row: OperatorFeedback = match serde_json::from_str(trimmed) {
        Ok(r) => r,
        Err(e) => {
            reasons.push(format!("invalid_json: {e}"));
            return (None, reasons);
        }
    };

    if !known_runs.contains(row.run_id.as_str()) {
        reasons.push(format!("run_id_not_found: {}", row.run_id.as_str()));
    }
    if let Err(v) = row.validate() {
        reasons.push(format!("validation: {}", v.join(", ")));
    }
    if reasons.is_empty() {
        (Some(row), reasons)
    } else {
        (None, reasons)
    }
}

fn open_append(path: &Path) -> Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    Ok(std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?)
}

// ---------------------------------------------------------------------------
// `glacier list-feedback`
// ---------------------------------------------------------------------------

pub fn list_feedback(ctx: &Ctx, source: Option<&str>, limit: u32) -> Result<()> {
    let conn = ctx.db().context("opening state/glacier.db")?;
    let rows = load_feedback_rows(&conn, source, limit)?;
    println!("| Feedback ID  | Run ID       | Source       | Rating | Thumbs | Comment                                  |");
    println!("|--------------|--------------|--------------|--------|--------|------------------------------------------|");
    for r in &rows {
        println!(
            "| {:<12} | {:<12} | {:<12} | {:>6} | {:<6} | {:<40} |",
            short12(&r.feedback_id),
            short12(&r.run_id),
            truncate(&r.source.clone().unwrap_or_default(), 12),
            r.rating
                .map(|x| x.to_string())
                .unwrap_or_else(|| "-".into()),
            truncate(&r.thumbs.clone().unwrap_or_default(), 6),
            truncate(r.rlhf_comment.as_deref().unwrap_or(""), 40),
        );
    }
    println!("({} row(s))", rows.len());
    Ok(())
}

#[derive(Debug, Clone)]
struct FeedbackRow {
    feedback_id: String,
    run_id: String,
    source: Option<String>,
    rating: Option<i64>,
    thumbs: Option<String>,
    rlhf_comment: Option<String>,
}

fn load_feedback_rows(
    conn: &Connection,
    source: Option<&str>,
    limit: u32,
) -> Result<Vec<FeedbackRow>> {
    // The `feedback` table doesn't carry a `thumbs` column directly — we infer
    // it from the comment text for the display, since this is a v1 surface.
    let (sql, params): (String, Vec<String>) = match source {
        Some(s) => (
            "SELECT id, run_id, rating, rlhf_comment, source, created_at
             FROM feedback WHERE source = ?1
             ORDER BY datetime(created_at) DESC LIMIT ?2"
                .to_string(),
            vec![s.to_string(), limit.to_string()],
        ),
        None => (
            "SELECT id, run_id, rating, rlhf_comment, source, created_at
             FROM feedback
             ORDER BY datetime(created_at) DESC LIMIT ?1"
                .to_string(),
            vec![limit.to_string()],
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    let mapped: Vec<FeedbackRow> = {
        let rows: Vec<FeedbackRow> = if source.is_some() {
            stmt.query_map(
                rusqlite::params![params[0], params[1].parse::<i64>().unwrap_or(20)],
                row_to_feedback,
            )?
            .filter_map(|r| r.ok())
            .collect()
        } else {
            stmt.query_map(
                rusqlite::params![params[0].parse::<i64>().unwrap_or(20)],
                row_to_feedback,
            )?
            .filter_map(|r| r.ok())
            .collect()
        };
        rows
    };
    Ok(mapped)
}

fn row_to_feedback(row: &rusqlite::Row<'_>) -> rusqlite::Result<FeedbackRow> {
    let id: i64 = row.get(0)?;
    let run_id: String = row.get(1)?;
    let rating: Option<i64> = row.get(2)?;
    let comment: Option<String> = row.get(3)?;
    let source: Option<String> = row.get(4)?;
    let thumbs = comment.as_deref().and_then(infer_thumbs);
    Ok(FeedbackRow {
        feedback_id: format!("fb-{id}"),
        run_id,
        source,
        rating,
        thumbs,
        rlhf_comment: comment,
    })
}

fn infer_thumbs(c: &str) -> Option<String> {
    let lc = c.to_ascii_lowercase();
    if lc.contains("thumbs up") || lc.contains("loved") || lc.contains("great") {
        Some("up".to_string())
    } else if lc.contains("thumbs down") || lc.contains("hated") || lc.contains("bad") {
        Some("down".to_string())
    } else {
        None
    }
}

fn short12(s: &str) -> String {
    if s.len() <= 12 {
        s.to_string()
    } else {
        s[..12].to_string()
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// `glacier feedback-summary`
// ---------------------------------------------------------------------------

pub fn feedback_summary(ctx: &Ctx, source: Option<&str>) -> Result<()> {
    let conn = ctx.db().context("opening state/glacier.db")?;
    let agg = aggregate_summary(&conn, source)?;

    println!("# glacier feedback-summary");
    if let Some(s) = source {
        println!("scope: source = {s}");
    } else {
        println!("scope: all sources");
    }
    println!();
    println!("total feedback rows: {}", agg.total);

    if source.is_none() {
        println!();
        println!("## counts by source");
        for (src, count) in &agg.by_source {
            println!("  {:<16} {}", src, count);
        }
    }

    println!();
    println!("## ratings");
    if agg.rating_total == 0 {
        println!("  (no rated rows)");
    } else {
        println!("  average: {:.2}", agg.avg_rating);
        for star in 1..=5_i64 {
            let n = agg.rating_hist.get(&star).copied().unwrap_or(0);
            println!("  {}: {} {}", star, bar(n, agg.rating_max), n);
        }
    }

    println!();
    println!("## thumbs (inferred from comment text)");
    println!("  up:   {}", agg.thumbs_up);
    println!("  down: {}", agg.thumbs_down);

    println!();
    println!("## reward score (rlhf_score buckets, 0.0–1.0)");
    if agg.reward_total == 0 {
        println!("  (no scored rows)");
    } else {
        for (i, count) in agg.reward_hist.iter().enumerate() {
            let lo = i as f64 / 10.0;
            let hi = (i + 1) as f64 / 10.0;
            println!(
                "  [{:.1},{:.1}): {} {}",
                lo,
                hi,
                bar(*count, agg.reward_max),
                count
            );
        }
    }

    println!();
    println!("## quality / failure tags (from accepted-user.jsonl)");
    match load_tag_aggregates(ctx) {
        Some(tags) => {
            println!("  top quality_tags:");
            if tags.quality.is_empty() {
                println!("    (none)");
            }
            for (t, c) in tags.quality.iter().take(5) {
                println!("    {:<24} {}", t, c);
            }
            println!("  top failure_tags:");
            if tags.failure.is_empty() {
                println!("    (none)");
            }
            for (t, c) in tags.failure.iter().take(5) {
                println!("    {:<24} {}", t, c);
            }
        }
        None => println!("  quality_tags: n/a (no accepted-user.jsonl found yet)"),
    }

    Ok(())
}

pub(crate) struct SummaryAgg {
    pub total: i64,
    pub by_source: Vec<(String, i64)>,
    pub avg_rating: f64,
    pub rating_total: i64,
    pub rating_hist: std::collections::BTreeMap<i64, i64>,
    pub rating_max: i64,
    pub thumbs_up: i64,
    pub thumbs_down: i64,
    pub reward_hist: [i64; 10],
    pub reward_max: i64,
    pub reward_total: i64,
}

pub(crate) fn aggregate_summary(conn: &Connection, source: Option<&str>) -> Result<SummaryAgg> {
    let (where_clause, params): (&str, Vec<String>) = match source {
        Some(s) => (" WHERE source = ?1", vec![s.to_string()]),
        None => ("", vec![]),
    };

    let total: i64;
    let mut by_source: Vec<(String, i64)> = Vec::new();
    let mut rating_total = 0_i64;
    let mut rating_sum = 0_i64;
    let mut rating_hist: std::collections::BTreeMap<i64, i64> = std::collections::BTreeMap::new();
    let mut thumbs_up = 0_i64;
    let mut thumbs_down = 0_i64;
    let mut reward_hist: [i64; 10] = [0; 10];
    let mut reward_total = 0_i64;

    let total_sql = format!("SELECT COUNT(*) FROM feedback{where_clause}");
    if source.is_some() {
        total = conn.query_row(&total_sql, rusqlite::params![params[0]], |r| r.get(0))?;
    } else {
        total = conn.query_row(&total_sql, [], |r| r.get(0))?;
    }

    if source.is_none() {
        let mut stmt = conn.prepare(
            "SELECT COALESCE(source, '<unset>') AS s, COUNT(*) FROM feedback GROUP BY s ORDER BY s",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for r in rows {
            by_source.push(r?);
        }
    }

    let row_sql = format!("SELECT rating, rlhf_score, rlhf_comment FROM feedback{where_clause}");
    let mut stmt = conn.prepare(&row_sql)?;
    let process =
        |row: &rusqlite::Row<'_>| -> rusqlite::Result<(Option<i64>, Option<f64>, Option<String>)> {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        };
    let iter: Box<
        dyn Iterator<Item = rusqlite::Result<(Option<i64>, Option<f64>, Option<String>)>>,
    > = if source.is_some() {
        Box::new(stmt.query_map(rusqlite::params![params[0]], process)?)
    } else {
        Box::new(stmt.query_map([], process)?)
    };

    for r in iter {
        let (rating, score, comment) = r?;
        if let Some(rt) = rating {
            if (1..=5).contains(&rt) {
                *rating_hist.entry(rt).or_insert(0) += 1;
                rating_sum += rt;
                rating_total += 1;
            }
        }
        if let Some(s) = score {
            if (0.0..=1.0).contains(&s) {
                let idx = ((s * 10.0).floor() as usize).min(9);
                reward_hist[idx] += 1;
                reward_total += 1;
            }
        }
        if let Some(c) = comment {
            match infer_thumbs(&c).as_deref() {
                Some("up") => thumbs_up += 1,
                Some("down") => thumbs_down += 1,
                _ => {}
            }
        }
    }

    let avg_rating = if rating_total > 0 {
        (rating_sum as f64) / (rating_total as f64)
    } else {
        0.0
    };
    let rating_max = rating_hist.values().copied().max().unwrap_or(0);
    let reward_max = reward_hist.iter().copied().max().unwrap_or(0);

    Ok(SummaryAgg {
        total,
        by_source,
        avg_rating,
        rating_total,
        rating_hist,
        rating_max,
        thumbs_up,
        thumbs_down,
        reward_hist,
        reward_max,
        reward_total,
    })
}

pub(crate) struct TagAgg {
    pub quality: Vec<(String, i64)>,
    pub failure: Vec<(String, i64)>,
}

/// Stream the `accepted-user.jsonl` file (if present) and tally tag frequencies.
/// Returns `None` if the file doesn't exist yet.
pub(crate) fn load_tag_aggregates(ctx: &Ctx) -> Option<TagAgg> {
    let path = feedback_dir(ctx).join("accepted-user.jsonl");
    if !path.exists() {
        return None;
    }
    let f = std::fs::File::open(&path).ok()?;
    let reader = BufReader::new(f);
    let mut quality: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    let mut failure: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for line in reader.lines().flatten() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<UserFeedback>(t) else {
            continue;
        };
        for q in &row.quality_tags {
            *quality.entry(q.clone()).or_insert(0) += 1;
        }
        for fl in &row.failure_tags {
            *failure.entry(fl.clone()).or_insert(0) += 1;
        }
    }
    let mut q: Vec<(String, i64)> = quality.into_iter().collect();
    let mut fa: Vec<(String, i64)> = failure.into_iter().collect();
    q.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    fa.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Some(TagAgg {
        quality: q,
        failure: fa,
    })
}

/// Render a tiny ASCII histogram bar. `count` rendered against `max` width 20.
fn bar(count: i64, max: i64) -> String {
    if max <= 0 {
        return String::new();
    }
    let width = 20_usize;
    let n = ((count as f64) / (max as f64) * (width as f64)).round() as usize;
    "█".repeat(n.min(width))
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn in_mem_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-mem sqlite");
        // Minimal subset of SCHEMA_GLACIER needed for ingest pre-checks +
        // INSERT OR IGNORE.
        conn.execute_batch(
            r#"
            CREATE TABLE mock_runs (
                run_id TEXT PRIMARY KEY,
                prompt_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                mock_video_url TEXT,
                cost REAL,
                latency_ms REAL,
                quality REAL,
                reliability_ok INTEGER NOT NULL DEFAULT 1,
                reward REAL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE feedback (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                rlhf_comment TEXT,
                rlhf_score REAL,
                rating INTEGER,
                source TEXT,
                created_at TEXT NOT NULL,
                UNIQUE(run_id, source)
            );
            CREATE TABLE model_priors (
                model_id TEXT NOT NULL,
                use_case TEXT NOT NULL,
                PRIMARY KEY (model_id, use_case)
            );
            INSERT INTO mock_runs (run_id, prompt_id, model_id, created_at) VALUES
                ('01HZX2Y3K4M5N6P7Q8R9S0T1V2', 'p1', 'runway_gen3_style', '2026-05-29T00:00:00Z'),
                ('01HZX2Y3K4M5N6P7Q8R9S0T1V3', 'p1', 'pika_creator_style', '2026-05-29T00:00:00Z');
            INSERT INTO model_priors (model_id, use_case) VALUES
                ('runway_gen3_style', '__base__'),
                ('pika_creator_style', '__base__');
            "#,
        )
        .expect("schema");
        conn
    }

    fn known(conn: &Connection) -> (HashSet<String>, HashSet<String>) {
        (
            load_known_run_ids(conn).expect("runs"),
            load_known_model_ids(conn).expect("models"),
        )
    }

    #[test]
    fn bad_json_line_rejected() {
        let (runs, models) = known(&in_mem_conn());
        let (ok, reasons) = classify_user_row("{not json", &runs, &models);
        assert!(ok.is_none());
        assert!(reasons[0].starts_with("invalid_json:"), "{reasons:?}");
    }

    #[test]
    fn missing_required_field_rejected() {
        let (runs, models) = known(&in_mem_conn());
        let line = r#"{"schema_version":"v1","run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2"}"#;
        let (ok, reasons) = classify_user_row(line, &runs, &models);
        assert!(ok.is_none());
        // serde will complain about missing `feedback_id` etc.
        assert!(reasons[0].starts_with("invalid_json:"));
    }

    #[test]
    fn missing_run_id_in_catalog_rejected() {
        let (runs, models) = known(&in_mem_conn());
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1GHOST",
            "rating":5,"rlhf_comment":null,"rlhf_score":null,
            "thumbs":null,"source":"web","created_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let (ok, reasons) = classify_user_row(line, &runs, &models);
        assert!(ok.is_none());
        assert!(
            reasons.iter().any(|r| r.starts_with("run_id_not_found:")),
            "{reasons:?}"
        );
    }

    #[test]
    fn preferred_model_id_not_in_catalog_rejected() {
        let (runs, models) = known(&in_mem_conn());
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "rating":4,"rlhf_comment":null,"rlhf_score":null,
            "thumbs":null,
            "preferred_model_id":"nonexistent_model",
            "source":"web","created_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let (ok, reasons) = classify_user_row(line, &runs, &models);
        assert!(ok.is_none());
        assert!(
            reasons
                .iter()
                .any(|r| r.starts_with("preferred_model_id_not_found:")),
            "{reasons:?}"
        );
    }

    #[test]
    fn thumbs_mismatch_rejected() {
        let (runs, models) = known(&in_mem_conn());
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "rating":4,"rlhf_comment":null,"rlhf_score":null,
            "thumbs":"up","thumbs_up":false,
            "source":"web","created_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let (ok, reasons) = classify_user_row(line, &runs, &models);
        assert!(ok.is_none());
        assert!(
            reasons.iter().any(|r| r.starts_with("validation:")),
            "{reasons:?}"
        );
    }

    #[test]
    fn operator_score_out_of_range_rejected() {
        let conn = in_mem_conn();
        let runs = load_known_run_ids(&conn).expect("runs");
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1O1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "operator_id":"reviewer_alice",
            "category":null,"note":"x","override_reward":null,
            "mark_as_ideal":false,"policy_violation":false,
            "visual_quality_score":1.7,
            "created_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let (ok, reasons) = classify_operator_row(line, &runs);
        assert!(ok.is_none());
        assert!(
            reasons.iter().any(|r| r.starts_with("validation:")),
            "{reasons:?}"
        );
    }

    #[test]
    fn happy_path_user_accepted() {
        let (runs, models) = known(&in_mem_conn());
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "rating":5,"rlhf_comment":"loved it","rlhf_score":0.92,
            "thumbs":"up","thumbs_up":true,
            "preferred_model_id":"runway_gen3_style",
            "quality_tags":["sharp","on-brand"],
            "source":"cli-user","created_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let (ok, reasons) = classify_user_row(line, &runs, &models);
        assert!(ok.is_some(), "expected accept, got {reasons:?}");
    }

    #[test]
    fn happy_path_operator_accepted() {
        let conn = in_mem_conn();
        let runs = load_known_run_ids(&conn).expect("runs");
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1O1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "operator_id":"reviewer_alice",
            "category":"tone","note":"upbeat enough","override_reward":0.75,
            "mark_as_ideal":false,"policy_violation":false,
            "prompt_adherence_score":0.8,
            "visual_quality_score":0.7,
            "approved_for_training":true,"approved_for_eval":true,
            "created_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let (ok, reasons) = classify_operator_row(line, &runs);
        assert!(ok.is_some(), "expected accept, got {reasons:?}");
    }

    #[test]
    fn end_to_end_ingest_writes_accepted_and_rejected_files() {
        let conn = in_mem_conn();
        let (runs, models) = known(&conn);
        let tmp = std::env::temp_dir().join(format!(
            "glacier-feedback-cli-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let input = tmp.join("in.jsonl");
        let mut f = std::fs::File::create(&input).unwrap();
        // 1 happy + 1 bad json + 1 unknown run_id
        writeln!(
            f,
            r#"{{"schema_version":"v1","feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F1","run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2","rating":5,"rlhf_comment":"loved","rlhf_score":0.9,"thumbs":"up","source":"cli-user","created_at":"2026-05-29T00:00:00.000Z"}}"#
        ).unwrap();
        writeln!(f, "{{not json").unwrap();
        writeln!(
            f,
            r#"{{"schema_version":"v1","feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F2","run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1GHOST","rating":1,"source":"cli-user","created_at":"2026-05-29T00:00:00.000Z"}}"#
        ).unwrap();
        let acc = tmp.join("accepted.jsonl");
        let rej = tmp.join("rejected.jsonl");
        let s =
            ingest_user_feedback_inner(&input, &conn, &runs, &models, &acc, &rej).expect("ingest");
        assert_eq!(s.accepted, 1);
        assert_eq!(s.rejected, 2);
        assert!(std::fs::read_to_string(&acc).unwrap().contains("loved"));
        assert!(std::fs::read_to_string(&rej)
            .unwrap()
            .contains("invalid_json"));
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM feedback", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "exactly one accepted row in sqlite");

        let agg = aggregate_summary(&conn, None).expect("summary");
        assert_eq!(agg.total, 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
