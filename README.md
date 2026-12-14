# LiquidSRS

> [!WARNING]
> **Early beta.** LiquidSRS is in early beta. It may have issues, and releases may make breaking changes.

LiquidSRS is a spaced-repetition server for any subject. You create and review cards from inside
the AI assistants you already use, through MCP, and it schedules your reviews with
[FSRS](https://crates.io/crates/fsrs).

This is the core, for one person running LiquidSRS on their own machine. It has no web pages:
your assistant is the interface. It is built on [Laravel for Rust](https://laravel.com/rust) and
PostgreSQL.

- Basic, reverse, cloze and custom HTML cards
- Ten MCP tools for creating cards, reviewing what's due, searching, study summaries, cleaning up decks and feedback
- Flashcards, a progress panel, your decks and your tutor skill maps shown right in the conversation, in assistants that support MCP Apps
- A Socratic tutor skill (`skills/liquidsrs-tutor`) that turns what you learn into cards
- A deck review skill (`skills/liquidsrs-deck-review`) that brings cards made by older models up to date
- CSV import, and CSV and JSON export

## Getting started

You need Rust 1.99 or later and PostgreSQL 19.

```sh
cp .env.example .env               # set APP_ENV=local for development
cargo run -- key:generate
cargo run -- migrate
cargo run -- serve                 # http://127.0.0.1:8000
```

Add `http://127.0.0.1:8000/mcp` to your assistant as a remote MCP server, with a bearer token
from `cargo run -- tokens:create you@example.com`.

An assistant that only signs in with OAuth needs the `oauth` feature: run the server with
`cargo run --features oauth -- serve`. When the assistant opens the sign-in page, run
`cargo run --features oauth -- login:code you@example.com` and enter the code it prints.

`tokens:list you@example.com` shows a learner's tokens and `tokens:revoke you@example.com <id>`
removes one. `archive:export you@example.com archive.json` writes every deck, card and review to a
file, and `archive:import you@example.com archive.json` adds them to an account on this or another
LiquidSRS server, schedules included. Importing the same archive again adds only what is new.

To keep an account here in step with one on another server, such as liquidsrs.com, make a token
there and run `sync:link you@example.com` (add `--server https://your.server` for another one),
which asks for it (or reads it from `SYNC_TOKEN`). Then `sync you@example.com` brings over what each side has that the other
doesn't: deletes reach both sides, and a deck or card changed on both keeps the later change.
Servers read and send a learner's archive at `/api/v1/archive` with a token the learner made;
a token an assistant got by signing in is for the MCP server only. A card keeps up to 1,000
reviews, and an archive's reviews count toward `MOST_REVIEWS_PER_DAY` on the days they happened.
`MOST_REVIEWS_PER_LEARNER` and `MOST_DELETED_PER_LEARNER` limit what an import may bring a learner to.
`.env.example` lists the optional limits on what one learner may keep and do in a day.

## Building on it

The crate is also a library. An application depends on it and chains onto `configure()` to add its
own routes, middleware, migrations and services:

```toml
[dependencies]
liquidsrs = { package = "liquidsrs", git = "https://github.com/enigmabyte-hq/LiquidSRS-Core" }
# Add `features = ["oauth"]` for the OAuth server.
```

```rust
pub fn configure() -> ApplicationBuilder {
    liquidsrs::configure().with_routing(|routing, _| {
        routing.web(routes::web::routes);
    })
}
```

- `actions` holds what a learner can do: `decks`, `cards`, `reviews`, `study`, `tutor`, `tokens`,
  `transfers`, `archives`, `feedback` and `public_decks`. They take checked input (`Name`, `CheckedNotes`,
  `CheckedProgress`, `RequestId`) and say no with a `Refusal`, which names the `Limit` that was
  reached when there is one.
- The core registers the session guard for `support::accounts::Users`, so an application signs
  learners in with `Auth<User>` and doesn't call `with_auth` for a guard of its own. With the
  `oauth` feature, a learner signed in that way approves an assistant on `/oauth/authorize` with
  one click instead of a terminal code.
- Routes in the `web` and `api` groups run each request in one database transaction.
  `support::database_scope::act_as(&user)` lets the rest of it read and write that learner's rows.
- `support::limits::LearnerLimits` gives every learner the server's settings. Register your own to
  give each learner theirs.
- The `testing` feature adds `testing::configure()`, which builds the application for a test.

The public API may change between minor versions while the version is 0.x.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Contributions need a signed
[Contributor License Agreement](CLA.md).

## License

Copyright (c) 2026 Enigma Byte LLC. LiquidSRS is free software under the
[GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`). If you run a modified version
as a network service, you must offer its users the source of your version.

It includes material under other licenses, listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
