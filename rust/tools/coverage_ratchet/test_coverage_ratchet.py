"""Tests for the coverage ratchet logic (no cargo, no lcov run needed)."""

import json
import tempfile
import unittest
from pathlib import Path

from coverage_ratchet import (
    baseline_from,
    check_against_baseline,
    coverage_percent,
    main,
    parse_lcov_totals,
)

# Two records: 8/10 and 15/20 lines hit -> 23/30 = 76.67%.
LCOV_SAMPLE = """TN:
SF:crates/aaemu-game/src/lib.rs
DA:1,1
LF:10
LH:8
end_of_record
TN:
SF:crates/aaemu-commons/src/lib.rs
LF:20
LH:15
end_of_record
"""


class ParseTests(unittest.TestCase):
    def test_totals_sum_every_record(self):
        self.assertEqual(parse_lcov_totals(LCOV_SAMPLE), (30, 23))

    def test_records_without_counters_are_ignored(self):
        self.assertEqual(parse_lcov_totals("TN:\nSF:x\nDA:1,0\nFN:1,f\nend_of_record\n"), (0, 0))


class PercentTests(unittest.TestCase):
    def test_basic(self):
        self.assertAlmostEqual(coverage_percent(200, 150), 75.0)

    def test_nothing_instrumented(self):
        self.assertEqual(coverage_percent(0, 0), 0.0)


class CheckTests(unittest.TestCase):
    def test_equal_passes(self):
        ok, msg = check_against_baseline(76.67, 76.67)
        self.assertTrue(ok)
        self.assertIn("ok", msg)

    def test_above_passes(self):
        ok, _ = check_against_baseline(76.67, 80.0)
        self.assertTrue(ok)

    def test_below_fails_with_numbers(self):
        ok, msg = check_against_baseline(76.67, 66.0)
        self.assertFalse(ok)
        self.assertIn("66.00", msg)
        self.assertIn("76.67", msg)

    def test_rounding_boundary(self):
        # The baseline is stored at two decimals; a measurement that rounds up to the
        # baseline passes, one that rounds below it fails.
        self.assertTrue(check_against_baseline(76.67, 76.674)[0])
        self.assertFalse(check_against_baseline(76.67, 76.664)[0])


class BaselineTests(unittest.TestCase):
    def test_baseline_from_records_counts_and_percent(self):
        base = baseline_from(1000, 834, "cmd", "now")
        self.assertEqual(base["lines_found"], 1000)
        self.assertEqual(base["lines_hit"], 834)
        self.assertEqual(base["total_line_percent"], 83.4)
        self.assertEqual(base["command"], "cmd")
        self.assertEqual(base["measured_on"], "now")


class CliTests(unittest.TestCase):
    """End-to-end through main() with temporary lcov/baseline files."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.lcov = self.tmp / "lcov.info"
        self.baseline = self.tmp / "coverage_baseline.json"
        self.lcov.write_text(LCOV_SAMPLE, encoding="utf-8")

    def tearDown(self):
        self._tmp.cleanup()

    def run_main(self, *extra):
        return main(
            ["--lcov", str(self.lcov), "--baseline", str(self.baseline), *extra]
        )

    def write_baseline(self, percent):
        self.baseline.write_text(
            json.dumps({"total_line_percent": percent}), encoding="utf-8"
        )

    def test_check_passes_and_fails(self):
        self.write_baseline(76.67)
        self.assertEqual(self.run_main("--check"), 0)
        self.lcov.write_text("TN:\nSF:x\nLF:30\nLH:20\nend_of_record\n", encoding="utf-8")
        self.assertEqual(self.run_main("--check"), 1)

    def test_missing_baseline_fails(self):
        self.assertEqual(self.run_main("--check"), 1)

    def test_missing_lcov_fails(self):
        self.lcov.unlink()
        self.write_baseline(76.67)
        self.assertEqual(self.run_main("--check"), 1)

    def test_empty_measurement_fails(self):
        self.lcov.write_text("TN:\nend_of_record\n", encoding="utf-8")
        self.write_baseline(76.67)
        self.assertEqual(self.run_main("--check"), 1)

    def test_update_baseline_writes_and_then_passes(self):
        self.assertEqual(self.run_main("--update-baseline", "--measured-on", "test"), 0)
        base = json.loads(self.baseline.read_text(encoding="utf-8"))
        self.assertEqual(base["total_line_percent"], 76.67)
        self.assertEqual(base["measured_on"], "test")
        self.assertEqual(self.run_main("--check"), 0)

    def test_unusable_baseline_fails(self):
        self.baseline.write_text("{not json", encoding="utf-8")
        self.assertEqual(self.run_main("--check"), 1)


if __name__ == "__main__":
    unittest.main()