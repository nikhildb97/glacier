CREATE TABLE IF NOT EXISTS model_performance_snapshots (
  id             UUID             PRIMARY KEY DEFAULT gen_random_uuid(),
  model_id       TEXT             NOT NULL,
  provider       TEXT             NOT NULL,
  use_case       TEXT,
  avg_reward     DOUBLE PRECISION,
  avg_rlhf_score DOUBLE PRECISION,
  success_rate   DOUBLE PRECISION,
  error_rate     DOUBLE PRECISION,
  p50_latency_ms DOUBLE PRECISION,
  p95_latency_ms DOUBLE PRECISION,
  avg_cost_usd   DOUBLE PRECISION,
  sample_count   INTEGER          NOT NULL DEFAULT 0,
  window_start   TIMESTAMPTZ,
  window_end     TIMESTAMPTZ,
  created_at     TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_model_performance_snapshots_model_id
  ON model_performance_snapshots (model_id);

CREATE INDEX IF NOT EXISTS idx_model_performance_snapshots_provider
  ON model_performance_snapshots (provider);

CREATE INDEX IF NOT EXISTS idx_model_performance_snapshots_use_case
  ON model_performance_snapshots (use_case);

CREATE INDEX IF NOT EXISTS idx_model_performance_snapshots_created_at
  ON model_performance_snapshots (created_at);

CREATE INDEX IF NOT EXISTS idx_model_performance_snapshots_model_provider_use_case
  ON model_performance_snapshots (model_id, provider, use_case);
