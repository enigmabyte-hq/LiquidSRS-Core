# Laravel for Rust Application

This is a headless Laravel for Rust application: models, scheduling, the MCP server, the HTTP API and console commands. It has no web pages or frontend; a web app is built on top of it by depending on this crate and chaining onto `configure()`.

## Project Layout

- `src/app.rs` — Application configuration (`Application::configure()`), migrations, auth, routing, and middleware.
- `src/routes/` — Route definitions (`web.rs` for agent discovery files only, `api.rs`, `mcp.rs`).
- `src/http/handlers/` — Request handlers organized by resource.
- `src/http/middleware/` — Application middleware.
- `src/models/` — Database models and factories.
- `src/config/` — Application configuration structs.
- `src/console/` — Console commands.
- `database/migrations/` — SQL migrations.
- `tests/suite/` — Feature and direct component tests (`#[laravel::test]`), one module per file in `tests/suite/main.rs`, built as a single test binary so a change rebuilds and links once and the tests run side by side. Only a test that changes the whole process (an environment variable, a once-per-process report) gets its own file in `tests/`. A new test module also goes into the groups in `.cargo/mutants-groups.toml` whose code it tests, so mutation runs run it for those files.

## Commands

- Run tests: `cargo test` (filter by name, e.g. `cargo test posts`, or one file with `cargo test --test suite tutor::`)
- Run app commands: `laravel <command>` (e.g. `laravel route:list`, `laravel list`, `laravel migrate`), or `cargo run -- <command>` if the `laravel` CLI is not installed
- Lint Rust: `cargo clippy --all-targets`
- Format Rust: `cargo fmt`

## Conventions

- Check the installed framework docs first. Never guess Laravel for Rust APIs from Laravel PHP or other Rust frameworks—use the `writing-laravel-rust-apps` skill to locate and read the exact Markdown docs for the installed `laravel-rust` version.
- Check sibling files before adding new code and match the application's existing patterns. Be disciplined about creating new folders—organize cleanly by domain, keep a model's factory and policy in the same file as the model, and group small sets of events or listeners together rather than splitting every type into its own file.
- Keep handlers lean and resource-oriented, using standard CRUD actions (`index`, `show`, `create`, `store`, `edit`, `update`, `destroy`). When an operation doesn't fit those verbs, create a focused sub-resource handler module rather than adding custom verb functions to an existing resource.
- Write expressive, direct, idiomatic Rust. Favor clear domain names, short cohesive functions, and shallow structure over layers of indirection (no speculative repositories or abstract wrappers). Use comments sparingly—only for a non-obvious *why*, never to narrate what the code does.
- An action refuses what it can't take, with `refuse` or `over` from `src/actions/refusals.rs`, or takes a checked type (`Name`, `CheckedNotes`, `CheckedProgress`, `RequestId`). MCP tools and commands translate input and call actions; they don't hold checks or queries of their own.
- An action finds a learner's rows by `user_id`, never through `user.decks()` and the like: a relationship queries the connection the user was read from, which for a user is the accounts connection.
- An action that needs a learner's limits asks `support::limits::of(user_id)`, not the `Limits` settings.
- Keep tests straightforward and focused on app behavior. Write HTTP feature tests (`app.get`, `app.post`, etc.) with subsystem fakes (`queue::fake`, `mail::fake`, etc.), and test jobs, listeners, and scheduled logic directly in their own test files. Verify changes with real tests rather than throwaway scripts, and do not test framework behavior itself.

## Versions and rollbacks

- MCP is served at `/mcp/v1` and the HTTP API under `/api/v1`. `/mcp` answers as the newest MCP version and is the address everything suggests. Within a version, only add optional tool arguments, output fields, and routes. A breaking change goes into a new version beside the old one.
- Other crates build on `configure`, `actions`, `models`, `config`, `seeders` and `support` (`accounts`, `agents`, `cloze`, `credentials`, `database_scope`, `limits`, `names`, `scheduling`, `storage`). Changing or removing a public item there is a breaking change and takes a new minor version while the version is 0.x. Types the actions return are `#[non_exhaustive]`, so adding a field isn't one. Everything else stays private.
- Every migration must leave the previous release working: add columns as nullable or with a default, and drop or rename only in the release after the code stopped using it.
- A migration that adds a table grants `app_liquidsrs` what it needs, and gives a learner-owned table a row-level security policy like the existing ones, then calls `use_lz4_for_long_values()` so its long columns are compressed like the rest.
- `users`, sessions, the cache and the queue are reachable only on the `accounts` connection. Read or write a user inside `accounts::within(async || ..)` (`src/support/accounts.rs`), building the query inside the closure, and never join learner tables to `users`. Tests can't catch a miss, because they share one connection. `.github/scripts/two-roles.sh` runs the server with both roles and CI runs it; add a call there when a change touches accounts.

## Skills

Load the relevant skill under `.agents/skills/` when working on these areas:

- `writing-laravel-rust-apps` — Locating version-matched framework docs, application structure, resource handlers, action functions, and Rust style.
- `database-and-models` — Models, typed queries, relationships, forward-only migrations, schema builder, and factories.
- `validation-and-input` — Typed request bodies (`Valid<T>`), query structs (`Query<T>`), authorization hooks, and custom rules.
- `auth-and-authorization` — Session/request authentication, auth pages, `#[policy]` structs, and permission checks.
- `queues-and-workflows` — Queued jobs, durable workflows, events, listeners, and scheduled tasks.
- `testing-laravel-rust-apps` — Writing feature tests, database/factory/seeder setup, faking subsystems, and testing jobs and scheduled code directly.
- `upgrading-laravel-rust` — Upgrading `laravel-rust` to a newer release: bumping the crate, applying its bundled upgrade guide, and verifying Clippy and the tests.
