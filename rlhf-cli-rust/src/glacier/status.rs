//! `glacier status` — tight read-only status block summarizing the populated
//! state of `state/glacier.db` plus on-disk example JSONL fixtures.

use crate::cmd::Ctx;
use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use tracing::info;

/// Aggregated counts for the status block. Kept as a struct so the wording
/// helper can be unit-tested without touching SQLite.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Counts {
    pub prompts: i64,
    pub models_catalog: i64,
    pub routing_stats: i64,
    pub mock_runs: i64,
    pub scored_runs: i64,
    pub feedback: i64,
    pub recommendations: i64,
    pub example_files: usize,
    pub example_records: usize,
}

/// Run `glacier status`. Always exits 0 on success. The only error mode is a
/// genuinely-missing DB file.
pub fn run(ctx: &Ctx) -> Result<()> {
    info!("collecting glacier status…");
    let db_path = ctx.db_path();
    if !db_path.exists() {
        return Err(anyhow::anyhow!(
            "state/glacier.db not found at {} — run `glacier init`",
            db_path.display()
        ));
    }
    let conn = ctx.db().context("opening state/glacier.db")?;
    let counts = collect_counts(&conn, &ctx.root.join("data/glacier"))?;
    let db_size_kb = db_size_kb(&db_path)?;

    let stamp = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    println!("glacier status — {stamp}");
    println!("prompts: {}", counts.prompts);
    println!("models (catalog): {}", counts.models_catalog);
    println!("routing stats: {}", counts.routing_stats);
    println!(
        "generation runs: {} (scored: {})",
        counts.mock_runs, counts.scored_runs
    );
    println!("feedback events: {}", counts.feedback);
    println!("reward scores: {}", counts.scored_runs);
    println!("recommendations: {}", counts.recommendations);
    println!(
        "example JSONL files: {} ({} records total)",
        counts.example_files, counts.example_records
    );
    println!(
        "db: {} ({} KB)",
        rel_or_abs(&db_path, &ctx.root),
        db_size_kb
    );

    if let Some(hint) = next_step_hint(counts.prompts, counts.mock_runs) {
        println!("{hint}");
    }

    info!("status complete");
    Ok(())
}

fn collect_counts(conn: &Connection, examples_dir: &Path) -> Result<Counts> {
    let prompts = scalar_i64(conn, "SELECT COUNT(*) FROM prompts")?;
    let models_catalog = scalar_i64(
        conn,
        "SELECT COUNT(*) FROM model_priors WHERE use_case = '__base__'",
    )?;
    let routing_stats = scalar_i64(
        conn,
        "SELECT COUNT(*) FROM model_priors WHERE use_case != '__base__'",
    )?;
    let mock_runs = scalar_i64(conn, "SELECT COUNT(*) FROM mock_runs")?;
    let scored_runs = scalar_i64(
        conn,
        "SELECT COUNT(*) FROM mock_runs WHERE reward IS NOT NULL",
    )?;
    let feedback = scalar_i64(conn, "SELECT COUNT(*) FROM feedback")?;
    let recommendations = scalar_i64(conn, "SELECT COUNT(*) FROM recommendations")?;

    let (example_files, example_records) = scan_example_jsonl(examples_dir);

    Ok(Counts {
        prompts,
        models_catalog,
        routing_stats,
        mock_runs,
        scored_runs,
        feedback,
        recommendations,
        example_files,
        example_records,
    })
}

fn scalar_i64(conn: &Connection, sql: &str) -> Result<i64> {
    conn.query_row(sql, [], |r| r.get::<_, i64>(0))
        .with_context(|| format!("executing {sql}"))
}

/// Count every `example-*.jsonl` under `examples_dir` and tally non-blank
/// line counts. Missing dir → (0, 0); never an error.
fn scan_example_jsonl(examples_dir: &Path) -> (usize, usize) {
    let mut files = 0_usize;
    let mut records = 0_usize;
    let mut stack: Vec<PathBuf> = vec![examples_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if name.starts_with("example-") && name.ends_with(".jsonl") {
                        files += 1;
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            records += text.lines().filter(|l| !l.trim().is_empty()).count();
                        }
                    }
                }
            }
        }
    }
    (files, records)
}

fn db_size_kb(path: &Path) -> Result<u64> {
    let meta = std::fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    // Round up so a 1-byte file shows as "1 KB", not "0 KB".
    Ok(meta.len().div_ceil(1024))
}

fn rel_or_abs(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Emit the operator next-step hint for a given populated state.
pub(crate) fn next_step_hint(prompts: i64, mock_runs: i64) -> Option<String> {
    if prompts == 0 {
        Some("run `glacier init` then `glacier import-prompts --input <path>`".to_string())
    } else if mock_runs == 0 {
        Some("run `glacier generate-mock-runs --all-prompts`".to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_when_prompts_zero() {
        let s = next_step_hint(0, 0).expect("hint expected");
        assert!(s.contains("glacier init"), "got: {s}");
        assert!(s.contains("import-prompts --input"), "got: {s}");
    }

    #[test]
    fn hint_when_prompts_present_but_no_runs() {
        let s = next_step_hint(5, 0).expect("hint expected");
        assert!(s.contains("generate-mock-runs --all-prompts"), "got: {s}");
    }

    #[test]
    fn no_hint_when_fully_populated() {
        assert!(next_step_hint(5, 25).is_none());
    }

    #[test]
    fn hint_zero_prompts_dominates_zero_runs() {
        // Both zero — prompts==0 branch must win to keep the suggestion ordered.
        let s = next_step_hint(0, 0).expect("hint expected");
        assert!(!s.contains("generate-mock-runs"), "got: {s}");
    }
}
