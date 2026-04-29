-- One feedback row per (generation_id, user_id); keep latest by created_at.

DELETE FROM generation_feedback a
USING generation_feedback b
WHERE a.generation_id = b.generation_id
  AND a.user_id = b.user_id
  AND a.created_at < b.created_at;

CREATE UNIQUE INDEX IF NOT EXISTS idx_feedback_user_generation
  ON generation_feedback (generation_id, user_id);
