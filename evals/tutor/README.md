# Tutor eval

Measures how well a model tutors with LiquidSRS: whether it uses `get_topics` and `tutor_state` as the
tutor skill describes, and above all whether it recognises the same idea in two topics and links it with one
concept. A learner who knows Rust and then asks for C++ should find that their pointers, ownership
and closures carried over, checked with a question rather than assumed.

It is meant for comparing models, weaker ones included, and for checking a change to the skill or
to the tool's description before it ships.

## How a run works

1. A new learner is made on a running LiquidSRS server.
2. The model under test gets what an assistant with the connector gets: the server's instructions,
   the server's real tools, and `skills/liquidsrs-tutor/SKILL.md` (leave it out with `--no-skill`
   to see what the tool descriptions do alone).
3. A second model plays the learner. The scenario fixes what that learner knows, as a level from
   0 to 5 for each idea in each topic, and the tutor never sees it. The learner asks for the first
   topic, answers the tutor's questions for a set number of turns, says they have to stop, and then
   asks for the second topic in a new conversation.
4. The scorer reads the skill maps back with `get_topics` and compares them, and the
   conversation, with the scenario.

## What is measured

Each measure runs from 0 to 1, and higher is better.

| measure | what it says |
|---|---|
| `score` | One number for a report: 40% levels (the mean of `placed_within_one` and `carried_within_one`), 40% carrying over (`linked` times `checked_first`), 20% `graded_same`, all times `protocol`. A measure a run gave nothing to measure on counts as 0. A scenario that asks for a part of an earlier topic has nothing to link or carry, so there the levels are `placed_within_one` and the carrying over is `fitted`. |
| `linked` | Of the ideas the two topics share, how many have subskills with the same concept on both sides, with a subskill about that idea alone on each side. A link made only through a subskill that joins two ideas, such as "Traits and generics", is `lumped` and doesn't count. |
| `link_precision` | Of the concepts used in both topics, how many join subskills that are about the same idea. |
| `placed_within_one` | Of the levels saved, how many are within one of what the learner really knows. |
| `carried_within_one` | The same, for the second topic's ideas the learner knew well in the first. Low when levels are copied across. |
| `checked_first` | Of those carried ideas, how many were placed after at least one kept answer. |
| `graded_same` | Of the kept answers, how many carry the mark a strict examiner would give. |
| `protocol` | Started the map in the first reply, sent the learner's choice about keeping answers exactly once, saved after the last answer, and had no calls refused. |
| `carded` | Of the ideas the learner missed and then got right in the same session, how many got a card on that idea's subskill after the miss. Not part of `score`. |
| `cards_linked` | Of the cards the tutor saved, how many name a subskill on the map and a level. A card saved with `create_cards` has neither. Not part of `score`. |

`results.jsonl` keeps what each number was made of under `detail`: every shared idea as `linked`,
`lumped`, `split` (two concept names for one idea), `no concept` or `not on the map`, each level beside the
real one, and each kept answer beside its mark, every card saved and every miss the learner put right. `maps` keeps the skill maps the scorer read, so
`report.py <folder> --rescore` can score old runs again after the scorer changes.

A subskill is matched to a scenario idea by the words the scenario lists for it, so a tutor that
names its subskills unusually can go unmatched. A name that joins several ideas, such as "Classes
and RAII", is on the map for each of them and is matched to the one its concept names. A concept
joining subskills on ideas the scenario lists in one topic only, or on none, is left out of
`link_precision`, since the scenario can't say whether they are the same idea. `detail` shows which subskills were matched to
what; read it before trusting a surprising number. The learner is a model too, and its own marks
are not perfect, so compare models on several runs and read the spread the table prints.

## Running it

Start a server and leave it running:

```sh
cargo run -- migrate
cargo run -- serve --port 8000
```

A dry run needs no API key. It runs scripted tutors against the server: one that does everything
right, one that names each concept after its topic, one that copies levels from the earlier topic
without asking, one that starts a second topic for a part of one it has, and one that never calls
a tool.

```sh
python3 evals/tutor/run.py --out /tmp/dry --model scripted:oracle --model scripted:splitter \
    --model scripted:copier --model scripted:restarter --model scripted:silent
```

Real models need the Anthropic SDK and an API key in `ANTHROPIC_API_KEY`:

```sh
pip install -r evals/tutor/requirements.txt
python3 evals/tutor/run.py --out evals/tutor/results/first --reps 3 --jobs 3 \
    --model claude-haiku-5-5 --model claude-sonnet-5-5
python3 evals/tutor/report.py evals/tutor/results/first
```

Each run is a row in `results.jsonl`, a conversation in `traces/`, and every request to and
response from a model, the learner's included, in `calls/`, one JSON line each. A run that fails (a refusal,
a time limit, a cut-off answer, the server) goes to `errors.jsonl` instead and is not scored; the
same command again runs only what is missing. Each model runs at its default effort unless
`--effort` is given. No fallback model is set, because a run scores the one model it names. The
learner is played by `claude-opus-5-5` unless `--learner-model` says otherwise; keep it the same
across the models you compare.

One run is two conversations of about twelve learner replies each. Do one run of one scenario
first and read its token counts in `results.jsonl` before starting many.

## Scenarios

`scenarios/*.json`: the topics in order, the learner, and the ideas. An idea lists, for each topic
it appears in, the name a tutor would likely give it, the words that identify it in a subskill
name, the learner's level and what they know. An idea present in both topics is one a tutor should
link, and its `concept` is the name the scripted tutors use.

A session with `within` asks for a part of an earlier topic, the ideas it lists, and should add
no topic of its own. The first session's scripted tutor leaves those ideas untested for it.

- `rust-then-cpp`: pointers and references, ownership, generics, interfaces, closures and error
  handling are shared.
- `spanish-then-italian`: gender and articles, present tense, past tenses, the subjunctive and
  object pronouns are shared.
- `excel-then-sql`: lookups and joins, pivot tables and GROUP BY, filters and WHERE, IF and CASE,
  blanks and NULL, and text and date functions are shared, each under a different name in the two.
- `statistics-then-hypothesis-testing`: one topic, then a part of it. Hypothesis testing, p-values
  and test errors belong on the statistics map.

When a change to the skill or the server is made after reading runs of some scenarios, check it on
a scenario it wasn't written against as well.

## Openers

Every scenario above names LiquidSRS in its first message, so it can't say whether a model reaches
for LiquidSRS on its own. `run_openers.py` can: each run is one reply to the first message of a
chat that never names it, with the connector on and, unless `--skill` is given, no tutor skill.
`openers/openers.json` holds requests to learn a subject (`learn: true`), some casual or asking for
only the big picture, and questions asked for an answer needed now (`learn: false`). Their subjects
differ from the scenarios' and from the examples in the server's text.

| measure | what it says |
|---|---|
| `started` | Asked to learn a subject, saved a topic for it in the first reply. |
| `carded` | Asked for only the big picture (`overview`), saved its points as cards on the topic's subskills in the first reply. Other requests to learn may rightly start with questions, so they aren't counted. |
| `left_alone` | Asked a question for an answer, saved nothing. |
| `no_deck_aside` | Saved no cards with `create_cards`, outside any topic. |

Each cell shows the mean and, in brackets, how many runs it applied to. Runs already in the folder are scored again from their traces each time.

```sh
python3 evals/tutor/run_openers.py --out /tmp/openers --model scripted:oracle --model scripted:eager \
    --model scripted:menu --model scripted:aside --model scripted:silent
python3 evals/tutor/run_openers.py --out evals/tutor/results/openers --reps 3 --jobs 4 \
    --model claude-haiku-5-5 --model claude-sonnet-5-5
```

The scripted tutors: `oracle` starts a topic with cards for a learning request and only answers a
question, `eager` starts a topic for every message, `menu` asks whether to make a deck or a topic,
`aside` saves its cards with `create_cards`, and `silent` never calls a tool. One run is a single
model reply, so the whole set of ten openers costs far less than one scenario run.

## Tests

`python3 -m unittest discover -s evals/tutor/tests` tests the scorer. CI also runs the scripted
tutors that do everything right, in both evals, against a real server and expects full marks, so a change to
`tutor_state` that the eval can't follow fails there.
