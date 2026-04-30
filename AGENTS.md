# AGENTS.md

Guidance for AI coding agents working in this repository. The current product focus is **Glacier AI - Phase 2 VC Demo UI**.

## Project focus

Glacier AI is a video model recommendation and intelligence layer. The Phase 2 demo should position Glacier as the decision engine for AI video infrastructure, not just a video generation app.

Core message:

```text
Phase 1 proved we can generate through multiple video models.
Phase 2 proves Glacier can choose the right model better than users can.
```

Build for a polished investor-facing demo first. Production completeness is secondary.

## Phase 2 UI rules

- Prioritize frontend demo quality, clarity, and visual polish.
- Use mock data first.
- Do not call real AI model APIs.
- Do not trigger video generation.
- Do not add paid APIs or require paid API keys.
- Do not add backend services unless absolutely necessary.
- Keep the app deployable on Vercel.
- Prefer static JSON, TypeScript mock modules, and client-side simulation.
- Use the existing frontend framework and styling system when present.
- Keep components reusable, typed, and clean.
- Optimize for a convincing VC demo, not exhaustive production behavior.

## Required demo pages

The Phase 2 demo must include these primary pages:

- Landing page
- Ask Glacier
- Model Intelligence
- Model Battle
- Leaderboard

Supporting views or sections may include:

- Cost-quality optimization
- Latency-quality comparison
- Model capability matrix
- Feedback-based routing story
- Simulation mode

## Product concepts to represent

Use the UI to make these concepts concrete:

- Prompt classifier: infer intent, style, constraints, duration, aspect ratio, and budget sensitivity from a prompt.
- Recommendation engine: show selected model, fallback model, confidence, weighted score, and decision reason.
- Model capability matrix: compare strengths, supported formats, latency, reliability, cost, and best use cases.
- Cost-quality optimization: show when Glacier avoids expensive models without sacrificing quality.
- Latency-quality comparison: show tradeoffs between speed and output quality.
- Feedback-based routing story: show how user feedback improves future routing decisions.
- Simulation mode: let the demo run deterministic scenarios without external services.
- No-cost model battle prediction: compare models side by side using mock predicted outcomes.

## Frontend implementation guidance

- Put the frontend in `apps/web/`.
- If `apps/web/` already contains a framework, follow its routing, component, styling, and build conventions.
- If no frontend has been scaffolded yet, prefer a Vercel-native stack such as Next.js with TypeScript and static/client-rendered mock data.
- Keep mock data in a clear location such as `apps/web/src/lib/mock/` or the framework-equivalent.
- Keep shared types near the mock data or in a small `types` module.
- Build reusable UI primitives for metrics, model cards, recommendation explanations, charts, battles, and page shells.
- Avoid coupling the demo UI to local Postgres, Redis, Go, or Rust services.
- If adding charts, use a lightweight frontend charting library that works on Vercel and does not require paid services.
- Make empty, loading, and selected states feel deliberate even when data is mocked.

## Demo data rules

- Mock data should be deterministic and believable.
- Model names, quality scores, cost estimates, latency estimates, reliability, and recommendation reasons should tell a coherent story.
- Data should support the VC narrative that Glacier makes better routing decisions than a user manually picking a familiar model.
- Do not imply that mocked metrics are live production benchmarks unless the UI clearly labels them as simulated or demo data.
- No secrets, tokens, provider credentials, or paid API keys should be required.

## Validation

For frontend work, validate at minimum:

- The app runs locally.
- The app builds successfully for Vercel.
- No paid API keys are required.
- The required demo pages are reachable.
- Mock recommendation and model battle flows work without backend services.

Use the package manager and scripts already present in `apps/web/`. If creating the frontend from scratch, add standard scripts such as `dev`, `build`, `lint`, and any framework-required config.

## Existing backend context

Phase 1 backend services still live in this repo:

- `apps/api-go/` - Go 1.22 generation API using chi, pgx, and go-redis.
- `apps/router-rust/` - Rust Axum model routing service using sqlx.
- `apps/worker-rust/` - Rust Axum queue worker using sqlx and Redis.
- `db/migrations/` - Postgres schema migrations.
- `db/seeds/` - seed data for the Phase 1 backend.
- `docs/contracts/` - API contracts for the router and generation APIs.

The Phase 1 flow is:

```text
client -> api-go (:8080) -> router-rust (:8081) -> Postgres
                       \-> Redis -> worker-rust (:8082) -> Postgres
```

Do not make backend changes for Phase 2 demo work unless the user explicitly asks or the frontend cannot meet the demo goal without them.

## Backend conventions

When backend changes are required:

- Keep `docs/contracts/*.md` in sync with public request/response fields.
- Preserve snake_case JSON wire format.
- Preserve UUID usage for IDs.
- Preserve generation idempotency behavior.
- Preserve valid status transitions and `generation_status_events`.
- Use `gofmt` for Go changes.
- Use `cargo fmt` for Rust changes.
- Do not edit existing applied migrations in place; add a new numbered migration.
- Do not commit real secrets; `.env` is gitignored and `.env.example` is tracked.

## Run commands

Backend local commands:

```bash
cd apps/router-rust && cargo run
cd apps/api-go && go run ./cmd/api
cd apps/worker-rust && cargo run
```

Backend validation commands:

```bash
cd apps/api-go && go test ./...
cargo test --workspace
```

Frontend commands depend on the framework in `apps/web/`. Prefer:

```bash
cd apps/web && npm run dev
cd apps/web && npm run build
```

Adjust for the package manager already used by the frontend if different.

## Things to avoid

- Do not turn the VC demo into a production backend project.
- Do not introduce real video generation calls.
- Do not introduce paid services or paid model-provider dependencies.
- Do not require Postgres, Redis, or local backend processes for the default demo path.
- Do not make unrelated backend refactors while building the UI.
- Do not present mock data as live provider data.
