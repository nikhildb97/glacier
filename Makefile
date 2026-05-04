SHELL := /bin/zsh

.PHONY: up down logs migrate migrate-local

DATABASE_URL ?= postgres://glacier:glacier@localhost:5432/glacier?sslmode=disable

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
