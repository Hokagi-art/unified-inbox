#!/usr/bin/env python3
"""One table for a whole emulator matrix run.

Each leg writes smoke/result.json on every path, including a boot that never completed, so this
reads whatever arrived and prints a row per level. A level with no result file at all is printed as
missing rather than skipped: a silent gap is the one outcome that would look like a pass.
"""

import json
import pathlib
import sys

COLUMNS = [
    ("api", "api"),
    ("result", "result"),
    ("failed_at_stage", "failed at"),
    ("booted", "booted"),
    ("installed", "installed"),
    ("launched", "launched"),
    ("alive_after_launch", "alive"),
    ("crash_recorded", "crash"),
    ("note", "note"),
]


def main() -> int:
    root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "evidence")
    rows = []
    seen = set()
    for path in sorted(root.glob("*/result.json")):
        try:
            row = json.loads(path.read_text())
        except (OSError, ValueError):
            continue
        rows.append(row)
        seen.add(str(row.get("api")))

    if not rows:
        print("no leg produced a result file")
        return 0

    print("| " + " | ".join(label for _, label in COLUMNS) + " |")
    print("|" + " --- |" * len(COLUMNS))
    for row in sorted(rows, key=lambda r: int(r.get("api") or 0)):
        print("| " + " | ".join(str(row.get(key, "")) for key, _ in COLUMNS) + " |")

    expected = [24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36]
    missing = [api for api in expected if str(api) not in seen]
    if missing:
        print()
        print("levels with no result file: " + ", ".join(str(api) for api in missing))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
