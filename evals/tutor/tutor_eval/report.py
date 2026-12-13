"""The results of a folder of runs as a table: one row per model, one column per measure."""

import json
from statistics import mean

from . import scenario as scenarios
from .score import METRICS, score
from .session import Trace


def rescored(folder, rows):
    """The rows scored again by the scorer as it is now, from the skill maps and conversations
    each run kept. A row from before runs kept their maps is returned as it was."""
    return [_again(folder, row) if row.get("maps") else row for row in rows]


def _again(folder, row):
    scenario = scenarios.load(row["prompt_id"])
    name = f"{scenario.id}_{row['requested_model'].replace(':', '-')}_{row['variant']}_rep{row['rep']}.json"
    sessions = []
    for event in json.loads((folder / "traces" / name).read_text()):
        if event["role"] == "system":
            asked = scenario.sessions[len(sessions)]
            sessions.append({"topic": asked.get("within", asked["topic"]), "asked": asked["topic"], "events": []})
        sessions[-1]["events"].append(event)
    scored = score(scenario, row["maps"], Trace(sessions=sessions))
    return {**row, "grade": scored["grade"], "detail": scored["detail"]}


def table(rows):
    groups = {}
    for row in rows:
        effort = f", {row['effort']} effort" if row.get("effort") else ""
        groups.setdefault(f"{row['requested_model']} ({row['variant']}{effort})", []).append(row)
    lines = ["| model | runs | " + " | ".join(METRICS) + " |", "|---|---|" + "---|" * len(METRICS)]
    for name, runs in groups.items():
        cells = [_cell([run["grade"][metric] for run in runs if run["grade"].get(metric) is not None]) for metric in METRICS]
        lines.append(f"| {name} | {len(runs)} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def _cell(values):
    """The mean, with the lowest and highest run when they differ."""
    if not values:
        return "n/a"
    spread = f" ({min(values):.2f}-{max(values):.2f})" if min(values) != max(values) else ""
    return f"{mean(values):.2f}{spread}"
