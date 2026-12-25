# 01 - Overview and decisions

## Why

The server needed four data stores. Every mutation wrote to MongoDB, ClickHouse and Meilisearch with no shared
transaction, so a failure halfway left them disagreeing. Mutations also waited for Meilisearch to index data that the
backend never read. Meanwhile production still ran on the legacy MongoDB collections, written directly by the bot and the
old React UI.

## Before and after

| Concern | Before | After |
|---|---|---|
| Users, servers, projects, RSS feeds | MongoDB | PostgreSQL |
| Event log, RSS history | ClickHouse | PostgreSQL, in the same transaction as the change |
| Search | Meilisearch | PostgreSQL with a trigram index (`pg_trgm`) |
| Sessions, RSS dedupe | Valkey | Valkey |
| Bot storage | Direct MongoDB + Redis cache | GraphQL API |
| Web UI | React app with direct MongoDB access | Nuxt app using the GraphQL API |

## Decisions by the owner (2026-12-25)

- **Source data** is the legacy `showtimesdatas`, `showtimesadmin` and `showtimesuilogin` collections. FansubRSS comes
  from the bot's old Redis and is imported by hand as a separate step.
- **PostgreSQL + Valkey** only.
- **The bot is ported** as part of this work.
- **UI scope**: update, fix, and build the core dashboard. The rest is in [07](07-ui-backlog.md).
- **Accounts** support email/password and Discord, and link together cleanly. See [09](09-accounts-and-login.md).
- **One cut-off for everything**, after testing on a staging server whose data goes through the same import. Old and new
  never run side by side, so there is no compatibility layer.

## Known consequence

The React UI stops working at the cut-off. Until V3 catches up, collaboration, RSS editing and server settings are done
with the bot's slash commands.
