-- Enforce generation / provider_request / status-event status enums and
-- terminal-state completed_at invariants (refactor plan step 7).
-- Adds generations.started_at for reaper (step 12).

ALTER TABLE generations
  ADD COLUMN IF NOT EXISTS started_at TIMESTAMPTZ;

-- Pre-migration rows stuck in running with no started_at: approximate from created_at
UPDATE generations
SET started_at = created_at
WHERE status = 'running' AND started_at IS NULL;

ALTER TABLE generations
  DROP CONSTRAINT IF EXISTS chk_generations_status;

ALTER TABLE generations
  ADD CONSTRAINT chk_generations_status
  CHECK (status IN ('queued', 'running', 'succeeded', 'failed'));

ALTER TABLE generations
  DROP CONSTRAINT IF EXISTS chk_generations_terminal_completed_at;

ALTER TABLE generations
  ADD CONSTRAINT chk_generations_terminal_completed_at
  CHECK (
    (status IN ('succeeded', 'failed')) = (completed_at IS NOT NULL)
  );

ALTER TABLE provider_requests
  DROP CONSTRAINT IF EXISTS chk_provider_requests_status;

ALTER TABLE provider_requests
  ADD CONSTRAINT chk_provider_requests_status
  CHECK (status IN ('running', 'completed', 'failed'));

ALTER TABLE provider_requests
  DROP CONSTRAINT IF EXISTS chk_provider_requests_terminal_completed_at;

ALTER TABLE provider_requests
  ADD CONSTRAINT chk_provider_requests_terminal_completed_at
  CHECK (
    (status IN ('completed', 'failed')) = (completed_at IS NOT NULL)
  );

ALTER TABLE generation_status_events
  DROP CONSTRAINT IF EXISTS chk_generation_status_events_status;

ALTER TABLE generation_status_events
  ADD CONSTRAINT chk_generation_status_events_status
  CHECK (status IN ('queued', 'running', 'succeeded', 'failed'));
