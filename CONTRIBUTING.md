# Contributing to LiquidSRS

Thanks for helping. LiquidSRS is maintained by Enigma Byte LLC.

## Before you start

- For anything larger than a small fix, open an issue first so we can agree on the approach.
- Report security problems privately, as described in the
  [Enigma Byte security policy](https://github.com/enigmabyte-hq/.github/blob/main/SECURITY.md),
  never in a public issue.

## Contributor License Agreement

Every contributor signs the [CLA](CLA.md) once. Comment on your first pull request:

> I have read the CLA and I hereby sign it.

We can't merge a pull request until everyone who wrote commits in it has signed.

## Pull requests

- Keep each pull request to one change, with tests for the behaviour it adds or fixes.
- Run the checks before you push (they need PostgreSQL; see the README):

  ```sh
  cargo fmt --check
  cargo clippy --all-targets -- -D warnings
  cargo test
  ```

- Follow the conventions in [AGENTS.md](AGENTS.md): match sibling files, keep handlers lean, and
  keep migrations forward-only and safe for the previous release.
- Within an MCP or API version, only add optional arguments, output fields and routes. A breaking
  change goes into a new version beside the old one.

By contributing you agree that your contribution is licensed as described in the CLA, and that the
project is distributed under the [GNU Affero General Public License v3.0](LICENSE).
