# LiquidSRS

A spaced-repetition server for any subject, where people create and review cards from inside the
AI assistants they already use, through MCP.

This is the headless core: the data model, FSRS scheduling, import and export, the MCP server, the
HTTP API and a command that issues assistant tokens. It has no web pages. It is built on
[Laravel for Rust](https://laravel.com/rust) (beta), PostgreSQL, the
[fsrs](https://crates.io/crates/fsrs) crate for scheduling, and
[rmcp](https://crates.io/crates/rmcp) for the MCP server. A web app can be built on top of it by
depending on this crate and chaining onto `liquidsrs::configure()`.

## What works

- **Scheduling.** Every review runs through FSRS (the `fsrs` crate's FSRS-7 defaults, 90% desired
  retention) in `src/support/scheduling.rs`. `card_state` holds each card's current memory state
  and `card_history` holds every review, whichever surface it came from.
- **Card types.** Basic, reverse (two cards), cloze (`{{c1::hidden}}`, one card per deletion), and
  custom cards whose HTML or SVG is written by the user's AI.
- **MCP server.** `POST /mcp/v1` is served by [rmcp](https://crates.io/crates/rmcp), the official Rust
  MCP SDK, over stateless streamable HTTP with eight tools:
  `create_cards`, `list_decks`, `get_due_cards`, `record_reviews`, `search_cards`,
  `add_public_deck`, `study_summary`, and `tutor_state` (`src/mcp/`).
- **Import and export.** CSV import, CSV and JSON export (`src/actions/`).
- **Public decks.** Shared decks that an assistant can add to an account in one step
  (`add_public_deck`).
- **Assistant tokens.** `tokens:create <email>` creates the learner if needed and prints a new
  token once.
- **Tutor mode.** `skills/liquidsrs-tutor/SKILL.md` saves its skill map with `tutor_state`, turns
  misses into cards, and hands subskills that reach level 4 to spaced repetition.

## Security

- **Row-level security.** Each request runs in one transaction as the PostgreSQL role
  `app_liquidsrs`, which owns no table and can't bypass row-level security
  (`src/support/database_scope.rs`, `database/migrations/2026_12_04_100000_add_row_level_security.rs`).
  Decks, cards, review state, review history, skill maps and tokens are visible only while the
  transaction names their owner, so a query that forgets an ownership check returns nothing. The
  role can only read public decks, and can only look a token up through a database function.
  This guards against missing ownership checks. It does not contain an attacker who can run
  arbitrary SQL as the application, because the application sets the owner itself.
- **Accounts are kept apart.** Users, sessions, the cache and the queue belong to a second role,
  `app_liquidsrs_accounts`, on a connection of its own (`src/support/accounts.rs`). The role that
  serves decks and cards can't read an email address, a sign-in code's hash or a session, and the
  accounts role can't read decks, cards or tokens. Tests share one connection and change role
  instead, which checks the same grants.
- **Queries** are bound parameters throughout, through the query builder and `db::query!`.
- **No passwords.** Users have only an email address. The core has no sign-in pages; assistants
  authenticate with a token.
- **Assistant tokens** are stored as SHA-256 hashes, shown once, and can be revoked. They do not
  expire.
- **Headers.** `/mcp` accepts only a bearer token and never a session cookie. Responses carry
  `X-Frame-Options`, `nosniff`, a referrer policy, a permissions policy, cross-origin opener and
  resource policies, and a content security policy that runs scripts and styles only from this
  origin or with a per-request nonce. Over HTTPS they also carry HSTS.
- **Safe defaults.** A missing `APP_ENV` means production, debug pages can't be turned on in
  production, and `.env.example` starts from the production values.
- **Custom cards** hold HTML or SVG written by an assistant. The core stores it and never renders
  it; anything that shows it must do so in a sandboxed document of its own origin.

## For AI agents

`/llms.txt`, `/.well-known/api-catalog`, `/.well-known/mcp/server-card.json`,
`/.well-known/agent-skills/index.json` and `/.well-known/oauth-protected-resource` are served by
`src/http/handlers/agent_discovery.rs`.

## Versions and releases

- **MCP** is served at `/mcp/v1`. Within a version, tools only gain optional arguments and output
  fields. Removing or renaming a tool or field, or changing what one means, needs `/mcp/v2` beside
  it. `/mcp` answers as the current version.
- **HTTP API** routes live under `/api/v1` and follow the same rule. `GET /api/v1/version` reports
  the API version, the app version and the MCP address.
- **Migrations** must leave the previous release working, so a release can be rolled back without
  rolling back the database. Add columns as nullable or with a default, and drop or rename a
  column or table only in the release after the code stopped using it. Migrations are forward-only.

## Not built yet

- **OAuth 2.1 for MCP.** Laravel for Rust has social login (an OAuth client) but no OAuth server,
  API token package, or MCP support. Assistants authenticate with a personal bearer token from
  `tokens:create`, stored as a SHA-256 hash. The Claude and ChatGPT directories require
  OAuth 2.1 with dynamic client registration, so that server still has to be written.
- **Anki `.apkg` import.** Only CSV import exists.
- **Per-user FSRS optimization** and editing a card after it is created.

## Running it

Needs Rust 1.99 or later, PostgreSQL 19, and the `laravel` CLI (or `cargo run --` in its place).
PostgreSQL is the only service: sessions, the cache and the queue are tables in it.

```sh
cp .env.example .env    # then set APP_ENV=local in .env for development
laravel key:generate
laravel migrate
laravel db:seed                              # a test user and two sample public decks
laravel tokens:create you@example.com        # prints a token once
laravel serve                                # http://127.0.0.1:8000
```

Add `{APP_URL}/mcp/v1` to your assistant as a remote MCP server, with the token as the bearer
token.

Locally, one database role can do everything: the application switches to `app_liquidsrs` for
each request and to `app_liquidsrs_accounts` on its second connection, and the migrations create
both roles if they are missing.

In production, run `migrate --force` and `db:seed` as the role that owns the tables. Run the
server with `DATABASE_URL` logging in as `app_liquidsrs` and `ACCOUNTS_DATABASE_URL` logging in as
`app_liquidsrs_accounts`, with `APP_ENV=production`, `APP_DEBUG=false` and `APP_URL` set to the
address people use. Run the binary from the directory holding `storage/`, or set `APP_BASE_PATH`
to it. A new migration must grant the right role what it needs on any table it adds, and give a
learner-owned table a policy like the existing ones.

Secrets may also be supplied as systemd credentials: a file in `$CREDENTIALS_DIRECTORY` named
after the variable in lowercase replaces that variable.

## Checks

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Contributions need a signed
[Contributor License Agreement](CLA.md).

## License

Copyright (c) 2026 Enigma Byte LLC. LiquidSRS is free software under the
[GNU Affero General Public License v3.0](LICENSE) (`AGPL-3.0-only`). If you run a modified version
as a network service, you must offer its users the source of your version.

It includes material under other licenses, listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
