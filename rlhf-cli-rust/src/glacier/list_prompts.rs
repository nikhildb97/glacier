//! `glacier list-prompts [--use-case <name>] [--limit <N>]` — read-only listing
//! of the `prompts` table as a markdown-style table.
//!
//! Strictly a read surface; never writes. Order: `imported_at DESC`. Empty
//! result is non-fatal; the command exits 0 with a helpful nudge.

use crate::cmd::Ctx;
use anyhow::{Context, Result};
use rusqlite::params_from_iter;
use tracing::info;

/// Run `glacier list-prompts`. Reads up to `limit` rows from `prompts`,
/// optionally filtered to a single `use_case`, and renders a markdown table.
pub fn run(ctx: &Ctx, use_case: Option<&str>, limit: u32) -> Result<()> {
    info!(
        limit,
        use_case = ?use_case,
        "listing prompts (limit={limit})…"
    );
    let conn = ctx.db().context("opening state/glacier.db")?;

    let (sql, args): (String, Vec<String>) = if let Some(uc) = use_case {
        (
            "SELECT id, use_case, prompt, imported_at
             FROM prompts
             WHERE use_case = ?1
             ORDER BY imported_at DESC
             LIMIT ?2"
                .to_string(),
            vec![uc.to_string(), limit.to_string()],
        )
    } else {
        (
            "SELECT id, use_case, prompt, imported_at
             FROM prompts
             ORDER BY imported_at DESC
             LIMIT ?1"
                .to_string(),
            vec![limit.to_string()],
        )
    };

    let mut stmt = conn.prepare(&sql).context("preparing prompts query")?;
    let rows = stmt
        .query_map(params_from_iter(args.iter()), |r| {
            let id: String = r.get(0)?;
            let uc: Option<String> = r.get(1)?;
            let prompt: String = r.get(2)?;
            let imported_at: String = r.get(3)?;
            Ok((id, uc, prompt, imported_at))
        })
        .context("executing prompts query")?;

    let rows: Vec<(String, Option<String>, String, String)> = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("collecting prompts rows")?;

    if rows.is_empty() {
        println!("(no prompts yet — run `glacier import-prompts`)");
        info!(count = 0, "list-prompts complete (empty)");
        return Ok(());
    }

    println!("| Prompt ID    | Use Case       | Prompt                                                       | Imported At              |");
    println!("|--------------|----------------|--------------------------------------------------------------|--------------------------|");
    for (id, uc, prompt, imported_at) in &rows {
        let id_short = id.chars().take(12).collect::<String>();
        let uc_disp = uc.as_deref().unwrap_or("—");
        let prompt_disp = truncate_to(prompt, 60);
        println!(
            "| {:<12} | {:<14} | {:<60} | {:<24} |",
            id_short, uc_disp, prompt_disp, imported_at
        );
    }

    info!(count = rows.len(), "list-prompts complete");
    Ok(())
}

/// Truncate `s` to at most `max` characters; if longer, replace the tail with
/// a single ellipsis character so the total length stays `<= max`.
pub(crate) fn truncate_to(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    // Keep max-1 chars then append ellipsis.
    let kept: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_short_string_unchanged() {
        let s = "hello world";
        assert_eq!(truncate_to(s, 60), s);
    }

    #[test]
    fn truncate_exact_length_unchanged() {
        let s = "x".repeat(60);
        assert_eq!(truncate_to(&s, 60), s);
        assert!(!truncate_to(&s, 60).contains('…'));
    }

    #[test]
    fn truncate_long_string_gets_ellipsis() {
        let s = "x".repeat(100);
        let out = truncate_to(&s, 60);
        assert_eq!(out.chars().count(), 60);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn truncate_unicode_safe() {
        // Mixed ASCII + multibyte chars; truncation must stay on char boundary.
        let s = "héllo wörld ☃ ".repeat(20);
        let out = truncate_to(&s, 30);
        assert!(out.chars().count() <= 30);
    }
}
