"""Contract tests for scripts/ci/rerun_unassigned.py against a scripted GitHub."""

import json
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import rerun_unassigned as subject  # noqa: E402

NO_RUNNER = "The job was not acquired by Runner of type hosted even after multiple attempts"
SUPERSEDED = "Canceling since a higher priority waiting request for ci-CI-refs/pull/7/merge exists"


class GitHub:
    """One run whose attempts are scripted: the jobs of each, in order."""

    def __init__(
        self, attempts: list[list[tuple[str, str, str]]], newest: int = 7, skipped_after: int | None = None
    ) -> None:
        self.attempts = attempts
        self.attempt = 1
        self.newest = newest
        self.skipped_after = skipped_after
        self.reran: list[int] = []

    def api(self, *args: str) -> str:
        path = args[-1].split("/", 3)[-1]
        jobs = self.attempts[self.attempt - 1]
        if args[0] == "--method":
            self.reran.append(int(path.split("/")[2]))
            self.attempt += 1
            return ""
        if path == "actions/runs/7":
            return json.dumps(
                {
                    "id": 7,
                    "run_attempt": self.attempt,
                    "status": "completed",
                    "head_branch": "dev",
                    "event": "push",
                    "workflow_id": 3,
                }
            )
        if path.startswith("actions/workflows/3/runs?branch=dev&event=push"):
            runs = [{"id": self.newest, "conclusion": "cancelled"}]
            if self.skipped_after is not None:
                runs.insert(0, {"id": self.skipped_after, "conclusion": "skipped"})
            return json.dumps({"workflow_runs": runs})
        if path.startswith("actions/runs/7/jobs"):
            return json.dumps(
                {
                    "jobs": [
                        {"id": index, "name": f"job {index}", "conclusion": conclusion, "runner_name": runner}
                        for index, (conclusion, runner, _) in enumerate(jobs)
                    ]
                }
            )
        if path.startswith("check-runs/"):
            return json.dumps([{"message": jobs[int(path.split("/")[1])][2]}])
        raise AssertionError(f"unexpected request: {args}")


def rerun(github: GitHub) -> str:
    with mock.patch.object(subject, "gh", github.api), mock.patch.object(subject.time, "sleep"):
        return subject.rerun_unassigned(subject.Run("horon-ai/agent", "7"))


class RerunUnassigned(unittest.TestCase):
    def test_a_job_is_run_again_until_a_runner_takes_it(self):
        waiting = [("success", "one", ""), ("cancelled", "", NO_RUNNER)]
        github = GitHub([waiting, waiting, [("success", "one", ""), ("failure", "two", "")]])
        self.assertEqual(rerun(github), "every job got a runner")
        self.assertEqual(github.reran, [1, 1])

    def test_what_failed_or_was_cancelled_for_another_reason_is_left_alone(self):
        github = GitHub([[("failure", "one", ""), ("cancelled", "", SUPERSEDED), ("cancelled", "two", "")]])
        rerun(github)
        self.assertEqual(github.reran, [])

    def test_a_run_that_a_newer_one_replaced_is_left_alone(self):
        github = GitHub([[("cancelled", "", NO_RUNNER)]], newest=8)
        self.assertEqual(rerun(github), "a newer run replaced this one")
        self.assertEqual(github.reran, [])

    def test_a_newer_run_that_skipped_everything_replaces_nothing(self):
        github = GitHub([[("cancelled", "", NO_RUNNER)], [("success", "one", "")]], skipped_after=8)
        self.assertEqual(rerun(github), "every job got a runner")
        self.assertEqual(github.reran, [0])

    def test_it_gives_up_in_the_end(self):
        github = GitHub([[("cancelled", "", NO_RUNNER)]] * (subject.TRIES + 1))
        self.assertEqual(rerun(github), f"gave up after {subject.TRIES} tries")


if __name__ == "__main__":
    unittest.main()
