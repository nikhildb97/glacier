CREATE TABLE IF NOT EXISTS generation_outbox (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  generation_id UUID NOT NULL REFERENCES generations(id) ON DELETE CASCADE,
  payload JSONB NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  enqueued_at TIMESTAMPTZ,
  CONSTRAINT uq_generation_outbox_generation UNIQUE (generation_id)
);

CREATE INDEX IF NOT EXISTS idx_generation_outbox_pending
  ON generation_outbox (enqueued_at)
  WHERE enqueued_at IS NULL;
