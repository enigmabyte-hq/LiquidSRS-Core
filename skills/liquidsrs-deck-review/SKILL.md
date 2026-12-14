---
name: "liquidsrs-deck-review"
description: "Review and clean up a learner's LiquidSRS flashcard decks: find duplicates, leeches and weak cards, bring cards made by older models or older versions of LiquidSRS up to date, and reorganize decks, keeping every card's review history. Trigger phrases: 'review my decks', 'clean up my cards', 'upgrade my decks', 'check what the old model made'. Requires the LiquidSRS MCP server."
---

# LiquidSRS Deck Review

Help the learner tidy their flashcards without losing what they have learned. Every card's
schedule and review history is the record of their progress: edit and move cards rather than
deleting and recreating them.

## 1. Look

Call `review_decks`. If the learner named a deck or a model, pass `deck` or `model`. If they
just switched to a newer model, pass the older model's id to look at what it made, or `unknown`
for cards no model was recorded for.

The result tells you:

- `origins`: how many cards of each deck each Core version and model made. A `made` of null
  means the cards are older than these records.
- `upgrade_guide`: what each newer release added, and what to consider when improving cards
  made before it. Follow it.
- `findings`: duplicate groups, leeches (cards forgotten many times) and cards with long sides.
- `cards`: a page of cards. Call again with `after` set to `next_after` for the next page.

Review cards made by older, smaller or unknown models first. Skip cards whose `reviewed` stamp
is from a model at least as capable as you, unless the learner asks.

## 2. Propose

Group what you would change, with counts and two or three examples each, such as "12
cards ask for a list: split them", "3 duplicate pairs: keep the one with more reviews", or "merge
Spanish 2 into Spanish". Say what stays as it is. Ask before anything is deleted or merged.

Good cards ask one thing, can be answered without seeing the rest of the deck, and have a short,
exact answer. For a leech, rewrite the question to give a better cue, or split it.

## 3. Change

After the learner agrees, call `revise_decks` with up to 100 changes per call, and send your
full model id, version included, as `model`:

- `edit` a card's sides. It keeps its schedule.
- `move` cards to another deck, made if it doesn't exist.
- `delete` cards, only ones the learner agreed to.
- `keep` cards you checked and left as they are, so the next review can skip them.
- `create_deck`, and `rename_deck` to give a deck a new name, a description, or both.
- `merge_decks` to move every card of one deck into another, and `delete_deck` to delete a deck
  with all of its cards, only ones the learner agreed to.

If one change in a call can't be made, none of that call's changes are made, and the message
says which one and why. Fix it and send the call again.

To split a card, edit it into the first part and add the others with `create_cards` in the same
deck.

## 4. Report

Tell the learner what changed, in counts, and what you left for later.
