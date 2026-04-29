ALTER TABLE model_registry
  ADD COLUMN IF NOT EXISTS cost_baseline_seconds INT NOT NULL DEFAULT 5;

ALTER TABLE model_registry
  ADD COLUMN IF NOT EXISTS latency_scales_with_duration BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE model_registry
  DROP CONSTRAINT IF EXISTS chk_model_cost_baseline_positive;

ALTER TABLE model_registry
  ADD CONSTRAINT chk_model_cost_baseline_positive
  CHECK (cost_baseline_seconds > 0);
