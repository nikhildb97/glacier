"""Glacier reward scorer v2 — 8-axis additive composite, deterministic.

Invoked directly (no Rust SQLite handoff): the launcher in
`rlhf-cli-rust/src/glacier/score_rewards.rs` shells out as

    python workers/python/score_rewards.py \
        --runs <path> \
        --user-feedback <path> \
        --operator-feedback <path> \
        --models <path> \
        --out <path> \
        [--prompts <path>] [--run-id <ulid>] [--method composite_v2]

For each row in `runs.jsonl` the worker computes eight per-axis scores in
[0, 1] from the rest of the input bundle, blends them with the canonical v2
weights, and writes a single `RewardScore`-shaped JSON object per line.

Determinism contract: no `random`, no `time` inside the formula, no I/O
order dependencies. The only wall-clock read is `--run-id`'s default and
`computed_at` — both captured once at startup so re-running with identical
inputs and a fixed `--run-id` produces byte-identical output (modulo
`computed_at`, which is excluded from the per-row reward_id).

Stdlib + PyYAML only. No numpy / torch. Pure functions are the unit-test
surface (`workers/python/test_score_rewards.py`).
"""
from __future__ import annotations

import argparse
import dataclasses
import datetime
import hashlib
import json
import os
import sys
from pathlib import Path
from typing import Any, Dict, Iterable, List, Mapping, Optional, Tuple


# ---------------------------------------------------------------------------
# v2 weights — MUST match `rlhf-cli-rust/src/glacier/schemas/reward.rs`.
# Sum is exactly 1.0; any future change requires bumping both files.
# ---------------------------------------------------------------------------
W_USER_SAT = 0.25
W_PROMPT_ADH = 0.20
W_VISUAL = 0.15
W_MOTION = 0.10
W_COST = 0.10
W_LATENCY = 0.10
W_RELIABILITY = 0.05
W_SAFETY = 0.05

METHOD_V2 = "composite_v2"
SCHEMA_VERSION = "v1"

# Fallback baselines (kept here so unit tests assert against the constants
# rather than hardcoded magic numbers in test fixtures).
BASELINE_USER_SAT_MISSING = 0.50
BASELINE_USER_THUMBS_UP = 0.85
BASELINE_USER_THUMBS_DOWN = 0.15
BASELINE_PROMPT_ADH_SUCCESS = 0.70
BASELINE_PROMPT_ADH_FAILURE = 0.20
BASELINE_MOTION = 0.70
BASELINE_DEGEN = 0.70  # single-run buckets for min-max axes
BASELINE_SAFETY_OK = 0.95
SAFETY_FAILURE_SCORE = 0.05
SAFETY_FAILURE_REASONS = {"safety_filter", "content_moderation"}
RELIABILITY_FAILURE_MULT = 0.5


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------
def _clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    if v < lo:
        return lo
    if v > hi:
        return hi
    return v


def _r4(v: float) -> float:
    """Round to 4 decimals — single rounding policy across every emitted
    score and the composite. Centralized so the Rust schema's strict
    reconstruction tolerance (1e-4) is justified by a uniform rule."""
    return round(float(v), 4)


def _load_jsonl(path: Path) -> List[Dict[str, Any]]:
    if not path.exists():
        raise SystemExit(f"input file missing: {path}")
    rows: List[Dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as f:
        for n, line in enumerate(f, start=1):
            if not line.strip():
                continue
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError as e:
                raise SystemExit(f"{path}:{n}: invalid JSON: {e}")
    if not rows:
        raise SystemExit(f"input file is empty: {path}")
    return rows


def _index_latest(rows: Iterable[Mapping[str, Any]], key: str) -> Dict[str, Dict[str, Any]]:
    """Index by `key`, keeping the latest by `created_at` on collision.

    Lexicographic `created_at` (ISO 8601 UTC) preserves chronological order
    without parsing — matches the schema's `iso_now()` contract.
    """
    idx: Dict[str, Dict[str, Any]] = {}
    for r in rows:
        k = r.get(key)
        if not k:
            continue
        prev = idx.get(k)
        if prev is None or str(r.get("created_at", "")) >= str(prev.get("created_at", "")):
            idx[k] = dict(r)
    return idx


# ---------------------------------------------------------------------------
# Per-axis derivation. Each helper returns (score, source_tag).
# The source_tag is the explanation fragment; pure helpers so the test suite
# can assert against (score, source) tuples without round-tripping JSON.
# ---------------------------------------------------------------------------
def user_satisfaction_axis(uf: Optional[Mapping[str, Any]]) -> Tuple[float, str]:
    if uf is None:
        return BASELINE_USER_SAT_MISSING, f"baseline({BASELINE_USER_SAT_MISSING:.2f})"
    r = uf.get("rating")
    if isinstance(r, (int, float)) and 1 <= r <= 5:
        return _clamp((float(r) - 1.0) / 4.0), f"rating({int(r)})"
    s = uf.get("rlhf_score")
    if isinstance(s, (int, float)):
        return _clamp(float(s)), f"rlhf_score({float(s):.2f})"
    if "thumbs_up" in uf and isinstance(uf["thumbs_up"], bool):
        v = BASELINE_USER_THUMBS_UP if uf["thumbs_up"] else BASELINE_USER_THUMBS_DOWN
        return v, f"thumbs({'up' if uf['thumbs_up'] else 'down'})"
    t = uf.get("thumbs")
    if t == "up":
        return BASELINE_USER_THUMBS_UP, "thumbs(up)"
    if t == "down":
        return BASELINE_USER_THUMBS_DOWN, "thumbs(down)"
    return BASELINE_USER_SAT_MISSING, f"baseline({BASELINE_USER_SAT_MISSING:.2f})"


def prompt_adherence_axis(
    of: Optional[Mapping[str, Any]], run: Mapping[str, Any]
) -> Tuple[float, str]:
    if of is not None and isinstance(of.get("prompt_adherence_score"), (int, float)):
        v = _clamp(float(of["prompt_adherence_score"]))
        return v, f"operator({v:.2f})"
    outcome = str(run.get("outcome", "")).lower()
    if outcome == "success":
        return BASELINE_PROMPT_ADH_SUCCESS, "run.outcome=success(0.70)"
    if outcome == "failure":
        return BASELINE_PROMPT_ADH_FAILURE, "run.outcome=failure(0.20)"
    return BASELINE_PROMPT_ADH_SUCCESS, f"baseline({BASELINE_PROMPT_ADH_SUCCESS:.2f})"


def visual_quality_axis(
    of: Optional[Mapping[str, Any]], run: Mapping[str, Any]
) -> Tuple[float, str]:
    if of is not None and isinstance(of.get("visual_quality_score"), (int, float)):
        v = _clamp(float(of["visual_quality_score"]))
        return v, f"operator({v:.2f})"
    q = run.get("quality")
    if isinstance(q, (int, float)):
        v = _clamp(float(q) / 10.0)
        return v, "run.quality/10"
    return BASELINE_DEGEN, f"baseline({BASELINE_DEGEN:.2f})"


def motion_quality_axis(of: Optional[Mapping[str, Any]]) -> Tuple[float, str]:
    if of is not None and isinstance(of.get("motion_quality_score"), (int, float)):
        v = _clamp(float(of["motion_quality_score"]))
        return v, f"operator({v:.2f})"
    return BASELINE_MOTION, f"baseline({BASELINE_MOTION:.2f})"


def _minmax_inverse(value: float, lo: float, hi: float, bucket_size: int) -> Tuple[float, str]:
    """Lower value -> higher score. Degenerate (single-run bucket) falls back
    to BASELINE_DEGEN. Span floor of 1e-9 to avoid div-by-zero when all rows
    in a bucket happen to share an exact value."""
    if bucket_size <= 1:
        return BASELINE_DEGEN, f"baseline({BASELINE_DEGEN:.2f}); single prompt-run"
    span = max(hi - lo, 1e-9)
    if span <= 1e-9:
        return BASELINE_DEGEN, f"baseline({BASELINE_DEGEN:.2f}); zero spread"
    norm = _clamp((value - lo) / span)
    return 1.0 - norm, f"min-max({bucket_size} prompt runs)"


def cost_efficiency_axis(
    of: Optional[Mapping[str, Any]],
    run: Mapping[str, Any],
    cost_bucket: Tuple[float, float, int],
) -> Tuple[float, str]:
    if of is not None and isinstance(of.get("cost_acceptability_score"), (int, float)):
        v = _clamp(float(of["cost_acceptability_score"]))
        return v, f"operator({v:.2f})"
    cost = run.get("cost")
    if not isinstance(cost, (int, float)):
        return BASELINE_DEGEN, f"baseline({BASELINE_DEGEN:.2f}); missing run.cost"
    lo, hi, n = cost_bucket
    return _minmax_inverse(float(cost), lo, hi, n)


def latency_axis(
    of: Optional[Mapping[str, Any]],
    run: Mapping[str, Any],
    lat_bucket: Tuple[float, float, int],
) -> Tuple[float, str]:
    if of is not None and isinstance(of.get("latency_acceptability_score"), (int, float)):
        v = _clamp(float(of["latency_acceptability_score"]))
        return v, f"operator({v:.2f})"
    latency = run.get("latency_ms")
    if not isinstance(latency, (int, float)):
        return BASELINE_DEGEN, f"baseline({BASELINE_DEGEN:.2f}); missing run.latency_ms"
    lo, hi, n = lat_bucket
    return _minmax_inverse(float(latency), lo, hi, n)


def reliability_axis(model: Mapping[str, Any], run: Mapping[str, Any]) -> Tuple[float, str]:
    base = model.get("base_reliability")
    if base is None:
        base = model.get("reliability_score")
    if not isinstance(base, (int, float)):
        return BASELINE_DEGEN, f"baseline({BASELINE_DEGEN:.2f}); model.base_reliability missing"
    v = _clamp(float(base))
    if str(run.get("outcome", "")).lower() == "failure":
        v = _clamp(v * RELIABILITY_FAILURE_MULT)
        return v, f"model.base({float(base):.2f})*0.5 on failure"
    return v, f"model.base({float(base):.2f})"


def safety_axis(of: Optional[Mapping[str, Any]], run: Mapping[str, Any]) -> Tuple[float, str]:
    if of is not None and isinstance(of.get("brand_safety_score"), (int, float)):
        v = _clamp(float(of["brand_safety_score"]))
        return v, f"operator({v:.2f})"
    if str(run.get("outcome", "")).lower() == "failure" and str(
        run.get("failure_reason") or ""
    ).lower() in SAFETY_FAILURE_REASONS:
        return SAFETY_FAILURE_SCORE, f"safety-filter trip({SAFETY_FAILURE_SCORE:.2f})"
    return BASELINE_SAFETY_OK, f"baseline({BASELINE_SAFETY_OK:.2f})"


# ---------------------------------------------------------------------------
# Composite + scoring
# ---------------------------------------------------------------------------
@dataclasses.dataclass
class Buckets:
    """Per-prompt min-max envelopes used for the cost / latency axes."""

    cost: Dict[str, Tuple[float, float, int]]
    latency: Dict[str, Tuple[float, float, int]]

    @classmethod
    def from_runs(cls, runs: Iterable[Mapping[str, Any]]) -> "Buckets":
        by_cost: Dict[str, List[float]] = {}
        by_lat: Dict[str, List[float]] = {}
        for r in runs:
            pid = r.get("prompt_id")
            if not isinstance(pid, str):
                continue
            c = r.get("cost")
            if isinstance(c, (int, float)):
                by_cost.setdefault(pid, []).append(float(c))
            l = r.get("latency_ms")
            if isinstance(l, (int, float)):
                by_lat.setdefault(pid, []).append(float(l))
        cost = {p: (min(vs), max(vs), len(vs)) for p, vs in by_cost.items()}
        lat = {p: (min(vs), max(vs), len(vs)) for p, vs in by_lat.items()}
        return cls(cost=cost, latency=lat)


def total_reward(scores: Mapping[str, float]) -> float:
    return _clamp(
        scores["user_satisfaction_score"] * W_USER_SAT
        + scores["prompt_adherence_score"] * W_PROMPT_ADH
        + scores["visual_quality_score"] * W_VISUAL
        + scores["motion_quality_score"] * W_MOTION
        + scores["cost_efficiency_score"] * W_COST
        + scores["latency_score"] * W_LATENCY
        + scores["reliability_score"] * W_RELIABILITY
        + scores["safety_score"] * W_SAFETY
    )


def score_one(
    run: Mapping[str, Any],
    user_fb: Optional[Mapping[str, Any]],
    operator_fb: Optional[Mapping[str, Any]],
    model: Mapping[str, Any],
    buckets: Buckets,
    prompts_by_id: Optional[Mapping[str, Mapping[str, Any]]] = None,
    computed_at: str = "",
) -> Dict[str, Any]:
    """Pure scoring function — same inputs always produce the same output dict.

    Lives outside `main()` so the unit tests can call it directly with
    handcrafted dicts and assert on the emitted JSON shape.
    """
    pid = str(run.get("prompt_id", ""))
    cost_b = buckets.cost.get(pid, (0.0, 0.0, 1))
    lat_b = buckets.latency.get(pid, (0.0, 0.0, 1))

    user_sat, src_user = user_satisfaction_axis(user_fb)
    prompt_adh, src_pa = prompt_adherence_axis(operator_fb, run)
    visual, src_vis = visual_quality_axis(operator_fb, run)
    motion, src_mot = motion_quality_axis(operator_fb)
    cost_eff, src_cost = cost_efficiency_axis(operator_fb, run, cost_b)
    latency, src_lat = latency_axis(operator_fb, run, lat_b)
    reliability, src_rel = reliability_axis(model, run)
    safety, src_saf = safety_axis(operator_fb, run)

    raw = {
        "user_satisfaction_score": user_sat,
        "prompt_adherence_score": prompt_adh,
        "visual_quality_score": visual,
        "motion_quality_score": motion,
        "cost_efficiency_score": cost_eff,
        "latency_score": latency,
        "reliability_score": reliability,
        "safety_score": safety,
    }
    rounded = {k: _r4(v) for k, v in raw.items()}
    total = _r4(total_reward(rounded))

    explanation = "; ".join(
        [
            f"user_satisfaction={src_user}",
            f"prompt_adherence={src_pa}",
            f"visual_quality={src_vis}",
            f"motion_quality={src_mot}",
            f"cost_efficiency={src_cost}",
            f"latency={src_lat}",
            f"reliability={src_rel}",
            f"safety={src_saf}",
        ]
    )

    run_id = str(run["run_id"])
    reward_id = _derive_reward_id(run_id, METHOD_V2)

    use_case: Optional[str] = None
    if prompts_by_id is not None:
        p = prompts_by_id.get(pid)
        if p is not None and isinstance(p.get("use_case"), str):
            use_case = p["use_case"]

    feedback_id = user_fb.get("feedback_id") if user_fb else None

    row: Dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "reward_id": reward_id,
        "run_id": run_id,
        "feedback_id": feedback_id,
        "prompt_id": pid,
        "model_id": str(run.get("model_id", "")),
        "reward": total,
        "total_reward": total,
        # v1-compat slots for legacy dashboards.
        "rlhf_component": rounded["user_satisfaction_score"],
        "latency_component": rounded["latency_score"],
        "cost_component": rounded["cost_efficiency_score"],
        "rlhf_weight": W_USER_SAT,
        "latency_weight": W_LATENCY,
        "cost_weight": W_COST,
        **rounded,
        "use_case": use_case,
        "method": METHOD_V2,
        "explanation": explanation,
        "computed_at": computed_at,
    }
    return row


def _derive_computed_at(paths: List[Path]) -> str:
    """ISO 8601 / RFC 3339 UTC timestamp derived from the SHA256 of the
    input file contents. Same inputs -> same timestamp, so re-running with
    identical bundles produces byte-identical output.

    The encoding takes the first 8 bytes of the digest as a uint64 second
    offset from 2026-01-01T00:00:00Z (the epoch chosen so the timestamp
    sorts after legacy v1 example records). Sub-second precision (ms) is
    pinned to 000 so the format matches `iso_now()` in the Rust schema.
    """
    h = hashlib.sha256()
    for p in paths:
        h.update(str(p).encode("utf-8"))
        h.update(b"\0")
        try:
            h.update(p.read_bytes())
        except OSError:
            pass
    n = int.from_bytes(h.digest()[:6], "big")
    epoch = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)
    # Modulo a ~30-year window so the timestamp stays in a reasonable range.
    offset_seconds = n % (60 * 60 * 24 * 365 * 30)
    ts = epoch + datetime.timedelta(seconds=offset_seconds)
    return ts.isoformat(timespec="milliseconds").replace("+00:00", "Z")


def _derive_reward_id(run_id: str, method: str) -> str:
    """26-char Crockford-like base32 derived from sha256(run_id||method).

    Deterministic so re-runs are byte-identical. The bytes are a sha256
    digest filtered through Crockford's alphabet — the output is the same
    length and shape as a ULID, satisfying the 26-char ULID assertion the
    Rust validator expects on `reward_id` (since reward_id is a free-form
    RewardId in v1's schema, this is just a defensive shape match).
    """
    alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    h = hashlib.sha256(f"{run_id}|{method}".encode("utf-8")).digest()
    out_chars = []
    bits = 0
    bit_count = 0
    for b in h:
        bits = (bits << 8) | b
        bit_count += 8
        while bit_count >= 5 and len(out_chars) < 26:
            bit_count -= 5
            out_chars.append(alphabet[(bits >> bit_count) & 0x1F])
        if len(out_chars) >= 26:
            break
    return "".join(out_chars)


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------
def _parse_args(argv: Optional[List[str]] = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(prog="score_rewards.py")
    p.add_argument("--runs", required=True, type=Path)
    p.add_argument("--user-feedback", required=True, type=Path)
    p.add_argument("--operator-feedback", required=True, type=Path)
    p.add_argument("--models", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--prompts", type=Path, default=None)
    p.add_argument("--run-id", default=None)
    p.add_argument("--method", default=METHOD_V2)
    return p.parse_args(argv)


def main(argv: Optional[List[str]] = None) -> int:
    args = _parse_args(argv)
    if args.method != METHOD_V2:
        print(f"unsupported method: {args.method!r}", file=sys.stderr)
        return 2

    runs = _load_jsonl(args.runs)
    user_rows = _load_jsonl(args.user_feedback)
    op_rows = _load_jsonl(args.operator_feedback)
    model_rows = _load_jsonl(args.models)
    prompts_rows: Optional[List[Dict[str, Any]]] = None
    if args.prompts is not None:
        prompts_rows = _load_jsonl(args.prompts)

    user_by_run = _index_latest(user_rows, "run_id")
    op_by_run = _index_latest(op_rows, "run_id")
    models_by_id = {m["model_id"]: m for m in model_rows if "model_id" in m}
    prompts_by_id: Optional[Dict[str, Dict[str, Any]]] = None
    if prompts_rows is not None:
        prompts_by_id = {p["prompt_id"]: p for p in prompts_rows if "prompt_id" in p}

    buckets = Buckets.from_runs(runs)
    # `computed_at` is derived from the SHA256 of every input file path's
    # bytes so two back-to-back invocations against identical inputs produce
    # bit-identical output. Wall-clock time still works as a tiebreaker for
    # downstream sorting but isn't read here — see the determinism contract
    # at the top of this module. Override via $GLACIER_COMPUTED_AT for tests
    # that pin a specific timestamp.
    computed_at = os.environ.get("GLACIER_COMPUTED_AT") or _derive_computed_at(
        [args.runs, args.user_feedback, args.operator_feedback, args.models]
        + ([args.prompts] if args.prompts is not None else [])
    )

    args.out.parent.mkdir(parents=True, exist_ok=True)
    scored = 0
    skipped_missing_model = 0
    missing_user = 0
    missing_operator = 0
    totals: List[float] = []
    fallback_warned: set = set()

    with args.out.open("w", encoding="utf-8") as outf:
        for run in runs:
            run_id = run.get("run_id")
            model_id = run.get("model_id")
            if not isinstance(run_id, str) or not isinstance(model_id, str):
                print(
                    f"WARN: skipping malformed run row: {run!r}",
                    file=sys.stderr,
                )
                skipped_missing_model += 1
                continue
            model = models_by_id.get(model_id)
            if model is None:
                print(
                    f"ERROR: run {run_id} -> unknown model_id={model_id!r}; skipping",
                    file=sys.stderr,
                )
                skipped_missing_model += 1
                continue
            uf = user_by_run.get(run_id)
            of = op_by_run.get(run_id)
            if uf is None:
                missing_user += 1
            if of is None:
                missing_operator += 1
            if uf is None and of is None and run_id not in fallback_warned:
                print(
                    f"WARN: run {run_id} has neither user nor operator feedback; using fallbacks",
                    file=sys.stderr,
                )
                fallback_warned.add(run_id)
            row = score_one(
                run=run,
                user_fb=uf,
                operator_fb=of,
                model=model,
                buckets=buckets,
                prompts_by_id=prompts_by_id,
                computed_at=computed_at,
            )
            outf.write(json.dumps(row) + "\n")
            totals.append(row["total_reward"])
            scored += 1

    if scored == 0:
        print(
            f"ERROR: every input run was skipped ({skipped_missing_model} due to missing models)",
            file=sys.stderr,
        )
        return 3

    avg = sum(totals) / len(totals)
    s = sorted(totals)
    mid = len(s) // 2
    median = s[mid] if len(s) % 2 == 1 else (s[mid - 1] + s[mid]) / 2.0
    print(
        f"scored {scored} runs; "
        f"avg total_reward={avg:.4f}; median={median:.4f}; "
        f"min={min(totals):.4f}; max={max(totals):.4f}; "
        f"missing user feedback: {missing_user}; "
        f"missing operator feedback: {missing_operator}; "
        f"skipped (missing model): {skipped_missing_model}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
