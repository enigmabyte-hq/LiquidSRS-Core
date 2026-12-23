# Upgrading cards and skill maps

Each release that changes what a good card or skill map looks like has a section here. When an
assistant reviews a learner's decks, `review_decks` returns the sections newer than the oldest
item it looked at. Items made before stamps existed get every section.

Each section has two parts: what the release added, and what to consider when improving items made
before it. Only suggest changes the learner can see the point of, and ask before deleting or
merging anything.

## 0.3.0

### Added

- Every card and subskill records the Core version that saved it and the model that wrote it.
  `review_decks` can show the items of one model, and `revise_decks` edits, moves, merges and
  deletes them, and marks the ones it checked and kept.
- A subskill can have parts, up to four levels deep, and prerequisites, in its topic
  (`requires`) and in the learner's other topics (`requires_elsewhere`). A subskill with parts
  has the average level of its parts, rounded down, and is below 4 until every part is there.
- A subskill can build on several general `concepts`, and each one carries over from the
  learner's other topics.
- The tutor makes a card for each idea the learner settles in a session, linked to its subskill
  and its level, not only for what they missed.
- Every query takes an optional deck.
- `revise_decks` also makes, describes and deletes decks, and `revise_topics` renames, edits,
  moves and deletes topics and subskills. A move takes a subskill with its parts, or a whole
  topic, to any place in any topic with its levels, history, answers and prerequisites, and
  puts its cards in the deck of the topic it joins. `edit_subskill` replaces a subskill's notes,
  concepts or prerequisites and leaves its level alone.
- `list_decks` and `study_summary` count reviews that are due apart from cards never studied.
- A `tutor_state` save answers with what it changed. `full: true` returns the whole map.
- `get_topics` reads topics and changes nothing. With `brief: true` it returns
  each subskill's name, level, parent and prerequisites, without history, cards, answers or
  related topics.

### Improving older items

- Cards from an older or unknown model: check that each asks one thing, that the question can be
  answered without the deck's context, and that the answer is short and exact. Split a card that
  asks for a list into one card per item.
- Cards that say the same thing twice: keep the one with more reviews and delete the other, so
  the learner keeps their history.
- Leeches (cards forgotten many times): rewrite the question to give a better cue, or split it,
  instead of leaving it as it is.
- Decks with a handful of cards on the same subject as another deck: merge them.
- Tutor topics with many subskills side by side: group them into parts with `tutor_state`, and
  add the prerequisites the learner should learn first.
- Tutor topics that are parts of one larger subject: move them into a topic for that subject with
  `move` in `revise_topics`, so their progress counts toward it. Rewrite the `carried_notes` the
  move reports, which were written about the topic as it stood.
- Subskills whose notes say what they build on: put those ideas in `concepts`, and what has to be
  learned first in `requires` or `requires_elsewhere`, with `edit_subskill`.
