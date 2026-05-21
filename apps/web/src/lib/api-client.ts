/**
 * Thin client wrapper around the Phase 1 backend's adaptive-routing endpoints.
 *
 * We proxy through Next.js API routes (under /api/glacier/*) so the browser
 * stays same-origin and we don't need to add CORS to api-go for the demo.
 * Set `API_BASE` in apps/web/.env.local to point at the backend (defaults to
 * http://localhost:8080).
 */

export type RecommendRequest = {
  prompt: string;
  use_case: string;
  duration_seconds: number;
  aspect_ratio: string;
  input_type: string;
  budget_limit_cents?: number;
  priority?: string;
};

export type CandidateScore = {
  model_id?: string;
  model_slug?: string;
  model_name?: string;
  provider?: string;
  predicted_reward?: number;
  uncertainty?: number;
  base_router_score?: number;
  route_class?: string;
};

export type RecommendResponse = {
  request_id: string;
  chosen_model: string;
  provider: string;
  route_type: string;
  fallback_model?: string | null;
  candidate_scores: CandidateScore[];
  estimated_cost_cents: number;
  estimated_latency_seconds: number;
  reason: string;
  policy_used: string;
  adaptive_metadata?: unknown;
  operator_explanation?: unknown;
};

export type FeedbackRequest = {
  request_id: string;
  rlhf_score?: number;
  rlhf_label?: string;
  rlhf_comment?: string;
  latency_ms?: number;
  actual_cost_usd?: number;
  provider_error?: boolean;
};

export type FeedbackResponse = {
  feedback_id: string;
  request_id: string;
  computed_reward: {
    total_reward: number;
    rlhf_component: number;
    latency_component: number;
    cost_component: number;
  };
};

async function postJSON<T>(path: string, body: unknown): Promise<T> {
  const res = await fetch(path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!res.ok) {
    const text = await res.text().catch(() => res.statusText);
    throw new Error(`${path} → ${res.status}: ${text}`);
  }
  return res.json() as Promise<T>;
}

export function recommend(body: RecommendRequest): Promise<RecommendResponse> {
  return postJSON<RecommendResponse>("/api/glacier/recommend", body);
}

export function submitFeedback(body: FeedbackRequest): Promise<FeedbackResponse> {
  return postJSON<FeedbackResponse>("/api/glacier/feedback", body);
}
