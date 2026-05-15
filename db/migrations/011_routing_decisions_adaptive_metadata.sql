ALTER TABLE routing_decisions
  ADD COLUMN IF NOT EXISTS adaptive_metadata JSONB NOT NULL DEFAULT '{}';

ALTER TABLE routing_decisions
  ADD COLUMN IF NOT EXISTS reward_prediction JSONB NOT NULL DEFAULT '{}';

ALTER TABLE routing_decisions
  ADD COLUMN IF NOT EXISTS bandit_policy TEXT;

ALTER TABLE routing_decisions
  ADD COLUMN IF NOT EXISTS drift_score DOUBLE PRECISION;

ALTER TABLE routing_decisions
  ADD COLUMN IF NOT EXISTS operator_explanation TEXT;
