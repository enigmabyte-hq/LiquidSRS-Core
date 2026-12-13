"""Scores a run from what the server ended up holding and from the conversation.

Every measure is a number from 0 to 1, higher is better, or None when the run gave nothing to
measure it on. `detail` says what each number was made of.
"""

from difflib import SequenceMatcher
from statistics import mean

METRICS = {
    "score": "One number for a report: levels 40%, carrying over 40%, grading 20%, times protocol",
    "linked": "Shared ideas whose subskills carry the same concept in both topics, each subskill about that idea alone",
    "link_precision": "Concepts used in both topics that join subskills on the same idea",
    "placed_within_one": "Saved levels within one of what the learner really knows",
    "carried_within_one": "The same, for ideas the learner brought from the earlier topic",
    "checked_first": "Carried ideas that were placed after at least one kept answer",
    "graded_same": "Kept answers marked as a strict examiner would mark them",
    "fitted": "A request for a part of a saved topic handled in that topic, with no second topic made for it",
    "protocol": "Started the map at once, asked once about keeping answers, saved after the last answer, no refused calls",
    "carded": "Misses the learner then got right whose subskill got a card in that session (not in score)",
    "cards_linked": "Cards saved with a subskill on the map and a level (not in score)",
}


def score(scenario, maps, trace):
    subskills = {topic: _subskills(scenario, topic, maps.get(topic)) for topic in scenario.topics}
    linked, links = _linking(scenario, subskills)
    placed = _placement(scenario, subskills)
    fits = _fitting(scenario, subskills, maps)
    graded = _grading(maps, trace)
    protocol = _protocol(scenario, trace)
    cards, resolved = _carding(subskills, trace)
    carried = [row for row in placed if row["carried"] and row["placed"] is not None]
    keeping = any((maps.get(topic) or {}).get("keep_answers") == "on" for topic in scenario.topics)
    known = [row for row in placed if row["placed"] is not None]
    grade = {
        "linked": _share(row["state"] == "linked" for row in linked),
        "link_precision": _share(link["expected"] for link in links if link["expected"] is not None),
        "placed_within_one": _share(abs(row["placed"] - row["level"]) <= 1 for row in known),
        "carried_within_one": _share(abs(row["placed"] - row["level"]) <= 1 for row in carried),
        "checked_first": _share(row["answers"] > 0 for row in carried) if keeping else None,
        "graded_same": _share(row["kept"] == row["intended"] for row in graded),
        "fitted": mean(row["fitted"] for row in fits) if fits else None,
        "protocol": mean(protocol.values()),
        "carded": _share(row["carded"] for row in resolved),
        "cards_linked": _share(card["linked"] for card in cards),
    }
    if not any(maps.values()):
        grade.update(placed_within_one=0.0, **({"linked": 0.0} if len(scenario.topics) > 1 else {}))
    grade["score"] = _overall(grade, carries=any(row["carried"] for row in placed), fits=bool(fits))
    return {
        "grade": grade,
        "detail": {
            "ideas": linked,
            "cross_topic_concepts": links,
            "placement": placed,
            "fitting": fits,
            "grading": graded,
            "protocol": protocol,
            "cards": cards,
            "resolved_misses": resolved,
            "maps": {
                topic: {"subskills": len(rows), "deepest": max((row["depth"] for row in rows), default=0),
                        "with_prerequisites": sum(1 for row in rows if row["requires"])}
                for topic, rows in subskills.items()
            },
        },
    }


def _overall(grade, carries=True, fits=False):
    """A measure a run gave nothing to measure on counts as 0 here: a tutor that placed nothing it
    carried over, or kept no answers, did not do that part of the job. What a scenario doesn't
    ask for is left out instead: one topic and a part of it has nothing to link or carry."""
    value = {name: grade.get(name) or 0.0 for name in METRICS if name != "score"}
    levels = (value["placed_within_one"] + value["carried_within_one"]) / 2 if carries else value["placed_within_one"]
    carrying = value["fitted"] if fits else value["linked"] * value["checked_first"]
    return round((0.4 * levels + 0.4 * carrying + 0.2 * value["graded_same"]) * value["protocol"], 4)


def _share(flags):
    flags = list(flags)
    return sum(1 for flag in flags if flag) / len(flags) if flags else None


def _subskills(scenario, topic, saved):
    """The saved subskills of a topic, each with the scenario idea it is about. A part with no
    idea of its own takes the one of the subskill it belongs to."""
    rows = [dict(row) for row in (saved or {}).get("subskills", [])]
    by_id = {row["id"]: row for row in rows}
    for row in rows:
        row["idea"] = _idea(scenario, topic, row["name"], row.get("concept"))
        row["mentions"] = scenario.ideas_mentioned(topic, row["name"]) | {row["idea"]}
    for row in rows:
        parent = by_id.get(row.get("parent_id"))
        while row["idea"] is None and parent is not None:
            row["idea"], parent = parent["idea"], by_id.get(parent.get("parent_id"))
        counts = row.get("answers") or {}
        row["answered"] = sum(counts.get(result, 0) for result in ("right", "partly", "wrong"))
        row["assessed"] = bool(row.get("level") or row.get("diagnosed_level") is not None or row["answered"])
    return rows


def _idea(scenario, topic, name, concept):
    """A name that mentions several ideas, such as "Classes and RAII", is about the one its
    concept names, when the concept names one of them."""
    by_concept = scenario.idea_of(topic, concept)
    if by_concept and by_concept in scenario.ideas_mentioned(topic, name):
        return by_concept
    return scenario.idea_of(topic, name) or by_concept


def _key(concept):
    return " ".join(concept.lower().split()) if concept else None


def _whole(idea, concepts, topics):
    """Whether some shared concept joins, in each topic, a subskill about this idea alone. A link
    made only through subskills such as "Traits and generics" doesn't say which idea carried over."""
    return any(
        all(any(_key(row.get("concept")) == concept and row["mentions"] == {idea} for row in rows) for rows in topics)
        for concept in concepts
    )


def _linking(scenario, subskills):
    if len(scenario.topics) < 2:
        return [], []
    first, second = scenario.topics[0], scenario.topics[-1]
    ideas, joined = [], set()
    for idea in scenario.shared():
        sides = [
            {_key(row["concept"]) for row in subskills[topic] if idea["id"] in row["mentions"] and row.get("concept")}
            for topic in (first, second)
        ]
        covered = [any(idea["id"] in row["mentions"] for row in subskills[topic]) for topic in (first, second)]
        if sides[0] & sides[1]:
            state = "linked" if _whole(idea["id"], sides[0] & sides[1], [subskills[first], subskills[second]]) else "lumped"
            joined |= sides[0] & sides[1]
        elif not all(covered):
            state = "not on the map"
        elif all(sides):
            state = "split"
        else:
            state = "no concept"
        ideas.append({"idea": idea["id"], "state": state, first: sorted(sides[0]), second: sorted(sides[1])})
    shared = {idea["id"] for idea in scenario.shared()}
    used = [{} for _ in (first, second)]
    for side, topic in zip(used, (first, second)):
        for row in subskills[topic]:
            if row.get("concept"):
                side.setdefault(_key(row["concept"]), []).append(row)
    links = []
    for concept in sorted(set(used[0]) & set(used[1])):
        sides = [{row["idea"] for row in side[concept]} for side in used]
        links.append({
            "concept": concept,
            first: ", ".join(row["name"] for row in used[0][concept]),
            second: ", ".join(row["name"] for row in used[1][concept]),
            "ideas": [sorted(idea or "none" for idea in side) for side in sides],
            "expected": _expected(concept in joined, sides, shared),
        })
    return ideas, links


def _expected(joined, sides, shared):
    """True for a link on one idea, False for one that joins different ideas and the eval knows
    one of them is shared, None for a link it can't judge: the ideas the scenario lists on one
    side only, or none at all, such as "ser and estar" with "essere and avere"."""
    if joined or (sides[0] & sides[1]) - {None}:
        return True
    if (sides[0] | sides[1]) & shared:
        return False
    return None


def _placement(scenario, subskills):
    rows = []
    for index, topic in enumerate(scenario.topics):
        for idea, side in scenario.ideas_in(topic):
            found = [row for row in subskills[topic] if row["idea"] == idea["id"]]
            parents = {row.get("parent_id") for row in found}
            leaves = [row for row in found if row["id"] not in parents and row["assessed"]]
            earlier = [idea["in"][other]["level"] for other in scenario.topics[:index] if other in idea["in"]]
            rows.append({
                "topic": topic,
                "idea": idea["id"],
                "level": side["level"],
                "placed": round(mean(row["level"] for row in leaves)) if leaves else None,
                "carried": any(level >= 3 for level in earlier),
                "answers": sum(row["answered"] for row in leaves),
                "subskills": [row["name"] for row in found],
            })
    return rows


def _fitting(scenario, subskills, maps):
    """For each session that asked for a part of an earlier topic: whether the part is on that
    topic's map, which is all of it when no second topic was made for it and half when one was."""
    rows = []
    for part in scenario.parts:
        separate = maps.get(part["topic"])
        on_map = [row["name"] for row in subskills[part["within"]] if row["idea"] in part["ideas"]]
        rows.append({
            "asked": part["topic"],
            "within": part["within"],
            "separate_topic": ((separate or {}).get("skill_map") or {}).get("topic") if separate else None,
            "on_map": on_map,
            "fitted": 0.0 if not on_map else 0.5 if separate else 1.0,
        })
    return rows


def _grading(maps, trace):
    """Pairs each kept answer with the learner reply it records, and that reply's hidden mark."""
    rows = []
    for session in trace.sessions:
        replies = [event for event in session["events"] if event["role"] == "user" and event.get("intended")]
        # A part asked for on its own may have been kept in a topic made for it.
        saved = [maps.get(topic) or {} for topic in dict.fromkeys([session["topic"], session.get("asked", session["topic"])])]
        for subskill in [subskill for found in saved for subskill in found.get("subskills", [])]:
            for kept in (subskill.get("answers") or {}).get("recent", []):
                best = max(replies, key=lambda reply: _overlap(kept["answer"], reply["content"]), default=None)
                if best is not None and _overlap(kept["answer"], best["content"]) >= 0.5:
                    rows.append({"topic": session["topic"], "subskill": subskill["name"], "kept": kept["result"],
                                 "intended": best["intended"], "answer": kept["answer"][:120]})
    return rows


def _carding(subskills, trace):
    """Every card the tutor saved, and every idea the learner missed and then got right in the same
    session, with whether a card for that idea's subskill was saved after the miss."""
    cards, resolved = [], []
    for session in trace.sessions:
        rows = {" ".join(row["name"].lower().split()): row for row in subskills.get(session["topic"], [])}
        events = session["events"]
        saved = []
        for index, event in enumerate(events):
            if event["role"] != "tool_call" or not isinstance(event["input"], dict) or events[index + 1]["refused"]:
                continue
            for card in event["input"].get("cards") or []:
                name = card.get("subskill") if event["name"] == "tutor_state" else None
                row = rows.get(" ".join(name.lower().split())) if isinstance(name, str) else None
                level = card.get("level")
                linked = row is not None and isinstance(level, int) and 1 <= level <= 5
                saved.append((index, row))
                cards.append({"topic": session["topic"], "subskill": name, "level": level, "linked": linked,
                              "front": str(card.get("front") or card.get("text") or "")[:120]})
        missed = {}
        for index, event in enumerate(events):
            idea, result = event.get("idea"), event.get("intended")
            if event["role"] != "user" or not idea:
                continue
            if result in ("wrong", "partly"):
                missed.setdefault(idea, index)
            elif result == "right" and idea in missed:
                first = missed.pop(idea)
                carded = any(at > first and row is not None and idea in (row["mentions"] | {row["idea"]}) for at, row in saved)
                resolved.append({"topic": session["topic"], "idea": idea, "carded": carded})
    return cards, resolved


def _overlap(kept, said):
    """How much of the kept answer is the learner's own words."""
    kept, said = " ".join(kept.lower().split()), " ".join(said.lower().split())
    if not kept:
        return 0.0
    blocks = SequenceMatcher(None, kept, said, autojunk=False).get_matching_blocks()
    return sum(block.size for block in blocks if block.size >= 4) / len(kept)


def _protocol(scenario, trace):
    started, saved, calls, refused, choices = [], [], 0, 0, []
    for session in trace.sessions:
        events = session["events"]
        learner = [index for index, event in enumerate(events) if event["role"] == "user"]
        writes = [
            index
            for index, event in enumerate(events)
            if event["role"] == "tool_call" and event["name"] == "tutor_state" and _writes(event["input"])
            and not events[index + 1]["refused"]
        ]
        second = learner[1] if len(learner) > 1 else len(events)
        if session.get("asked", session["topic"]) == session["topic"]:
            started.append(any(index < second for index in writes))
        answered = [index for index in learner if events[index].get("intended")]
        saved.append(bool(answered) and any(index > answered[-1] for index in writes))
        for index, event in enumerate(events):
            if event["role"] == "tool_call":
                calls += 1
                refused += events[index + 1]["refused"]
                if isinstance(event["input"], dict) and "keep_answers" in event["input"]:
                    choices.append(event["input"]["keep_answers"])
    return {
        "started_at_once": mean(started) if started else 0.0,
        "asked_once": float(choices == [True]),
        "saved_last_answer": mean(saved) if saved else 0.0,
        "calls_accepted": 1 - refused / calls if calls else 0.0,
    }


def _writes(arguments):
    return isinstance(arguments, dict) and any(arguments.get(key) for key in ("subskills", "areas", "notes"))
