#!/usr/bin/env python3
"""Prints the table for a results folder: python3 evals/tutor/report.py evals/tutor/results/<name>

With --rescore, scores the folder's runs again with the scorer as it is now and saves that."""

import json
import sys
from pathlib import Path

from tutor_eval.report import rescored, table
from tutor_eval.score import METRICS

folder = Path(next(argument for argument in sys.argv[1:] if not argument.startswith("--")))
results = folder / "results.jsonl"
rows = [json.loads(line) for line in results.read_text().splitlines()]
if "--rescore" in sys.argv:
    rows = rescored(folder, rows)
    results.write_text("".join(json.dumps(row) + "\n" for row in rows))
print(table(rows))
print()
for metric, meaning in METRICS.items():
    print(f"- {metric}: {meaning}")
