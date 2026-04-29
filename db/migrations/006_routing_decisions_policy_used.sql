ALTER TABLE routing_decisions
  ADD COLUMN IF NOT EXISTS policy_used TEXT;

UPDATE routing_decisions
SET policy_used = priority
WHERE policy_used IS NULL;
