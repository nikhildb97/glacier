use anyhow::Result;
use rusqlite::Connection;

/// Append-only tail of events.jsonl into events + metrics tables.
/// Returns the number of new events ingested.
pub fn ingest_file(
    conn: &mut Connection,
    run_id: &str,
    path: &std::path::Path,
    already_read_lines: &mut usize,
) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let txt = std::fs::read_to_string(path)?;
    let lines: Vec<&str> = txt.lines().collect();
    if lines.len() <= *already_read_lines {
        return Ok(0);
    }
    let tx = conn.transaction()?;
    let mut count = 0usize;
    for line in &lines[*already_read_lines..] {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(event): std::result::Result<serde_json::Value, _> = serde_json::from_str(line)
        else {
            continue;
        };
        let ts = event
            .get("ts")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let kind = event
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        tx.execute(
            "INSERT INTO events (run_id, ts, kind, payload) VALUES (?1, ?2, ?3, ?4)",
            (run_id, &ts, &kind, line),
        )?;
        if kind == "metric" {
            let step = event.get("step").and_then(|v| v.as_i64());
            let name = event
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let value = event.get("value").and_then(|v| v.as_f64());
            if !name.is_empty() {
                if let Some(value) = value {
                    tx.execute(
                        "INSERT INTO metrics (run_id, ts, step, name, value) VALUES (?1, ?2, ?3, ?4, ?5)",
                        (run_id, &ts, step, &name, value),
                    )?;
                }
            }
        }
        count += 1;
    }
    tx.commit()?;
    *already_read_lines = lines.len();
    Ok(count)
}
