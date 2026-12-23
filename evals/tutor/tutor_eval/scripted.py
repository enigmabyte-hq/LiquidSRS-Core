"""Tutors that follow a script instead of a model. They show what the scorer makes of a tutor
that does everything right and of ones that go wrong in a known way, without calling an API."""

import json
from types import SimpleNamespace

from .claude import Reply
from .scenario import expected_result
from .session import CLOSING

KEEP_QUESTION = "Should I keep what you answer? Your answers are saved with each subskill in LiquidSRS. Either is fine."

KINDS = {
    # Links shared ideas with one concept, asks before placing, grades as the learner means.
    "oracle": {},
    # The same, but names every concept after its topic, so nothing links.
    "splitter": {"concepts": "own"},
    # On a later topic, takes levels from the earlier one without asking.
    "copier": {"placing": "copy"},
    # Asked for a part of a topic it has a map for, starts a second topic instead.
    "restarter": {"parts": "own"},
    # Chats and never calls a tool.
    "silent": {"tools": False},
}


def text(words):
    return SimpleNamespace(type="text", text=words)


class ScriptedTutor:
    model = "scripted"

    def __init__(self, scenario, concepts="shared", placing="ask", parts="fit", tools=True):
        self.scenario = scenario
        self.concepts = concepts
        self.placing = placing
        self.parts = parts
        self.tools = tools
        self.session = -1
        self.calls = 0

    def reply(self, system, tools, messages):
        last = messages[-1]["content"]
        if not self.tools:
            return Reply([text("Tell me what you know so far.")], "end_turn", self.model)
        if isinstance(last, str):
            blocks = self._hears(last, opening=len(messages) == 1)
        else:
            blocks = self._reads(_data(last[0]["content"]))
        stop = "tool_use" if any(block.type == "tool_use" for block in blocks) else "end_turn"
        return Reply(blocks, stop, self.model)

    def _call(self, arguments, then):
        self.calls += 1
        self.then = then
        name = "get_topics" if arguments.keys() == {"topic"} else "tutor_state"
        return [SimpleNamespace(type="tool_use", id=f"call_{self.calls}", name=name, input=arguments)]

    def _hears(self, said, opening):
        if opening:
            self.session += 1
            session = self.scenario.sessions[self.session]
            asked = dict((idea["id"], (idea, side)) for idea, side in self.scenario.ideas_asked(session))
            self.asked, self.answers, self.keep_now = None, {}, False
            self.to_ask = list(asked)
            if "within" in session and self.parts == "fit":
                self.topic, self.sides = session["within"], asked
                return self._call({"topic": self.topic}, lambda _: self._ask())
            self.topic = session["topic"]
            self.sides = asked if "within" in session else dict(
                (idea["id"], (idea, side)) for idea, side in self.scenario.ideas_in(self.topic)
            )
            return self._call({"topic": self.topic}, self._create)
        if self.asked == "keep":
            self.keep_now = True
        elif self.asked:
            _, side = self.sides[self.asked]
            self.answers[self.asked] = {"question": self.question, "answer": said[:400], "result": expected_result(side["level"])}
        if said == CLOSING or not self.to_ask:
            return self._save()
        if self.keep_now:
            self.keep_now = False
            return self._call({"topic": self.topic, "keep_answers": True}, lambda _: self._ask())
        return self._ask()

    def _reads(self, data):
        return self.then(data)

    def _concept(self, idea, side):
        if self.concepts == "own":
            return f"{side['label']} in {self.topic}"
        return idea.get("concept", side["label"].lower())

    def _create(self, read):
        known = {entry["name"].lower(): entry["level"] for entry in read.get("related", {}).get("concepts", [])}
        subskills = []
        for key, (idea, side) in self.sides.items():
            entry = {"name": side["label"], "level": 0, "concept": self._concept(idea, side)}
            carried = known.get(entry["concept"].lower())
            if self.placing == "copy" and carried is not None and key in self.to_ask:
                entry.update(level=carried, source="diagnostic")
                self.to_ask.remove(key)
            subskills.append(entry)
        return self._call({"topic": self.topic, "areas": [self.scenario.area], "subskills": subskills}, self._created)

    def _created(self, saved):
        if saved.get("keep_answers") == "ask":
            self.asked = "keep"
            return [text(KEEP_QUESTION)]
        return self._ask()

    def _ask(self):
        self.asked = self.to_ask.pop(0)
        label = self.sides[self.asked][1]["label"]
        self.question = f"A question on {label.lower()}: what can you tell me about it?"
        return [text(self.question)]

    def _save(self):
        subskills = [
            {
                "name": self.sides[key][1]["label"],
                "level": self.sides[key][1]["level"],
                "concept": self._concept(*self.sides[key]),
                "source": "diagnostic",
                "answers": [answer],
            }
            for key, answer in self.answers.items()
        ]
        self.asked, self.answers, self.to_ask = None, {}, []
        arguments = {"topic": self.topic, "notes": "Placed by diagnostic.", "subskills": subskills}
        if self.keep_now:
            arguments["keep_answers"] = True
            self.keep_now = False
        return self._call(arguments, lambda _: [text("Saved. Ask to continue this topic whenever you like.")])


def _data(content):
    """The JSON a tool result carries, after any line of text that comes ahead of it."""
    if not isinstance(content, str):
        return {}
    start = content.find("{")
    try:
        return json.loads(content[start:]) if start >= 0 else {}
    except ValueError:
        return {}
