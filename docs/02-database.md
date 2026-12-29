# 02 - Database

PostgreSQL 18 holds everything that must survive. Valkey holds sessions and the RSS entries that were already seen.

The schema is in `showtimes_db/migrations/`, with comments. The server applies missing migrations when it starts.

## Conventions

- **IDs** are UUIDv7 in the database and ULIDs in the API: the same 128 bits, written differently. Convert with
  `ulid_to_uuid` and `uuid_to_ulid`. Newer IDs sort after older ones, so lists can be paged by ID.
- **Enumerations** are `text` in **`snake_case`**, while Rust enum variants remain `PascalCase`, with a `CHECK` where
  the list is short and stable.
- **Repeated value objects** (`users.avatar`, `servers.avatar`, `projects.poster`) are flattened into typed columns
  (`poster_color` is 24-bit RGB `integer`). **Shared external links** (`integrations`) use a central `integrations` table
  with `metadata jsonb` plus `server_integrations`, `project_integrations`, and `rss_feed_integrations` junction tables.
  **Progress items and role statuses** are normalized into `project_progress` and `project_progress_statuses` (with FKs to
  both `project_progress` and `project_roles`). Custom per-locale role names live in `project_role_translations` (FK to
  `project_roles`, `ON DELETE CASCADE`).
- **Heterogeneous/read-as-a-whole blobs** (`rss_feeds.display`, `rss_entries.entries`, `events.data`) remain `jsonb`.
  `events` also extracts `change_type`, `project_id`, `server_id`, and `batch_id` into nullable indexed columns.
- **Deletes cascade.** Deleting a server removes its projects, feeds, premiums, invites and collaborations.
- **Search** looks for a part of the title or an alias (or a close trigram match via `word_similarity` / `<%`), with a
  GIN trigram index on `projects.search_text`. PostgreSQL fills that column itself using `immutable_unaccent` and NFKC
  normalization, so full-width/half-width text (`ＳＡＯ` and `SAO`) and accents (`Pokémon` and `Pokemon`) match alike.
  When sorting by default (`ID_ASC`), project search results are ranked by `word_similarity DESC, id ASC`. Wildcard
  queries (`%`, `_`, `\`) stay literal via `project_search_pattern(...)`.
- **The database needs a `libc` UTF-8 locale**, such as `en_US.UTF-8`. With `C`, `C.UTF-8` or an ICU locale the search
  index leaves out Japanese, Korean, Chinese and Cyrillic, and those searches read every project. To check:
  `SELECT show_trgm('薬屋')` must not be empty.
- **Secrets** are never stored as plain text, see below.

## Secrets

| What | Where | Stored as |
|---|---|---|
| Discord access and refresh tokens | `users` | Encrypted, AES-256-GCM |
| Passwords | `users.password_hash` | Argon2id hash |
| API keys | `user_api_keys.key_hash` | HMAC-SHA-384 hash |
| Addresses of calendars | `user_calendars.key_hash` | The same hash as for API keys |
| Passkeys | `user_passkeys` | As they are: public keys are not secret |
| Session and refresh tokens | Valkey, `showtimes:session:hashed`, `…:refresh:hashed` | SHA-256 hash |
| Tokens that work once: emails, merging, passkeys | Valkey, `showtimes:token:*` | SHA-256 hash |

- If the server has to read a secret again, encrypt it. If it only has to compare it, store a hash.
- **Encrypted columns have the type `encrypted_text`**, and Rust reads them as `Encrypted`. A value is `enc:v1:` and then
  base64. PostgreSQL refuses anything else, so forgetting to encrypt is an error and not a leak.
- To list all encrypted columns:
  `SELECT table_name, column_name FROM information_schema.columns WHERE domain_name = 'encrypted_text'`
- Each value only works for the user and column it was made for. To encrypt something new, add it to `Secret` in
  `showtimes_db/src/encryption.rs`.
- The key is `encryption_key` in the config. Whoever has both the key and the database can read everything, so do not
  keep them in the same backup.
- **A lost or changed key** breaks nothing for good: people log in with Discord again before they can choose from their
  Discord servers. There is no way to change the key and keep the tokens.
- Tokens are encrypted as `encrypted_text` from the initial migration (`0001_init.sql`) with a validated constraint. Old
  copies of plain-text tokens should never exist in a freshly initialized database. `SELECT convalidated FROM pg_constraint
  WHERE conname = 'encrypted_text_check'` is true from the start.

## Code

| Where | What |
|---|---|
| `showtimes_db/src/{users,servers,projects,collabs,premiums,rss,news}.rs` | One module of query functions for each model |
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

While developing before deployment, if you edit `0001_init.sql`, wipe both the schema and `_sqlx_migrations` before
restarting:

```bash
dropdb --if-exists showtimes
createdb --locale=en_US.UTF-8 --template=template0 showtimes
# or: psql showtimes -c "DROP SCHEMA public CASCADE; CREATE SCHEMA public;"
```

## Running the tests

Each test gets its own empty database, so the user needs permission to create databases.

```bash
brew install postgresql@18 valkey
export DATABASE_URL=postgres://postgres@127.0.0.1:5432/postgres
export VALKEY_URL=redis://127.0.0.1:6379 # the login tests need Valkey, this is the default
cargo test --workspace
```
