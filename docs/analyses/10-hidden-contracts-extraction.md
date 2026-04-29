# 10 — Hidden Contracts Extraction

Implicit rules the codebase relies on, **not** documented in `AGENTS.md` or `docs/contracts/*.md`. Breaking any of these silently changes system behavior with no test signal.

## 1. Wire format & naming

| Contract | Where enforced | What breaks if violated |
|---|---|---|
| All JSON keys are snake_case | Go struct tags, Rust serde rename rules, SQL columns | api-go ↔ router-rust ↔ worker-rust deserialization breaks; SQL columns mismatch struct field names |
| UUIDs serialized as strings (RFC 4122 lowercase canonical) | `Uuid::new_v4().to_string()`, Go `uuid.UUID.String()` | Cross-service UUID parse fails |
| Timestamps as RFC3339 strings | `chrono` Default Display, Go `time.RFC3339` | DB writes succeed (TIMESTAMPTZ accepts most), but JSON consumers may break |
| `output_type = 'video'` is a string filter on `model_registry`, not a constraint | `apps/router-rust/src/main.rs:312-336` | Adding `'video-hd'` etc. without filter update breaks routing silently |
| Status set: `{queued, running, succeeded, failed}` exactly | App-side allowlist + worker/api-go writes | New status (e.g., `cancelled`) breaks list endpoints and timeline assumptions |

## 2. Idempotency contract

| Contract | Where | Break consequence |
|---|---|---|
| `(user_id, idempotency_key)` is the dedup key, not just `idempotency_key` | DB unique index `idx_generations_user_idem` | Multi-tenant idempotency leaks across tenants if removed |
| `user_id = DEMO_USER_ID` at runtime; idempotency keys are effectively per-(demo_user) globally | api-go config | Changing `DEMO_USER_ID` makes prior keys non-colliding silently |
| Empty-string idempotency_key acts as a global single-flight lock | Validator allows `""`, unique index treats `""` as a real value | Multiple "no key" requests collapse to one record; surprises users |
| 200 (not 201) on idempotency hit | api-go pre-lookup + post-conflict re-fetch | Clients distinguishing create vs lookup by status code break |
| `routing_decisions` row from a *losing* idempotency-conflict tx is discarded | Tx rollback semantics | Client that re-POSTs and expects fresh `reason` may get the original |
| Router is called even on idempotency race (both racers call it) | api-go ordering | Wasted compute; not visible to client |

## 3. Status events contract

| Contract | Where | Break consequence |
|---|---|---|
| Every `generations.status` change must INSERT into `generation_status_events` | App convention only — no DB trigger | Direct UPDATEs to `generations.status` (e.g., via psql) silently break the timeline endpoint |
| Status events are ordered by `created_at ASC`; ties not broken by `id` | api-go `getGenerationStatusHistory` ORDER BY | Microsecond-tie events appear in non-deterministic order |
| `message` field is human-readable but not localized; specific strings are spread across 6 call sites | api-go + worker-rust string literals | UI matching on message text desyncs across services |
| Retry sequences produce duplicate `running` and `queued` events | Worker `handle_generation_failure` | Consumers that group by `(generation_id, status)` instead of by id will misread |

## 4. Routing & policy contract

| Contract | Where | Break consequence |
|---|---|---|
| Unknown priority falls back to `'balanced'` silently | `load_policy` retry | Caller has no signal; debugging routing decisions becomes hard |
| `effective_reliability_floor = max(env_floor, policy.reliability_floor)` | `apps/router-rust/src/main.rs:230` | Operators changing env can over-tighten without realizing |
| `apply_hard_filters` boundary inclusivity: `>=` for reliability, `<=` for duration, `<=` for budget | `apps/router-rust/src/main.rs:347-356` | Off-by-one inversions silently flip eligibility |
| `cost = ceil(avg_cost_cents * duration_seconds / 5.0)` — 5s is the canonical baseline | `estimate_cost_cents` | If models are seeded with non-5s baselines, costs are wrong by a constant factor |
| `latency` does not scale with `duration_seconds` | `score_models` reads raw `avg_latency_seconds` | Latency-weighted policies under-rank fast models on long generations |
| Single-eligible-model produces `cost = latency = 1.0` artificially | `normalize_lower_is_better` early return | Score breakdown numbers are non-comparable across requests |
| Tie-break order: score → reliability → cost → latency → slug | `compare_scored_models` | Reordering rungs changes which model is "selected" deterministically |
| `use_case_match = 1.0` if intent in `best_for`, else `0.3` (never 0.0) | `score_models` inline | The `0.3` floor means non-matching models are never zeroed; affects sorting |
| Weights summing to 1.0 enforced by DB CHECK on `routing_policies` | `db/migrations/001_init.sql` | App passes weights through; if a non-policy code path constructs `Weights` it must respect the invariant |
| `input_type` is hardcoded to `"text"` in api-go's router call | `callRouter` line ~538 | Image input would silently mis-route as text |

## 5. Queue & worker contract

| Contract | Where | Break consequence |
|---|---|---|
| Queue name: `generation_jobs` (env `GENERATION_QUEUE_NAME`) shared by api-go and worker | Both services read same env | Misconfigured env splits queue; jobs stranded |
| Payload is JSON-encoded `JobPayload` struct | api-go `JobPayload` struct ↔ worker `JobPayload` struct | Schema drift between producer and consumer is silent (no validation on the wire) |
| Retries reuse the *original* payload (preserves `created_at`) | `handle_generation_failure` | Re-routing on retry is impossible without payload regeneration |
| BRPOP timeout is 2s; outer loop sleeps `WORKER_POLL_INTERVAL_MS` only on error | `run_worker` | Increasing poll interval slows error recovery, not steady-state throughput |
| Mock provider triggers failure on prompt containing "fail" (case-insensitive) | `should_force_failure` | Real prompts with "fail" substring (e.g., "failsafe") trigger forced failure |
| Provider derived from slug: `slug.split('_').next()` | `derive_provider` | Slugs without `_` (e.g., `kling-1.5`) produce the whole slug as "provider" |
| Worker has no graceful shutdown | `main()` `tokio::select!` | SIGINT mid-tx leaves provider_requests orphaned |
| `provider_requests` lifecycle: INSERT then UPDATE in *separate* statements | `run_mock_provider` | Crash between INSERT and UPDATE leaves "running" rows forever |

## 6. Database contract

| Contract | Where | Break consequence |
|---|---|---|
| All migrations are append-only | Convention, no enforcement | Editing `001_init.sql` post-apply silently desyncs deployed envs |
| `pgcrypto` extension is required for `gen_random_uuid()` | `001_init.sql` first line | Migrations to a fresh DB without `pgcrypto` enabled fail |
| Foreign keys use `ON DELETE CASCADE` from generations to events/decisions/feedback | `001_init.sql` | Deleting a generation removes its history; intentional but irreversible |
| `model_registry`, `routing_policies`, `users`, `projects` are seed-only at runtime | No code writes | Adding runtime writes breaks the read-mostly assumption |
| `credit_transactions` table exists but is unused | Schema only | Adding writes requires touching api-go cost-deduction paths |
| Connection pool: max 10 (sqlx + pgxpool) | Configured in code | 3 services × 10 = 30 baseline conns; small Postgres can starve |
| `routing_decisions.candidates`, `weights` are JSONB | `001_init.sql` | Schema-less; consumers must validate shape themselves |

## 7. Cross-service request shape

| Contract | Where | Break consequence |
|---|---|---|
| `createGenerationRequest` (api-go) ↔ `routerRequest` (api-go DTO) ↔ `RouteRequest` (router-rust) must mirror each other | 3 separate struct definitions | Field rename requires 3-place change + contract doc update |
| `routerResponse.selected_model.model_id` must be a valid UUID in `model_registry` | api-go validates UUID, doesn't validate existence | Router misconfiguration writes a model_id the worker can't read |
| `selected_model_id` and `fallback_model_id` are stored in `generations` | DB schema | Foreign keys to `model_registry`; deleting a model breaks generations |

## 8. Error response contract

| Contract | Where | Break consequence |
|---|---|---|
| api-go errors: `{"error": "..."}` JSON, status 4xx/5xx | `writeErr` helper | Clients parsing error format break |
| router-rust errors: `(StatusCode, Json<...>)` tuple | `AppError::IntoResponse` | Same |
| 400 vs 422 distinction: 400 for malformed/invalid input, 422 for "no eligible models" | Specific to router | Client retry logic conditioned on 422 vs 400 |
| Router 502 (api-go side) wraps router 5xx, but passes through 400/422 | `callRouter` | Confusing failure modes if remapped |
| Project-not-found returns 400 (not 404) | `ensureProjectOwnership` mapping | Distinct from "user not authorized" |

## 9. Configuration & env

| Contract | Where | Break consequence |
|---|---|---|
| `.env.example` is loaded as a fallback by all 3 services | Until Phase 2.4 fix | Production env values may leak from `.env.example` if not overridden |
| `DEMO_USER_ID` must match the seeded user UUID | api-go fallback when no auth header | Generation lookups by user_id mismatch and return empty |
| `DATABASE_URL`, `REDIS_ADDR`, `ROUTER_URL` are required (no sensible defaults) | All 3 services | Startup error if missing |
| Ports default: api=8080, router=8081, worker=8082 | All 3 services | Conflict with anything else on those ports |
| `WORKER_MAX_RETRIES = 2` allows 3 total attempts | Default | Operators changing this affect retry-count state machine semantics |

## 10. Internal helper contracts

| Contract | Where | Break consequence |
|---|---|---|
| `nullableString("")` returns `nil` (not empty string) | api-go helper | Empty strings written as SQL NULL; queries comparing `WHERE col = ''` find nothing |
| `nullableInt(nil)` returns `nil`; `nullableInt(&n)` returns `n` | api-go helper | Same |
| `decodeJSON` enforces `DisallowUnknownFields` | api-go helper | Adding a field to client payload before server is rejected — strict mode |
| `decodeJSON` rejects multiple JSON values | api-go helper | Streaming JSON or whitespace-separated documents are rejected |

## 11. Operational invariants (not enforced anywhere)

These are conventions held by the team but have **no automated check**:

| Invariant | Consequence if broken |
|---|---|
| One `routing_decisions` row per `generations` row | Reads with LEFT JOIN tolerate missing; UI may break |
| Status events form a valid state-machine path | Direct DB writes can produce illegal sequences |
| `selected_model.model_slug` matches a row in `model_registry` | Worker provider derivation works on whatever string is passed |
| `feedback.score_overall` is required by app, but DB allows NULL | App and DB diverge on requiredness |
| `provider_requests.completed_at IS NOT NULL` when status in {completed, failed} | App-implemented, not enforced |
| `generations.completed_at IS NOT NULL` when status in {succeeded, failed} | Same |
| Latency in `generations.latency_ms` ≈ wall-clock time between started_at and completed_at | Worker computes; never validated |

## How to use this document

When changing any of the above, update both the code and the corresponding doc / migration. The hidden contracts are the *real* test surface — most production bugs come from accidentally breaking these without realizing.

Worth promoting to a future migration / DB constraint:
- `generations.status` CHECK constraint listing the 4 valid values.
- `provider_requests` CHECK that `status='running'` ⇒ `completed_at IS NULL`; `status IN ('completed','failed')` ⇒ `completed_at IS NOT NULL`.
- `(generation_id, user_id)` unique on `generation_feedback` (if dedup is desired).
- `generations.completed_at IS NOT NULL` when `status IN ('succeeded','failed')`.
- A persistent log/event when policy fallback fires (so it's visible in production).
