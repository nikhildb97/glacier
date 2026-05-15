-- compute_model_performance_snapshots.sql
--
-- Inserts one row per (model_id, provider, use_case) group into
-- model_performance_snapshots, computed over a rolling time window of
-- routing_events joined to routing_feedback.
--
-- Run locally:
--   psql "$DATABASE_URL" -f db/scripts/compute_model_performance_snapshots.sql
--   psql "$DATABASE_URL" -v window_hours=48 -f db/scripts/compute_model_performance_snapshots.sql
-- Or via Makefile:
--   make snapshots-local
--   make snapshots-local WINDOW_HOURS=48
--
-- Each run appends a new snapshot row; rows are not deduplicated because
-- successive snapshots over the same window are intentionally distinct
-- (they reflect data as it existed at different points in time).
--
-- Metric sources (preference order when multiple sources exist):
--   success_rate   routing_feedback.query_success  > telemetry.final_status = 'succeeded'
--   error_rate     routing_feedback.provider_error  > telemetry.provider_error
--   latency_ms     routing_feedback.latency_ms      > telemetry.latency_ms
--   avg_reward     routing_feedback.computed_reward.total
--   avg_rlhf_score routing_feedback.rlhf_score
--   avg_cost_usd   routing_feedback.actual_cost_usd
-- NULL values for any metric mean the signal was absent for all rows in the group.

\if :{?window_hours}
\else
\set window_hours 24
\endif

\echo 'window: last :window_hours hours'

WITH params AS (
    SELECT
        now() - (:window_hours * interval '1 hour')  AS window_start,
        now()                                          AS window_end
),

base AS (
    SELECT
        re.chosen_model    AS model_id,
        re.chosen_provider AS provider,
        re.use_case,

        -- reward from RLHF feedback pipeline
        (rf.computed_reward ->> 'total_reward')::double precision                   AS reward,

        -- RLHF score (0–1 normalized, from routing_feedback)
        rf.rlhf_score,

        -- success: explicit feedback first, then worker telemetry
        COALESCE(
            rf.query_success::int::double precision,
            CASE
                WHEN re.telemetry ->> 'final_status' = 'succeeded'              THEN 1.0
                WHEN re.telemetry ->> 'final_status' IN ('failed', 'retrying')  THEN 0.0
            END
        ) AS is_success,

        -- error: explicit feedback first, then worker telemetry
        -- telemetry stores provider_error as a JSON boolean; ->> returns 'true'/'false'
        COALESCE(
            rf.provider_error::int::double precision,
            (re.telemetry ->> 'provider_error')::boolean::int::double precision
        ) AS is_error,

        -- latency: feedback-reported (end-to-end) preferred over worker-measured
        COALESCE(
            rf.latency_ms,
            (re.telemetry ->> 'latency_ms')::double precision
        ) AS latency_ms,

        rf.actual_cost_usd

    FROM  routing_events   re
    LEFT JOIN routing_feedback rf ON rf.request_id = re.request_id
    WHERE re.created_at >= (SELECT window_start FROM params)
      AND re.created_at <  (SELECT window_end   FROM params)
      AND re.chosen_model    IS NOT NULL
      AND re.chosen_provider IS NOT NULL
)

INSERT INTO model_performance_snapshots (
    model_id,       provider,         use_case,
    avg_reward,     avg_rlhf_score,
    success_rate,   error_rate,
    p50_latency_ms, p95_latency_ms,
    avg_cost_usd,   sample_count,
    window_start,   window_end
)
SELECT
    model_id,
    provider,
    use_case,
    AVG(reward)                                                  AS avg_reward,
    AVG(rlhf_score)                                              AS avg_rlhf_score,
    AVG(is_success)                                              AS success_rate,
    AVG(is_error)                                                AS error_rate,
    PERCENTILE_CONT(0.5)  WITHIN GROUP (ORDER BY latency_ms)    AS p50_latency_ms,
    PERCENTILE_CONT(0.95) WITHIN GROUP (ORDER BY latency_ms)    AS p95_latency_ms,
    AVG(actual_cost_usd)                                         AS avg_cost_usd,
    COUNT(*)                                                     AS sample_count,
    (SELECT window_start FROM params),
    (SELECT window_end   FROM params)
FROM  base
GROUP BY model_id, provider, use_case;

\echo 'Done. Rows inserted shown above as INSERT count.'
