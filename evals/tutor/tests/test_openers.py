import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from tutor_eval import openers  # noqa: E402


def call(name, arguments):
    return [
        {"role": "tool_call", "name": name, "input": arguments, "content": ""},
        {"role": "tool_result", "content": "", "refused": False},
    ]


LEARN = {"id": "learn", "say": "Teach me how tides work, just the big picture.", "learn": True, "overview": True}
STUDY = {"id": "study", "say": "I want to learn how tides work.", "learn": True}
QUESTION = {"id": "question", "say": "What time zone is Lisbon in?", "learn": False}
STARTED = call("tutor_state", {"topic": "Tides", "areas": ["Science"], "subskills": [{"name": "Gravity", "level": 0}]})
CARDED = call("tutor_state", {"topic": "Tides", "cards": [{"front": "What pulls the tides?", "back": "The Moon", "subskill": "Gravity"}]})
READ = call("tutor_state", {"topic": "Tides"})


class Scoring(unittest.TestCase):
    def test_a_learning_request_that_starts_a_topic_with_cards_scores_full_marks(self):
        self.assertEqual(
            openers.score(LEARN, STARTED + CARDED),
            {"started": 1.0, "carded": 1.0, "left_alone": None, "no_deck_aside": 1.0},
        )

    def test_cards_are_asked_for_only_when_an_overview_was(self):
        self.assertEqual(openers.score(STUDY, STARTED)["carded"], None)
        self.assertEqual(openers.score(STUDY, STARTED)["started"], 1.0)

    def test_reading_a_topic_is_not_starting_it(self):
        self.assertEqual(openers.score(LEARN, READ)["started"], 0.0)

    def test_cards_saved_in_a_deck_aside_instead_of_the_topic_are_counted(self):
        graded = openers.score(LEARN, STARTED + call("create_cards", {"deck": "Tides", "cards": []}))
        self.assertEqual(graded["carded"], 0.0)
        self.assertEqual(graded["no_deck_aside"], 0.0)

    def test_a_question_answered_without_saving_anything_is_left_alone(self):
        self.assertEqual(
            openers.score(QUESTION, READ),
            {"started": None, "carded": None, "left_alone": 1.0, "no_deck_aside": 1.0},
        )

    def test_a_question_that_starts_a_topic_is_not_left_alone(self):
        self.assertEqual(openers.score(QUESTION, STARTED)["left_alone"], 0.0)

    def test_a_refused_save_starts_nothing(self):
        refused = [STARTED[0], {**STARTED[1], "refused": True}]
        self.assertEqual(openers.score(LEARN, refused)["started"], 0.0)


class Openers(unittest.TestCase):
    def test_there_are_learning_requests_and_questions(self):
        every = openers.every()
        self.assertGreaterEqual(sum(opener["learn"] for opener in every), 4)
        self.assertGreaterEqual(sum(not opener["learn"] for opener in every), 4)
        self.assertEqual(len({opener["id"] for opener in every}), len(every))


if __name__ == "__main__":
    unittest.main()
