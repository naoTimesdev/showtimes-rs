# showtimes-rs modernization: index

Start here if you are picking this work up in a fresh session. For visitors there are the [README](../README.md),
[self-hosting](self-hosting.md) and the [API guide](api.md): keep them up to date too.

| Doc | What it holds |
|---|---|
| [01-overview-and-decisions](01-overview-and-decisions.md) | Why, the owner's decisions, before and after |
| [02-database](02-database.md) | PostgreSQL schema, indexes, conventions, adding a migration |
| [03-changes](03-changes.md) | What was changed, replaced or removed |
| [04-known-issues](04-known-issues.md) | Every bug found, marked fixed or open |
| [05-staging-and-cutover](05-staging-and-cutover.md) | Staging setup, import runbook, go/no-go list, rollback |
| [06-api-changes](06-api-changes.md) | GraphQL changes the bot and UI will notice |
| [07-ui-backlog](07-ui-backlog.md) | Legacy React UI features against V3 |
| [08-improvements](08-improvements.md) | Ideas that are not part of this work |
| [09-accounts-and-login](09-accounts-and-login.md) | Login methods, account linking and merging |

## Status

| Phase | State |
|---|---|
| 0. Docs and baseline | Done |
| 1. PostgreSQL in this repository | Done |
| 2. Accounts and API additions | Done |
| 3. Importer | Done, and tried with a copy of the production data |
| 4. Bot port (`../naoTimesdev`) | Done, but not tried on Discord yet |
| 5. UI (`../naoTimesUIV3`) | Done |
| 6. Staging | Not started |
| 7. Cut-off, all projects at once | Not started |

All work is on `master`, here, in the UI and in the bot. They are released together.
