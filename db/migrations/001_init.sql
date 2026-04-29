CREATE EXTENSION IF NOT EXISTS pgcrypto;

CREATE TABLE IF NOT EXISTS users (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  email TEXT UNIQUE NOT NULL,
  name TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS projects (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id UUID NOT NULL REFERENCES users(id),
  name TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS model_registry (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  provider TEXT NOT NULL,
  model_name TEXT NOT NULL,
  model_slug TEXT UNIQUE NOT NULL,
  input_types TEXT[] NOT NULL DEFAULT ARRAY['text']::TEXT[],
  output_type TEXT NOT NULL DEFAULT 'video',
  best_for TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[],
  aspect_ratios TEXT[] NOT NULL DEFAULT ARRAY['16:9','9:16','1:1']::TEXT[],
  max_duration_seconds INT NOT NULL DEFAULT 5,
  avg_latency_seconds INT NOT NULL,
  avg_cost_cents INT NOT NULL,
  quality_score DOUBLE PRECISION NOT NULL,
  reliability_score DOUBLE PRECISION NOT NULL,
  is_active BOOLEAN NOT NULL DEFAULT true,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT model_registry_quality_range CHECK (quality_score >= 0 AND quality_score <= 10),
  CONSTRAINT model_registry_reliability_range CHECK (reliability_score >= 0 AND reliability_score <= 1),
  CONSTRAINT model_registry_cost_nonnegative CHECK (avg_cost_cents >= 0),
  CONSTRAINT model_registry_latency_nonnegative CHECK (avg_latency_seconds >= 0)
);

CREATE TABLE IF NOT EXISTS routing_policies (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  priority TEXT UNIQUE NOT NULL,
  quality_weight DOUBLE PRECISION NOT NULL,
  cost_weight DOUBLE PRECISION NOT NULL,
  latency_weight DOUBLE PRECISION NOT NULL,
  use_case_weight DOUBLE PRECISION NOT NULL,
  reliability_weight DOUBLE PRECISION NOT NULL,
  reliability_floor DOUBLE PRECISION NOT NULL DEFAULT 0.75,
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT routing_policies_weight_sum CHECK (
    ABS((quality_weight + cost_weight + latency_weight + use_case_weight + reliability_weight) - 1.0) < 0.0001
  )
);

CREATE TABLE IF NOT EXISTS generations (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id UUID NOT NULL REFERENCES users(id),
  project_id UUID REFERENCES projects(id),
  prompt TEXT NOT NULL,
  intent TEXT NOT NULL,
  priority TEXT NOT NULL,
  duration_seconds INT NOT NULL,
  aspect_ratio TEXT NOT NULL,
  budget_limit_cents INT,
  selected_model_id UUID REFERENCES model_registry(id),
  fallback_model_id UUID REFERENCES model_registry(id),
  status TEXT NOT NULL,
  estimated_cost_cents INT,
  actual_cost_cents INT,
  estimated_latency_seconds INT,
  latency_ms INT,
  output_url TEXT,
  error_message TEXT,
  retry_count INT NOT NULL DEFAULT 0,
  idempotency_key TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  completed_at TIMESTAMPTZ,
  CONSTRAINT generations_duration_positive CHECK (duration_seconds > 0),
  CONSTRAINT generations_budget_nonnegative CHECK (budget_limit_cents IS NULL OR budget_limit_cents >= 0),
  CONSTRAINT generations_retry_nonnegative CHECK (retry_count >= 0)
);

CREATE UNIQUE INDEX IF NOT EXISTS generations_user_idempotency_idx
  ON generations(user_id, idempotency_key)
  WHERE idempotency_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS generation_status_events (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  generation_id UUID NOT NULL REFERENCES generations(id) ON DELETE CASCADE,
  status TEXT NOT NULL,
  message TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS generation_feedback (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  generation_id UUID NOT NULL REFERENCES generations(id) ON DELETE CASCADE,
  user_id UUID NOT NULL REFERENCES users(id),
  visual_quality_score INT NOT NULL,
  prompt_following_score INT NOT NULL,
  motion_score INT NOT NULL,
  usefulness_score INT NOT NULL,
  would_use_again BOOLEAN NOT NULL,
  text_feedback TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT feedback_visual_range CHECK (visual_quality_score BETWEEN 1 AND 5),
  CONSTRAINT feedback_prompt_range CHECK (prompt_following_score BETWEEN 1 AND 5),
  CONSTRAINT feedback_motion_range CHECK (motion_score BETWEEN 1 AND 5),
  CONSTRAINT feedback_useful_range CHECK (usefulness_score BETWEEN 1 AND 5)
);

CREATE TABLE IF NOT EXISTS provider_requests (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  generation_id UUID NOT NULL REFERENCES generations(id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  provider_job_id TEXT,
  request_payload JSONB,
  response_payload JSONB,
  status TEXT NOT NULL,
  error_message TEXT,
  started_at TIMESTAMPTZ,
  completed_at TIMESTAMPTZ,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS routing_decisions (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  generation_id UUID REFERENCES generations(id) ON DELETE CASCADE,
  user_id UUID NOT NULL REFERENCES users(id),
  prompt TEXT NOT NULL,
  intent TEXT NOT NULL,
  priority TEXT NOT NULL,
  duration_seconds INT NOT NULL,
  aspect_ratio TEXT NOT NULL,
  budget_limit_cents INT,
  selected_model_id UUID REFERENCES model_registry(id),
  fallback_model_id UUID REFERENCES model_registry(id),
  decision_version TEXT NOT NULL,
  reason TEXT NOT NULL,
  estimated_cost_cents INT NOT NULL,
  estimated_latency_seconds INT NOT NULL,
  candidates JSONB NOT NULL,
  weights JSONB NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS credit_transactions (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  user_id UUID NOT NULL REFERENCES users(id),
  generation_id UUID REFERENCES generations(id),
  type TEXT NOT NULL,
  amount_cents INT NOT NULL,
  description TEXT,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS generations_user_idx ON generations(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS generations_status_idx ON generations(status);
CREATE INDEX IF NOT EXISTS feedback_generation_idx ON generation_feedback(generation_id);
CREATE INDEX IF NOT EXISTS routing_decisions_generation_idx ON routing_decisions(generation_id);
