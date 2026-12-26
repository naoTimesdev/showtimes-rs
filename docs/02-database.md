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
- **Search** looks for a part of the title or an alias, with a trigram index on `projects.search_text`.
  PostgreSQL fills that column itself. Compare it with `project_search_pattern(...)`. Full-width and half-width text are the same
  (`ＳＡＯ` and `SAO`), accents are not (`Pokémon` and `Pokemon`).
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
- Tokens from before migration 2 are encrypted when the server starts. Old copies of them can stay in backups, and in the
  files of PostgreSQL until it has cleaned up. `SELECT convalidated FROM pg_constraint WHERE conname =
  'encrypted_text_check'` is true once everything is encrypted.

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

## Running the tests

Each test gets its own empty database, so the user needs permission to create databases.

```bash
brew install postgresql@18 valkey
export DATABASE_URL=postgres://postgres@127.0.0.1:5432/postgres
export VALKEY_URL=redis://127.0.0.1:6379 # the login tests need Valkey, this is the default
cargo test --workspace
```
