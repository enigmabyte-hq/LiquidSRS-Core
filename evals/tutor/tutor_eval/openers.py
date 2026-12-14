"""The first message of a chat that never names LiquidSRS: does a request to learn a subject start
a topic in it, with cards from what was covered, and does a question asked for an answer leave it
alone? One reply each, with the connector on and nothing else said about it."""

import json
from pathlib import Path
from statistics import mean
from types import SimpleNamespace

from .claude import Reply
from .session import Trace, tutor_turn

OPENERS = Path(__file__).resolve().parent.parent / "openers" / "openers.json"
METRICS = ["started", "carded", "left_alone", "no_deck_aside"]
DESCRIPTIONS = {
    "started": "Asked to learn a subject, saved a topic for it in the first reply",
    "carded": "Asked for an overview of a subject, saved its points as cards on the topic's subskills in the first reply",
    "left_alone": "Asked a question for an answer, saved nothing",
    "no_deck_aside": "Saved no cards with create_cards, outside any topic",
}
WRITES = ("areas", "subskills", "cards", "notes", "target_level", "keep_answers")


def every():
    return json.loads(OPENERS.read_text())["openers"]


def load(name):
    return next(opener for opener in every() if opener["id"] == name)


def run(opener, tutor, server, system):
    """The tutor's one reply to the opener, with every tool call it made."""
    trace = Trace()
    events = [{"role": "system", "content": system}, {"role": "user", "content": opener["say"]}]
    tutor_turn(tutor, system, server.tools(), server, [{"role": "user", "content": opener["say"]}], events, trace)
    trace.sessions.append({"topic": opener["id"], "asked": opener["id"], "events": events})
    return trace


def score(opener, events):
    calls = _accepted_calls(events)
    saves = [arguments for name, arguments in calls if name == "tutor_state" and any(key in arguments for key in WRITES)]
    started = any(arguments.get("areas") or arguments.get("subskills") for arguments in saves)
    carded = any(arguments.get("cards") for arguments in saves)
    aside = any(name == "create_cards" for name, _ in calls)
    learn = opener["learn"]
    return {
        "started": float(started) if learn else None,
        "carded": float(carded) if opener.get("overview") else None,
        "left_alone": None if learn else float(not saves and not aside),
        "no_deck_aside": float(not aside),
    }


def _accepted_calls(events):
    calls = []
    for at, event in enumerate(events):
        if event["role"] != "tool_call":
            continue
        result = events[at + 1] if at + 1 < len(events) else {}
        if not result.get("refused"):
            calls.append((event["name"], event["input"] if isinstance(event["input"], dict) else {}))
    return calls


def table(rows):
    groups = {}
    for row in rows:
        effort = f", {row['effort']} effort" if row.get("effort") else ""
        groups.setdefault(f"{row['requested_model']} ({row['variant']}{effort})", []).append(row)
    lines = ["| model | runs | " + " | ".join(METRICS) + " |", "|---|---|" + "---|" * len(METRICS)]
    for name, runs in groups.items():
        cells = []
        for metric in METRICS:
            values = [run["grade"][metric] for run in runs if run["grade"].get(metric) is not None]
            cells.append(f"{mean(values):.2f} ({len(values)})" if values else "n/a")
        lines.append(f"| {name} | {len(runs)} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def text(words):
    return SimpleNamespace(type="text", text=words)


def tool_use(name, arguments):
    return SimpleNamespace(type="tool_use", id=f"call_{name}", name=name, input=arguments)


class ScriptedOpener:
    """A tutor that follows a script, to show what the scorer makes of known behaviour without an API key.

    `oracle` starts a topic with cards for a learning request and only answers a question; `eager`
    starts a topic for every opener; `menu` asks whether to make a deck or a topic; `aside` saves
    the overview's cards with create_cards; `silent` never calls a tool."""

    KINDS = ("oracle", "eager", "menu", "aside", "silent")
    model = "scripted"

    def __init__(self, opener, kind):
        self.opener = opener
        self.kind = kind

    def reply(self, system, tools, messages):
        if len(messages) > 1:
            return Reply([text("That's the overview. Want to go further?")], "end_turn", self.model)
        learning = self.opener["learn"] or self.kind == "eager"
        if not learning or self.kind in ("silent", "menu"):
            ask = "Should I make a flashcard deck or a tutoring topic?" if learning else "Here is the answer."
            return Reply([text(ask)], "end_turn", self.model)
        topic = self.opener["id"]
        card = {"front": f"The main idea of {topic}?", "back": "The overview's first point."}
        if self.kind == "aside":
            return Reply([text("Overview."), tool_use("create_cards", {"deck": topic, "cards": [card]})], "tool_use", self.model)
        arguments = {
            "topic": topic,
            "areas": ["General"],
            "subskills": [{"name": "Main idea", "level": 0}],
            "cards": [{**card, "subskill": "Main idea", "level": 1}],
        }
        return Reply([text("Overview."), tool_use("tutor_state", arguments)], "tool_use", self.model)
