SHELL := /bin/zsh

.PHONY: up down logs migrate migrate-local snapshots-local replay-local seed-history

DATABASE_URL  ?= postgres://glacier:glacier@localhost:5432/glacier?sslmode=disable
WINDOW_HOURS  ?= 24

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
