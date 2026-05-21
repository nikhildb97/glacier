"""Tiny worker that always exits non-zero. Used to drive auto-retry/resume tests
without needing the full ML stack installed.

Run via the launcher just like any other worker:
    python -m rlhf.workers._fail_fixture --run-id <id> --config <yaml> --artifact-dir <dir>
"""
from __future__ import annotations

import sys

from rlhf.workers.common import WorkerArgs, worker_lifecycle


def main() -> int:
    args = WorkerArgs.parse()
    with worker_lifecycle(args, kind="_fail") as em:
        em.log("about to fail intentionally for retry tests", level="warn")
        em.metric("attempts_seen", 1.0)
        # Raise via SystemExit so the worker_lifecycle still emits a clean end event.
        sys.exit(2)


if __name__ == "__main__":
    sys.exit(main())
