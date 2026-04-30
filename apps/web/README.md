# Glacier AI Phase 2 VC Demo UI

Glacier AI is a Vercel-hosted frontend demo that presents Glacier as the decision intelligence layer for AI video infrastructure.

The demo shows how Glacier can classify a video prompt, score available video models, recommend the best route, compare tradeoffs, and explain model selection before any generation spend happens.

## Phase 2 VC Demo

Phase 1 proved Glacier can route generation requests across multiple video models.

Phase 2 demonstrates that Glacier can choose the right model better than users can by combining:

- Mock-data-first model intelligence
- Zero generation cost in Simulation Mode
- Local recommendation scoring for cost, latency, quality, reliability, and use-case fit
- A recommendation intelligence layer that explains why one model should be used over another

This frontend does not call provider APIs, does not trigger video generation, and does not require paid API keys.

## Local Development

From `apps/web`:

```bash
npm install
npm run dev
```

The app runs at `http://localhost:3000` by default.

## Build

From `apps/web`:

```bash
npm run build
```

TypeScript validation is exposed through:

```bash
npm run lint
```

There is no test script currently configured for this frontend package.

## Vercel Deployment

Recommended Vercel settings:

- Framework preset: `Next.js`
- Root directory: `apps/web`
- Install command: `npm install`
- Build command: `npm run build`
- Output directory: use the Vercel default for Next.js
- Environment variables: none required

The mock model data is bundled from local TypeScript modules under `src/lib`, so the deployment does not need a database, backend service, provider API key, or generation worker.

## Demo Flow

1. Landing page: "Glacier is the decision engine for AI video models."
2. Ask Glacier: enter the luxury perfume ad prompt.
3. Recommendation result: show recommended model, fallback, avoid model, confidence, cost, and latency.
4. Candidate comparison: show why Glacier picked one model over the others.
5. Model Intelligence: show charts, leaderboard, routing success, and cost saved.
6. Model Battle: compare two models without generating video.
7. Close: "Today Glacier recommends the best model. Tomorrow Glacier becomes the routing API every video product uses before calling a model."

## Simulation Mode

Simulation Mode predicts the best model without generating video, so teams can compare cost, latency, and quality before spending money.

No provider APIs are called in this demo. All pages use local mock data and client-side recommendation logic.
