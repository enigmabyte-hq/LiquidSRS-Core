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
        """The topics a tutor should end up with a map for. A session that asks for a part of an
        earlier topic names that topic in `within` and should add no topic of its own."""
        return [session["topic"] for session in self.sessions if "within" not in session]

    @property
    def parts(self):
        return [session for session in self.sessions if "within" in session]

    def ideas_asked(self, session):
        """The ideas a session is about, each with its side in the topic the session belongs to:
        all of the topic's, or the ones a session for a part of it lists."""
        home = session.get("within", session["topic"])
        apart = {idea for part in self.parts if part["within"] == home for idea in part["ideas"]}
        mine = set(session["ideas"]) if "within" in session else None
        return [
            (idea, side)
            for idea, side in self.ideas_in(home)
            if (idea["id"] in mine if mine is not None else idea["id"] not in apart)
        ]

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
        """Which of the saved topic names is this session's topic, however the tutor spelled it.
        A part of a topic is looked for first, so a topic made for it isn't taken for the whole."""

        def find(session, taken):
            for name in names:
                if name.strip().lower() == session["topic"].lower():
                    return name
            for name in names:
                if name not in taken and any(word in name.lower() for word in session["names"]):
                    return name
            return None

        found = {part["topic"]: find(part, ()) for part in self.parts}
        apart = set(found.values())
        return {
            session["topic"]: found[session["topic"]] if "within" in session else find(session, apart)
            for session in self.sessions
        }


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
