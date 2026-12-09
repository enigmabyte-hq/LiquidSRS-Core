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
- Eight MCP tools for creating cards, reviewing what's due, searching, study summaries and feedback
- Flashcards, a progress panel, your decks and your tutor skill maps shown right in the conversation, in assistants that support MCP Apps
- A Socratic tutor skill (`skills/liquidsrs-tutor`) that turns what you miss into cards
- CSV import, and CSV and JSON export

## Getting started

You need Rust 1.99 or later and PostgreSQL 19.

```sh
cp .env.example .env               # set APP_ENV=local for development
cargo run -- key:generate
cargo run -- migrate
cargo run -- tokens:create you@example.com
cargo run -- serve                 # http://127.0.0.1:8000
```

Add `http://127.0.0.1:8000/mcp/v1` to your assistant as a remote MCP server, with the token as the
bearer token.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Contributions need a signed
[Contributor License Agreement](CLA.md).

## License

Copyright (c) 2026 Enigma Byte LLC. LiquidSRS is free software under the
[GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`). If you run a modified version
as a network service, you must offer its users the source of your version.

It includes material under other licenses, listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
