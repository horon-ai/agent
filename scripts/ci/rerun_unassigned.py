#!/usr/bin/env python3
"""Run a job again that GitHub cancelled because no hosted runner took it.

GitHub gives up on a queued job after 15 minutes. When it is short of runners,
which lasts for hours for macOS arm64, a run then ends red although nothing
failed, and stays so until somebody runs the job again. This does, until a
runner takes the job:

    scripts/ci/rerun_unassigned.py <run-id> [--repo OWNER/NAME]

It leaves alone what failed, what a person or a newer push cancelled, and a run
that is not the newest of its branch: running that one again would cancel the
newer one. A newer run whose jobs were all skipped replaces nothing.

Needs the `gh` CLI with write access to Actions.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import time

# With the 15 minutes GitHub waits each time, about four hours.
TRIES = 16
POLL_SECONDS = 60
REASON = "was not acquired by Runner"


def gh(*args: str) -> str:
    return subprocess.run(["gh", "api", *args], check=True, text=True, stdout=subprocess.PIPE).stdout


class Run:
    def __init__(self, repo: str, run_id: str) -> None:
        self.repo = repo
        self.id = run_id

    def get(self, path: str) -> dict:
        return json.loads(gh(f"repos/{self.repo}/{path}"))

    def state(self) -> dict:
        return self.get(f"actions/runs/{self.id}")

    def is_newest(self, state: dict) -> bool:
        query = f"branch={state['head_branch']}&event={state['event']}&per_page=30"
        runs = self.get(f"actions/workflows/{state['workflow_id']}/runs?{query}")["workflow_runs"]
        newest = next((run for run in runs if run.get("conclusion") != "skipped"), None)
        return newest is not None and newest["id"] == state["id"]

    def unassigned_job(self) -> dict | None:
        """The first job that ended because no runner took it."""
        jobs = self.get(f"actions/runs/{self.id}/jobs?filter=latest&per_page=100")["jobs"]
        for job in jobs:
            if job["conclusion"] == "cancelled" and not job["runner_name"]:
                notes = self.get(f"check-runs/{job['id']}/annotations")
                if any(REASON in note["message"] for note in notes):
                    return job
        return None

    def run_again(self, job: dict, attempt: int) -> None:
        """Run `job` and what depends on it again, and wait for the outcome."""
        gh("--method", "POST", f"repos/{self.repo}/actions/jobs/{job['id']}/rerun")
        while True:
            time.sleep(POLL_SECONDS)
            state = self.state()
            if state["run_attempt"] > attempt and state["status"] == "completed":
                return


def rerun_unassigned(run: Run) -> str:
    """Run every unassigned job again until it got a runner; say how it ended."""
    for _ in range(TRIES):
        job = run.unassigned_job()
        if job is None:
            return "every job got a runner"
        state = run.state()
        if not run.is_newest(state):
            return "a newer run replaced this one"
        print(f"no runner took {job['name']}, running it again", flush=True)
        run.run_again(job, state["run_attempt"])
    return f"gave up after {TRIES} tries"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("run_id")
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", "horon-ai/agent"))
    args = parser.parse_args()
    print(rerun_unassigned(Run(args.repo, args.run_id)))


if __name__ == "__main__":
    main()
