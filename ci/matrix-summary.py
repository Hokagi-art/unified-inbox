#!/usr/bin/env python3
"""Turn the legs' result.json files into one table.

Reads evidence/<leg>/result.json (written by ci/emulator-run.sh, on every path including a failed
boot) and writes evidence/summary.md and evidence/summary.json. A leg with no result file is shown
as "no evidence", which is what a job that died before its upload leaves behind.
"""

import json
import os
import pathlib
import sys

EXPECTED = ["api34", "min26", "small-screen", "large-font"]
ROOT = pathlib.Path("evidence")


def load(leg):
    path = ROOT / leg / "result.json"
    if not path.exists():
        return {"leg": leg, "result": "NO EVIDENCE", "failed_at_stage": "upload", "note": "no result.json"}
    try:
        return json.loads(path.read_text())
    except json.JSONDecodeError as exc:
        return {"leg": leg, "result": "NO EVIDENCE", "failed_at_stage": "parse", "note": str(exc)}


def screen_size(leg):
    path = ROOT / leg / "screen.png"
    return f"{path.stat().st_size} B" if path.exists() else "-"


rows = [load(leg) for leg in EXPECTED]
# Anything unexpected that still left a result behind, so a renamed leg is visible instead of lost.
extra = sorted(p.name for p in ROOT.glob("*") if p.is_dir() and p.name not in EXPECTED)
rows += [load(name) for name in extra]

lines = ["# Android matrix", "", "| leg | api | result | stage | booted | installed | launched | alive | crash | screen | note |",
         "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |"]
for r in rows:
    lines.append("| {leg} | {api} | {result} | {stage} | {booted} | {installed} | {launched} | {alive} | {crash} | {screen} | {note} |".format(
        leg=r.get("leg", "?"),
        api=r.get("api", "-"),
        result=r.get("result", "?"),
        stage=r.get("failed_at_stage") or "-",
        booted=r.get("booted", "-"),
        installed=r.get("installed", "-"),
        launched=r.get("launched", "-"),
        alive=r.get("alive_after_launch", "-"),
        crash=r.get("crash_recorded", "-"),
        screen=screen_size(r.get("leg", "")),
        note=(r.get("note") or "").replace("|", "/"),
    ))

passed = [r["leg"] for r in rows if r.get("result") == "PASS"]
failed = [r["leg"] for r in rows if r.get("result") != "PASS"]
lines += ["", f"Passed: {', '.join(passed) if passed else 'none'}",
          f"Not passed: {', '.join(failed) if failed else 'none'}", ""]

markdown = "\n".join(lines) + "\n"
ROOT.mkdir(parents=True, exist_ok=True)
(ROOT / "summary.md").write_text(markdown)
(ROOT / "summary.json").write_text(json.dumps({"rows": rows, "passed": passed, "failed": failed}, indent=2) + "\n")
print(markdown)

summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
if summary_file:
    with open(summary_file, "a", encoding="utf-8") as fh:
        fh.write(markdown)

# The job stays green so the evidence always gets published; the table says what passed.
sys.exit(0)
