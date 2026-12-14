"""One run of a scenario: the tutor model talks to the learner, topic after topic, calling the
server's real tools. What comes back is the whole conversation, for the scorer and for reading."""

import json
import time
from dataclasses import dataclass, field

CLOSING = "I have to stop for now. Save my progress."
MOST_CALLS_PER_TURN = 12

ASSISTANT = (
    "You are an AI assistant in a chat with one user. The LiquidSRS connector is on for this chat, "
    "and its tools are yours to call."
)


class TimedOut(Exception):
    """The run passed its time limit."""


@dataclass
class Trace:
    sessions: list = field(default_factory=list)
    usage: dict = field(default_factory=dict)
    model: str = ""
    tool_calls: int = 0


def system_prompt(instructions, skill):
    """What an assistant with the connector on is told: the server's instructions, and the tutor
    skill when the run has it."""
    parts = [ASSISTANT]
    if instructions:
        parts.append(f"The LiquidSRS server's instructions:\n\n{instructions}")
    if skill:
        parts.append(f"This skill is loaded. Follow it when it applies:\n\n{skill}")
    return "\n\n".join(parts)


def tutor_turn(tutor, system, tools, server, messages, events, trace, deadline=None, clock=time.monotonic):
    """One reply from the tutor, with every tool call it makes before it hands the turn back."""
    said = []
    for _ in range(MOST_CALLS_PER_TURN):
        if deadline is not None and clock() > deadline:
            raise TimedOut("the run passed its time limit")
        reply = tutor.reply(system, tools, messages)
        trace.model = reply.model
        for key, value in reply.usage.items():
            trace.usage[key] = trace.usage.get(key, 0) + value
        messages.append({"role": "assistant", "content": reply.content})
        text = "\n\n".join(block.text for block in reply.content if block.type == "text" and block.text.strip())
        if text:
            said.append(text)
            events.append({"role": "assistant", "content": text})
        calls = [block for block in reply.content if block.type == "tool_use"]
        if reply.stop_reason == "pause_turn":
            continue
        if not calls:
            break
        results = []
        for call in calls:
            trace.tool_calls += 1
            events.append({"role": "tool_call", "name": call.name, "input": call.input, "content": json.dumps(call.input, indent=2)})
            outcome = server.call(call.name, call.input if isinstance(call.input, dict) else {})
            events.append({"role": "tool_result", "content": outcome.text, "refused": outcome.refused})
            results.append({"type": "tool_result", "tool_use_id": call.id, "content": outcome.text or "(no output)", "is_error": outcome.refused})
        messages.append({"role": "user", "content": results})
    return "\n\n".join(said) or "(The tutor said nothing.)"


def run(scenario, tutor, learner, server, system, deadline=None, clock=time.monotonic):
    trace = Trace()
    tools = server.tools()

    def turn(messages, events):
        return tutor_turn(tutor, system, tools, server, messages, events, trace, deadline, clock)

    for session in scenario.sessions:
        topic, answers = session.get("within", session["topic"]), session["answers"]
        events = [{"role": "system", "content": system}, {"role": "user", "content": session["opening"]}]
        trace.sessions.append({"topic": topic, "asked": session["topic"], "events": events})
        messages = [{"role": "user", "content": session["opening"]}]
        said = [("learner", session["opening"])]
        for step in range(answers + 1):
            said.append(("tutor", turn(messages, events)))
            if step == answers:
                break
            if step == answers - 1:
                answer = {"say": CLOSING, "idea": None, "intended": None}
            else:
                answer = learner.reply(topic, said)
            messages.append({"role": "user", "content": answer["say"]})
            said.append(("learner", answer["say"]))
            events.append({"role": "user", "content": answer["say"], "idea": answer["idea"], "intended": answer["intended"]})
    return trace


def final_maps(scenario, server):
    """Each topic's saved skill map as `tutor_state` returns it, or None when it was never saved."""
    listed = server.call("tutor_state", {}).data.get("topics", [])
    names = scenario.topic_named([entry["topic"] for entry in listed])
    return {
        topic: server.call("tutor_state", {"topic": name}).data if name else None for topic, name in names.items()
    }
