CREATE TABLE IF NOT EXISTS routing_feedback (
  id                  UUID             PRIMARY KEY DEFAULT gen_random_uuid(),
  request_id          TEXT             NOT NULL,
  generation_id       UUID             REFERENCES generations(id) ON DELETE SET NULL,
  rlhf_score          DOUBLE PRECISION,
  rlhf_label          TEXT,
  rlhf_comment        TEXT,
  user_satisfaction   DOUBLE PRECISION,
  query_success       BOOLEAN,
  latency_ms          DOUBLE PRECISION,
  actual_cost_usd     DOUBLE PRECISION,
  provider_error      BOOLEAN          NOT NULL DEFAULT false,
  parsed_features     JSONB            NOT NULL DEFAULT '{}',
  computed_reward     JSONB            NOT NULL DEFAULT '{}',
  created_at          TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_routing_feedback_request_id
  ON routing_feedback (request_id);

CREATE INDEX IF NOT EXISTS idx_routing_feedback_generation_id
  ON routing_feedback (generation_id);

CREATE INDEX IF NOT EXISTS idx_routing_feedback_rlhf_label
  ON routing_feedback (rlhf_label);

CREATE INDEX IF NOT EXISTS idx_routing_feedback_created_at
  ON routing_feedback (created_at);
