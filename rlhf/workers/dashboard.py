"""Streamlit RLHF evaluation dashboard.

Read-only view over state/glacier.db. Launch via:
    rlhf serve dashboard           # :8502

Pages (sidebar):
  - Leaderboard   — eval runs table with per-kind accuracy / top-1.
  - Experiments   — pick 2–4 training runs; diff hyperparams + metric trajectories.
  - Failures      — em.failure() events, filterable by category / use_case / run.
  - Models        — registry view (approval + deployment state) with the active row highlighted.
  - Compare runs  — pick two eval runs; surface examples improved / worsened / regression.

Metric-name conventions the dashboard auto-renders when present:
  holdout_accuracy, top1_hit_rate     — eval coarse scores (already emitted)
  train_loss, eval_loss               — trainer metrics (emitted by sft/dpo workers)
  policy_compliance, hallucination_score, win_rate
                                      — emit these from a future eval worker; dashboard
                                        picks them up automatically.

This module never writes to SQLite. For state changes, shell out to the Rust CLI.
"""
from __future__ import annotations

import json
import os
import sqlite3
import subprocess
from pathlib import Path
from typing import Any, Iterable

import streamlit as st

DB_PATH = Path(os.environ.get("GLACIER_DB", "state/glacier.db")).resolve()
HIGHLIGHTED_METRICS = (
    "holdout_accuracy",
    "top1_hit_rate",
    "policy_compliance",
    "hallucination_score",
    "win_rate",
    "train_loss",
    "eval_loss",
)


@st.cache_resource
def get_conn() -> sqlite3.Connection:
    return sqlite3.connect(f"file:{DB_PATH}?mode=ro", uri=True, check_same_thread=False)


def q(sql: str, params: Iterable[Any] = ()) -> list[sqlite3.Row]:
    conn = get_conn()
    conn.row_factory = sqlite3.Row
    return list(conn.execute(sql, tuple(params)))


def short(s: str | None, n: int = 10) -> str:
    if not s:
        return "—"
    return s[:n]


def page_leaderboard() -> None:
    st.header("Eval leaderboard")
    st.caption(f"Reading `{DB_PATH}` (read-only).")

    col1, col2, col3 = st.columns([2, 1, 1])
    last = col1.slider("Show last N runs", 5, 200, 30, step=5)
    status_filter = col2.selectbox("Status", ["all", "done", "failed", "running", "queued"])
    only_with_acc = col3.checkbox("Only runs with accuracy", value=True)

    where_status = "" if status_filter == "all" else f"AND r.status='{status_filter}'"
    rows = q(
        f"""
        SELECT r.id, r.kind, r.status, r.started_at, r.parent_run_id,
               COALESCE(m.tag, '') AS parent_tag,
               (SELECT value FROM metrics WHERE run_id=r.id AND name='holdout_accuracy' ORDER BY id DESC LIMIT 1) AS acc,
               (SELECT value FROM metrics WHERE run_id=r.id AND name='top1_hit_rate'     ORDER BY id DESC LIMIT 1) AS top1
        FROM runs r
        LEFT JOIN models m ON m.run_id = r.parent_run_id
        WHERE r.kind='eval' {where_status}
        ORDER BY r.started_at DESC LIMIT ?
        """,
        (last,),
    )
    if only_with_acc:
        rows = [r for r in rows if r["acc"] is not None]
    if not rows:
        st.info("No eval rows match the filter.")
        return

    import pandas as pd
    df = pd.DataFrame([{
        "run":      short(r["id"]),
        "status":   r["status"],
        "parent":   short(r["parent_run_id"]) if r["parent_run_id"] else "—",
        "tag":      r["parent_tag"] or "—",
        "accuracy": round(r["acc"], 4) if r["acc"] is not None else None,
        "top1":     round(r["top1"], 4) if r["top1"] is not None else None,
        "started":  r["started_at"][:19] if r["started_at"] else "",
    } for r in rows])
    st.dataframe(df, hide_index=True, use_container_width=True)

    # Score over time chart.
    chart_df = df.dropna(subset=["accuracy"]).iloc[::-1]
    if not chart_df.empty:
        st.subheader("Accuracy over time")
        st.line_chart(chart_df.set_index("started")[["accuracy", "top1"]])


def page_experiments() -> None:
    st.header("Experiments")
    st.caption("Compare training runs side-by-side (sft / dpo / reward).")

    runs = q(
        "SELECT id, kind, status, started_at FROM runs "
        "WHERE kind IN ('sft','dpo','reward') ORDER BY started_at DESC LIMIT 100"
    )
    labels = [f"{r['kind']:<6} {short(r['id'])}  ({r['status']:<8} {r['started_at'][:19]})" for r in runs]
    chosen = st.multiselect("Pick up to 4 runs to compare", labels, max_selections=4)
    if not chosen:
        st.info("Pick at least one run.")
        return
    chosen_ids = [runs[labels.index(c)]["id"] for c in chosen]

    # Hyperparam diff
    st.subheader("Hyperparameters (diff only)")
    hp_rows = q(
        f"SELECT run_id, key, value FROM hyperparams WHERE run_id IN ({','.join('?' * len(chosen_ids))})",
        chosen_ids,
    )
    if not hp_rows:
        st.info("No hyperparams recorded for these runs.")
    else:
        import pandas as pd
        wide: dict[str, dict[str, str]] = {}
        for r in hp_rows:
            wide.setdefault(r["key"], {})[r["run_id"]] = r["value"]
        differing = {
            k: {short(rid): v.get(rid, "—") for rid in chosen_ids}
            for k, v in wide.items()
            if len({v.get(rid) for rid in chosen_ids}) > 1
        }
        if not differing:
            st.success("All hyperparams identical across selected runs.")
        else:
            df = pd.DataFrame(differing).T
            df.index.name = "key"
            st.dataframe(df, use_container_width=True)

    # Metric trajectories
    st.subheader("Metric trajectories")
    metric_names = sorted({
        r["name"] for r in q(
            f"SELECT DISTINCT name FROM metrics WHERE run_id IN ({','.join('?' * len(chosen_ids))})",
            chosen_ids,
        )
    })
    if not metric_names:
        st.info("No metrics emitted by these runs yet.")
        return
    default_metrics = [m for m in HIGHLIGHTED_METRICS if m in metric_names] or metric_names[:3]
    picked = st.multiselect("Metrics to plot", metric_names, default=default_metrics)
    if picked:
        import pandas as pd
        rows = q(
            f"""SELECT run_id, name, step, value FROM metrics
                WHERE run_id IN ({','.join('?' * len(chosen_ids))})
                  AND name IN ({','.join('?' * len(picked))})
                ORDER BY id ASC""",
            [*chosen_ids, *picked],
        )
        if not rows:
            st.info("No matching metric rows.")
        else:
            df = pd.DataFrame([{
                "run":   short(r["run_id"]),
                "name":  r["name"],
                "step":  r["step"] if r["step"] is not None else 0,
                "value": r["value"],
            } for r in rows])
            for metric in picked:
                sub = df[df["name"] == metric]
                if sub.empty:
                    continue
                st.markdown(f"**{metric}**")
                pivot = sub.pivot_table(index="step", columns="run", values="value", aggfunc="last")
                st.line_chart(pivot)


def page_failures() -> None:
    st.header("Failure examples")
    st.caption("Events emitted via `em.failure(prompt, output, reason, category=…)` in workers.")

    runs = q(
        "SELECT DISTINCT r.id, r.kind, r.started_at "
        "FROM runs r JOIN events e ON e.run_id = r.id "
        "WHERE e.kind='failure' "
        "ORDER BY r.started_at DESC LIMIT 50"
    )
    if not runs:
        st.info("No runs have emitted failure events yet.")
        return
    labels = [f"{r['kind']:<6} {short(r['id'])}  ({r['started_at'][:19]})" for r in runs]
    sel = st.selectbox("Run", labels)
    run_id = runs[labels.index(sel)]["id"]

    raw = q(
        "SELECT ts, payload FROM events WHERE run_id=? AND kind='failure' ORDER BY id DESC",
        (run_id,),
    )
    parsed = []
    for r in raw:
        try:
            p = json.loads(r["payload"])
        except json.JSONDecodeError:
            continue
        parsed.append({"ts": r["ts"], **p})
    if not parsed:
        st.info("No parseable failure events for this run.")
        return

    categories = sorted({p.get("category", "") for p in parsed if p.get("category")})
    use_cases = sorted({p.get("use_case", "") for p in parsed if p.get("use_case")})

    col1, col2 = st.columns(2)
    cat_filter = col1.multiselect("Category", categories, default=categories)
    uc_filter = col2.multiselect("Use case", use_cases, default=use_cases)
    if categories and not cat_filter:
        cat_filter = categories
    if use_cases and not uc_filter:
        uc_filter = use_cases

    shown = [
        p for p in parsed
        if (not categories or p.get("category", "") in cat_filter)
        and (not use_cases or p.get("use_case", "") in uc_filter)
    ]
    st.metric("Failures shown", f"{len(shown)} / {len(parsed)}")
    if categories:
        from collections import Counter
        counter = Counter(p.get("category", "") for p in parsed)
        import pandas as pd
        st.subheader("By category")
        st.bar_chart(pd.DataFrame({"count": dict(counter)}))

    st.subheader("Examples")
    for i, p in enumerate(shown[:50]):
        with st.expander(
            f"{i+1}. {p.get('ts','')[:19]}  ·  {p.get('category', '—')}  ·  {p.get('use_case', '—')}"
        ):
            st.markdown(f"**reason**: {p.get('reason', '—')}")
            st.markdown("**prompt**")
            st.code(p.get("prompt", ""), language="markdown", wrap_lines=True)
            st.markdown("**output**")
            st.code(p.get("output", ""), language="markdown", wrap_lines=True)


def page_models() -> None:
    st.header("Model registry")
    rows = q(
        "SELECT tag, COALESCE(model_type, '?') AS model_type, run_id, "
        "       approval_status, deployment_status, COALESCE(rollback_parent, '') AS rb, "
        "       created_at, COALESCE(note, '') AS note "
        "FROM models ORDER BY created_at DESC"
    )
    if not rows:
        st.info("No models tagged yet. Use `rlhf model tag <run_id> <name>`.")
        return
    import pandas as pd
    df = pd.DataFrame([dict(r) for r in rows])
    df.rename(columns={
        "tag": "tag", "model_type": "type", "run_id": "run",
        "approval_status": "approval", "deployment_status": "deployment",
        "rb": "rollback_parent",
    }, inplace=True)
    df["run"] = df["run"].map(short)
    active = df[df["deployment"] == "active"]
    if not active.empty:
        st.success(f"Active model: **{active.iloc[0]['tag']}** ({active.iloc[0]['type']})")
    st.dataframe(df, hide_index=True, use_container_width=True)


def page_compare() -> None:
    st.header("Compare two eval runs")
    st.caption("Joins step events on `eval_id` to surface examples improved / worsened.")

    evals = q(
        "SELECT id, status, started_at FROM runs WHERE kind='eval' "
        "ORDER BY started_at DESC LIMIT 50"
    )
    if len(evals) < 2:
        st.info("Need at least two eval runs to compare.")
        return
    labels = [f"{short(e['id'])}  ({e['status']:<8} {e['started_at'][:19]})" for e in evals]

    col1, col2 = st.columns(2)
    a_label = col1.selectbox("Baseline (A)", labels, index=min(1, len(labels) - 1))
    b_label = col2.selectbox("Candidate (B)", labels, index=0)
    a_id = evals[labels.index(a_label)]["id"]
    b_id = evals[labels.index(b_label)]["id"]
    if a_id == b_id:
        st.warning("Pick two different runs.")
        return

    def step_index(run_id: str) -> dict[str, dict]:
        rows = q("SELECT payload FROM events WHERE run_id=? AND kind='step'", (run_id,))
        out: dict[str, dict] = {}
        for r in rows:
            try:
                p = json.loads(r["payload"])
            except json.JSONDecodeError:
                continue
            eid = p.get("eval_id")
            if eid:
                out[eid] = p
        return out

    a_idx = step_index(a_id)
    b_idx = step_index(b_id)
    common = sorted(set(a_idx) & set(b_idx))
    improved = [eid for eid in common if not a_idx[eid].get("correct") and b_idx[eid].get("correct")]
    worsened = [eid for eid in common if a_idx[eid].get("correct") and not b_idx[eid].get("correct")]
    unchanged = [eid for eid in common if a_idx[eid].get("correct") == b_idx[eid].get("correct")]

    c1, c2, c3 = st.columns(3)
    c1.metric("Improved (A=wrong → B=correct)", len(improved))
    c2.metric("Worsened (A=correct → B=wrong)", len(worsened))
    c3.metric("Unchanged", len(unchanged))

    if improved:
        st.subheader("Improved examples")
        for eid in improved[:20]:
            row = b_idx[eid]
            with st.expander(f"`{eid}` — {row.get('use_case', '—')}"):
                st.markdown(f"**A predicted**: `{a_idx[eid].get('predicted')}`")
                st.markdown(f"**B predicted**: `{row.get('predicted')}`")
                st.markdown(f"**intended**: `{row.get('intended')}`")

    if worsened:
        st.subheader("Worsened (regressions)")
        for eid in worsened[:20]:
            row = a_idx[eid]
            with st.expander(f"`{eid}` — {row.get('use_case', '—')}"):
                st.markdown(f"**A predicted**: `{row.get('predicted')}`  ← was correct")
                st.markdown(f"**B predicted**: `{b_idx[eid].get('predicted')}`")
                st.markdown(f"**intended**: `{row.get('intended')}`")


def page_export() -> None:
    st.header("Export report")
    st.caption("Both buttons shell out to the Rust CLI.")

    last = st.slider("Last N runs", 5, 100, 30, step=5)
    kind = st.radio("Format", ["markdown", "html"], horizontal=True)
    if not st.button("Generate"):
        return
    try:
        cli = os.environ.get("RLHF_CLI", "target/debug/rlhf")
        if kind == "markdown":
            res = subprocess.run(
                [cli, "report", "leaderboard", "--last", str(last)],
                capture_output=True, text=True, check=True,
            )
            data = res.stdout.encode("utf-8")
            st.download_button("Download leaderboard.md", data, "leaderboard.md", "text/markdown")
            st.code(res.stdout, language="markdown")
        else:
            res = subprocess.run(
                [cli, "report", "html", "--kind", "leaderboard", "--last", str(last)],
                capture_output=True, text=True, check=True,
            )
            data = res.stdout.encode("utf-8")
            st.download_button("Download leaderboard.html", data, "leaderboard.html", "text/html")
            st.components.v1.html(res.stdout, height=600, scrolling=True)
    except FileNotFoundError:
        st.error("Could not find the `rlhf` CLI. Set $RLHF_CLI or run `cargo build -p rlhf-cli-rust` first.")
    except subprocess.CalledProcessError as e:
        st.error(f"CLI exited {e.returncode}:\n{e.stderr or e.stdout}")


PAGES = {
    "Leaderboard": page_leaderboard,
    "Experiments": page_experiments,
    "Failures":    page_failures,
    "Models":      page_models,
    "Compare runs": page_compare,
    "Export":      page_export,
}


def main() -> None:
    st.set_page_config(page_title="Glacier RLHF dashboard", layout="wide")
    st.sidebar.title("Glacier RLHF")
    st.sidebar.caption(f"DB: `{DB_PATH}`")
    page = st.sidebar.radio("Page", list(PAGES.keys()))
    PAGES[page]()


if __name__ == "__main__":
    main()
