CREATE TABLE IF NOT EXISTS routing_events (
  id                   UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
  request_id           TEXT        UNIQUE NOT NULL,
  generation_id        UUID        REFERENCES generations(id) ON DELETE SET NULL,
  user_id              UUID        REFERENCES users(id) ON DELETE SET NULL,
  session_id           TEXT,
  prompt               TEXT        NOT NULL,
  use_case             TEXT,
  intent               TEXT,
  complexity           TEXT,
  risk_level           TEXT,
  candidate_models     JSONB       NOT NULL DEFAULT '[]',
  chosen_model         TEXT,
  chosen_provider      TEXT,
  chosen_route         TEXT,
  scoring_breakdown    JSONB       NOT NULL DEFAULT '{}',
  adaptive_metadata    JSONB       NOT NULL DEFAULT '{}',
  telemetry            JSONB       NOT NULL DEFAULT '{}',
  rlhf                 JSONB       NOT NULL DEFAULT '{}',
  reward               JSONB       NOT NULL DEFAULT '{}',
  drift                JSONB       NOT NULL DEFAULT '{}',
  operator_explanation TEXT,
  created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_routing_events_request_id
  ON routing_events (request_id);

CREATE INDEX IF NOT EXISTS idx_routing_events_generation_id
  ON routing_events (generation_id);

CREATE INDEX IF NOT EXISTS idx_routing_events_chosen_model
  ON routing_events (chosen_model);

CREATE INDEX IF NOT EXISTS idx_routing_events_chosen_provider
  ON routing_events (chosen_provider);

CREATE INDEX IF NOT EXISTS idx_routing_events_use_case
  ON routing_events (use_case);

CREATE INDEX IF NOT EXISTS idx_routing_events_created_at
  ON routing_events (created_at);
