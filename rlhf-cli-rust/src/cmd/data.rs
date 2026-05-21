use super::Ctx;
use crate::launcher;
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use clap::Subcommand;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Subcommand)]
pub enum DataCmd {
    /// Register a JSONL dataset by hash; copies into data/<bucket>/<name>-<version>.jsonl.
    Ingest {
        /// Source JSONL path.
        #[arg(long)]
        from: PathBuf,
        /// Logical name, e.g. "customer-support".
        #[arg(long)]
        name: String,
        /// Version label, e.g. "v1".
        #[arg(long, default_value = "v1")]
        version: String,
        /// Schema hint: prompt-response | pairwise | eval.
        #[arg(long, default_value = "prompt-response")]
        schema: String,
        /// Destination bucket under data/: raw | labeled.
        #[arg(long, default_value = "raw")]
        bucket: String,
    },
    /// Stratified-by-row split into train/val/test JSONL files.
    Split {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "v1")]
        version: String,
        /// Ratios as "train/val/test", e.g. 80/10/10.
        #[arg(long, default_value = "80/10/10")]
        ratios: String,
        /// Seed for deterministic shuffle.
        #[arg(long, default_value_t = 42)]
        seed: u64,
    },
    /// List registered datasets.
    List,
    /// Launch the Streamlit labeler over a candidate JSONL; writes labels.jsonl in the same dir.
    Label {
        /// Candidate JSONL — each row should have prompt + at least two candidate completions.
        #[arg(long)]
        candidates: PathBuf,
        /// Destination for {prompt, chosen, rejected} pairs.
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        python: Option<PathBuf>,
        #[arg(long, default_value_t = 8501)]
        port: u16,
    },
    /// Import a candidates JSONL into the `responses` table.
    ImportResponses {
        #[arg(long)]
        from: PathBuf,
        /// Tag every imported response with this source run id.
        #[arg(long)]
        source_run: Option<String>,
    },
    /// Import a labels JSONL into the `labels` table; resolves chosen/rejected to response ids when possible.
    ImportLabels {
        #[arg(long)]
        from: PathBuf,
        /// Free-form labeler tag stored on every row (default "human").
        #[arg(long, default_value = "human")]
        labeler: String,
    },
    /// Show counts in responses + labels.
    Status,
    /// Export labels into SFT (chat-template) and DPO (chosen/rejected) JSONL via the Python worker.
    Export {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        python: Option<PathBuf>,
        /// If set, register the produced files as datasets named <prefix>-sft and <prefix>-dpo.
        #[arg(long)]
        register_as: Option<String>,
    },
}

pub fn dispatch(ctx: &Ctx, cmd: DataCmd) -> Result<()> {
    match cmd {
        DataCmd::Ingest {
            from,
            name,
            version,
            schema,
            bucket,
        } => ingest(ctx, &from, &name, &version, &schema, &bucket),
        DataCmd::Split {
            name,
            version,
            ratios,
            seed,
        } => split(ctx, &name, &version, &ratios, seed),
        DataCmd::List => list(ctx),
        DataCmd::Label {
            candidates,
            out,
            python,
            port,
        } => label(ctx, &candidates, &out, python, port),
        DataCmd::ImportResponses { from, source_run } => {
            let resolved = match source_run {
                Some(id) => Some(crate::cmd::run::resolve_id(ctx, &id)?),
                None => None,
            };
            import_responses(ctx, &from, resolved.as_deref())
        }
        DataCmd::ImportLabels { from, labeler } => import_labels(ctx, &from, &labeler),
        DataCmd::Status => status(ctx),
        DataCmd::Export {
            config,
            python,
            register_as,
        } => export(ctx, &config, python, register_as.as_deref()),
    }
}

fn label(ctx: &Ctx, candidates: &Path, out: &Path, python: Option<PathBuf>, port: u16) -> Result<()> {
    if !candidates.exists() {
        return Err(anyhow!("candidates not found: {}", candidates.display()));
    }
    let py = launcher::resolve_python(ctx, python);
    let app = ctx.root.join("rlhf/workers/label_app.py");
    if !app.exists() {
        return Err(anyhow!("labeler app missing: {}", app.display()));
    }
    println!("launching Streamlit labeler on :{port}");
    println!("  candidates: {}", candidates.display());
    println!("  out:        {}", out.display());
    let status = Command::new(&py)
        .arg("-m")
        .arg("streamlit")
        .arg("run")
        .arg(&app)
        .arg("--server.port")
        .arg(port.to_string())
        .arg("--")
        .arg("--candidates")
        .arg(candidates)
        .arg("--out")
        .arg(out)
        .current_dir(&ctx.root)
        .env("PYTHONPATH", ctx.root.to_string_lossy().to_string())
        .status()
        .with_context(|| format!("spawn {}", py.display()))?;
    if !status.success() {
        return Err(anyhow!("streamlit exited with {:?}", status.code()));
    }
    Ok(())
}

fn ingest(
    ctx: &Ctx,
    from: &Path,
    name: &str,
    version: &str,
    schema: &str,
    bucket: &str,
) -> Result<()> {
    let conn = ctx.db()?;
    let (sha, rows) = sha256_and_count(from)?;
    let dest_dir = ctx.root.join("data").join(bucket);
    std::fs::create_dir_all(&dest_dir)?;
    let dest = dest_dir.join(format!("{name}-{version}.jsonl"));
    std::fs::copy(from, &dest).with_context(|| format!("copy {} -> {}", from.display(), dest.display()))?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO datasets (name, version, path, sha256, row_count, schema, registered_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(name, version) DO UPDATE SET
            path=excluded.path,
            sha256=excluded.sha256,
            row_count=excluded.row_count,
            schema=excluded.schema,
            registered_at=excluded.registered_at",
        (
            name,
            version,
            dest.to_string_lossy().to_string(),
            &sha,
            rows as i64,
            schema,
            &now,
        ),
    )?;
    println!("ingested {name}@{version}  rows={rows}  sha256={}", &sha[..12]);
    println!("  path: {}", dest.display());
    Ok(())
}

fn list(ctx: &Ctx) -> Result<()> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare(
        "SELECT name, version, row_count, schema, substr(sha256, 1, 12), path FROM datasets ORDER BY name, version",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    println!("{:<24} {:<8} {:>8}  {:<16} {:<14} {}", "NAME", "VER", "ROWS", "SCHEMA", "SHA256", "PATH");
    for r in rows {
        let (n, v, c, s, h, p) = r?;
        println!("{n:<24} {v:<8} {c:>8}  {s:<16} {h:<14} {p}");
    }
    Ok(())
}

fn split(ctx: &Ctx, name: &str, version: &str, ratios: &str, seed: u64) -> Result<()> {
    let conn = ctx.db()?;
    let path: String = conn.query_row(
        "SELECT path FROM datasets WHERE name=?1 AND version=?2",
        (name, version),
        |r| r.get(0),
    )?;
    let parts: Vec<u64> = ratios
        .split('/')
        .map(|s| s.parse::<u64>())
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| anyhow!("invalid ratios '{ratios}': {e}"))?;
    if parts.len() != 3 {
        return Err(anyhow!("ratios must be train/val/test e.g. 80/10/10"));
    }
    let total: u64 = parts.iter().sum();
    if total == 0 {
        return Err(anyhow!("ratios sum to 0"));
    }
    let lines: Vec<String> = BufReader::new(std::fs::File::open(&path)?)
        .lines()
        .collect::<std::result::Result<_, _>>()?;
    let mut indices: Vec<usize> = (0..lines.len()).collect();
    // Fisher-Yates with a tiny LCG for determinism without a crate.
    let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15);
    for i in (1..indices.len()).rev() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let j = (state >> 33) as usize % (i + 1);
        indices.swap(i, j);
    }
    let n = lines.len() as u64;
    let n_train = (n * parts[0] / total) as usize;
    let n_val = (n * parts[1] / total) as usize;
    let out_dir = ctx.root.join("data").join("splits").join(format!("{name}-{version}"));
    std::fs::create_dir_all(&out_dir)?;
    let write_split = |fname: &str, idxs: &[usize]| -> Result<()> {
        let mut f = std::fs::File::create(out_dir.join(fname))?;
        for &i in idxs {
            f.write_all(lines[i].as_bytes())?;
            f.write_all(b"\n")?;
        }
        Ok(())
    };
    write_split("train.jsonl", &indices[..n_train])?;
    write_split("val.jsonl", &indices[n_train..n_train + n_val])?;
    write_split("test.jsonl", &indices[n_train + n_val..])?;
    println!(
        "split {name}@{version} -> train={} val={} test={}  ({})",
        n_train,
        n_val,
        lines.len() - n_train - n_val,
        out_dir.display()
    );
    Ok(())
}

fn import_responses(ctx: &Ctx, from: &Path, source_run: Option<&str>) -> Result<()> {
    if !from.exists() {
        return Err(anyhow!("file not found: {}", from.display()));
    }
    let mut conn = ctx.db()?;
    let now = Utc::now().to_rfc3339();
    let src = from.to_string_lossy().to_string();
    let mut inserted = 0usize;
    let mut skipped_dupes = 0usize;
    let mut rows_seen = 0usize;
    let tx = conn.transaction()?;
    for line in BufReader::new(std::fs::File::open(from)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        rows_seen += 1;
        let row: serde_json::Value = serde_json::from_str(&line)
            .with_context(|| format!("invalid JSON on line {rows_seen}"))?;
        let prompt_id = row
            .get("prompt_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let prompt = row
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let cands = row.get("candidates").and_then(|v| v.as_array());
        let Some(cands) = cands else {
            continue;
        };
        for (i, c) in cands.iter().enumerate() {
            let cand_id = c
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("c{i}"));
            let text = c.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if text.is_empty() {
                continue;
            }
            let model_id = c.get("model_id").and_then(|v| v.as_str());
            let id = ulid::Ulid::new().to_string();
            let res = tx.execute(
                "INSERT INTO responses (id, prompt_id, prompt, candidate_id, text, model_id, source_path, source_run_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                (
                    &id,
                    &prompt_id,
                    &prompt,
                    &cand_id,
                    &text,
                    model_id,
                    &src,
                    source_run,
                    &now,
                ),
            );
            match res {
                Ok(_) => inserted += 1,
                Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
                    skipped_dupes += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    tx.commit()?;
    println!(
        "imported {inserted} responses from {rows_seen} prompt rows  (skipped {skipped_dupes} duplicates)"
    );
    println!("  source: {}", from.display());
    Ok(())
}

fn import_labels(ctx: &Ctx, from: &Path, labeler: &str) -> Result<()> {
    if !from.exists() {
        return Err(anyhow!("file not found: {}", from.display()));
    }
    let mut conn = ctx.db()?;
    let now = Utc::now().to_rfc3339();
    let src = from.to_string_lossy().to_string();
    let mut inserted = 0usize;
    let mut matched_chosen = 0usize;
    let mut matched_rejected = 0usize;
    let tx = conn.transaction()?;
    for line in BufReader::new(std::fs::File::open(from)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let row: serde_json::Value = serde_json::from_str(&line)?;
        let prompt_id = row
            .get("prompt_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let prompt = row
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let chosen = row
            .get("chosen")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let rejected = row
            .get("rejected")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let usage = row
            .get("usage")
            .and_then(|v| v.as_str())
            .unwrap_or("training")
            .to_string();
        if prompt_id.is_empty() {
            continue;
        }
        // 'skip' rows are recorded so the labeler doesn't re-show them, but the
        // pair-shaped fields aren't required.
        if usage != "skip" && (chosen.is_empty() || rejected.is_empty()) {
            continue;
        }
        let reason = row.get("reason").and_then(|v| v.as_str());
        let category = row.get("category").and_then(|v| v.as_str());
        let ideal_response = row.get("ideal_response").and_then(|v| match v {
            serde_json::Value::String(s) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        });
        let chosen_resp: Option<String> = if chosen.is_empty() {
            None
        } else {
            tx.query_row(
                "SELECT id FROM responses WHERE prompt_id=?1 AND text=?2 LIMIT 1",
                (&prompt_id, &chosen),
                |r| r.get(0),
            )
            .ok()
        };
        let rejected_resp: Option<String> = if rejected.is_empty() {
            None
        } else {
            tx.query_row(
                "SELECT id FROM responses WHERE prompt_id=?1 AND text=?2 LIMIT 1",
                (&prompt_id, &rejected),
                |r| r.get(0),
            )
            .ok()
        };
        if chosen_resp.is_some() {
            matched_chosen += 1;
        }
        if rejected_resp.is_some() {
            matched_rejected += 1;
        }
        let id = ulid::Ulid::new().to_string();
        tx.execute(
            "INSERT INTO labels (id, prompt_id, prompt, chosen_text, rejected_text,
                                 chosen_response_id, rejected_response_id,
                                 reason, category, ideal_response, usage,
                                 labeler, source_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            (
                &id,
                &prompt_id,
                &prompt,
                &chosen,
                &rejected,
                chosen_resp.as_deref(),
                rejected_resp.as_deref(),
                reason,
                category,
                ideal_response,
                &usage,
                labeler,
                &src,
                &now,
            ),
        )?;
        inserted += 1;
    }
    tx.commit()?;
    println!("imported {inserted} labels");
    println!("  matched to responses:  chosen={matched_chosen}  rejected={matched_rejected}");
    println!("  source: {}", from.display());
    Ok(())
}

fn status(ctx: &Ctx) -> Result<()> {
    let conn = ctx.db()?;
    let datasets_n: i64 = conn.query_row("SELECT COUNT(*) FROM datasets", [], |r| r.get(0))?;
    let responses_n: i64 = conn.query_row("SELECT COUNT(*) FROM responses", [], |r| r.get(0))?;
    let labels_n: i64 = conn.query_row("SELECT COUNT(*) FROM labels", [], |r| r.get(0))?;
    let labels_matched: i64 = conn.query_row(
        "SELECT COUNT(*) FROM labels WHERE chosen_response_id IS NOT NULL AND rejected_response_id IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let prompts_with_pairs: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT prompt_id) FROM responses
         WHERE prompt_id IN (SELECT prompt_id FROM responses GROUP BY prompt_id HAVING COUNT(*) >= 2)",
        [],
        |r| r.get(0),
    )?;
    let mut usage_stmt = conn.prepare(
        "SELECT usage, COUNT(*) FROM labels GROUP BY usage ORDER BY usage",
    )?;
    let usage_rows: Vec<(String, i64)> = usage_stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let with_ideal: i64 = conn.query_row(
        "SELECT COUNT(*) FROM labels WHERE ideal_response IS NOT NULL AND ideal_response != ''",
        [],
        |r| r.get(0),
    )?;
    println!("datasets               {datasets_n}");
    println!("responses              {responses_n}");
    println!("  prompts w/ ≥2 cands  {prompts_with_pairs}");
    println!("labels                 {labels_n}");
    println!("  fully matched        {labels_matched}");
    println!("  with ideal_response  {with_ideal}");
    if !usage_rows.is_empty() {
        println!("  by usage:");
        for (usage, n) in usage_rows {
            println!("    {usage:<10}         {n}");
        }
    }
    Ok(())
}

fn export(ctx: &Ctx, config: &Path, python: Option<PathBuf>, register_as: Option<&str>) -> Result<()> {
    let (run_id, code) = launcher::launch(
        ctx,
        launcher::Spec {
            kind: "export",
            module: "rlhf.workers.export",
            config,
            python,
            parent_run_id: None,
            dataset_hash: None,
            note: None,
            extra_args: vec![],
        },
    )?;
    if code != 0 {
        return Err(anyhow!("export worker exited {code}"));
    }
    if let Some(prefix) = register_as {
        let run_dir = ctx.root.join("artifacts/runs").join(&run_id);
        for (filename, suffix, schema) in [
            ("sft.jsonl", "sft", "sft"),
            ("dpo.jsonl", "dpo", "pairwise"),
            ("eval.jsonl", "eval", "eval"),
        ] {
            let p = run_dir.join(filename);
            if p.exists() && std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) > 0 {
                ingest(ctx, &p, &format!("{prefix}-{suffix}"), "v1", schema, "labeled")?;
            }
        }
    }
    Ok(())
}

fn sha256_and_count(p: &Path) -> Result<(String, u64)> {
    let f = std::fs::File::open(p)?;
    let mut hasher = Sha256::new();
    let mut rows = 0u64;
    for line in BufReader::new(f).lines() {
        let line = line?;
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
        if !line.trim().is_empty() {
            rows += 1;
        }
    }
    Ok((format!("{:x}", hasher.finalize()), rows))
}
