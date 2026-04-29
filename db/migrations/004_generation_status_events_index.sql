CREATE INDEX IF NOT EXISTS idx_generation_status_events_gen_created_id
  ON generation_status_events (generation_id, created_at ASC, id ASC);
