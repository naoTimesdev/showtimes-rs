# 02 - Database

PostgreSQL 18 holds everything that must survive. Valkey holds sessions and the RSS entries that were already seen.

The schema is in `showtimes_db/migrations/`, with comments. The server applies missing migrations when it starts.

## Conventions

- **IDs** are UUIDv7 in the database and ULIDs in the API: the same 128 bits, written differently. Convert with
  `ulid_to_uuid` and `uuid_to_ulid`. Newer IDs sort after older ones, so lists can be paged by ID.
- **Enumerations** are `text` with the names that serde uses, and a `CHECK` where the list is short and stable.
- **Lists that are only read as a whole** (integrations, posters, the statuses of an episode) are `jsonb`. Anything that
  is joined or looked up (members, roles, episodes) is its own table.
- **Deletes cascade.** Deleting a server removes its projects, feeds, premiums, invites and collaborations.
- **Search** looks for a part of the title or an alias, with a trigram index on `project_search_text(title, aliases)`.
  A query has to use that same function, or the index is not used.
- **API keys** are stored as a hash only.

## Code

| Where | What |
|---|---|
| `showtimes_db/src/{users,servers,projects,collabs,premiums,rss}.rs` | One module of query functions for each model |
| `showtimes_db/src/page.rs` | Paging: `Page` in, one page of rows and the total out |
| `showtimes_events/src/lib.rs` | `Events` collects events, saves them with the change, publishes them after the commit |

To change something:

1. Start a transaction.
2. Read with `find_for_update`, which locks the row, so two changes at the same time cannot overwrite each other.
3. Save, and `push` the event.
4. `events.commit(tx)`: saves the events, commits, then publishes.

In a GraphQL resolver, always turn a database error into `.db_error(GQLErrorCode::…)`. A bare `?` compiles, but it
shows the database error to the user.

## Adding a migration

Add `showtimes_db/migrations/000N_name.sql`. Never edit one that has run on staging or production.

## Running the tests

Each test gets its own empty database, so the user needs permission to create databases.

```bash
brew install postgresql@18 valkey
export DATABASE_URL=postgres://postgres@127.0.0.1:5432/postgres
cargo test --workspace
```
