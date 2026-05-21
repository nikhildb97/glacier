-- Fallback cache of the rlhf-server's per-(use_case, model_id) average reward.
--
-- The router calls rlhf-server :8090 inline on every /route decision to get
-- prompt-aware predicted_reward values. This table is the degradation path
-- when that service is unreachable: the router falls back to the latest
-- average score per use case.
--
-- Populated by:
--   rlhf/scripts/02_train_reward_model.py  (warm fill after offline bootstrap)
--   rlhf/scripts/03_online_update.py       (refresh after each online step)
--
-- Read by:
--   apps/router-rust/src/main.rs           fetch_learned_reward_scores_table()
CREATE TABLE IF NOT EXISTS learned_reward_scores (
  use_case          TEXT             NOT NULL,
  model_id          TEXT             NOT NULL,
  predicted_reward  DOUBLE PRECISION NOT NULL,
  sample_count      INTEGER          NOT NULL DEFAULT 0,
  updated_at        TIMESTAMPTZ      NOT NULL DEFAULT now(),
  PRIMARY KEY (use_case, model_id)
);

CREATE INDEX IF NOT EXISTS idx_learned_reward_scores_use_case
  ON learned_reward_scores (use_case);

CREATE INDEX IF NOT EXISTS idx_learned_reward_scores_updated_at
  ON learned_reward_scores (updated_at DESC);
