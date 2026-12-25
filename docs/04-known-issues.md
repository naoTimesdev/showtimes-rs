# 04 - Known issues

Found by reading the code on 2026-12-25, before the rework. Mark each one **Fixed** with the phase when it is done.

## Security

| Issue | Where | State |
|---|---|---|
| `createSession` is documented as admin-only, but any logged-in user can create a session for any other user | `showtimes_gql/mutations/src/lib.rs` | Open |
| A malformed `X-Orchestrator` header silently runs the request as the caller. With the master key that means as Owner | `showtimes_gql/common/src/lib.rs`, `Orchestrator::from_header` | Open |
| With the master key, the key itself is stored as the Owner's Discord ID, so it can show up in API answers | `showtimes_db/src/models/users.rs`, `stub_owner` | Open |
| `X-Orchestrator` is ignored by the server, user and RSS mutations | `showtimes_gql/mutations/src/lib.rs` | Open |
| OAuth codes, login state and API keys are written to logs and GraphQL errors | `mutations/src/users.rs`, `common/src/guard.rs`, `routes/graphql.rs` | Open |
| Discord access and refresh tokens are included in user events | `showtimes_events/src/models/users.rs` | Open |
| The UI exposes the Meilisearch private key to browsers | `../naoTimesUIV3/nuxt.config.ts` | Open |
| An invalid `redirect_url` makes the Discord authorize route panic | `showtimes/src/routes/oauth2.rs` | Open |

## Login and access

| Issue | Where | State |
|---|---|---|
| API keys are stored hashed but looked up unhashed, so a saved key never matches | `routes/graphql.rs`, `common/src/data_loader.rs` | Open |
| WebSocket connections never load the user, so every guarded subscription is refused | `routes/graphql.rs`, `on_ws_init` | Open |
| `X-Orchestrator: Discord <id>` keeps a leading space, so the user is never found | `common/src/lib.rs` | Open |
| Sessions stop working two minutes before they expire | `showtimes_session/src/manager.rs` | Open |
| Staff cannot update their own role, only server owners and managers can | `mutations/src/projects.rs`, `check_permissions` | Open |

## Data

| Issue | Where | State |
|---|---|---|
| Deleting by filter removes one document, so deleting a server or project leaves orphans | `showtimes_db/src/macros.rs`, `delete_by` | Open |
| Removing any server member also removes the Owner | `showtimes_db/src/models/server.rs`, `remove_owner` | Open |
| Changes to several documents are not atomic | collaborations, project and server deletes | Open |
| Two updates to one project at the same time overwrite each other | `mutations/src/projects.rs` | Open |
| A failed search or event write returns an error after the data was already saved | `mutations/src/common.rs` | Open |

## Wrong results

| Issue | Where | State |
|---|---|---|
| A user with several servers only gets one back | `common/src/data_loader.rs`, limit by key count | Open |
| Page cursors compare IDs whatever the sort order, so pages repeat or skip entries | `showtimes_gql/paginator` | Open |
| Asking for project IDs *and* servers returns either, not both, for admins | `paginator/src/projects.rs` | Open |
| Collaboration lookup can match a server and a project from different entries | `common/src/data_loader.rs` | Open |
| Reading the event log drops the last partial page | `showtimes_events/src/streams.rs` | Open |
| Deleting a project logs the wrong event data | `mutations/src/projects.rs` | Open |

## RSS

| Issue | Where | State |
|---|---|---|
| Conditional requests send `Last-Modified`/`ETag` instead of `If-Modified-Since`/`If-None-Match`, so feeds are always downloaded in full | `showtimes/src/tasks.rs` | Open |
| A new feed announces its whole history on the first fetch | `showtimes/src/tasks.rs` | Open |

## Speed

| Issue | Where | State |
|---|---|---|
| Sessions, RSS and Anilist each sit behind one global lock, so requests queue | `showtimes/src/state.rs` | Open |
| Statistics load every project into memory to count them | `models/src/stats.rs` | Open |

## Other

| Issue | Where | State |
|---|---|---|
| The locked `aws-lc-fips-sys` 0.13.7 (through `jwt-lc-rs`) does not compile with current Apple clang | `Cargo.lock` | Fixed, phase 1 |
| Two session tests checked the refresh token instead of the session token, so they always failed | `showtimes_session/src/lib.rs` | Fixed, phase 1 |
| `config.toml.example` no longer matches the config structs | `config.toml.example` | Open |
| The UI connects subscriptions to `/graphql` instead of `/graphql/ws` | `../naoTimesUIV3/nuxt.config.ts` | Open |
