#!/usr/bin/env bash
#
# Local-first backup. Two layers:
#   1) SQLite hot copy via `.backup` -> state/backups/glacier_YYYYMMDD.db
#   2) Encrypted, deduped restic snapshot of artifacts/ + data/ + state/
#
# Restic is free and runs against any local target. By default we use
# $RESTIC_REPOSITORY (set in your environment), e.g.:
#     export RESTIC_REPOSITORY="$HOME/Backups/glacier-restic"
#     export RESTIC_PASSWORD_FILE="$HOME/.config/restic-glacier.pw"
#
# Off-machine targets (Backblaze B2, SFTP, etc.) plug in by changing the
# RESTIC_REPOSITORY URL — defer until you actually have a customer.
#
# Wire into launchd or cron once you trust it:
#     0 3 * * * cd /Users/Glacier/Developer/glacier && ./scripts/backup.sh >> state/backups/cron.log 2>&1

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

mkdir -p state/backups

DATE_TAG="$(date +%Y%m%d)"
SQLITE_SRC="state/glacier.db"
SQLITE_DST="state/backups/glacier_${DATE_TAG}.db"

if [[ -f "$SQLITE_SRC" ]]; then
  echo "[backup] sqlite hot-copy -> $SQLITE_DST"
  sqlite3 "$SQLITE_SRC" ".backup '$SQLITE_DST'"
  # Keep last 30; older ones can be reconstructed from restic.
  ls -1t state/backups/glacier_*.db 2>/dev/null | tail -n +31 | xargs -I {} rm -- {}
else
  echo "[backup] no sqlite yet — skipping hot-copy"
fi

if ! command -v restic >/dev/null 2>&1; then
  echo "[backup] restic not installed — skipping snapshot layer"
  echo "         brew install restic     # one-time"
  exit 0
fi

if [[ -z "${RESTIC_REPOSITORY:-}" ]]; then
  echo "[backup] RESTIC_REPOSITORY not set — skipping snapshot layer"
  echo "         export RESTIC_REPOSITORY=\"\$HOME/Backups/glacier-restic\""
  echo "         export RESTIC_PASSWORD_FILE=\"\$HOME/.config/restic-glacier.pw\""
  echo "         restic init           # one-time"
  exit 0
fi

echo "[backup] restic snapshot -> $RESTIC_REPOSITORY"
restic backup \
  --tag "rlhf" \
  --tag "$DATE_TAG" \
  --exclude '**/__pycache__' \
  --exclude '*.pyc' \
  --exclude 'rlhf/.venv' \
  --exclude 'target' \
  artifacts data state

echo "[backup] forget+prune"
restic forget --prune \
  --keep-daily 7 \
  --keep-weekly 4 \
  --keep-monthly 6

echo "[backup] done"
