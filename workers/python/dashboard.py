"""
Glacier RLHF MVP — VC-demo dashboard.

Read-only Streamlit dashboard over the local SQLite database and the JSONL
seed/v2 artifacts. Every panel degrades gracefully when its underlying source
is missing.

Launch:

    streamlit run workers/python/dashboard.py

or (preferred) via the Rust CLI:

    glacier dashboard --port 8501 --no-open

Environment overrides:

    GLACIER_DB        — path to state/glacier.db                (default: state/glacier.db)
    GLACIER_SEED_DIR  — directory holding seed/*.jsonl          (default: data/glacier/seed)
    GLACIER_V2_SCORES — path to /tmp/glacier-v2-scores.jsonl    (default: /tmp/glacier-v2-scores.jsonl)
    GLACIER_V2_STATS  — path to /tmp/glacier-v2-stats.jsonl     (default: /tmp/glacier-v2-stats.jsonl)
    GLACIER_BIN       — path to the glacier binary              (default: target/debug/glacier)

This dashboard is intentionally separate from rlhf/workers/dashboard.py
(the training control plane on :8502). Do not merge.
"""

from __future__ import annotations

import json
import os
import sqlite3
import subprocess
from pathlib import Path
from typing import Any

import altair as alt
import pandas as pd
import streamlit as st


# ──────────────────────────────────────────────────────────────────────────────
# Path resolution + small data helpers
# ──────────────────────────────────────────────────────────────────────────────


def repo_root() -> Path:
    # workers/python/dashboard.py → repo root is parents[2]
    return Path(__file__).resolve().parents[2]


ROOT = repo_root()
DB_PATH = Path(os.environ.get("GLACIER_DB", str(ROOT / "state" / "glacier.db")))
SEED_DIR = Path(os.environ.get("GLACIER_SEED_DIR", str(ROOT / "data" / "glacier" / "seed")))
V2_SCORES = Path(os.environ.get("GLACIER_V2_SCORES", "/tmp/glacier-v2-scores.jsonl"))
V2_STATS = Path(os.environ.get("GLACIER_V2_STATS", "/tmp/glacier-v2-stats.jsonl"))
GLACIER_BIN = Path(os.environ.get("GLACIER_BIN", str(ROOT / "target" / "debug" / "glacier")))


def load_jsonl(path: Path) -> list[dict[str, Any]]:
    if not path.exists() or path.stat().st_size == 0:
        return []
    rows: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError:
                # skip bad lines silently; dashboard is best-effort
                continue
    return rows


def count_jsonl_lines(path: Path) -> int:
    if not path.exists():
        return 0
    n = 0
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            if line.strip():
                n += 1
    return n


def db_connect() -> sqlite3.Connection | None:
    if not DB_PATH.exists():
        return None
    try:
        conn = sqlite3.connect(f"file:{DB_PATH}?mode=ro", uri=True)
        conn.row_factory = sqlite3.Row
        return conn
    except sqlite3.Error:
        return None


def safe_count(conn: sqlite3.Connection | None, sql: str) -> int:
    if conn is None:
        return 0
    try:
        cur = conn.execute(sql)
        row = cur.fetchone()
        return int(row[0]) if row else 0
    except sqlite3.Error:
        return 0


def safe_query(conn: sqlite3.Connection | None, sql: str, params: tuple = ()) -> list[sqlite3.Row]:
    if conn is None:
        return []
    try:
        return list(conn.execute(sql, params).fetchall())
    except sqlite3.Error:
        return []


# ──────────────────────────────────────────────────────────────────────────────
# Page setup + sticky banner
# ──────────────────────────────────────────────────────────────────────────────


st.set_page_config(
    page_title="Glacier RLHF MVP — Routing Dashboard",
    layout="wide",
    initial_sidebar_state="collapsed",
)

st.warning(
    "WARNING: MOCK DATA — all numbers are simulated for the Glacier RLHF MVP demo. "
    "No real video generation, no real provider benchmarks. "
    "See the 'Limitations' panel at the bottom for the full caveat list."
)

st.title("Glacier RLHF MVP — Routing Dashboard")
st.caption(
    "Local-only, SQLite + JSONL backed. Reads from state/glacier.db (live) and "
    "data/glacier/seed/*.jsonl (canonical). v2 panels read /tmp/glacier-v2-{scores,stats}.jsonl "
    "when those artifacts are present."
)

with st.expander("Data sources", expanded=False):
    st.write(
        {
            "db": str(DB_PATH),
            "db_exists": DB_PATH.exists(),
            "seed_dir": str(SEED_DIR),
            "v2_scores": str(V2_SCORES),
            "v2_scores_exists": V2_SCORES.exists(),
            "v2_stats": str(V2_STATS),
            "v2_stats_exists": V2_STATS.exists(),
            "glacier_bin": str(GLACIER_BIN),
            "glacier_bin_exists": GLACIER_BIN.exists(),
        }
    )


conn = db_connect()


# ──────────────────────────────────────────────────────────────────────────────
# Panel 1 — Total prompts
# ──────────────────────────────────────────────────────────────────────────────


st.header("1. Total prompts")
col_a, col_b = st.columns(2)
prompts_sqlite = safe_count(conn, "SELECT COUNT(*) FROM prompts")
prompts_seed = count_jsonl_lines(SEED_DIR / "prompts.jsonl")
col_a.metric("SQLite (live)", prompts_sqlite)
col_b.metric("Seed (canonical)", prompts_seed)
st.caption("SQLite (live) vs Seed (canonical). The seed file is the curated demo dataset.")


# ──────────────────────────────────────────────────────────────────────────────
# Panel 2 — Total generation runs
# ──────────────────────────────────────────────────────────────────────────────


st.header("2. Total generation runs")
col_a, col_b = st.columns(2)
runs_sqlite = safe_count(conn, "SELECT COUNT(*) FROM mock_runs")
runs_seed = count_jsonl_lines(SEED_DIR / "runs.jsonl")
col_a.metric("mock_runs (SQLite)", runs_sqlite)
col_b.metric("runs.jsonl (seed)", runs_seed)
st.caption(
    "All runs are mock — every row resolves to a `mock://...` URL. No real provider was called."
)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 3 — Total feedback events
# ──────────────────────────────────────────────────────────────────────────────


st.header("3. Total feedback events")
fb_sqlite = safe_count(conn, "SELECT COUNT(*) FROM feedback")
fb_user = count_jsonl_lines(SEED_DIR / "user_feedback.jsonl")
fb_op = count_jsonl_lines(SEED_DIR / "operator_feedback.jsonl")
col_a, col_b, col_c = st.columns(3)
col_a.metric("feedback (SQLite)", fb_sqlite)
col_b.metric("user_feedback.jsonl", fb_user)
col_c.metric("operator_feedback.jsonl", fb_op)
st.caption(
    "User feedback is thumbs/rating + free-text; operator feedback is per-axis labels + policy flags."
)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 4 — Average reward score
# ──────────────────────────────────────────────────────────────────────────────


st.header("4. Average reward score")

avg_v1: float | None = None
rows = safe_query(
    conn, "SELECT AVG(reward) AS avg_r, COUNT(reward) AS n FROM mock_runs WHERE reward IS NOT NULL"
)
v1_n = 0
if rows and rows[0]["avg_r"] is not None:
    avg_v1 = float(rows[0]["avg_r"])
    v1_n = int(rows[0]["n"])

v2_rows = load_jsonl(V2_SCORES)
avg_v2: float | None = None
v2_n = 0
if v2_rows:
    vs = [r.get("total_reward") for r in v2_rows if isinstance(r.get("total_reward"), (int, float))]
    if vs:
        avg_v2 = sum(vs) / len(vs)
        v2_n = len(vs)

col_a, col_b = st.columns(2)
col_a.metric(
    "v1 mean (3-axis, SQLite)",
    f"{avg_v1:.3f}" if avg_v1 is not None else "—",
    help=f"n={v1_n} scored mock_runs",
)
col_b.metric(
    "v2 mean (8-axis, JSONL)",
    f"{avg_v2:.3f}" if avg_v2 is not None else "—",
    help=f"n={v2_n} v2 reward rows",
)
st.caption(
    "v1 = 0.60*rlhf_score + 0.20*(1 − latency_norm) + 0.20*(1 − cost_norm)  ·  "
    "v2 = 0.25*user_sat + 0.20*prompt_adh + 0.15*visual + 0.10*motion + "
    "0.10*cost + 0.10*latency + 0.05*reliability + 0.05*safety. "
    "Both are deterministic heuristics, not learned reward models."
)
if avg_v2 is None:
    st.info(
        "v2 scores file missing. Generate with:\n\n"
        "`glacier score-rewards --runs data/glacier/seed/runs.jsonl "
        "--user-feedback data/glacier/seed/user_feedback.jsonl "
        "--operator-feedback data/glacier/seed/operator_feedback.jsonl "
        "--models data/glacier/seed/models.jsonl "
        "--out /tmp/glacier-v2-scores.jsonl`"
    )


# ──────────────────────────────────────────────────────────────────────────────
# Panel 5 — Best model by use case
# ──────────────────────────────────────────────────────────────────────────────


st.header("5. Best model by use case")
best_rows = safe_query(
    conn,
    """
    SELECT use_case, model_id, name, avg_reward, count
    FROM model_priors
    WHERE use_case != '__base__' AND avg_reward IS NOT NULL
    ORDER BY use_case ASC, avg_reward DESC
    """,
)
if not best_rows:
    st.info(
        "No per-use-case priors yet. Run the smoke harness "
        "(`make glacier-smoke`) to populate `model_priors` with non-`__base__` rows."
    )
else:
    grouped: dict[str, dict[str, Any]] = {}
    for r in best_rows:
        uc = r["use_case"]
        if uc not in grouped:
            grouped[uc] = {
                "use_case": uc,
                "best_model": r["model_id"],
                "name": r["name"] or r["model_id"],
                "avg_reward": float(r["avg_reward"]) if r["avg_reward"] is not None else None,
                "sample_count": int(r["count"]) if r["count"] is not None else 0,
            }
    df_best = pd.DataFrame(grouped.values()).sort_values("use_case")
    st.dataframe(df_best, hide_index=True, use_container_width=True)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 6 — Model leaderboard
# ──────────────────────────────────────────────────────────────────────────────


st.header("6. Model leaderboard")
lb_rows = safe_query(
    conn,
    """
    SELECT model_id,
           COALESCE(MAX(name), model_id) AS name,
           AVG(avg_reward)               AS avg_reward,
           SUM(COALESCE(count, 0))       AS total_runs,
           AVG(drift_score)              AS avg_drift
    FROM model_priors
    WHERE use_case != '__base__'
    GROUP BY model_id
    """,
)
if not lb_rows:
    # Fall back to the __base__ catalog so the panel still renders on cold-start.
    base_rows = safe_query(
        conn,
        """
        SELECT model_id, name, base_quality / 10.0 AS avg_reward,
               count AS total_runs, NULL AS avg_drift
        FROM model_priors WHERE use_case = '__base__'
        """,
    )
    if base_rows:
        df_lb = pd.DataFrame([dict(r) for r in base_rows])
        st.caption(
            "No per-use-case priors yet — falling back to the bootstrap `__base__` catalog "
            "(avg_reward = base_quality / 10)."
        )
    else:
        df_lb = pd.DataFrame()
        st.info("No models in SQLite. Run `glacier init`.")
else:
    df_lb = pd.DataFrame([dict(r) for r in lb_rows])

if not df_lb.empty:
    df_lb = df_lb.sort_values("avg_reward", ascending=False, na_position="last").reset_index(
        drop=True
    )
    st.dataframe(df_lb, hide_index=True, use_container_width=True)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 7 — Cost vs quality
# ──────────────────────────────────────────────────────────────────────────────


st.header("7. Cost vs quality (seed catalog)")
seed_models = load_jsonl(SEED_DIR / "models.jsonl")
if not seed_models:
    st.info(f"No seed models found at {SEED_DIR / 'models.jsonl'}.")
else:
    df_models = pd.DataFrame(seed_models)
    # avg_reward placeholder: use base_quality/10 since no learned reward yet
    df_models["avg_reward_proxy"] = df_models["base_quality"].astype(float) / 10.0
    chart = (
        alt.Chart(df_models)
        .mark_circle()
        .encode(
            x=alt.X("base_cost:Q", title="Base cost ($)"),
            y=alt.Y("base_quality:Q", title="Base quality (0-10)"),
            color=alt.Color("model_id:N", legend=alt.Legend(title="Model")),
            size=alt.Size("avg_reward_proxy:Q", title="Quality proxy", scale=alt.Scale(range=[80, 400])),
            tooltip=list(df_models.columns),
        )
        .properties(height=320)
        .interactive()
    )
    st.altair_chart(chart, use_container_width=True)
    st.caption(
        "Bubble size encodes a quality proxy (`base_quality / 10`) since we do not yet have a "
        "learned reward signal per model."
    )


# ──────────────────────────────────────────────────────────────────────────────
# Panel 8 — Latency vs reward
# ──────────────────────────────────────────────────────────────────────────────


st.header("8. Latency vs reward")
lr_rows = safe_query(
    conn,
    """
    SELECT model_id, use_case, avg_reward,
           COALESCE(base_latency_ms, 0)          AS base_latency_ms,
           count                                 AS sample_count
    FROM model_priors
    WHERE use_case != '__base__' AND avg_reward IS NOT NULL
    """,
)
# v2 stats has avg_latency_ms — prefer it when available.
v2_stats_rows = load_jsonl(V2_STATS)
df_lat = pd.DataFrame()
if v2_stats_rows:
    df_lat = pd.DataFrame(
        [
            {
                "model_id": r.get("model_id"),
                "use_case": r.get("use_case"),
                "avg_reward": r.get("avg_reward"),
                "avg_latency_ms": r.get("avg_latency_ms") or r.get("base_latency_ms"),
                "sample_count": r.get("sample_count") or r.get("count") or 0,
            }
            for r in v2_stats_rows
            if r.get("avg_reward") is not None
        ]
    )
elif lr_rows:
    df_lat = pd.DataFrame([dict(r) for r in lr_rows]).rename(
        columns={"base_latency_ms": "avg_latency_ms"}
    )

if df_lat.empty:
    st.info(
        "No latency/reward data yet. Run `glacier update-routing-stats --runs ... --rewards ... "
        "--prompts ... --models ... --out /tmp/glacier-v2-stats.jsonl` to populate this panel."
    )
else:
    df_lat = df_lat.dropna(subset=["avg_latency_ms", "avg_reward"])
    if df_lat.empty:
        st.info("Latency/reward rows present but all values are null.")
    else:
        scatter = (
            alt.Chart(df_lat)
            .mark_circle(size=120)
            .encode(
                x=alt.X("avg_latency_ms:Q", title="Avg latency (ms)"),
                y=alt.Y("avg_reward:Q", title="Avg reward"),
                color=alt.Color("use_case:N"),
                tooltip=list(df_lat.columns),
            )
        )
        # rolling median trend line if there's enough data
        if len(df_lat) >= 4:
            trend = (
                alt.Chart(df_lat)
                .transform_window(
                    sort=[{"field": "avg_latency_ms"}],
                    rolling_med="median(avg_reward)",
                    frame=[-2, 2],
                )
                .mark_line(strokeDash=[4, 4], color="gray")
                .encode(x="avg_latency_ms:Q", y="rolling_med:Q")
            )
            st.altair_chart((scatter + trend).properties(height=320), use_container_width=True)
        else:
            st.altair_chart(scatter.properties(height=320), use_container_width=True)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 9 — Failure categories
# ──────────────────────────────────────────────────────────────────────────────


st.header("9. Failure categories")
categories: dict[str, int] = {}

# Source 1: failure_tags on user feedback JSONL
for row in load_jsonl(SEED_DIR / "user_feedback.jsonl"):
    for tag in row.get("failure_tags") or []:
        categories[tag] = categories.get(tag, 0) + 1

# Source 2: mock_runs.reliability_ok = 0 (SQLite)
reliab = safe_count(conn, "SELECT COUNT(*) FROM mock_runs WHERE reliability_ok = 0")
if reliab:
    categories["reliability_failure"] = categories.get("reliability_failure", 0) + reliab

# Source 3: rejected feedback artifacts
rejected_dir = ROOT / "artifacts" / "glacier" / "feedback"
if rejected_dir.exists():
    for p in rejected_dir.glob("rejected-*.jsonl"):
        for row in load_jsonl(p):
            reason = row.get("reason") or row.get("error") or "unknown_rejection"
            categories[str(reason)] = categories.get(str(reason), 0) + 1

if not categories:
    st.info(
        "No failures yet — run `glacier ingest-user-feedback --from data/glacier/seed/user_feedback.jsonl` "
        "and `glacier generate-mock-runs --all-prompts` to populate this panel."
    )
else:
    df_fail = (
        pd.DataFrame([{"category": k, "count": v} for k, v in categories.items()])
        .sort_values("count", ascending=False)
        .head(15)
    )
    bar = (
        alt.Chart(df_fail)
        .mark_bar()
        .encode(
            x=alt.X("count:Q"),
            y=alt.Y("category:N", sort="-x"),
            tooltip=["category", "count"],
        )
        .properties(height=max(180, 24 * len(df_fail)))
    )
    st.altair_chart(bar, use_container_width=True)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 10 — Recent feedback comments
# ──────────────────────────────────────────────────────────────────────────────


st.header("10. Recent feedback comments")
fb_recent = safe_query(
    conn,
    """
    SELECT created_at, run_id, rating, rlhf_score, rlhf_comment, source
    FROM feedback
    ORDER BY created_at DESC
    LIMIT 10
    """,
)
if not fb_recent:
    st.info("No feedback rows yet. Run `glacier ingest-feedback --from <jsonl>`.")
else:
    df_fb = pd.DataFrame(
        [
            {
                "time": r["created_at"],
                "run_id": (r["run_id"] or "")[:10],
                "rating": r["rating"],
                "score": r["rlhf_score"],
                "source": r["source"],
                "comment": ((r["rlhf_comment"] or "")[:80]),
            }
            for r in fb_recent
        ]
    )
    st.dataframe(df_fb, hide_index=True, use_container_width=True)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 11 — Before/after routing improvement
# ──────────────────────────────────────────────────────────────────────────────


st.header("11. Before/after routing improvement (synthesized)")
# Baseline: mock_runs with no feedback yet → proxy via base_quality/10
baseline_rows = safe_query(
    conn,
    """
    SELECT AVG(mp.base_quality / 10.0) AS baseline
    FROM mock_runs mr
    LEFT JOIN feedback f ON f.run_id = mr.run_id
    LEFT JOIN model_priors mp ON mp.model_id = mr.model_id AND mp.use_case = '__base__'
    WHERE f.id IS NULL
    """,
)
current_rows = safe_query(
    conn,
    "SELECT AVG(reward) AS current FROM mock_runs WHERE reward IS NOT NULL",
)
baseline = (
    float(baseline_rows[0]["baseline"])
    if baseline_rows and baseline_rows[0]["baseline"] is not None
    else None
)
current = (
    float(current_rows[0]["current"])
    if current_rows and current_rows[0]["current"] is not None
    else None
)
col_a, col_b = st.columns(2)
col_a.metric("Baseline (unscored)", f"{baseline:.3f}" if baseline is not None else "—")
delta = (current - baseline) if (current is not None and baseline is not None) else None
col_b.metric(
    "Current (scored)",
    f"{current:.3f}" if current is not None else "—",
    delta=f"{delta:+.3f}" if delta is not None else None,
)
st.caption(
    "This is NOT a true A/B test. Baseline = avg of `base_quality / 10` over runs that have no "
    "feedback yet; Current = avg `reward` over scored runs. Same population is being compared "
    "before vs after the reward pipeline ran — useful for narrative, not for statistical claims."
)


# ──────────────────────────────────────────────────────────────────────────────
# Panel 12 — Recommendation demo
# ──────────────────────────────────────────────────────────────────────────────


st.header("12. Recommendation demo")
st.write(
    "Shells out to the Rust CLI's v2 recommend path (`glacier recommend --stats /tmp/glacier-v2-stats.jsonl`)."
)

with st.form("recommend_form"):
    rec_prompt = st.text_input(
        "Prompt",
        value="Create a cinematic product ad for a luxury watch",
    )
    rec_mode = st.radio(
        "Cost mode",
        options=["cheapest", "balanced", "premium"],
        index=1,
        horizontal=True,
    )
    submitted = st.form_submit_button("Recommend")


def ensure_v2_stats() -> tuple[bool, str]:
    """Build the v2 stats file if missing. Returns (ok, log)."""
    if V2_STATS.exists() and V2_STATS.stat().st_size > 0:
        return True, ""
    if not GLACIER_BIN.exists():
        return False, f"glacier binary not found at {GLACIER_BIN}"
    # Make sure scores exist first.
    if not V2_SCORES.exists() or V2_SCORES.stat().st_size == 0:
        score_cmd = [
            str(GLACIER_BIN),
            "score-rewards",
            "--runs",
            str(SEED_DIR / "runs.jsonl"),
            "--user-feedback",
            str(SEED_DIR / "user_feedback.jsonl"),
            "--operator-feedback",
            str(SEED_DIR / "operator_feedback.jsonl"),
            "--models",
            str(SEED_DIR / "models.jsonl"),
            "--out",
            str(V2_SCORES),
        ]
        proc = subprocess.run(score_cmd, capture_output=True, text=True, cwd=str(ROOT))
        if proc.returncode != 0:
            return False, f"score-rewards failed:\n{proc.stderr}"
    stats_cmd = [
        str(GLACIER_BIN),
        "update-routing-stats",
        "--runs",
        str(SEED_DIR / "runs.jsonl"),
        "--rewards",
        str(V2_SCORES),
        "--prompts",
        str(SEED_DIR / "prompts.jsonl"),
        "--models",
        str(SEED_DIR / "models.jsonl"),
        "--out",
        str(V2_STATS),
    ]
    proc = subprocess.run(stats_cmd, capture_output=True, text=True, cwd=str(ROOT))
    if proc.returncode != 0:
        return False, f"update-routing-stats failed:\n{proc.stderr}"
    return True, ""


if submitted:
    if not GLACIER_BIN.exists():
        st.error(
            f"glacier binary not found at {GLACIER_BIN}. "
            "Build with: cargo build -p rlhf-cli-rust --bin glacier"
        )
    else:
        if not V2_STATS.exists() or V2_STATS.stat().st_size == 0:
            with st.spinner("v2 stats missing — building /tmp/glacier-v2-stats.jsonl ..."):
                ok, log = ensure_v2_stats()
            if not ok:
                st.error(log)
                st.stop()
            else:
                st.info("Built /tmp/glacier-v2-stats.jsonl from the seed dataset.")

        rec_cmd = [
            str(GLACIER_BIN),
            "recommend",
            "--prompt",
            rec_prompt,
            "--cost-mode",
            rec_mode,
            "--stats",
            str(V2_STATS),
        ]
        with st.spinner("Calling glacier recommend ..."):
            proc = subprocess.run(rec_cmd, capture_output=True, text=True, cwd=str(ROOT))

        if proc.returncode != 0:
            st.error(f"recommend failed (exit {proc.returncode}):\n{proc.stderr}")
        else:
            try:
                # First non-empty stdout line is the JSON.
                line = next(
                    (ln for ln in proc.stdout.splitlines() if ln.strip().startswith("{")),
                    "",
                )
                rec = json.loads(line)
            except (json.JSONDecodeError, StopIteration):
                st.error("Could not parse recommend stdout as JSON.")
                st.code(proc.stdout)
            else:
                chosen = rec.get("recommended_model_id") or rec.get("chosen_model_id")
                fallback = rec.get("fallback_model_id")
                confidence = float(rec.get("confidence_score") or rec.get("confidence") or 0.0)

                rec_col1, rec_col2 = st.columns(2)
                with rec_col1:
                    st.subheader("Recommended")
                    st.markdown(f"**{chosen}**")
                    st.write(f"Expected cost: ${rec.get('expected_cost'):.2f}" if rec.get(
                        "expected_cost"
                    ) is not None else "Expected cost: —")
                    ms = rec.get("expected_latency_ms")
                    st.write(f"Expected latency: {ms / 1000.0:.1f}s" if ms else "Expected latency: —")
                    st.write("Confidence")
                    st.progress(min(max(confidence, 0.0), 1.0))
                    st.caption(f"{confidence:.2%}")
                with rec_col2:
                    st.subheader("Fallback")
                    st.markdown(f"**{fallback or '—'}**")
                    st.caption(f"use_case = {rec.get('use_case')} · intent = {rec.get('intent')}")

                if rec.get("reason"):
                    st.markdown("**Reason**")
                    st.write(rec["reason"])

                tradeoffs = rec.get("tradeoffs") or []
                if tradeoffs:
                    st.markdown("**Tradeoffs**")
                    for t in tradeoffs:
                        st.markdown(f"- {t}")

                cr = rec.get("candidates_ranked") or []
                if cr:
                    st.markdown("**Candidates ranked**")
                    st.dataframe(pd.DataFrame(cr), hide_index=True, use_container_width=True)


# ──────────────────────────────────────────────────────────────────────────────
# Limitations panel
# ──────────────────────────────────────────────────────────────────────────────


st.header("Limitations")
with st.expander("Read before drawing conclusions from any number above", expanded=True):
    st.markdown(
        """
- All model cost/latency/quality/reliability numbers are sampled from a hand-curated seed catalog. They are NOT real provider benchmarks.
- No real video generation happens. Every run produces a placeholder `mock://...` URL.
- The reward formula is a deterministic heuristic, not a learned reward model. Replace with a learned model later.
- Use-case and intent classifiers are keyword rule sets, not trained classifiers. A real deployment would replace these with a small model.
- "Before/after routing improvement" compares scored vs unscored runs, not a true A/B test.
- The dashboard reads from SQLite + JSONL; running the v2 pipeline before opening the dashboard gives the richest view.
"""
    )

st.caption(
    "Glacier RLHF MVP · dashboard at workers/python/dashboard.py · "
    "training control plane lives separately at rlhf/workers/dashboard.py."
)
