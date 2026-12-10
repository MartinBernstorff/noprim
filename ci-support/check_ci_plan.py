"""Fails when the CI execution plan and moon's task graph disagree.

`moon ci --plan` runs only the targets the plan lists, so a task added to a moon.yml
without a plan entry would silently never run in CI. The plan lists literal targets,
not globs, so that this check can compare them as strings.
"""

import json
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path
from typing import NewType

PLAN = Path(".github/ci-plan.json")
WORKFLOW = Path(".github/workflows/ci.yml")

Target = NewType("Target", str)
ShardCount = NewType("ShardCount", int)


def ci_targets() -> set[Target]:
    raw = subprocess.run(
        ["moon", "query", "tasks"], capture_output=True, check=True, text=True
    ).stdout
    projects = json.loads(raw)["tasks"].values()
    return {
        Target(task["target"])
        for tasks in projects
        for task in tasks.values()
        if task["options"]["runInCI"] is not False
    }


def matrix_shards() -> ShardCount:
    found = re.search(r"^\s*shard: \[([^\]]*)\]", WORKFLOW.read_text(), re.MULTILINE)
    if found is None:
        sys.exit(f"{WORKFLOW}: no `shard: [...]` matrix to compare the plan against")
    return ShardCount(len(found.group(1).split(",")))


def main() -> None:
    plan = json.loads(PLAN.read_text())
    jobs: list[list[Target]] = plan["targets"]["jobs"]
    planned = Counter(target for job in jobs for target in job)
    expected = ci_targets()

    problems = [
        *(f"missing from every job: {t}" for t in sorted(expected - planned.keys())),
        *(f"not a CI task: {t}" for t in sorted(planned.keys() - expected)),
        *(f"listed in {n} jobs: {t}" for t, n in sorted(planned.items()) if n > 1),
        *(f"job {i} is empty" for i, job in enumerate(jobs) if not job),
    ]
    job_total = plan["pipeline"]["jobTotal"]
    if not job_total == len(jobs) == matrix_shards():
        problems.append(
            f"jobTotal ({job_total}), partitions ({len(jobs)}) and the {WORKFLOW} "
            f"shard matrix ({matrix_shards()}) must agree"
        )

    if problems:
        listing = "\n".join(f"  {p}" for p in problems)
        sys.exit(f"{PLAN} is out of sync with the moon task graph:\n{listing}")


if __name__ == "__main__":
    main()
