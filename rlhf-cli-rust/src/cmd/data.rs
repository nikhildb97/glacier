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
