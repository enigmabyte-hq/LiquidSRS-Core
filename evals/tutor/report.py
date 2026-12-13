#!/usr/bin/env python3
"""Prints the table for a results folder: python3 evals/tutor/report.py evals/tutor/results/<name>"""

import json
import sys
from pathlib import Path

from tutor_eval.report import table
from tutor_eval.score import METRICS

folder = Path(sys.argv[1])
print(table([json.loads(line) for line in (folder / "results.jsonl").read_text().splitlines()]))
print()
for metric, meaning in METRICS.items():
    print(f"- {metric}: {meaning}")
