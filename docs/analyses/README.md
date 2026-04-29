# Glacier — Codebase Analyses

A series of 15 structured analyses of the Glacier codebase, produced by running specialized code-navigator agents against the repo. Each document is self-contained and was generated against the state of the codebase as of `2026-04-28`.

The analyses move from broad system understanding to surgical implementation guidance:

| # | Analysis | Purpose |
|---|---|---|
| 01 | [System Deconstruction](./01-system-deconstruction.md) | High-level mental model: what the system does, modules, data flow, what affects implementation |
| 02 | [Test-Driven Reverse Engineering](./02-test-driven-reverse-engineering.md) | What the existing tests prove vs. what they merely suggest |
| 03 | [Minimal Execution Path](./03-minimal-execution-path.md) | Smallest call graph required for the existing tests to pass |
| 04 | [Bug Surface Identification](./04-bug-surface-identification.md) | Top failure-prone areas ranked by blast radius |
| 05 | [State Ownership Map](./05-state-ownership-map.md) | Who owns, mutates, and reads each piece of state |
| 06 | [Control Flow Extraction](./06-control-flow-extraction.md) | Main control loops with simplified pseudocode |
| 07 | [Deterministic vs Non-Deterministic Boundaries](./07-deterministic-vs-non-deterministic-boundaries.md) | What must be exact vs. what can be stubbed |
| 08 | [Implementation Priority Plan](./08-implementation-priority-plan.md) | File-by-file order to add coverage and close bug surfaces |
| 09 | [Function-Level Breakdown](./09-function-level-breakdown.md) | Per-function expected behavior and required logic |
| 10 | [Hidden Contracts Extraction](./10-hidden-contracts-extraction.md) | Implicit rules the codebase relies on |
| 11 | [Edge Case Enumeration](./11-edge-case-enumeration.md) | Exhaustive edge cases for critical paths |
| 12 | [Thin Implementation Strategy](./12-thin-implementation-strategy.md) | Smallest safe change to add test coverage and fix high-impact bugs |
| 13 | [Diff-Based Implementation Plan](./13-diff-based-implementation-plan.md) | Patch-style instructions executing the thin strategy |
| 14 | [Integration Map](./14-integration-map.md) | Runtime dependencies between services and shared infra |
| 15 | [Reviewer Simulation](./15-reviewer-simulation.md) | Strict review of the proposed diff plan |

Forward-looking companion (synthesizes all 15 analyses into actionable work):

| Doc | Purpose |
|---|---|
| [Refactor Plan (20 steps)](./refactor-plan.md) | Sequenced PR-by-PR plan to address every issue surfaced in 01–15 |

## How to use these documents

- **Onboarding** a new contributor: read 01 → 05 → 06 → 14.
- **Adding a feature**: read 09 (target functions) → 10 (hidden contracts) → 11 (edge cases) → 12 (thin strategy).
- **Fixing a bug**: read 04 (failure surfaces) → 05 (state ownership) → 13 (patch template).
- **Improving test coverage**: read 02 (current state) → 03 (existing-test reach) → 08 (priority plan).
- **Architectural decisions**: read 06, 14, 07.

## Source of truth

These documents were generated from inspection of:

- Source code in `apps/api-go/`, `apps/router-rust/`, `apps/worker-rust/`
- Schema in `db/migrations/001_init.sql`
- Seed data in `db/seeds/001_seed.sql`
- API contracts in `docs/contracts/`
- Repo-level config: `Cargo.toml`, `go.mod`, `docker-compose.yml`, `.env.example`, `Makefile`, `README.md`

When the codebase changes, these analyses become stale. Treat them as a snapshot, not a living spec. The `AGENTS.md` at the repo root is the canonical, maintained source for agent guidance.
