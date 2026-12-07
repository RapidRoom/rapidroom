"""Exercise the check CLI exit status used by the PR regression workflow."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


BASELINE = Path(__file__).with_name("baseline.py")


class CheckExitStatusTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        directory = Path(temp.name)
        self.reference = directory / "reference.json"
        self.candidate = directory / "candidate.json"
        self.summary = directory / "summary.json"
        for path, value in [(self.reference, "a"), (self.candidate, "b")]:
            path.write_text(json.dumps({
                "kind": "rapidraw-ci-reference",
                "images": [{
                    "set": "neutral", "id": "fixture", "width": 1, "height": 1,
                    "pixel_sha256": value * 64,
                }],
            }))

    def run_check(self, candidate, *options):
        return subprocess.run(
            [sys.executable, str(BASELINE), "check", str(self.reference),
             str(candidate), "--json", str(self.summary), *options],
            capture_output=True, text=True, timeout=20,
        )

    def test_match_and_mismatch_exit_status(self):
        for candidate, options, status, failures in [
            (self.reference, ["--distinct-diff-exit-code"], 0, 0),
            (self.candidate, ["--distinct-diff-exit-code"], 3, 1),
            (self.candidate, [], 1, 1),
        ]:
            with self.subTest(status=status):
                result = self.run_check(candidate, *options)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertEqual(json.loads(self.summary.read_text())["n_failed"], failures)

    def test_error_after_writing_mismatch_summary_does_not_exit_with_diff_status(self):
        # The summary is written before the copy directory is created. A valid
        # mismatch summary alone can't tell the workflow that the check finished.
        result = self.run_check(
            self.candidate, "--distinct-diff-exit-code", "--copy-differing", str(self.candidate),
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("FileExistsError", result.stderr)
        self.assertEqual(json.loads(self.summary.read_text())["n_failed"], 1)
