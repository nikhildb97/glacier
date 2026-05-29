SHELL := /bin/zsh

.PHONY: up down logs migrate migrate-local snapshots-local replay-local seed-history \
        rlhf-bootstrap rlhf-serve rlhf-online rlhf-eval \
        cs-pipeline cs-generate cs-label cs-export cs-sft cs-dpo cs-eval cs-pairwise \
        cli-build cli-init cli-smoke cli-worker cli-leaderboard cli-backup \
        docker-build docker-up docker-down docker-shell docker-logs docker-run-task

DATABASE_URL  ?= postgres://glacier:glacier@localhost:5432/glacier?sslmode=disable
WINDOW_HOURS  ?= 24
RLHF_PY       ?= rlhf/.venv/bin/python

# Customer-support RLHF use case (rlhf/use_cases/customer_support/).
# Shares a venv with rlhf/ by default; override CS_PY to use a separate one.
CS_DIR        ?= rlhf/use_cases/customer_support
CS_PY         ?= $(RLHF_PY)

up:
	docker compose up -d

down:
	docker compose down

logs:
	docker compose logs -f

migrate:
	docker compose --profile tools run --rm db-init

migrate-local:
	for f in db/migrations/*.sql; do \
		psql "$(DATABASE_URL)" -v ON_ERROR_STOP=1 -f "$$f"; \
	done
	psql "$(DATABASE_URL)" -v ON_ERROR_STOP=1 -f db/seeds/001_seed.sql

snapshots-local:
	psql "$(DATABASE_URL)" -v ON_ERROR_STOP=1 -v window_hours=$(WINDOW_HOURS) \
		-f db/scripts/compute_model_performance_snapshots.sql

replay-local:
	python3 db/scripts/offline_replay.py --window-hours $(WINDOW_HOURS)

N ?= 80
seed-history:
	python3 db/seeds/002_adaptive_history.py --rows $(N)

# ── RLHF reward-model pipeline (rlhf/) ───────────────────────────────────────
# One-time bootstrap: generate synthetic prefs + train the reward head.
rlhf-bootstrap:
	$(RLHF_PY) rlhf/scripts/01_generate_synthetic_prefs.py
	$(RLHF_PY) rlhf/scripts/02_train_reward_model.py

# Run the FastAPI server that router-rust calls per /route decision.
rlhf-serve:
	$(RLHF_PY) -m uvicorn rlhf.server:app --host 127.0.0.1 --port 8090

# Long-lived poller that watches routing_feedback and hot-reloads the server.
rlhf-online:
	$(RLHF_PY) rlhf/scripts/03_online_update.py

# Holdout accuracy + use-case top-1 hit rate.
rlhf-eval:
	$(RLHF_PY) rlhf/scripts/04_eval.py

# ── Customer-support pipeline (rlhf/use_cases/customer_support/) ─────────────
# End-to-end orchestration via pipeline.py + config.yaml.
cs-pipeline:
	$(CS_PY) $(CS_DIR)/pipeline.py all

cs-generate:
	$(CS_PY) $(CS_DIR)/pipeline.py generate

cs-export:
	$(CS_PY) $(CS_DIR)/pipeline.py export

cs-sft:
	$(CS_PY) $(CS_DIR)/pipeline.py sft

cs-dpo:
	$(CS_PY) $(CS_DIR)/pipeline.py dpo

cs-eval:
	$(CS_PY) $(CS_DIR)/pipeline.py eval

# Interactive Streamlit apps — launched directly (not via pipeline.py).
cs-label:
	$(CS_PY) -m streamlit run $(CS_DIR)/scripts/label.py

cs-pairwise:
	$(CS_PY) -m streamlit run $(CS_DIR)/scripts/pairwise_eval.py

# ── Rust CLI (rlhf-cli-rust/) ────────────────────────────────────────────────
# Single binary control plane: `rlhf data ingest`, `rlhf eval run`, `rlhf run list`...
RLHF_CLI ?= target/debug/rlhf

cli-build:
	cargo build -p rlhf-cli-rust

cli-init: cli-build
	$(RLHF_CLI) init

# End-to-end smoke test: builds the CLI, initializes state, runs the heuristic eval.
cli-smoke: cli-init
	$(RLHF_CLI) eval run --config configs/experiments/eval-smoke.yaml --show-report
	$(RLHF_CLI) run list --last 5
	$(RLHF_CLI) eval report --last 5
	$(RLHF_CLI) report leaderboard --last 5

# Long-lived job runner. Override LANE / PYTHON as needed.
LANE ?= default
cli-worker: cli-build
	$(RLHF_CLI) worker --lane $(LANE)

cli-leaderboard: cli-build
	$(RLHF_CLI) report leaderboard --last 20

cli-backup:
	./scripts/backup.sh

# ── Docker (Dockerfile.rlhf + docker-compose.yml) ─────────────────────────────
# Default profile = RLHF MVP (worker daemon, reward server, dashboard).
# Override with PROFILE=phase1 to bring up the Phase 1 services instead, or
# PROFILE=gen to include the Ollama generation backend alongside the MVP.
PROFILE ?=
COMPOSE = docker compose $(if $(PROFILE),--profile $(PROFILE),)

docker-build:
	$(COMPOSE) build

docker-up: docker-build
	$(COMPOSE) up -d
	@echo
	@echo "  dashboard: http://localhost:8502"
	@echo "  reward:    http://localhost:8090/health"
	@echo "  logs:      make docker-logs"

docker-logs:
	$(COMPOSE) logs -f

docker-down:
	$(COMPOSE) down

# Drop into a shell inside the RLHF image with the same env + mounts as the workers.
docker-shell:
	docker compose run --rm rlhf-worker bash

# Run a one-shot CLI task (e.g. `make docker-run-task TASK="eval run --config configs/experiments/eval-smoke.yaml"`).
TASK ?= --help
docker-run-task:
	docker compose run --rm rlhf-worker rlhf $(TASK)

# ── Glacier video-routing CLI smoke (local-first, SQLite-backed) ─────────────
# End-to-end loop: init → import-prompts → generate-mock-runs → ingest-feedback
# → score-rewards → update-routing-stats → recommend × 5 → report.
# No Postgres, no Redis, no paid APIs. See docs/GLACIER_CLI.md.
.PHONY: glacier-smoke glacier-smoke-clean test-python-rewards test-python-routing-stats

glacier-smoke:
	@./scripts/glacier_smoke.sh

glacier-smoke-clean:
	@./scripts/glacier_smoke.sh --clean

# Pure stdlib + PyYAML; runs in seconds. Prefer the project venv if present.
test-python-rewards:
	@if [ -x rlhf/.venv/bin/python ]; then \
		rlhf/.venv/bin/python -m unittest discover -s workers/python -p 'test_*.py' -v; \
	else \
		python3 -m unittest discover -s workers/python -p 'test_*.py' -v; \
	fi

# Just the v2 routing-stats aggregator tests.
test-python-routing-stats:
	@if [ -x rlhf/.venv/bin/python ]; then \
		rlhf/.venv/bin/python -m unittest workers.python.test_aggregate_routing_stats -v; \
	else \
		python3 -m unittest workers.python.test_aggregate_routing_stats -v; \
	fi

# ── Glacier demo surface (9 new targets) ─────────────────────────────────────
# Wires the existing CLI commands and tests into a polished, reproducible demo.
# See README "Glacier RLHF Routing MVP" section for the narrative.
.PHONY: setup seed validate score routing recommend report dashboard demo \
        test test-rust test-python

setup:
	@# Build the Rust CLI and ensure the Python venv has the demo deps.
	cargo build -p rlhf-cli-rust --bin glacier
	@test -d rlhf/.venv || python3 -m venv rlhf/.venv
	@rlhf/.venv/bin/pip install --quiet pyyaml streamlit pandas altair
	@echo "setup complete: target/debug/glacier built; rlhf/.venv ready"

seed:
	target/debug/glacier seed-demo-data --force

validate:
	target/debug/glacier validate --strict

score:
	target/debug/glacier score-rewards \
	  --runs              data/glacier/seed/runs.jsonl \
	  --user-feedback     data/glacier/seed/user_feedback.jsonl \
	  --operator-feedback data/glacier/seed/operator_feedback.jsonl \
	  --models            data/glacier/seed/models.jsonl \
	  --out               /tmp/glacier-v2-scores.jsonl

routing:
	target/debug/glacier update-routing-stats \
	  --runs    data/glacier/seed/runs.jsonl \
	  --rewards /tmp/glacier-v2-scores.jsonl \
	  --prompts data/glacier/seed/prompts.jsonl \
	  --models  data/glacier/seed/models.jsonl \
	  --out     /tmp/glacier-v2-stats.jsonl

recommend:
	@echo "--- premium mode ---"
	target/debug/glacier recommend \
	  --prompt "Create a cinematic product ad for a luxury watch" \
	  --cost-mode premium \
	  --stats /tmp/glacier-v2-stats.jsonl
	@echo
	@echo "--- cheapest mode ---"
	target/debug/glacier recommend \
	  --prompt "Create a low-cost TikTok ad for a new coffee brand" \
	  --cost-mode cheapest \
	  --stats /tmp/glacier-v2-stats.jsonl

report:
	target/debug/glacier report

dashboard:
	@echo "Glacier dashboard at http://localhost:8501"
	target/debug/glacier dashboard --port 8501 --no-open

demo:
	./scripts/demo.sh

test: test-rust test-python
	@echo "all tests passed"

test-rust:
	cargo test -p rlhf-cli-rust --lib glacier 2>&1 | tail -10

test-python:
	@# Reward worker tests
	rlhf/.venv/bin/python -m unittest workers.python.test_score_rewards -v 2>&1 | tail -10
	@# Routing aggregator tests
	rlhf/.venv/bin/python -m unittest workers.python.test_aggregate_routing_stats -v 2>&1 | tail -10
	@# SFT trainer stub tests (Phase 2 Step B1)
	rlhf/.venv/bin/python -m unittest workers.python.test_train_sft -v 2>&1 | tail -10
	@# DPO trainer stub tests (Phase 2 Step B2)
	rlhf/.venv/bin/python -m unittest workers.python.test_train_dpo -v 2>&1 | tail -10
	@# Eval stub tests (Phase 2 Step B3)
	rlhf/.venv/bin/python -m unittest workers.python.test_eval_models -v 2>&1 | tail -10

test-python-train-sft:
	@if [ -x rlhf/.venv/bin/python ]; then \
		rlhf/.venv/bin/python -m unittest workers.python.test_train_sft -v; \
	else \
		python3 -m unittest workers.python.test_train_sft -v; \
	fi

test-python-train-dpo:
	@if [ -x rlhf/.venv/bin/python ]; then \
		rlhf/.venv/bin/python -m unittest workers.python.test_train_dpo -v; \
	else \
		python3 -m unittest workers.python.test_train_dpo -v; \
	fi
