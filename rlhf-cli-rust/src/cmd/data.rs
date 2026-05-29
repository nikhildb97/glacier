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
    /// Register a JSONL/CSV dataset by hash; copies into data/<bucket>/<name>-<version>.jsonl.
    Ingest {
        /// Source file path (JSONL or CSV).
        #[arg(long)]
        from: PathBuf,
        /// Logical name, e.g. "customer-support".
        #[arg(long)]
        name: String,
        /// Version label, e.g. "v1".
        #[arg(long, default_value = "v1")]
        version: String,
        /// Schema kind (prompt | prompt-response | candidates | pairwise | sft | eval | outputs).
        /// Unknown kinds are accepted with --validate lax (default).
        #[arg(long, default_value = "prompt-response")]
        schema: String,
        /// Schema version label (for tracking schema evolution over time).
        #[arg(long, default_value = "1.0")]
        schema_version: String,
        /// Destination bucket under data/: raw | labeled | generated.
        #[arg(long, default_value = "raw")]
        bucket: String,
        /// Input format. `auto` picks jsonl/csv from the source extension.
        #[arg(long, default_value = "auto")]
        format: String,
        /// Validation mode: `lax` (warn on unknown/invalid) or `strict` (reject on first invalid row).
        #[arg(long, default_value = "lax")]
        validate: String,
        /// Free-form upstream pointer (URL, run id, etc.). Stored in datasets.source.
        #[arg(long)]
        source: Option<String>,
        /// Free-form note. Stored in datasets.notes.
        #[arg(long)]
        notes: Option<String>,
        /// Parent dataset for lineage, e.g. --parent customer-support@v1.
        #[arg(long)]
        parent: Option<String>,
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
    /// Print full metadata for a dataset (and its lineage chain).
    Show {
        name: String,
        #[arg(long)]
        version: Option<String>,
    },
    /// Auto-increment the version suffix for the next ingest of <name> (vN → vN+1).
    /// Prints the next free version without modifying anything.
    Bump { name: String },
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
            schema_version,
            bucket,
            format,
            validate,
            source,
            notes,
            parent,
        } => {
            let (parent_name, parent_version) = parse_parent(parent.as_deref())?;
            ingest_full(
                ctx,
                IngestOptions {
                    from: &from,
                    name: &name,
                    version: &version,
                    schema: &schema,
                    schema_version: &schema_version,
                    bucket: &bucket,
                    format: &format,
                    validate: &validate,
                    source: source.as_deref(),
                    notes: notes.as_deref(),
                    parent_name: parent_name.as_deref(),
                    parent_version: parent_version.as_deref(),
                    split: None,
                },
            )
        }
        DataCmd::Split {
            name,
            version,
            ratios,
            seed,
        } => split(ctx, &name, &version, &ratios, seed),
        DataCmd::Show { name, version } => show(ctx, &name, version.as_deref()),
        DataCmd::Bump { name } => bump(ctx, &name),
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

fn label(
    ctx: &Ctx,
    candidates: &Path,
    out: &Path,
    python: Option<PathBuf>,
    port: u16,
) -> Result<()> {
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

struct IngestOptions<'a> {
    from: &'a Path,
    name: &'a str,
    version: &'a str,
    schema: &'a str,
    schema_version: &'a str,
    bucket: &'a str,
    format: &'a str,   // "auto" | "jsonl" | "csv"
    validate: &'a str, // "lax" | "strict"
    source: Option<&'a str>,
    notes: Option<&'a str>,
    parent_name: Option<&'a str>,
    parent_version: Option<&'a str>,
    split: Option<&'a str>, // "train" | "val" | "test" | None
}

/// Back-compat signature used by other modules (split, export) — minimal shape.
fn ingest(
    ctx: &Ctx,
    from: &Path,
    name: &str,
    version: &str,
    schema: &str,
    bucket: &str,
) -> Result<()> {
    ingest_full(
        ctx,
        IngestOptions {
            from,
            name,
            version,
            schema,
            schema_version: "1.0",
            bucket,
            format: "auto",
            validate: "lax",
            source: None,
            notes: None,
            parent_name: None,
            parent_version: None,
            split: None,
        },
    )
}

fn ingest_full(ctx: &Ctx, opt: IngestOptions) -> Result<()> {
    let conn = ctx.db()?;
    let format = resolve_format(opt.format, opt.from);
    let dest_dir = ctx.root.join("data").join(opt.bucket);
    std::fs::create_dir_all(&dest_dir)?;
    let dest = dest_dir.join(format!("{}-{}.jsonl", opt.name, opt.version));

    // Materialize to JSONL on disk first (CSV gets converted), then validate +
    // hash from the canonical JSONL so the recorded sha256 always matches the
    // file at `path`.
    let rows = match format {
        Format::Jsonl => {
            std::fs::copy(opt.from, &dest)
                .with_context(|| format!("copy {} -> {}", opt.from.display(), dest.display()))?;
            count_jsonl_rows(&dest)?
        }
        Format::Csv => convert_csv_to_jsonl(opt.from, &dest)?,
    };
    let (sha, _rows_recount) = sha256_and_count(&dest)?;
    validate_dataset_file(&dest, opt.schema, opt.validate)?;

    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO datasets (name, version, path, sha256, row_count, schema,
                               registered_at, source, notes, parent_name, parent_version,
                               schema_version, split)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(name, version) DO UPDATE SET
            path=excluded.path,
            sha256=excluded.sha256,
            row_count=excluded.row_count,
            schema=excluded.schema,
            registered_at=excluded.registered_at,
            source=excluded.source,
            notes=excluded.notes,
            parent_name=excluded.parent_name,
            parent_version=excluded.parent_version,
            schema_version=excluded.schema_version,
            split=excluded.split",
        (
            opt.name,
            opt.version,
            dest.to_string_lossy().to_string(),
            &sha,
            rows as i64,
            opt.schema,
            &now,
            opt.source,
            opt.notes,
            opt.parent_name,
            opt.parent_version,
            opt.schema_version,
            opt.split,
        ),
    )?;
    println!(
        "ingested {}@{}  rows={}  sha256={}  schema={}@{}",
        opt.name,
        opt.version,
        rows,
        &sha[..12],
        opt.schema,
        opt.schema_version,
    );
    if let (Some(pn), Some(pv)) = (opt.parent_name, opt.parent_version) {
        println!("  parent: {pn}@{pv}");
    }
    if let Some(s) = opt.split {
        println!("  split: {s}");
    }
    println!("  path: {}", dest.display());
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Jsonl,
    Csv,
}

fn resolve_format(flag: &str, path: &Path) -> Format {
    match flag {
        "jsonl" => Format::Jsonl,
        "csv" => Format::Csv,
        _ => match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
        {
            Some(e) if e == "csv" || e == "tsv" => Format::Csv,
            _ => Format::Jsonl,
        },
    }
}

fn count_jsonl_rows(path: &Path) -> Result<u64> {
    let mut rows = 0u64;
    for line in BufReader::new(std::fs::File::open(path)?).lines() {
        if !line?.trim().is_empty() {
            rows += 1;
        }
    }
    Ok(rows)
}

fn convert_csv_to_jsonl(src: &Path, dest: &Path) -> Result<u64> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .from_path(src)
        .with_context(|| format!("open csv {}", src.display()))?;
    let headers: Vec<String> = rdr
        .headers()
        .with_context(|| "read csv headers")?
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut out = std::fs::File::create(dest)?;
    let mut rows = 0u64;
    for record in rdr.records() {
        let record = record.with_context(|| "read csv row")?;
        let mut obj = serde_json::Map::new();
        for (i, val) in record.iter().enumerate() {
            let key = headers.get(i).cloned().unwrap_or_else(|| format!("col{i}"));
            obj.insert(key, serde_json::Value::String(val.to_string()));
        }
        serde_json::to_writer(&mut out, &serde_json::Value::Object(obj))?;
        out.write_all(b"\n")?;
        rows += 1;
    }
    Ok(rows)
}

fn validate_dataset_file(path: &Path, schema: &str, mode: &str) -> Result<()> {
    let strict = matches!(mode, "strict");
    let known = crate::schemas::lookup(schema).is_some();
    if !known {
        if strict {
            return Err(anyhow!(
                "schema '{schema}' is not in the built-in registry; use --validate lax to bypass"
            ));
        }
        println!("  schema '{schema}' not in registry — skipping row validation");
        return Ok(());
    }
    let mut bad = 0usize;
    let mut total = 0usize;
    let mut first_err: Option<String> = None;
    for (i, line) in BufReader::new(std::fs::File::open(path)?)
        .lines()
        .enumerate()
    {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        let row: serde_json::Value = serde_json::from_str(&line)
            .with_context(|| format!("row {} is not valid JSON", i + 1))?;
        if let crate::schemas::Outcome::Invalid(reason) = crate::schemas::validate_row(schema, &row)
        {
            bad += 1;
            if first_err.is_none() {
                first_err = Some(format!("row {}: {reason}", i + 1));
            }
            if strict {
                return Err(anyhow!("validation failed at row {}: {reason}", i + 1));
            }
        }
    }
    if bad > 0 {
        println!(
            "  validation: {bad}/{total} rows failed (first: {})",
            first_err.unwrap_or_default()
        );
    } else {
        println!("  validation: {total} rows ok against {schema}");
    }
    Ok(())
}

fn parse_parent(s: Option<&str>) -> Result<(Option<String>, Option<String>)> {
    let Some(s) = s else {
        return Ok((None, None));
    };
    let Some((n, v)) = s.split_once('@') else {
        return Err(anyhow!("--parent must look like name@version, got '{s}'"));
    };
    Ok((Some(n.to_string()), Some(v.to_string())))
}

fn show(ctx: &Ctx, name: &str, version: Option<&str>) -> Result<()> {
    let conn = ctx.db()?;
    let resolved_version: String = match version {
        Some(v) => v.to_string(),
        None => conn.query_row(
            "SELECT version FROM datasets WHERE name=?1 ORDER BY registered_at DESC LIMIT 1",
            [name],
            |r| r.get(0),
        )?,
    };
    let row: (
        String,
        String,
        String,
        String,
        i64,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    ) = conn.query_row(
        "SELECT name, version, path, sha256, row_count, schema, registered_at,
                    source, notes, parent_name, parent_version, schema_version, split
             FROM datasets WHERE name=?1 AND version=?2",
        (name, &resolved_version),
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
                r.get(12)?,
            ))
        },
    )?;
    println!("name             {}", row.0);
    println!("version          {}", row.1);
    println!("schema           {}@{}", row.5, row.11);
    println!("rows             {}", row.4);
    println!("sha256           {}", row.3);
    println!("registered_at    {}", row.6);
    println!("split            {}", row.12.as_deref().unwrap_or("-"));
    println!("source           {}", row.7.as_deref().unwrap_or("-"));
    println!("notes            {}", row.8.as_deref().unwrap_or("-"));
    println!(
        "parent           {}",
        match (row.9.as_deref(), row.10.as_deref()) {
            (Some(n), Some(v)) => format!("{n}@{v}"),
            _ => "-".into(),
        }
    );
    println!("path             {}", row.2);

    // Walk the lineage chain upward.
    let mut chain: Vec<(String, String)> = Vec::new();
    let mut cursor = (row.9.clone(), row.10.clone());
    while let (Some(n), Some(v)) = (cursor.0.clone(), cursor.1.clone()) {
        chain.push((n.clone(), v.clone()));
        if chain.len() >= 10 {
            break;
        }
        cursor = conn
            .query_row(
                "SELECT parent_name, parent_version FROM datasets WHERE name=?1 AND version=?2",
                (&n, &v),
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .unwrap_or((None, None));
    }
    if !chain.is_empty() {
        println!("\nlineage:");
        for (n, v) in chain {
            println!("  ↳ {n}@{v}");
        }
    }
    Ok(())
}

fn bump(ctx: &Ctx, name: &str) -> Result<()> {
    let conn = ctx.db()?;
    let mut stmt = conn.prepare("SELECT version FROM datasets WHERE name=?1")?;
    let versions: Vec<String> = stmt
        .query_map([name], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;
    // Parse vN style versions; ignore non-conformant strings.
    let mut max_n: u64 = 0;
    let mut any = false;
    for v in &versions {
        if let Some(rest) = v.strip_prefix('v') {
            if let Ok(n) = rest.parse::<u64>() {
                any = true;
                if n > max_n {
                    max_n = n;
                }
            }
        }
    }
    let next = if any {
        format!("v{}", max_n + 1)
    } else {
        "v1".into()
    };
    println!("{next}");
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
    println!(
        "{:<24} {:<8} {:>8}  {:<16} {:<14} {}",
        "NAME", "VER", "ROWS", "SCHEMA", "SHA256", "PATH"
    );
    for r in rows {
        let (n, v, c, s, h, p) = r?;
        println!("{n:<24} {v:<8} {c:>8}  {s:<16} {h:<14} {p}");
    }
    Ok(())
}

fn split(ctx: &Ctx, name: &str, version: &str, ratios: &str, seed: u64) -> Result<()> {
    let (path, schema, schema_version): (String, String, String) = ctx.db()?.query_row(
        "SELECT path, schema, COALESCE(schema_version, '1.0') FROM datasets WHERE name=?1 AND version=?2",
        (name, version),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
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
    let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15);
    for i in (1..indices.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (state >> 33) as usize % (i + 1);
        indices.swap(i, j);
    }
    let n = lines.len() as u64;
    let n_train = (n * parts[0] / total) as usize;
    let n_val = (n * parts[1] / total) as usize;
    let out_dir = ctx
        .root
        .join("data")
        .join("splits")
        .join(format!("{name}-{version}"));
    std::fs::create_dir_all(&out_dir)?;
    let write_split = |fname: &str, idxs: &[usize]| -> Result<PathBuf> {
        let p = out_dir.join(fname);
        let mut f = std::fs::File::create(&p)?;
        for &i in idxs {
            f.write_all(lines[i].as_bytes())?;
            f.write_all(b"\n")?;
        }
        Ok(p)
    };
    let train_path = write_split("train.jsonl", &indices[..n_train])?;
    let val_path = write_split("val.jsonl", &indices[n_train..n_train + n_val])?;
    let test_path = write_split("test.jsonl", &indices[n_train + n_val..])?;
    println!(
        "split {name}@{version} -> train={} val={} test={}  ({})",
        n_train,
        n_val,
        lines.len() - n_train - n_val,
        out_dir.display()
    );
    // Register each split as a sibling dataset, pointing at the file in-place.
    // We don't copy — split outputs already live under data/splits/.
    let parent_label = format!("split({name}@{version})");
    for (split_name, split_path) in [
        ("train", train_path),
        ("val", val_path),
        ("test", test_path),
    ] {
        register_inplace(
            ctx,
            RegisterOptions {
                path: &split_path,
                name: &format!("{name}-{split_name}"),
                version,
                schema: &schema,
                schema_version: &schema_version,
                source: Some(&parent_label),
                notes: None,
                parent_name: Some(name),
                parent_version: Some(version),
                split: Some(split_name),
            },
        )?;
    }
    Ok(())
}

struct RegisterOptions<'a> {
    path: &'a Path,
    name: &'a str,
    version: &'a str,
    schema: &'a str,
    schema_version: &'a str,
    source: Option<&'a str>,
    notes: Option<&'a str>,
    parent_name: Option<&'a str>,
    parent_version: Option<&'a str>,
    split: Option<&'a str>,
}

/// Insert/upsert a datasets row pointing at an existing file. No copy, no validate.
fn register_inplace(ctx: &Ctx, opt: RegisterOptions) -> Result<()> {
    let (sha, rows) = sha256_and_count(opt.path)?;
    let now = Utc::now().to_rfc3339();
    let conn = ctx.db()?;
    conn.execute(
        "INSERT INTO datasets (name, version, path, sha256, row_count, schema,
                               registered_at, source, notes, parent_name, parent_version,
                               schema_version, split)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(name, version) DO UPDATE SET
            path=excluded.path,
            sha256=excluded.sha256,
            row_count=excluded.row_count,
            schema=excluded.schema,
            registered_at=excluded.registered_at,
            source=excluded.source,
            notes=excluded.notes,
            parent_name=excluded.parent_name,
            parent_version=excluded.parent_version,
            schema_version=excluded.schema_version,
            split=excluded.split",
        (
            opt.name,
            opt.version,
            opt.path.to_string_lossy().to_string(),
            &sha,
            rows as i64,
            opt.schema,
            &now,
            opt.source,
            opt.notes,
            opt.parent_name,
            opt.parent_version,
            opt.schema_version,
            opt.split,
        ),
    )?;
    println!(
        "registered {}@{}  rows={}  sha256={}  split={}",
        opt.name,
        opt.version,
        rows,
        &sha[..12],
        opt.split.unwrap_or("-"),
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
            let text = c
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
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
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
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
    let mut usage_stmt =
        conn.prepare("SELECT usage, COUNT(*) FROM labels GROUP BY usage ORDER BY usage")?;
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

fn export(
    ctx: &Ctx,
    config: &Path,
    python: Option<PathBuf>,
    register_as: Option<&str>,
) -> Result<()> {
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
                ingest(
                    ctx,
                    &p,
                    &format!("{prefix}-{suffix}"),
                    "v1",
                    schema,
                    "labeled",
                )?;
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
