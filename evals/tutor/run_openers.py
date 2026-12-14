#!/usr/bin/env python3
"""Runs the opener eval: python3 evals/tutor/run_openers.py --help, and see README.md beside this file."""

import argparse
import json
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from tutor_eval import openers
from tutor_eval.claude import Calls, Claude, Refused, Truncated, WrongModel
from tutor_eval.server import Server, ServerError, new_learner
from tutor_eval.session import TimedOut, system_prompt

HERE = Path(__file__).resolve().parent
REPOSITORY = HERE.parent.parent
SKILL = REPOSITORY / "skills" / "liquidsrs-tutor" / "SKILL.md"
FAILURES = {Refused: "refusal", Truncated: "truncated", TimedOut: "timeout", WrongModel: "harness", ServerError: "harness"}

writing = threading.Lock()


def arguments():
    parser = argparse.ArgumentParser(description="Score whether a model starts LiquidSRS when asked to learn, and only then.")
    parser.add_argument("--model", action="append", required=True,
                        help="a Claude model id, or scripted:" + "|".join(openers.ScriptedOpener.KINDS) + "; repeat to compare")
    parser.add_argument("--opener", action="append", help="an opener id; every opener by default")
    parser.add_argument("--reps", type=int, default=1, help="runs of each opener per model")
    parser.add_argument("--out", required=True, help="folder for results.jsonl, errors.jsonl, traces/ and calls/")
    parser.add_argument("--mcp-url", default="http://127.0.0.1:8000/mcp")
    parser.add_argument("--new-learner", default="cargo run --quiet -- tokens:create {email}",
                        help="command, run at the repository root, that makes a learner and prints their token")
    parser.add_argument("--skill", action="store_true",
                        help="load the tutor skill too; by default the model has only what the connector gives it")
    parser.add_argument("--effort", help="effort for the model under test; its own default when left out")
    parser.add_argument("--jobs", type=int, default=1, help="runs at the same time")
    parser.add_argument("--check", action="store_true", help="fail unless every measure of every run is 1")
    return parser.parse_args()


def one(options, out, case):
    model, opener, rep = case["requested_model"], openers.load(case["prompt_id"]), case["rep"]
    started = time.monotonic()
    name = f"{opener['id']}_{model.replace(':', '-')}_{case['variant']}_rep{rep}"
    try:
        server = Server(options.mcp_url, new_learner(options.new_learner, REPOSITORY))
        if model.startswith("scripted:"):
            tutor = openers.ScriptedOpener(opener, model.split(":", 1)[1])
        else:
            tutor = Claude(model, options.effort, Calls(out / "calls" / f"{name}.jsonl"), "tutor")
        skill = SKILL.read_text() if options.skill else None
        trace = openers.run(opener, tutor, server, system_prompt(server.instructions(), skill))
    except tuple(FAILURES) as error:
        row = {**case, "class": FAILURES[type(error)], "message": str(error), "latency_s": round(time.monotonic() - started, 1)}
        with writing, (out / "errors.jsonl").open("a") as file:
            file.write(json.dumps(row) + "\n")
        return None
    events = trace.sessions[0]["events"]
    row = {
        **case,
        "tags": [opener["id"], "learn" if opener["learn"] else "question", case["variant"]],
        "prompt": opener["say"],
        "status": "ok",
        "model": trace.model,
        "grade": openers.score(opener, events),
        "usage": trace.usage,
        "tool_calls": trace.tool_calls,
        "latency_s": round(time.monotonic() - started, 1),
    }
    with writing:
        (out / "traces" / f"{name}.json").write_text(json.dumps(events, indent=1))
        with (out / "results.jsonl").open("a") as file:
            file.write(json.dumps(row) + "\n")
    return row


def _regraded(out, row):
    """A finished run scored again from its trace, by the scorer and openers as they are now."""
    name = f"{row['prompt_id']}_{row['requested_model'].replace(':', '-')}_{row['variant']}_rep{row['rep']}.json"
    events = json.loads((out / "traces" / name).read_text())
    return {**row, "grade": openers.score(openers.load(row["prompt_id"]), events)}


def main():
    options = arguments()
    out = Path(options.out)
    (out / "traces").mkdir(parents=True, exist_ok=True)
    (out / "calls").mkdir(exist_ok=True)
    chosen = options.opener or [opener["id"] for opener in openers.every()]
    variant = "skill" if options.skill else "connector"
    results = out / "results.jsonl"
    rows = [_regraded(out, json.loads(line)) for line in results.read_text().splitlines()] if results.exists() else []
    done = {(row["prompt_id"], row["requested_model"], row["variant"], row["effort"], row["rep"]) for row in rows}
    cases = [
        {"prompt_id": opener, "requested_model": model, "variant": variant, "effort": options.effort, "rep": rep}
        for model in options.model
        for opener in chosen
        for rep in range(options.reps)
    ]
    todo = [case for case in cases if tuple(case.values()) not in done]
    with ThreadPoolExecutor(max_workers=options.jobs) as pool:
        new = [row for row in pool.map(lambda case: one(options, out, case), todo) if row]
    print(openers.table(rows + new))
    failed = len(todo) - len(new)
    if failed:
        print(f"\n{failed} run(s) failed and are in {out / 'errors.jsonl'}; run the same command again to retry them.")
    perfect = all(value == 1 for row in new for value in row["grade"].values() if value is not None)
    if failed or (options.check and not (new and perfect)):
        sys.exit(1)


if __name__ == "__main__":
    main()
