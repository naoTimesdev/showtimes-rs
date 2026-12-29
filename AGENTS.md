# AGENTS.md

Guidelines for coding agents (and people) working in this repository.

## Project

`showtimes-rs` is the backend of naoTimes Showtimes: it tracks fansub groups' projects, who is on which role, and the
progress of each episode. It is a Rust workspace serving a GraphQL API (axum + async-graphql).

It was moved from MongoDB, ClickHouse and Meilisearch to **PostgreSQL + Valkey**. Read
[docs/00-README.md](docs/00-README.md) first: it says what is done and what is next.

Related repositories, expected next to this one:

| Path | What it is |
|---|---|
| `../naoTimesdev` | The Discord bot (Python). Being ported from direct MongoDB access to this API |
| `../naoTimesUIV3` | The new web UI (Nuxt/Vue). Uses this API |
| `../naoTimesUI` | The legacy web UI (React). Reference only, retired at the cut-off |

All of them switch over at once, so the GraphQL API may change freely as long as the bot and V3 are changed with it.

## Crates

| Crate | Purpose |
|---|---|
| `showtimes` | The server binary: routes, state, scheduled RSS jobs, and the import of the old data |
| `showtimes_db` | Models and database access |
| `showtimes_events` | Event log and the in-process brokers behind subscriptions |
| `showtimes_gql/*` | GraphQL: `common` (scalars, guards, data loaders), `models`, `queries`, `mutations`, `subscriptions`, `events*` |
| `showtimes_session` | JWT sessions stored in Valkey, Discord OAuth |
| `showtimes_rss` | Feed parsing, templates, dedupe in Valkey |
| `showtimes_fs` | Image storage, local or S3 |
| `showtimes_metadata` | Clients for Anilist, TMDB and VNDB |
| `showtimes_shared` | Config, ULID/UUID helpers, API key type |
| `showtimes_derive` | Macros |
| `showtimes_fansubdb`, `showtimes_i18n`, `showtimes_webhooks` | Not built, nothing uses them yet |

## Commands

```bash
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets
cargo fmt --all
cargo test --workspace          # needs DATABASE_URL and Valkey, see docs/02-database.md
cargo run --bin showtimes        # needs config.toml, see config.toml.example
```

Run clippy, fmt and the tests before every commit that touches code.

## Git

- Work on `master`, like the UI and the bot.
- Agents may commit on their own when a piece of work is finished and passing.
- Use [Conventional Commits](https://www.conventionalcommits.org): `feat:`, `fix:`, `refactor:`, `docs:`, `test:`,
  `chore:`, `build:`. One logical change per commit.
- No `Co-Authored-By` or "generated with" lines.
- Subject line only. Add a body sparingly, when the reason cannot fit in the subject.
- Commits are signed. If signing fails, leave the work uncommitted and say so; do not turn signing off.
- Stage explicit paths, not `git add -A`: the owner may have unrelated edits in progress.
- Do not push, open pull requests or merge unless asked.

## Code

- IDs are ULIDs in the API and native `uuid` in PostgreSQL. Convert with `ulid_to_uuid` / `uuid_to_ulid` from
  `showtimes_shared`.
- One transaction per mutation, covering the data and its events. Publish to the brokers only after the commit.
- Always bind SQL values, never format them into the query.
- Every query module has `#[sqlx::test]` tests. Permission and login rules are tested for the refused cases too.
- Never store a secret as plain text: use the column type `encrypted_text`, or a hash if it is only compared. See
  [docs/02](docs/02-database.md#secrets).
- Never put tokens, API keys, passwords or OAuth codes in logs, errors or events.
- Reuse what is there before adding a helper or a dependency. Match the surrounding style.

## Safety

- The production MongoDB is read-only for this project. Nothing here may write to it.
- Never commit `config.toml`, `.env` or database dumps. Dumps contain login tokens and passwords: keep them in `_dumps/`.
- `config.toml` on a developer machine may hold live credentials. Do not print it.

## Docs

Update the matching file in `docs/` in the same commit as the change: `03` for what changed, `04` for bugs found or
fixed, `06` for anything the bot or UI will notice. `README.md`, `docs/self-hosting.md` and `docs/api.md` are for visitors:
change them when a setting, a step or something they describe changes.
