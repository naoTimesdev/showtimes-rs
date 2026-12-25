# 03 - Changes

What changed, was replaced or was removed. Newest phase last.

## Phase 0

- Added `AGENTS.md` (loaded by Claude Code through `CLAUDE.md`) and this `docs/` folder.

## Phase 1

### Dependencies

| Before | Now | Why |
|---|---|---|
| Own `async-graphql` fork | `async-graphql` 7.2 from crates.io | The fork only changed the hash map returned by data loaders |
| `jwt-lc-rs` | `jsonwebtoken` 12 with `aws-lc-rs` in FIPS mode | Maintained upstream, and it compiles with current toolchains |
| `ahash` | The standard `HashMap` | Only needed because of the fork |

- Signing with `ES256K` (`mode = "es256k1"`) is gone: `jsonwebtoken` does not support it.
- Development builds no longer use LTO, and skip debug info for dependencies. They are much faster to build.
- The minimum Rust version is now 1.94.

### Storage

| Before | Now |
|---|---|
| MongoDB, one handler struct for each collection | PostgreSQL, plain query functions. See [02](02-database.md) |
| ClickHouse event log, written after the change | `events` and `rss_entries`, written in the same transaction |
| Meilisearch mirror (`showtimes_search`, `SearchModel` derive) | Removed. Search is a query on `projects` |
| `showtimes_gql/paginator` | Removed. Paging is part of `showtimes_db` |
| Sessions and RSS behind a global lock | A shared connection without a lock |
| `tokio-cron-scheduler` | A timer for each of the two RSS jobs. At most 16 feeds are fetched at once |

- Statistics are counted by the database.
- The mutations went from about 7,450 to 4,320 lines, mostly search mirroring and repeated permission checks.
- `[database] mongodb` is now `postgres`. The `[search]` and `[events]` sections of `config.toml` are gone.
- `compose.yaml` starts PostgreSQL, Valkey and the server, and keeps their data.
- The old `showtimes_migrate` is not built anymore. It becomes the importer in phase 3.
- `showtimes_gql/mutations/tests/api.rs` tests permissions, collaborations and deletes through the API.
