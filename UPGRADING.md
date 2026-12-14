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
- A subskill can have parts, up to four levels deep, and prerequisites within its topic.
- The tutor makes a card for each idea the learner settles in a session, linked to its subskill
  and its level, not only for what they missed.
- Every query takes an optional deck.
- `revise_decks` also makes, describes and deletes decks, and `revise_topics` renames, moves and
  deletes topics and subskills. A move takes a subskill with its parts, or a whole topic, to any
  place in any topic with its levels, history, answers and cards.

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
  `move` in `revise_topics`, so their progress counts toward it.
