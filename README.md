# glacier
A video model router

## Current services

- `apps/router-rust`: scoring/routing engine (`POST /route`)
- `apps/api-go`: generation API (`/v1/generations` endpoints)
- `db/`: Postgres migration + seed SQL

## Local infra

- Postgres and Redis are defined in `docker-compose.yml`.
