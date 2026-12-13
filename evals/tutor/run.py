#!/usr/bin/env python3
"""Runs the tutor eval: python3 evals/tutor/run.py --help, and see README.md beside this file."""

import argparse
import json
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from tutor_eval import scenario as scenarios
from tutor_eval.claude import Calls, Claude, Refused, Truncated, WrongModel
from tutor_eval.learner import ClaudeLearner, ScriptedLearner
from tutor_eval.report import table
from tutor_eval.score import score
from tutor_eval.scripted import KINDS, ScriptedTutor
from tutor_eval.server import Server, ServerError, new_learner
from tutor_eval.session import TimedOut, final_maps, run, system_prompt

HERE = Path(__file__).resolve().parent
REPOSITORY = HERE.parent.parent
SKILL = REPOSITORY / "skills" / "liquidsrs-tutor" / "SKILL.md"
FAILURES = {Refused: "refusal", Truncated: "truncated", TimedOut: "timeout", WrongModel: "harness", ServerError: "harness"}

writing = threading.Lock()


def arguments():
    parser = argparse.ArgumentParser(description="Score how well a model tutors with LiquidSRS.")
    parser.add_argument("--model", action="append", required=True,
                        help="a Claude model id such as claude-haiku-5-5, or scripted:" + "|".join(KINDS) + "; repeat to compare")
    parser.add_argument("--scenario", action="append", help="a scenario id or file; every scenario by default")
    parser.add_argument("--reps", type=int, default=1, help="runs of each scenario per model")
    parser.add_argument("--out", required=True, help="folder for results.jsonl, errors.jsonl, traces/ and calls/")
    parser.add_argument("--mcp-url", default="http://127.0.0.1:8000/mcp")
    parser.add_argument("--new-learner", default="cargo run --quiet -- tokens:create {email}",
                        help="command, run at the repository root, that makes a learner and prints their token")
    parser.add_argument("--no-skill", action="store_true", help="leave the tutor skill out: server instructions and tools only")
    parser.add_argument("--effort", help="effort for the model under test; its own default when left out")
    parser.add_argument("--learner-model", default="claude-opus-5-5", help="the model that plays the learner")
    parser.add_argument("--jobs", type=int, default=1, help="runs at the same time")
    parser.add_argument("--timeout-s", type=int, default=1800, help="time limit for one run")
    parser.add_argument("--check", action="store_true", help="fail unless every measure of every run is 1")
    return parser.parse_args()


def one(options, out, case):
    model, scenario, rep = case["requested_model"], scenarios.load(case["prompt_id"]), case["rep"]
    started = time.monotonic()
    name = f"{scenario.id}_{model.replace(':', '-')}_{case['variant']}_rep{rep}"
    tutor = learner = None
    try:
        server = Server(options.mcp_url, new_learner(options.new_learner, REPOSITORY))
        if model.startswith("scripted:"):
            tutor, learner = ScriptedTutor(scenario, **KINDS[model.split(":", 1)[1]]), ScriptedLearner(scenario)
        else:
            calls = Calls(out / "calls" / f"{name}.jsonl")
            tutor = Claude(model, options.effort, calls, "tutor")
            learner = ClaudeLearner(scenario, Claude(options.learner_model, calls=calls, role="learner"))
        skill = None if options.no_skill else SKILL.read_text()
        trace = run(scenario, tutor, learner, server, system_prompt(server.instructions(), skill),
                    deadline=started + options.timeout_s)
        maps = final_maps(scenario, server)
        scored = score(scenario, maps, trace)
    except tuple(FAILURES) as error:
        row = {**case, "class": FAILURES[type(error)], "message": str(error), "latency_s": round(time.monotonic() - started, 1)}
        with writing, (out / "errors.jsonl").open("a") as file:
            file.write(json.dumps(row) + "\n")
        return None
    row = {
        **case,
        "tags": [scenario.id, case["variant"]],
        "prompt": " / ".join(session["opening"] for session in scenario.sessions),
        "status": "ok",
        "model": trace.model,
        "grade": scored["grade"],
        "detail": scored["detail"],
        "maps": maps,
        "usage": trace.usage,
        "learner_model": None if model.startswith("scripted:") else options.learner_model,
        "learner_usage": learner.usage,
        "tool_calls": trace.tool_calls,
        "latency_s": round(time.monotonic() - started, 1),
    }
    events = [event for session in trace.sessions for event in session["events"]]
    with writing:
        (out / "traces" / f"{name}.json").write_text(json.dumps(events, indent=1))
        with (out / "results.jsonl").open("a") as file:
            file.write(json.dumps(row) + "\n")
    return row


def main():
    options = arguments()
    out = Path(options.out)
    (out / "traces").mkdir(parents=True, exist_ok=True)
    (out / "calls").mkdir(exist_ok=True)
    chosen = [scenarios.load(name) for name in options.scenario] if options.scenario else scenarios.every()
    variant = "no-skill" if options.no_skill else "skill"
    results = out / "results.jsonl"
    rows = [json.loads(line) for line in results.read_text().splitlines()] if results.exists() else []
    done = {(row["prompt_id"], row["requested_model"], row["variant"], row["effort"], row["rep"]) for row in rows}
    cases = [
        {"prompt_id": scenario.id, "requested_model": model, "variant": variant, "effort": options.effort, "rep": rep}
        for model in options.model
        for scenario in chosen
        for rep in range(options.reps)
    ]
    todo = [case for case in cases if tuple(case.values()) not in done]
    with ThreadPoolExecutor(max_workers=options.jobs) as pool:
        new = [row for row in pool.map(lambda case: one(options, out, case), todo) if row]
    print(table(rows + new))
    failed = len(todo) - len(new)
    if failed:
        print(f"\n{failed} run(s) failed and are in {out / 'errors.jsonl'}; run the same command again to retry them.")
    perfect = all(value == 1 for row in new for value in row["grade"].values() if value is not None)
    if failed or (options.check and not (new and perfect)):
        sys.exit(1)


if __name__ == "__main__":
    main()
