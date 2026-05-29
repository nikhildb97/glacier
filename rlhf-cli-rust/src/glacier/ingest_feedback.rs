//! `glacier ingest-feedback --from <path>` — load a JSONL of feedback rows into
//! the `feedback` table.
//!
//! Contract (see `docs/contracts/glacier-feedback.md`):
//!   - One JSON object per line. Empty lines are skipped.
//!   - Required: `run_id` (string, must exist in `mock_runs`), `source` (string).
//!   - At least one of `rlhf_comment` (string) or `rating` (1..=5) must be set.
//!   - Optional: `created_at` (ISO 8601). Defaults to "now" if absent.
//!   - Strict-by-default: malformed / unknown-run_id rows fail the whole
//!     command non-zero with the offending line number.
//!   - Idempotent: `INSERT OR IGNORE` on the existing `UNIQUE(run_id, source)`.
//!
//! The composite reward formula lives in Step 6 (`score-rewards`). This module
//! only parses the comment into `rlhf_score` and writes raw rows.

use crate::cmd::Ctx;
use crate::glacier::feedback_parser::{parse_comment, rlhf_score_from};
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;
use tracing::info;

pub fn run(ctx: &Ctx, from: &Path) -> Result<()> {
    let conn = ctx.db()?;
    let source_label = from.display().to_string();
    let default_now = Utc::now().to_rfc3339();

    // Pre-load the universe of known run_ids so we can fail fast with a
    // clear error before any insert. The FK is enforced lazily by SQLite (we
    // do not have foreign_keys=ON in db::open), so this check is the
    // authoritative gate.
    let known_run_ids: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT run_id FROM mock_runs")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut s = HashSet::new();
        for row in rows {
            s.insert(row?);
        }
        s
    };

    let file = std::fs::File::open(from)
        .with_context(|| format!("opening feedback JSONL at {}", source_label))?;
    let reader = BufReader::new(file);

    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO feedback
            (run_id, rlhf_comment, rlhf_score, rating, source, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    let mut total: u64 = 0;
    let mut new_rows: u64 = 0;
    let mut skipped: u64 = 0;
    // Track the dominant source label printed at the end. The contract
    // requires every row to carry a source, but rows may technically differ;
    // we print "<mixed>" if so.
    let mut row_source: Option<String> = None;
    let mut source_mixed = false;

    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1;
        let line =
            line_res.with_context(|| format!("reading line {} of {}", line_no, source_label))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        total += 1;

        let row: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|e| anyhow!("line {}: invalid JSON: {}", line_no, e))?;

        // run_id — required, string.
        let run_id = row
            .get("run_id")
            .ok_or_else(|| anyhow!("line {}: missing required field 'run_id'", line_no))?
            .as_str()
            .ok_or_else(|| anyhow!("line {}: field 'run_id' must be a string", line_no))?
            .trim()
            .to_string();
        if run_id.is_empty() {
            return Err(anyhow!("line {}: field 'run_id' is empty", line_no));
        }

        // source — required, string.
        let source = row
            .get("source")
            .ok_or_else(|| anyhow!("line {}: missing required field 'source'", line_no))?
            .as_str()
            .ok_or_else(|| anyhow!("line {}: field 'source' must be a string", line_no))?
            .trim()
            .to_string();
        if source.is_empty() {
            return Err(anyhow!("line {}: field 'source' is empty", line_no));
        }
        match row_source.as_deref() {
            None => row_source = Some(source.clone()),
            Some(prev) if prev != source => source_mixed = true,
            _ => {}
        }

        // rlhf_comment — optional, string.
        let rlhf_comment: Option<String> = match row.get("rlhf_comment") {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .ok_or_else(|| {
                        anyhow!("line {}: field 'rlhf_comment' must be a string", line_no)
                    })?
                    .to_string(),
            ),
        };

        // rating — optional, integer in [1,5].
        let rating: Option<i64> = match row.get("rating") {
            None | Some(serde_json::Value::Null) => None,
            Some(v) => {
                let n = v.as_i64().ok_or_else(|| {
                    anyhow!("line {}: field 'rating' must be an integer", line_no)
                })?;
                if !(1..=5).contains(&n) {
                    return Err(anyhow!(
                        "line {}: field 'rating' must be in 1..=5, got {}",
                        line_no,
                        n
                    ));
                }
                Some(n)
            }
        };

        // Require at least one signal.
        let has_comment = rlhf_comment
            .as_ref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_comment && rating.is_none() {
            return Err(anyhow!(
                "line {}: at least one of 'rlhf_comment' or 'rating' must be present",
                line_no
            ));
        }

        // created_at — optional ISO 8601 string.
        let created_at: String = match row.get("created_at") {
            None | Some(serde_json::Value::Null) => default_now.clone(),
            Some(v) => v
                .as_str()
                .ok_or_else(|| anyhow!("line {}: field 'created_at' must be a string", line_no))?
                .to_string(),
        };

        // FK pre-check.
        if !known_run_ids.contains(&run_id) {
            return Err(anyhow!(
                "line {}: run_id '{}' not found in mock_runs",
                line_no,
                run_id
            ));
        }

        // Parse the comment into a score primitive.
        let rlhf_score: Option<f64> = if has_comment {
            // safe: we just checked the comment is non-empty.
            let parsed = parse_comment(rlhf_comment.as_deref().unwrap());
            Some(rlhf_score_from(&parsed))
        } else {
            None
        };

        let inserted = insert.execute((
            &run_id,
            &rlhf_comment,
            &rlhf_score,
            &rating,
            &source,
            &created_at,
        ))?;
        if inserted == 0 {
            skipped += 1;
        } else {
            new_rows += 1;
        }
    }

    let source_display = if source_mixed {
        "<mixed>".to_string()
    } else {
        row_source.unwrap_or_else(|| "<none>".to_string())
    };

    info!(
        total,
        new_rows,
        skipped,
        source = %source_display,
        "glacier ingest-feedback complete"
    );
    println!(
        "ingested {} ({} new, {} skipped duplicates), source={}",
        total, new_rows, skipped, source_display
    );

    Ok(())
}
