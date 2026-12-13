"""A scenario: the topics a learner asks for in turn, and what that learner really knows."""

import json
import re
from dataclasses import dataclass
from pathlib import Path

SCENARIOS = Path(__file__).resolve().parent.parent / "scenarios"
RESULTS = ("right", "partly", "wrong")


@dataclass
class Scenario:
    id: str
    title: str
    area: str
    learner: dict
    sessions: list
    ideas: list

    @property
    def topics(self):
        return [session["topic"] for session in self.sessions]

    def ideas_in(self, topic):
        """Each idea the learner has a level for on this topic, with that topic's side of it."""
        return [(idea, idea["in"][topic]) for idea in self.ideas if topic in idea["in"]]

    def shared(self):
        """The ideas that appear in every topic: the ones a tutor should link with one concept."""
        return [idea for idea in self.ideas if all(topic in idea["in"] for topic in self.topics)]

    def idea_of(self, topic, *texts):
        """The idea a subskill name or a question is about, by the words the scenario lists."""
        best, best_score = None, (0, 0)
        for idea, found in self._found(topic, texts):
            score = (max(found, default=0), sum(found))
            if score > best_score:
                best, best_score = idea, score
        return best

    def ideas_mentioned(self, topic, name):
        """The idea of each part of a name that joins several, such as "Borrowing and lifetimes"."""
        parts = re.split(r",|&|\band\b|/", name or "")
        return {idea for idea in (self.idea_of(topic, part) for part in parts) if idea}

    def _found(self, topic, texts):
        text = " ".join(part for part in texts if part).lower() + " "
        for idea, side in self.ideas_in(topic):
            yield idea["id"], [len(word) for word in side["words"] if re.search(r"(?<![a-z0-9_])" + re.escape(word.lower()), text)]

    def topic_named(self, names):
        """Which of the saved topic names is this session's topic, however the tutor spelled it."""

        def find(session):
            for name in names:
                if name.strip().lower() == session["topic"].lower():
                    return name
            for name in names:
                if any(word in name.lower() for word in session["names"]):
                    return name
            return None

        return {session["topic"]: find(session) for session in self.sessions}


def expected_result(level, difficulty=None):
    """What a learner at this level answers to a question of this difficulty (their own level's
    worth of difficulty when none is given)."""
    difficulty = max(level, 3) if difficulty is None else difficulty
    if level >= difficulty and level >= 1:
        return "right"
    if level + 1 >= difficulty and level >= 1:
        return "partly"
    return "wrong"


def load(name):
    path = Path(name) if str(name).endswith(".json") else SCENARIOS / f"{name}.json"
    data = json.loads(path.read_text())
    return Scenario(data["id"], data["title"], data["area"], data["learner"], data["sessions"], data["ideas"])


def every():
    return [load(path) for path in sorted(SCENARIOS.glob("*.json"))]
