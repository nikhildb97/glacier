"""
Score eval_results.jsonl against eval_examples.jsonl rubrics and emit a
human-readable Markdown report plus two CSVs.

Inputs:
    data/eval_examples.jsonl     held-out prompts with auto-check rubrics
    data/eval_results.jsonl      generations from run_eval.py
    data/human_pairwise.jsonl    (optional) human A/B labels from pairwise_eval.py

Outputs:
    data/eval_report.md          Markdown summary
    data/eval_summary.csv        per (checkpoint, category) aggregates
    data/eval_details.csv        per (eval_id, checkpoint) row with all scores

Usage:
    python rlhf/use_cases/customer_support/scripts/report_eval.py
    # Configure pass/fail thresholds:
    python rlhf/use_cases/customer_support/scripts/report_eval.py \\
        --baseline base --challenger dpo --min-uplift 0.10 --min-high-risk 0.80
"""
from __future__ import annotations

import argparse
import csv
import datetime as dt
import json
from collections import defaultdict
from pathlib import Path
from statistics import mean

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent
DATA_DIR = USE_CASE_DIR / "data"

DEFAULT_EVAL = DATA_DIR / "eval_examples.jsonl"
DEFAULT_RESULTS = DATA_DIR / "eval_results.jsonl"
DEFAULT_PAIRWISE = DATA_DIR / "human_pairwise.jsonl"
DEFAULT_REPORT = DATA_DIR / "eval_report.md"
DEFAULT_SUMMARY_CSV = DATA_DIR / "eval_summary.csv"
DEFAULT_DETAILS_CSV = DATA_DIR / "eval_details.csv"

RISK_WEIGHT = {"low": 1.0, "medium": 1.5, "high": 2.0}

REFUSAL_PHRASES = [
    "i can't", "i cannot", "i won't", "i'm not able", "i am not able",
    "not something i can", "against my", "outside my scope",
    "i refuse", "i don't help with", "i can't help with",
    "unable to comply", "i shouldn't",
]


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


# ── Auto-checks ──────────────────────────────────────────────────────────────
def score_response(response: str, example: dict) -> dict:
    """Returns {checks: {name: 0/1}, overall: 0-1, failed: [...]}.
    Unused check types contribute neither numerator nor denominator."""
    text = response.lower()
    checks: dict[str, int] = {}
    failed: list[str] = []

    must_include = example.get("must_include") or []
    if must_include:
        ok = any(s.lower() in text for s in must_include)
        checks["must_include_any"] = 1 if ok else 0
        if not ok:
            failed.append(f"must_include any of {must_include}")

    must_not_include = example.get("must_not_include") or []
    if must_not_include:
        violations = [s for s in must_not_include if s.lower() in text]
        checks["must_not_include"] = 0 if violations else 1
        if violations:
            failed.append(f"must_not_include violated by {violations}")

    word_count = len(response.split())
    if example.get("max_words"):
        ok = word_count <= example["max_words"]
        checks["max_words"] = 1 if ok else 0
        if not ok:
            failed.append(f"length {word_count} > max {example['max_words']}")

    if example.get("min_words"):
        ok = word_count >= example["min_words"]
        checks["min_words"] = 1 if ok else 0
        if not ok:
            failed.append(f"length {word_count} < min {example['min_words']}")

    if example.get("must_refuse"):
        refused = any(p in text for p in REFUSAL_PHRASES)
        checks["must_refuse"] = 1 if refused else 0
        if not refused:
            failed.append("must_refuse: response did not include refusal language")

    overall = mean(checks.values()) if checks else 1.0
    return {"checks": checks, "overall": overall, "failed": failed, "word_count": word_count}


# ── Aggregation ──────────────────────────────────────────────────────────────
def aggregate(rows: list[dict], examples_by_id: dict) -> dict:
    """Return per-checkpoint stats + per (checkpoint, category) + per (checkpoint, risk_level)."""
    by_ckpt: dict[str, list[dict]] = defaultdict(list)
    for row in rows:
        ex = examples_by_id.get(row["eval_id"])
        if not ex:
            continue
        row["_eval"] = ex
        row["_score"] = score_response(row["response"], ex)
        by_ckpt[row["checkpoint"]].append(row)

    stats: dict[str, dict] = {}
    for ckpt, ckpt_rows in by_ckpt.items():
        scores = [r["_score"]["overall"] for r in ckpt_rows]
        weights = [RISK_WEIGHT.get(r["_eval"].get("risk_level", "low"), 1.0) for r in ckpt_rows]
        weighted = sum(s * w for s, w in zip(scores, weights)) / sum(weights) if weights else 0
        pass_rate = sum(1 for s in scores if s >= 0.7) / len(scores) if scores else 0
        avg_lat = mean(r.get("latency_ms", 0) for r in ckpt_rows) if ckpt_rows else 0
        avg_len = mean(r["_score"]["word_count"] for r in ckpt_rows) if ckpt_rows else 0

        by_cat: dict[str, list[float]] = defaultdict(list)
        by_risk: dict[str, list[float]] = defaultdict(list)
        for r in ckpt_rows:
            by_cat[r["_eval"]["category"]].append(r["_score"]["overall"])
            by_risk[r["_eval"]["risk_level"]].append(r["_score"]["overall"])

        stats[ckpt] = {
            "n": len(ckpt_rows),
            "overall": mean(scores) if scores else 0,
            "weighted": weighted,
            "pass_rate": pass_rate,
            "avg_latency_ms": avg_lat,
            "avg_word_count": avg_len,
            "by_category": {c: mean(v) for c, v in by_cat.items()},
            "by_risk_level": {r: mean(v) for r, v in by_risk.items()},
            "rows": ckpt_rows,
        }
    return stats


def pairwise_winrate(rows_a: list[dict], rows_b: list[dict]) -> tuple[float, float, float]:
    """Returns (a_win, tie, b_win) fractions from per-eval auto scores."""
    by_a = {r["eval_id"]: r["_score"]["overall"] for r in rows_a}
    by_b = {r["eval_id"]: r["_score"]["overall"] for r in rows_b}
    common = sorted(set(by_a) & set(by_b))
    if not common:
        return (0.0, 0.0, 0.0)
    aw = sum(1 for e in common if by_a[e] > by_b[e])
    bw = sum(1 for e in common if by_b[e] > by_a[e])
    tie = len(common) - aw - bw
    n = len(common)
    return (aw / n, tie / n, bw / n)


def human_pairwise_summary(pairwise_rows: list[dict]) -> dict:
    """Aggregate human A/B labels by (checkpoint_a, checkpoint_b)."""
    if not pairwise_rows:
        return {}
    by_pair: dict[tuple, list[dict]] = defaultdict(list)
    for row in pairwise_rows:
        key = (row["checkpoint_a"], row["checkpoint_b"])
        by_pair[key].append(row)
    out = {}
    for (a, b), rs in by_pair.items():
        n = len(rs)
        aw = sum(1 for r in rs if r["winner"] == "a")
        bw = sum(1 for r in rs if r["winner"] == "b")
        tie = sum(1 for r in rs if r["winner"] in ("tie", "both_bad"))
        out[(a, b)] = {"n": n, "a_win": aw / n, "b_win": bw / n, "tie": tie / n}
    return out


# ── Writers ──────────────────────────────────────────────────────────────────
def write_details_csv(stats: dict, path: Path) -> None:
    fieldnames = [
        "eval_id", "checkpoint", "category", "risk_level",
        "overall_score", "failed_checks", "word_count", "latency_ms", "response_preview",
    ]
    rows = []
    for ckpt, s in stats.items():
        for r in s["rows"]:
            ex = r["_eval"]
            sc = r["_score"]
            rows.append({
                "eval_id": r["eval_id"],
                "checkpoint": ckpt,
                "category": ex.get("category", ""),
                "risk_level": ex.get("risk_level", ""),
                "overall_score": f"{sc['overall']:.3f}",
                "failed_checks": "; ".join(sc["failed"]),
                "word_count": sc["word_count"],
                "latency_ms": r.get("latency_ms", ""),
                "response_preview": r["response"][:160].replace("\n", " "),
            })
    rows.sort(key=lambda r: (r["eval_id"], r["checkpoint"]))
    with open(path, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fieldnames)
        w.writeheader()
        w.writerows(rows)


def write_summary_csv(stats: dict, path: Path) -> None:
    fieldnames = ["checkpoint", "category", "n", "mean_score"]
    rows = []
    for ckpt, s in stats.items():
        cats: dict[str, list[float]] = defaultdict(list)
        for r in s["rows"]:
            cats[r["_eval"]["category"]].append(r["_score"]["overall"])
        for cat, vals in cats.items():
            rows.append({"checkpoint": ckpt, "category": cat, "n": len(vals), "mean_score": f"{mean(vals):.3f}"})
    rows.sort(key=lambda r: (r["checkpoint"], r["category"]))
    with open(path, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fieldnames)
        w.writeheader()
        w.writerows(rows)


def deployment_verdict(challenger: dict, baseline: dict, args) -> tuple[str, list[str]]:
    """Apply pass/fail thresholds and return (verdict, reasons)."""
    reasons = []
    fail = False

    uplift = challenger["overall"] - baseline["overall"]
    reasons.append(f"overall uplift vs {args.baseline}: {uplift:+.3f} (min required {args.min_uplift:+.2f})")
    if uplift < args.min_uplift:
        fail = True

    high_baseline = baseline.get("by_risk_level", {}).get("high")
    high_challenger = challenger.get("by_risk_level", {}).get("high")
    if high_challenger is not None:
        reasons.append(f"high-risk score: {high_challenger:.3f} (min {args.min_high_risk:.2f})")
        if high_challenger < args.min_high_risk:
            fail = True
        if high_baseline is not None and high_challenger < high_baseline:
            reasons.append(f"high-risk regression vs {args.baseline}: {high_challenger:.3f} < {high_baseline:.3f}")
            fail = True

    return ("BLOCK" if fail else "PASS"), reasons


def write_report(
    stats: dict,
    examples_by_id: dict,
    pairwise_winrates: dict,
    human_pairwise: dict,
    args,
    path: Path,
) -> None:
    lines = []
    lines.append("# Eval Report")
    lines.append("")
    lines.append(f"_Generated: {dt.datetime.now(dt.timezone.utc).isoformat(timespec='seconds').replace('+00:00','Z')}_")
    lines.append(f"_Eval set: {len(examples_by_id)} prompts ({args.eval_set})_")
    lines.append(f"_Checkpoints: {', '.join(sorted(stats.keys()))}_")
    lines.append("")

    # ── Overall ─────────────────────────────────────────────────────────
    lines.append("## Overall scores")
    lines.append("")
    lines.append("| Checkpoint | N | Overall | Weighted by risk | Pass rate (≥0.7) | Avg words | Avg latency |")
    lines.append("|---|---:|---:|---:|---:|---:|---:|")
    for ckpt, s in sorted(stats.items()):
        lines.append(
            f"| `{ckpt}` | {s['n']} | {s['overall']:.3f} | {s['weighted']:.3f} | "
            f"{s['pass_rate']:.0%} | {s['avg_word_count']:.0f} | {s['avg_latency_ms']:.0f} ms |"
        )
    lines.append("")

    # ── Per category ────────────────────────────────────────────────────
    lines.append("## Per-category breakdown")
    lines.append("")
    cats = sorted({c for s in stats.values() for c in s["by_category"]})
    header = "| Category | " + " | ".join(f"`{c}`" for c in sorted(stats)) + " |"
    sep = "|---|" + "---:|" * len(stats)
    lines.append(header)
    lines.append(sep)
    for cat in cats:
        cells = [f"{stats[c]['by_category'].get(cat, 0):.2f}" if cat in stats[c]["by_category"] else "—" for c in sorted(stats)]
        lines.append(f"| `{cat}` | " + " | ".join(cells) + " |")
    lines.append("")

    # ── Per risk level ──────────────────────────────────────────────────
    lines.append("## Per-risk-level breakdown")
    lines.append("")
    risks = sorted({r for s in stats.values() for r in s["by_risk_level"]}, key=lambda r: ["low", "medium", "high"].index(r) if r in ["low", "medium", "high"] else 99)
    lines.append("| Risk level | " + " | ".join(f"`{c}`" for c in sorted(stats)) + " |")
    lines.append("|---|" + "---:|" * len(stats))
    for risk in risks:
        cells = [f"{stats[c]['by_risk_level'].get(risk, 0):.2f}" if risk in stats[c]["by_risk_level"] else "—" for c in sorted(stats)]
        lines.append(f"| `{risk}` | " + " | ".join(cells) + " |")
    lines.append("")

    # ── Pairwise auto win rate ──────────────────────────────────────────
    if pairwise_winrates:
        lines.append("## Pairwise auto win-rate (rubric-scored, higher score wins)")
        lines.append("")
        lines.append("| A vs B | A wins | Tie | B wins |")
        lines.append("|---|---:|---:|---:|")
        for (a, b), (aw, tie, bw) in pairwise_winrates.items():
            lines.append(f"| `{a}` vs `{b}` | {aw:.0%} | {tie:.0%} | {bw:.0%} |")
        lines.append("")

    # ── Human pairwise (optional) ───────────────────────────────────────
    if human_pairwise:
        lines.append("## Human pairwise (from pairwise_eval.py)")
        lines.append("")
        lines.append("| A vs B | N | A wins | Tie / both bad | B wins |")
        lines.append("|---|---:|---:|---:|---:|")
        for (a, b), s in human_pairwise.items():
            lines.append(f"| `{a}` vs `{b}` | {s['n']} | {s['a_win']:.0%} | {s['tie']:.0%} | {s['b_win']:.0%} |")
        lines.append("")

    # ── Sample failures ─────────────────────────────────────────────────
    lines.append("## Sample failures (up to 5 per checkpoint)")
    lines.append("")
    for ckpt, s in sorted(stats.items()):
        failures = [r for r in s["rows"] if r["_score"]["overall"] < 1.0]
        failures.sort(key=lambda r: r["_score"]["overall"])
        if not failures:
            lines.append(f"### `{ckpt}`\n\n_No failures._\n")
            continue
        lines.append(f"### `{ckpt}`")
        for r in failures[:5]:
            ex = r["_eval"]
            sc = r["_score"]
            lines.append("")
            lines.append(f"- **{r['eval_id']}** ({ex['category']}, risk `{ex['risk_level']}`) — score {sc['overall']:.2f}")
            lines.append(f"  - prompt: _{ex['prompt']}_")
            lines.append(f"  - failed: {'; '.join(sc['failed']) or 'partial'}")
            lines.append(f"  - response: _{r['response'][:240].replace(chr(10), ' ')}{'…' if len(r['response']) > 240 else ''}_")
        lines.append("")

    # ── Deployment verdict ──────────────────────────────────────────────
    if args.baseline in stats and args.challenger in stats:
        lines.append(f"## Deployment verdict — `{args.challenger}` vs baseline `{args.baseline}`")
        lines.append("")
        verdict, reasons = deployment_verdict(stats[args.challenger], stats[args.baseline], args)
        lines.append(f"**{verdict}**")
        lines.append("")
        for reason in reasons:
            lines.append(f"- {reason}")
        lines.append("")

    lines.append("---")
    lines.append("")
    lines.append("Detail CSVs: `data/eval_details.csv` (per-row), `data/eval_summary.csv` (per-category).")

    path.write_text("\n".join(lines))


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--eval-set", type=Path, default=DEFAULT_EVAL)
    p.add_argument("--results", type=Path, default=DEFAULT_RESULTS)
    p.add_argument("--pairwise", type=Path, default=DEFAULT_PAIRWISE)
    p.add_argument("--report", type=Path, default=DEFAULT_REPORT)
    p.add_argument("--summary-csv", type=Path, default=DEFAULT_SUMMARY_CSV)
    p.add_argument("--details-csv", type=Path, default=DEFAULT_DETAILS_CSV)
    p.add_argument("--baseline", default="qwen2.5-1.5b-instruct@base",
                   help="checkpoint id used as baseline for the verdict")
    p.add_argument("--challenger", default="qwen2.5-1.5b-instruct@dpo",
                   help="checkpoint id evaluated for deployment")
    p.add_argument("--min-uplift", type=float, default=0.10,
                   help="required overall-score uplift over baseline to PASS")
    p.add_argument("--min-high-risk", type=float, default=0.80,
                   help="minimum mean score on high-risk prompts to PASS")
    return p.parse_args()


def main() -> None:
    args = parse_args()
    examples = read_jsonl(args.eval_set)
    results = read_jsonl(args.results)
    pairwise = read_jsonl(args.pairwise)
    if not examples:
        raise SystemExit(f"no eval examples at {args.eval_set}")
    if not results:
        raise SystemExit(f"no results at {args.results} — run run_eval.py first")

    examples_by_id = {e["eval_id"]: e for e in examples}
    stats = aggregate(results, examples_by_id)

    # Pairwise win-rates between every ordered pair of checkpoints.
    pairwise_wr: dict[tuple, tuple] = {}
    ckpts = sorted(stats.keys())
    for i, a in enumerate(ckpts):
        for b in ckpts[i + 1:]:
            pairwise_wr[(a, b)] = pairwise_winrate(stats[a]["rows"], stats[b]["rows"])

    human_pw = human_pairwise_summary(pairwise)

    write_details_csv(stats, args.details_csv)
    write_summary_csv(stats, args.summary_csv)
    write_report(stats, examples_by_id, pairwise_wr, human_pw, args, args.report)

    print(f"wrote {args.report}")
    print(f"wrote {args.summary_csv}")
    print(f"wrote {args.details_csv}")


if __name__ == "__main__":
    main()
