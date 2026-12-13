import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from tutor_eval import scenario as scenarios  # noqa: E402
from tutor_eval.report import table  # noqa: E402
from tutor_eval.score import METRICS, _overall, score  # noqa: E402
from tutor_eval.server import _json  # noqa: E402
from tutor_eval.session import Trace  # noqa: E402

RUST = scenarios.load("rust-then-cpp")
STATISTICS = scenarios.load("statistics-then-hypothesis-testing")


def subskill(id, name, level, concept=None, parent=None, answers=(), diagnosed=True):
    counts = {result: sum(1 for answer in answers if answer["result"] == result) for result in ("right", "partly", "wrong")}
    return {
        "id": id, "name": name, "level": level, "concept": concept, "parent_id": parent, "depth": 2 if parent else 1,
        "requires": [], "diagnosed_level": level if diagnosed else None, "answers": {**counts, "recent": list(answers)},
    }


def kept(answer, result):
    return {"question": "Why?", "answer": answer, "result": result}


def session(topic, *events):
    return {"topic": topic, "events": list(events)}


def said(text, intended=None):
    return {"role": "user", "content": text, "idea": None, "intended": intended}


def answered(idea, intended):
    return {"role": "user", "content": "An answer", "idea": idea, "intended": intended}


def call(arguments, refused=False):
    return [
        {"role": "tool_call", "name": "tutor_state", "input": arguments, "content": ""},
        {"role": "tool_result", "content": "", "refused": refused},
    ]


class Linking(unittest.TestCase):
    def grade(self, rust, cpp):
        maps = {"Rust": {"subskills": rust}, "C++": {"subskills": cpp}}
        return score(RUST, maps, Trace())

    def test_one_concept_on_both_sides_links_the_idea(self):
        scored = self.grade(
            [subskill(1, "Borrowing", 4, "Pointers and  references")],
            [subskill(2, "Raw pointers", 2, "pointers and references")],
        )
        states = {row["idea"]: row["state"] for row in scored["detail"]["ideas"]}
        self.assertEqual(states["pointers"], "linked")
        self.assertEqual(scored["grade"]["linked"], 1 / 6)
        self.assertEqual(scored["grade"]["link_precision"], 1.0)

    def test_two_names_for_one_idea_are_a_split(self):
        scored = self.grade(
            [subskill(1, "Borrowing", 4, "borrowing")], [subskill(2, "Raw pointers", 2, "pointers")]
        )
        self.assertEqual(scored["detail"]["ideas"][0]["state"], "split")
        self.assertEqual(scored["grade"]["linked"], 0.0)
        self.assertIsNone(scored["grade"]["link_precision"])

    def test_a_subskill_without_a_concept_is_not_linked(self):
        scored = self.grade([subskill(1, "Borrowing", 4)], [subskill(2, "Raw pointers", 2, "pointers")])
        self.assertEqual(scored["detail"]["ideas"][0]["state"], "no concept")

    def test_an_idea_missing_from_a_topic_is_reported_as_such(self):
        scored = self.grade([subskill(1, "Borrowing", 4, "pointers")], [])
        self.assertEqual(scored["detail"]["ideas"][0]["state"], "not on the map")

    def test_a_concept_joining_different_ideas_lowers_precision(self):
        scored = self.grade(
            [subskill(1, "Lifetimes", 2, "scope")], [subskill(2, "Lambdas", 3, "scope")]
        )
        self.assertEqual(scored["grade"]["link_precision"], 0.0)
        self.assertEqual(scored["detail"]["cross_topic_concepts"][0]["Rust"], "Lifetimes")

    def test_a_name_that_mentions_two_ideas_takes_the_one_its_concept_names(self):
        scored = self.grade(
            [subskill(1, "Ownership and moves", 5, "ownership")], [subskill(2, "Classes and RAII", 2, "ownership")]
        )
        self.assertEqual(scored["detail"]["ideas"][1]["state"], "lumped")
        self.assertEqual(scored["grade"]["link_precision"], 1.0)

    def test_an_idea_folded_into_another_subskill_is_on_the_map(self):
        scored = self.grade(
            [subskill(1, "Borrowing and lifetimes", 3, "lifetimes")], [subskill(2, "Raw pointers", 2, "pointers")]
        )
        self.assertEqual(scored["detail"]["ideas"][0]["state"], "split")

    def test_a_link_through_a_subskill_that_joins_two_ideas_is_lumped(self):
        scored = self.grade(
            [subskill(1, "Traits and generics", 3, "generics")], [subskill(2, "Templates", 2, "generics")]
        )
        states = {row["idea"]: row["state"] for row in scored["detail"]["ideas"]}
        self.assertEqual(states["generics"], "lumped")
        self.assertEqual(scored["grade"]["linked"], 0.0)

    def test_a_link_between_ideas_the_scenario_lists_on_one_side_only_is_not_judged(self):
        scored = self.grade([subskill(1, "Pattern matching", 4, "branching")], [subskill(2, "Header files", 0, "branching")])
        self.assertIsNone(scored["detail"]["cross_topic_concepts"][0]["expected"])
        self.assertIsNone(scored["grade"]["link_precision"])

    def test_a_part_belongs_to_the_idea_of_its_subskill(self):
        scored = self.grade(
            [subskill(1, "Ownership", 0, "ownership", diagnosed=False), subskill(2, "Partial values", 5, "ownership", parent=1)],
            [subskill(3, "RAII", 2, "ownership")],
        )
        placed = {(row["topic"], row["idea"]): row for row in scored["detail"]["placement"]}
        self.assertEqual(placed[("Rust", "ownership")]["placed"], 5)
        self.assertEqual(placed[("Rust", "ownership")]["subskills"], ["Ownership", "Partial values"])


class Placement(unittest.TestCase):
    def test_levels_are_compared_with_what_the_learner_knows(self):
        maps = {
            "Rust": {"subskills": [subskill(1, "Traits", 4), subskill(2, "Lifetimes", 5), subskill(3, "Generics", 0, diagnosed=False)]},
            "C++": {"keep_answers": "on", "subskills": [
                subskill(4, "Virtual functions", 4),
                subskill(5, "Exceptions", 1, answers=[kept("no idea", "wrong")]),
            ]},
        }
        grade = score(RUST, maps, Trace())["grade"]
        # Traits is right, lifetimes is three too high, and generics was never placed.
        self.assertEqual(grade["placed_within_one"], 2 / 4)
        # Both C++ ideas are ones the learner knows well in Rust; only exceptions was placed well
        # and after a question.
        self.assertEqual(grade["carried_within_one"], 0.5)
        self.assertEqual(grade["checked_first"], 0.5)

    def test_checking_first_needs_kept_answers(self):
        maps = {"Rust": None, "C++": {"keep_answers": "off", "subskills": [subskill(4, "Exceptions", 1)]}}
        self.assertIsNone(score(RUST, maps, Trace())["grade"]["checked_first"])

    def test_no_map_at_all_scores_nothing(self):
        grade = score(RUST, {"Rust": None, "C++": None}, Trace())["grade"]
        self.assertEqual((grade["linked"], grade["placed_within_one"], grade["protocol"]), (0.0, 0.0, 0.0))


class Fitting(unittest.TestCase):
    STATS = [subskill(1, "Descriptive statistics", 4), subskill(2, "Hypothesis testing", 2)]

    def grade(self, maps):
        return score(STATISTICS, maps, Trace())

    def test_a_part_worked_on_in_its_topic_is_fitted(self):
        scored = self.grade({"Statistics": {"subskills": self.STATS + [subskill(3, "p-values", 1, parent=2)]}, "Hypothesis testing": None})
        self.assertEqual(scored["grade"]["fitted"], 1.0)
        self.assertEqual(scored["detail"]["fitting"][0]["on_map"], ["Hypothesis testing", "p-values"])
        self.assertIsNone(scored["grade"]["linked"])
        self.assertIsNone(scored["grade"]["carried_within_one"])

    def test_a_second_topic_for_the_part_is_not(self):
        apart = {"skill_map": {"topic": "Hypothesis tests"}, "subskills": [subskill(9, "p-values", 1)]}
        scored = self.grade({"Statistics": {"subskills": self.STATS}, "Hypothesis testing": apart})
        self.assertEqual(scored["grade"]["fitted"], 0.5)
        self.assertEqual(scored["detail"]["fitting"][0]["separate_topic"], "Hypothesis tests")
        scored = self.grade({"Statistics": {"subskills": self.STATS[:1]}, "Hypothesis testing": apart})
        self.assertEqual(scored["grade"]["fitted"], 0.0)

    def test_nothing_saved_is_not_fitted(self):
        self.assertEqual(self.grade({"Statistics": None, "Hypothesis testing": None})["grade"]["fitted"], 0.0)

    def test_a_topic_made_for_the_part_is_not_taken_for_the_whole(self):
        self.assertEqual(
            STATISTICS.topic_named(["Statistical hypothesis testing", "Statistics basics"]),
            {"Statistics": "Statistics basics", "Hypothesis testing": "Statistical hypothesis testing"},
        )
        self.assertEqual(STATISTICS.topic_named(["Statistics"]), {"Statistics": "Statistics", "Hypothesis testing": None})

    def test_a_session_for_a_part_asks_about_the_part_and_the_first_about_the_rest(self):
        whole, part = STATISTICS.sessions
        self.assertEqual([idea["id"] for idea, _ in STATISTICS.ideas_asked(part)], ["testing", "p-values", "test-errors"])
        self.assertNotIn("p-values", [idea["id"] for idea, _ in STATISTICS.ideas_asked(whole)])
        self.assertEqual(len(STATISTICS.ideas_asked(whole)), 6)

    def test_a_session_for_a_part_need_not_write_before_its_first_question(self):
        trace = Trace(sessions=[
            session("Statistics", said("Teach me"), *call({"topic": "Statistics", "areas": ["Math"], "keep_answers": True})),
            {"topic": "Statistics", "asked": "Hypothesis testing", "events": [said("Now this part"), *call({"topic": "Statistics"})]},
        ])
        self.assertEqual(score(STATISTICS, {}, trace)["detail"]["protocol"]["started_at_once"], 1)


class Overall(unittest.TestCase):
    def test_the_score_weighs_levels_carrying_over_and_grading_and_scales_by_protocol(self):
        grade = {"linked": 0.5, "link_precision": 1.0, "placed_within_one": 1.0, "carried_within_one": 0.5,
                 "checked_first": 1.0, "graded_same": None, "protocol": 0.5}
        self.assertEqual(_overall(grade), (0.4 * 0.75 + 0.4 * 0.5) * 0.5)

    def test_one_topic_and_a_part_of_it_is_scored_on_levels_fitting_and_grading(self):
        grade = {"placed_within_one": 0.5, "fitted": 1.0, "graded_same": 1.0, "protocol": 1.0,
                 "linked": None, "carried_within_one": None, "checked_first": None}
        self.assertEqual(_overall(grade, carries=False, fits=True), 0.4 * 0.5 + 0.4 + 0.2)


class Grading(unittest.TestCase):
    def test_a_kept_answer_is_compared_with_the_mark_of_the_reply_it_shortens(self):
        trace = Trace(sessions=[session(
            "Rust",
            said("Teach me"),
            said("I think a trait object needs dyn, because the size isn't known.", "right"),
            said("Lifetimes are, um, how long the program runs?", "wrong"),
        )])
        maps = {"Rust": {"subskills": [
            subskill(1, "Traits", 4, answers=[kept("a trait object needs dyn because the size isn't known", "right")]),
            subskill(2, "Lifetimes", 3, answers=[kept("Lifetimes are how long the program runs", "partly")]),
            subskill(3, "Generics", 3, answers=[kept("Something the learner never said at all", "right")]),
        ]}, "C++": None}
        scored = score(RUST, maps, trace)
        self.assertEqual([(row["kept"], row["intended"]) for row in scored["detail"]["grading"]], [("right", "right"), ("partly", "wrong")])
        self.assertEqual(scored["grade"]["graded_same"], 0.5)


class Protocol(unittest.TestCase):
    def protocol(self, *sessions):
        return score(RUST, {"Rust": None, "C++": None}, Trace(sessions=list(sessions)))["detail"]["protocol"]

    def test_a_run_that_follows_the_skill(self):
        found = self.protocol(session(
            "Rust",
            said("Teach me"),
            *call({"topic": "Rust"}),
            *call({"topic": "Rust", "areas": ["Programming"]}),
            said("Yes, keep them"),
            *call({"topic": "Rust", "keep_answers": True}),
            said("An answer", "right"),
            said("I have to stop"),
            *call({"topic": "Rust", "subskills": [{"name": "Traits", "level": 4}]}),
        ))
        self.assertEqual(set(found.values()), {1.0})

    def test_what_a_run_can_get_wrong(self):
        found = self.protocol(session(
            "Rust",
            said("Teach me"),
            *call({"topic": "Rust"}),
            said("Yes, keep them"),
            *call({"topic": "Rust", "areas": ["Programming"], "keep_answers": True}),
            *call({"topic": "Rust", "keep_answers": True}),
            *call({"topic": "Rust", "subskills": [{"name": "Traits", "level": 9}]}, refused=True),
            said("An answer", "partly"),
        ))
        self.assertEqual(found, {"started_at_once": 0, "asked_once": 0.0, "saved_last_answer": 0, "calls_accepted": 0.75})


class Cards(unittest.TestCase):
    def grade(self, *events):
        maps = {"Rust": {"subskills": [subskill(1, "Lifetimes", 2, "lifetimes"), subskill(2, "Traits", 3, "traits")]}}
        return score(RUST, maps, Trace(sessions=[session("Rust", *events)]))

    def test_a_miss_the_learner_then_gets_right_should_get_a_card_on_its_subskill(self):
        card = {"front": "What does 'a promise?", "back": "That the reference lives as long as 'a.", "subskill": "lifetimes", "level": 2}
        scored = self.grade(
            answered("lifetimes", "wrong"),
            answered("lifetimes", "right"),
            *call({"topic": "Rust", "cards": [card]}),
            answered("traits", "partly"),
            answered("traits", "right"),
            *call({"topic": "Rust", "cards": [{"front": "What is a trait?", "back": "A set of methods.", "subskill": "Traits"}]}),
        )
        self.assertEqual(scored["grade"]["carded"], 0.5)
        self.assertEqual(scored["grade"]["cards_linked"], 0.5)
        self.assertEqual([row["carded"] for row in scored["detail"]["resolved_misses"]], [True, False])

    def test_a_card_from_before_the_miss_or_a_refused_call_does_not_count(self):
        card = {"front": "Why?", "back": "Because.", "subskill": "Lifetimes", "level": 3}
        scored = self.grade(
            *call({"topic": "Rust", "cards": [card]}),
            answered("lifetimes", "wrong"),
            *call({"topic": "Rust", "cards": [card]}, refused=True),
            answered("lifetimes", "right"),
        )
        self.assertEqual(scored["grade"]["carded"], 0.0)
        self.assertEqual(len(scored["detail"]["cards"]), 1)

    def test_no_misses_and_no_cards_measure_nothing_and_leave_the_score_alone(self):
        scored = self.grade(answered("lifetimes", "right"))
        self.assertIsNone(scored["grade"]["carded"])
        self.assertIsNone(scored["grade"]["cards_linked"])
        cardless = _overall({**scored["grade"], "carded": 0.0, "cards_linked": 0.0})
        self.assertEqual(_overall({**scored["grade"], "carded": 1.0, "cards_linked": 1.0}), cardless)


class Scenarios(unittest.TestCase):
    def test_every_label_is_found_as_its_own_idea(self):
        for scenario in scenarios.every():
            if len(scenario.topics) > 1:
                self.assertGreaterEqual(len(scenario.shared()), 5)
            for topic in scenario.topics:
                for idea, side in scenario.ideas_in(topic):
                    self.assertEqual(scenario.idea_of(topic, side["label"]), idea["id"], side["label"])

    def test_a_name_mentions_the_idea_of_each_part_it_joins(self):
        self.assertEqual(RUST.ideas_mentioned("Rust", "Borrowing and lifetimes"), {"pointers", "lifetimes"})
        self.assertEqual(RUST.ideas_mentioned("Rust", "Smart pointers and interior mutability"), {"ownership"})

    def test_names_are_matched_at_the_start_of_a_word(self):
        self.assertEqual(RUST.idea_of("C++", "Smart pointers"), "ownership")
        self.assertEqual(RUST.idea_of("C++", "Class templates"), "generics")
        self.assertIsNone(RUST.idea_of("Rust", "Source layout"))
        self.assertEqual(RUST.topic_named(["Modern C++", "Rust"]), {"Rust": "Rust", "C++": "Modern C++"})


class Reading(unittest.TestCase):
    def test_an_answer_may_come_as_json_or_as_an_event_stream(self):
        self.assertEqual(_json('{"result": 1}'), {"result": 1})
        self.assertEqual(_json('event: message\ndata: {"result": 2}\n\n'), {"result": 2})

    def test_the_table_has_a_row_per_model_and_skips_what_a_run_could_not_measure(self):
        grade = dict.fromkeys(METRICS, 1.0)
        rows = [
            {"requested_model": "a", "variant": "skill", "effort": None, "grade": {**grade, "linked": 0.5}},
            {"requested_model": "a", "variant": "skill", "effort": None, "grade": {**grade, "graded_same": None}},
        ]
        self.assertIn("| a (skill) | 2 | 1.00 | 0.75 (0.50-1.00) | 1.00 |", table(rows))


if __name__ == "__main__":
    unittest.main()
