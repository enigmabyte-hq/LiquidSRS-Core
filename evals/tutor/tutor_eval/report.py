"""The results of a folder of runs as a table: one row per model, one column per measure."""

from statistics import mean

from .score import METRICS


def table(rows):
    groups = {}
    for row in rows:
        effort = f", {row['effort']} effort" if row.get("effort") else ""
        groups.setdefault(f"{row['requested_model']} ({row['variant']}{effort})", []).append(row)
    lines = ["| model | runs | " + " | ".join(METRICS) + " |", "|---|---|" + "---|" * len(METRICS)]
    for name, runs in groups.items():
        cells = [_cell([run["grade"][metric] for run in runs if run["grade"][metric] is not None]) for metric in METRICS]
        lines.append(f"| {name} | {len(runs)} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def _cell(values):
    """The mean, with the lowest and highest run when they differ."""
    if not values:
        return "n/a"
    spread = f" ({min(values):.2f}-{max(values):.2f})" if min(values) != max(values) else ""
    return f"{mean(values):.2f}{spread}"
