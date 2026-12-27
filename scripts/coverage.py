"""Compare a coverage report with tests/coverage.json, whose numbers may only go up.

usage: coverage.py REPORT.json [EARLIER_THRESHOLDS.json]
REPORT.json is from `cargo llvm-cov report --json --summary-only`.
"""

import json
import sys
from pathlib import Path

THRESHOLDS = Path(__file__).parent.parent / "tests" / "coverage.json"


def lowered(earlier: dict, now: dict) -> list[str]:
    """What the change lowers or drops. Remove a file's line only together with the file."""
    problems = []
    if now["overall"] < earlier["overall"]:
        problems.append(f"overall went from {earlier['overall']} to {now['overall']}")
    for name, needed in earlier["files"].items():
        kept = now["files"].get(name)
        if kept is None and (THRESHOLDS.parent.parent / name).exists():
            problems.append(f"{name} lost its threshold")
        elif kept is not None and kept < needed:
            problems.append(f"{name} went from {needed} to {kept}")
    return problems


def uncovered(report: dict, thresholds: dict) -> list[str]:
    data = report["data"][0]
    total = data["totals"]["lines"]["percent"]
    print(f"{total:6.2f}%  overall (at least {thresholds['overall']})")
    problems = [] if total >= thresholds["overall"] else [f"overall is {total:.2f}%"]
    measured = {f["filename"].replace("\\", "/"): f["summary"]["lines"]["percent"] for f in data["files"]}
    for name, needed in thresholds["files"].items():
        percent = next((p for path, p in measured.items() if path.endswith("/" + name)), None)
        if percent is None:
            problems.append(f"{name} is not in the report")
            continue
        print(f"{percent:6.2f}%  {name} (at least {needed})")
        if percent < needed:
            problems.append(f"{name} is {percent:.2f}%")
    return problems


def main() -> int:
    thresholds = json.loads(THRESHOLDS.read_text())
    problems = uncovered(json.loads(Path(sys.argv[1]).read_text()), thresholds)
    if len(sys.argv) > 2:
        problems += lowered(json.loads(Path(sys.argv[2]).read_text()), thresholds)
    for problem in problems:
        print(f"::error::coverage: {problem}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
