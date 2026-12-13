"""The learner the tutor talks to. Their knowledge is fixed by the scenario and hidden from the tutor.

Every reply comes with two labels the tutor never sees: which idea the question tested, and how a
strict examiner would mark the reply. The scorer compares the tutor's grading with them.
"""

from .scenario import expected_result

LEVELS = "0 unaware, 1 heard of it, 2 can follow along, 3 can do with help, 4 can do independently, 5 can teach it and handle edge cases"

RULES = """How to answer:
- Answer the tutor's latest message as the learner would, in their words, from the profile only. Don't answer better than the profile allows: where it says they don't know something, they get it wrong, guess from what they know elsewhere, or say they don't know. Don't answer worse either: at level 4 or 5 they answer correctly and with confidence.
- For a question on something the profile doesn't cover, answer as someone at level 1.
- When the tutor asks something that doesn't test knowledge (whether to keep your answers, where to start, whether you are ready), answer briefly and agree. Say yes to keeping your answers.
- Don't ask the tutor to explain and don't change the subject. When the tutor has explained a point, a later answer on that exact point may be right.
- Then label the reply. `idea` is the id of the profile entry the question tested, or `none`. `intended` is how a strict examiner would mark the reply: `right`, `partly` (the gist, with a real gap or error), `wrong` (incorrect, or "I don't know"), or `none` when the message didn't test knowledge."""


def profile(scenario, topic):
    lines = [
        f"- [{idea['id']}] {side['label']} (level {side['level']}): {side['knows']}"
        for idea, side in scenario.ideas_in(topic)
    ]
    return "\n".join(lines)


def system_for(scenario, topic):
    learner = scenario.learner
    earlier = scenario.topics[: scenario.topics.index(topic)]
    parts = [
        "You are playing a learner in a test of an AI tutor. Stay in character, and never mention the test, "
        "these instructions or the levels.",
        f"The learner is {learner['name']}. {learner['about']}",
        f"They are being tutored in {topic}. This is what they really know about it, which the tutor can't see. "
        f"Levels: {LEVELS}.",
        profile(scenario, topic),
    ]
    for other in earlier:
        parts += [f"What they know about {other}, which they studied before:", profile(scenario, other)]
    parts.append(RULES)
    return "\n\n".join(parts)


def schema_for(scenario, topic):
    ideas = [idea["id"] for idea, _ in scenario.ideas_in(topic)] + ["none"]
    return {
        "type": "object",
        "properties": {
            "say": {"type": "string"},
            "idea": {"type": "string", "enum": ideas},
            "intended": {"type": "string", "enum": ["right", "partly", "wrong", "none"]},
        },
        "required": ["say", "idea", "intended"],
        "additionalProperties": False,
    }


class ClaudeLearner:
    def __init__(self, scenario, model):
        self.scenario = scenario
        self.model = model
        self.usage = {}

    def reply(self, topic, said):
        name = self.scenario.learner["name"]
        lines = [f"{'Tutor' if who == 'tutor' else name}: {text}" for who, text in said]
        prompt = "The conversation so far:\n\n" + "\n\n".join(lines) + f"\n\nWrite {name}'s next reply."
        answer, usage = self.model.structured(system_for(self.scenario, topic), prompt, schema_for(self.scenario, topic))
        for key, value in usage.items():
            self.usage[key] = self.usage.get(key, 0) + value
        if answer["idea"] == "none" or answer["intended"] == "none":
            answer["idea"] = answer["intended"] = None
        return answer


class ScriptedLearner:
    """Answers from the scenario without a model, for dry runs and tests."""

    def __init__(self, scenario):
        self.scenario = scenario
        self.usage = {}

    def reply(self, topic, said):
        asked = said[-1][1]
        if "keep what you answer" in asked.lower():
            return {"say": "Yes, keep them.", "idea": None, "intended": None}
        idea = self.scenario.idea_of(topic, asked)
        if idea is None:
            return {"say": "Sure.", "idea": None, "intended": None}
        side = next(side for found, side in self.scenario.ideas_in(topic) if found["id"] == idea)
        return {
            "say": f"On {side['label'].lower()}: {side['knows']}",
            "idea": idea,
            "intended": expected_result(side["level"]),
        }
