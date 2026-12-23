"""Exercise the scheduler comparison with synthetic Criterion results."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "compare-scheduler.py"
CASES = [
    f"{payload}/{family}/{size}/execution"
    for payload in ("u64", "owned32", "move-only32")
    for family in ("chain", "fanout")
    for size in (4, 16)
]


def write_row(directory, identity, mean):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "benchmark.json").write_text(json.dumps({"full_id": identity}))
    if mean is not None:
        estimates = {"mean": {"point_estimate": mean}}
        (directory / "estimates.json").write_text(json.dumps(estimates))


class ComparisonTests(unittest.TestCase):
    def fixtures(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name) / "base"
        self.candidate = Path(temp.name) / "candidate"
        for index, case in enumerate(CASES):
            legacy = case.replace("/", "/legacy/sequential/", 1)
            write_row(self.base / str(index) / "new", legacy, 100)
            write_row(self.base / f"extra{index}" / "new", case, 1)
        write_row(self.candidate / "old" / "base", CASES[0], 999)

    def compare(self, first=110, rest=110):
        for index, case in enumerate(reversed(CASES)):
            mean = first if case == CASES[0] else rest
            write_row(self.candidate / str(index) / "new", case, mean)
        return subprocess.run(
            [sys.executable, SCRIPT, self.base, self.candidate],
            capture_output=True, text=True,
        )

    def test_inclusive_limit_and_sequential_selection(self):
        self.fixtures()
        result = self.compare()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("geometric mean 1.1", result.stdout)
        self.assertEqual(result.stdout.count("PASS"), 12)

    def test_one_regression_fails_even_with_low_mean_or_rounded_ratio(self):
        self.fixtures()
        for first in (111, 110.001):
            with self.subTest(first=first):
                result = self.compare(first, 90)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertRegex(result.stdout, r"u64/chain/4.*FAIL")

    def test_invalid_evidence(self):
        identity = "u64/legacy/sequential/chain/4/execution"
        for name, key, mean in [
            ("missing", None, 100),
            ("duplicate", identity, 100),
            ("policy", identity.replace("sequential", "parallel"), 100),
            ("payload", identity.replace("u64", "u32"), 100),
            ("estimates", identity, None),
            ("infinite", identity, float("inf")),
            ("nan", identity, float("nan")),
            ("zero", identity, 0),
            ("negative", identity, -1),
            ("boolean", identity, True),
        ]:
            with self.subTest(name=name):
                self.fixtures()
                directory = self.base / "0" / "new"
                if name == "duplicate":
                    directory = self.base / "duplicate" / "new"
                else:
                    for file in directory.iterdir():
                        file.unlink()
                if key:
                    write_row(directory, key, mean)
                result = self.compare()
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("invalid evidence", result.stderr)
