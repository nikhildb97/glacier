//! `glacier import-prompts --from <path>` — load a JSONL of prompt rows into
//! the `prompts` table.
//!
//! Contract (see `docs/contracts/glacier-prompts.md`):
//!   - One JSON object per line. Empty lines are skipped.
//!   - Required: `prompt` (non-empty string after trim).
//!   - Optional: `use_case` (string), `features` (object, stored as JSON text).
//!   - Unknown fields are ignored.
//!   - Strict-by-default: any invalid row fails the whole command non-zero,
//!     with the offending line number in the error.
//!   - Idempotent: `id = sha256(prompt.trim())`, `INSERT OR IGNORE`.

use crate::cmd::Ctx;
use crate::glacier::use_case_heuristic::infer_use_case;
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};
use std::path::Path;
use tracing::info;

/// Run `glacier import-prompts`. Reads the JSONL at `from`, validates every
/// row, and idempotently inserts into the `prompts` table.
pub fn run(ctx: &Ctx, from: &Path) -> Result<()> {
    let conn = ctx.db()?;
    let source = from.display().to_string();
    let now = Utc::now().to_rfc3339();

    let file = std::fs::File::open(from)
        .with_context(|| format!("opening prompts JSONL at {}", source))?;
    let reader = BufReader::new(file);

    let mut imported: u64 = 0;
    let mut skipped: u64 = 0;

    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO prompts (id, prompt, use_case, features, source, imported_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;

    for (idx, line_res) in reader.lines().enumerate() {
        let line_no = idx + 1; // human-friendly 1-indexed
        let line = line_res.with_context(|| format!("reading line {} of {}", line_no, source))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let row: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|e| anyhow!("line {}: invalid JSON: {}", line_no, e))?;

        // prompt: required, must be string, non-empty after trim.
        let prompt_raw = row
            .get("prompt")
            .ok_or_else(|| anyhow!("line {}: missing required field 'prompt'", line_no))?;
        let prompt_str = prompt_raw.as_str().ok_or_else(|| {
            anyhow!(
                "line {}: field 'prompt' must be a string, got {}",
                line_no,
                type_label(prompt_raw)
            )
        })?;
        let prompt_trimmed = prompt_str.trim();
        if prompt_trimmed.is_empty() {
            return Err(anyhow!(
                "line {}: field 'prompt' is blank after trim",
                line_no
            ));
        }

        // use_case: optional, must be string if present.
        let use_case = match row.get("use_case") {
            None | Some(serde_json::Value::Null) => infer_use_case(prompt_trimmed),
            Some(v) => v
                .as_str()
                .ok_or_else(|| {
                    anyhow!(
                        "line {}: field 'use_case' must be a string, got {}",
                        line_no,
                        type_label(v)
                    )
                })?
                .to_string(),
        };

        // features: optional, must be object if present; stored as JSON text.
        let features_text: Option<String> = match row.get("features") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Object(_)) => Some(row["features"].to_string()),
            Some(v) => {
                return Err(anyhow!(
                    "line {}: field 'features' must be an object, got {}",
                    line_no,
                    type_label(v)
                ));
            }
        };

        let id = {
            let mut h = Sha256::new();
            h.update(prompt_trimmed.as_bytes());
            hex(h.finalize().as_slice())
        };

        let inserted = insert.execute((
            &id,
            prompt_trimmed,
            &use_case,
            &features_text,
            &source,
            &now,
        ))?;
        if inserted == 0 {
            skipped += 1;
        } else {
            imported += 1;
        }
    }

    info!(
        imported,
        skipped,
        source = %source,
        "glacier import-prompts complete"
    );
    println!(
        "imported {}, skipped {} (duplicates), source = {}",
        imported, skipped, source
    );

    Ok(())
}

fn type_label(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "bool",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}
