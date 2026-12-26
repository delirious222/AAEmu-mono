#!/usr/bin/env python3
"""Coverage ratchet: total line coverage may not drop below a checked-in baseline.

Same spirit as the S->C packet coverage ratchet (``tools/opcode_coverage/sc_usage.py``): the
baseline is checked in next to this script, the measured number may only grow, and a deliberate
change refreshes it with ``--update-baseline`` (commit the refreshed baseline together with the
change that moved it).

Input is the lcov report the ``coverage`` CI job already produces (one ``cargo llvm-cov`` run,
no second test pass): every file record carries ``LF:`` (lines found) and ``LH:`` (lines hit),
and the ratchet compares the totals

    percent = 100 * sum(LH) / sum(LF)

against ``coverage_baseline.json`` (stored at two decimals; a measurement that rounds to the
baseline or above passes). Exit code 1 means the ratchet broke or the input is missing; 0 means
all good. Pure text analysis of one lcov file: no cargo, no network, no test run —
``python3 -m unittest test_coverage_ratchet`` covers the logic.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASELINE_NAME = "coverage_baseline.json"
# Where the rust.yml coverage job writes the report (cargo llvm-cov runs from rust/).
DEFAULT_LCOV = HERE.parents[1] / "lcov.info"
DEFAULT_COMMAND = "cargo llvm-cov --workspace --locked --lcov --output-path lcov.info"


def parse_lcov_totals(text: str) -> tuple[int, int]:
    """Sum the ``LF:``/``LH:`` counters of every record in an lcov report."""
    found = hit = 0
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("LF:"):
            found += int(line[3:])
        elif line.startswith("LH:"):
            hit += int(line[3:])
    return found, hit


def coverage_percent(found: int, hit: int) -> float:
    """Percentage of instrumented lines that were hit (0.0 when nothing is instrumented)."""
    return 100.0 * hit / found if found > 0 else 0.0


def check_against_baseline(baseline_percent: float, current_percent: float) -> tuple[bool, str]:
    """(ok, message). ok is False only when the rounded measurement dropped below the baseline."""
    cur = round(current_percent, 2)
    delta = cur - baseline_percent
    if cur + 1e-9 < baseline_percent:
        return False, (
            f"coverage ratchet: measured {cur:.2f}% is below the baseline "
            f"{baseline_percent:.2f}% ({delta:+.2f} pts). Coverage may only grow: add tests, "
            "or for a deliberate change re-run with --update-baseline and commit the refreshed "
            "baseline together with the change."
        )
    return True, (
        f"coverage ratchet: measured {cur:.2f}% vs baseline {baseline_percent:.2f}% "
        f"({delta:+.2f} pts) - ok."
    )


def baseline_from(found: int, hit: int, command: str, measured_on: str) -> dict:
    """The baseline document written by ``--update-baseline``."""
    return {
        "lines_found": found,
        "lines_hit": hit,
        "total_line_percent": round(coverage_percent(found, hit), 2),
        "command": command,
        "measured_on": measured_on,
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Fail when total line coverage drops below the checked-in baseline."
    )
    ap.add_argument(
        "--lcov",
        default=str(DEFAULT_LCOV),
        help=f"lcov report to measure (default: {DEFAULT_LCOV})",
    )
    ap.add_argument(
        "--baseline",
        default=str(HERE / BASELINE_NAME),
        help=f"baseline document (default: {HERE / BASELINE_NAME})",
    )
    ap.add_argument(
        "--update-baseline",
        action="store_true",
        help="rewrite the baseline with the current measurement (deliberate changes only)",
    )
    ap.add_argument(
        "--measured-on",
        default="(not recorded)",
        help="provenance note stored with an updated baseline (e.g. 'main @ <sha>, YYYY-MM-DD')",
    )
    ap.add_argument(
        "--check",
        action="store_true",
        help="compare against the baseline (the default mode; kept for explicitness)",
    )
    args = ap.parse_args(argv)

    lcov_path = Path(args.lcov)
    if not lcov_path.is_file():
        print(
            f"coverage ratchet: lcov report not found: {lcov_path}\n"
            f"run the coverage step first ({DEFAULT_COMMAND})",
            file=sys.stderr,
        )
        return 1
    found, hit = parse_lcov_totals(lcov_path.read_text(encoding="utf-8", errors="replace"))
    if found == 0:
        print(
            "coverage ratchet: the lcov report has no LF/LH records - refusing to ratchet on "
            "an empty measurement",
            file=sys.stderr,
        )
        return 1
    current = coverage_percent(found, hit)

    baseline_path = Path(args.baseline)
    if args.update_baseline:
        base = baseline_from(found, hit, DEFAULT_COMMAND, args.measured_on)
        baseline_path.write_text(json.dumps(base, indent=2) + "\n", encoding="utf-8")
        print(
            f"coverage ratchet: baseline updated to {base['total_line_percent']:.2f}% "
            f"({hit}/{found} lines) -> {baseline_path}"
        )
        return 0

    if not baseline_path.is_file():
        print(
            f"coverage ratchet: baseline not found: {baseline_path}\n"
            f"create it once with --update-baseline and commit it",
            file=sys.stderr,
        )
        return 1
    try:
        base = json.loads(baseline_path.read_text(encoding="utf-8"))
        baseline_percent = float(base["total_line_percent"])
    except (KeyError, ValueError, json.JSONDecodeError) as exc:
        print(f"coverage ratchet: unusable baseline {baseline_path}: {exc}", file=sys.stderr)
        return 1
    ok, msg = check_against_baseline(baseline_percent, current)
    print(msg)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())