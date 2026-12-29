# 04 - Known issues

Found by reading the code on 2026-12-25, before the rework. Mark each one **Fixed** with the phase when it is done.

## Security

| Issue | Where | State |
|---|---|---|
| The time to check a wrong master key says how much of it is right | `showtimes/src/routes/graphql.rs` | Fixed, phase 3 |
| `createSession` is documented as admin-only, but any logged-in user can create a session for any other user | `showtimes_gql/mutations/src/lib.rs` | Fixed, phase 1 |
| A malformed `X-Orchestrator` header silently runs the request as the caller. With the master key that means as Owner | `showtimes_gql/common/src/lib.rs`, `Orchestrator::from_header` | Fixed, phase 1 |
| With the master key, the key itself is stored as the Owner's Discord ID, so it can show up in API answers | `showtimes_db/src/models/users.rs`, `stub_owner` | Fixed, phase 1 |
| `X-Orchestrator` is ignored by the server, user and RSS mutations | `showtimes_gql/mutations/src/lib.rs` | Fixed, phase 1 |
| OAuth codes, login state and API keys are written to logs and GraphQL errors | `mutations/src/users.rs`, `common/src/guard.rs`, `routes/graphql.rs` | Fixed, phase 1 |
| Discord access and refresh tokens are included in user events | `showtimes_events/src/models/users.rs` | Fixed, phase 1 |
| Logging out leaves the refresh token working for 90 days | `mutations/src/lib.rs` | Fixed, phase 5 |
| Discord tokens are plain text in the database | `showtimes_db` | Fixed, phase 5: encrypted |
| Valkey has the tokens of every session, so whoever reads it can log in as anyone | `showtimes_session` | Fixed, phase 5: only hashes |
| A visual novel cannot be added: `createProject` refuses the `v` of its ID, and the client for VNDB needs it | `mutations/src/projects.rs` | Fixed, phase 5 |
| Adding a role that exists already fails with a database error | `mutations/src/projects.rs` | Fixed, phase 5: error `3007` |
| A new avatar or poster has the address of the old one, so browsers show the old one for a week | `mutations/src/common.rs` | Fixed, phase 5: every upload has its own name |
| The UI keeps its login where any script on the page can read it | `../naoTimesUIV3` | Fixed, phase 5: cookies that scripts cannot read |
| The UI exposes the Meilisearch private key to browsers | `../naoTimesUIV3/nuxt.config.ts` | Fixed, phase 5: Meilisearch is gone |
| An invalid `redirect_url` makes the Discord authorize route panic | `showtimes/src/routes/oauth2.rs` | Fixed, phase 1 |
| An API key can make another one that is allowed to do more | `mutations/src/lib.rs` | Fixed, phase 5 |
| New API keys are sent to everyone who listens to user events | `mutations/src/users.rs` | Fixed, phase 1 |
| `previewRssFeed` has no permission check | `mutations/src/rss.rs` | Fixed, phase 1 |
| Adding a feed makes the server fetch any address, also ones inside its own network | `showtimes_rss/src/client.rs` | Fixed, phase 5: only public addresses, also after a redirect. Debug builds allow local ones |
| A wrong template with Japanese text can crash the request that uses it | `showtimes_rss/src/template.rs` | Fixed, phase 5 |
| The state of a Discord login is not tied to the browser that started it, so someone can be logged in to the account of another person without noticing | `showtimes/src/routes/oauth2.rs` | Fixed, phase 5: the UI only accepts a login that it started itself |
| A login reply from Discord that cannot be parsed is printed with its tokens | `showtimes_session/src/oauth2/discord.rs` | Fixed, phase 1 |
| **With local storage, `/images/..%2F..%2F/config.toml` returns any file the server can read, without a login** | `showtimes_fs/src/lib.rs`, `make_file_path` | Fixed, phase 1 |
| Anyone can link any Discord server to a server of their own, and take over what the bot does there | `mutations/src/servers.rs` | Fixed, phase 4 |
| Anyone can point a project at any FansubDB project, and the bot changes that one | `mutations/src/common.rs` | Fixed, phase 4 |

## Login and access

| Issue | Where | State |
|---|---|---|
| API keys are stored hashed but looked up unhashed, so a saved key never matches | `routes/graphql.rs`, `common/src/data_loader.rs` | Fixed, phase 1 |
| WebSocket connections never load the user, so every guarded subscription is refused | `routes/graphql.rs`, `on_ws_init` | Fixed, phase 1 |
| `X-Orchestrator: Discord <id>` keeps a leading space, so the user is never found | `common/src/lib.rs` | Fixed, phase 1 |
| Sessions stop working two minutes before they expire | `showtimes_session/src/manager.rs` | Fixed, phase 1 |
| Staff cannot update their own role, only server owners and managers can | `mutations/src/projects.rs`, `check_permissions` | Fixed, phase 2 |
| A refreshed session is never saved, so it is refused | `routes/graphql.rs` | Fixed, phase 1 |
| No mutation can add or remove server members | `mutations/src/servers.rs` | Fixed, phase 2 |
| Logging in twice within a second deletes the new session | `showtimes_session/src/manager.rs` | Fixed, phase 2 |
| Restarting Valkey breaks every login until the server restarts too | `showtimes_session/src/manager.rs` | Fixed, phase 1 |

## Data

| Issue | Where | State |
|---|---|---|
| Deleting by filter removes one document, so deleting a server or project leaves orphans | `showtimes_db/src/macros.rs`, `delete_by` | Fixed, phase 1 |
| Removing any server member also removes the Owner | `showtimes_db/src/models/server.rs`, `remove_owner` | Fixed, phase 1 |
| Changes to several documents are not atomic | collaborations, project and server deletes | Fixed, phase 1 |
| Two updates to one project at the same time overwrite each other | `mutations/src/projects.rs` | Fixed, phase 1 |
| A failed search or event write returns an error after the data was already saved | `mutations/src/common.rs` | Fixed, phase 1 |
| Changing only the status of a role removes the air date of the episode | `mutations/src/projects.rs` | Fixed, phase 1 |
| Deleting a project that was copied by a collaboration deletes the poster of the original | `mutations/src/projects.rs` | Fixed, phase 1 |
| Deleting a server only removes one of its projects from a collaboration | `mutations/src/servers.rs` | Fixed, phase 1 |
| An invite can be answered twice at the same time | `mutations/src/collaborations.rs` | Fixed, phase 1 |
| Local storage never creates the folder of a new server or project, so uploads fail | `showtimes_fs/src/local.rs` | Fixed, phase 1 |
| A project that is copied by accepting a collaboration has no "created" event | `mutations/src/collaborations.rs` | Fixed, project events |
| A project that is copied by a collaboration keeps the Discord role of the other server | `showtimes_db/src/models/project.rs` | Fixed, phase 4 |

## Wrong results

| Issue | Where | State |
|---|---|---|
| A user with several servers only gets one back | `common/src/data_loader.rs`, limit by key count | Fixed, phase 1 |
| Page cursors compare IDs whatever the sort order, so pages repeat or skip entries | `showtimes_gql/paginator` | Fixed, phase 1 |
| Asking for project IDs *and* servers returns either, not both, for admins | `paginator/src/projects.rs` | Fixed, phase 1 |
| Collaboration lookup can match a server and a project from different entries | `common/src/data_loader.rs` | Fixed, phase 1 |
| Reading the event log drops the last partial page | `showtimes_events/src/streams.rs` | Fixed, phase 1 |
| Deleting a project logs the wrong event data | `mutations/src/projects.rs` | Fixed, phase 1 |
| Changing only the status of a project is refused as "no fields" | `mutations/src/projects.rs` | Fixed, phase 1 |
| A project cannot have its aliases cleared | `mutations/src/projects.rs` | Fixed, phase 1 |
| The automatic poster color is `0xRRGGBBAA` instead of `0xRRGGBB`, so it is a different color | `showtimes_metadata/src/image.rs` | Fixed, phase 1 |
| A new role cannot be marked as done in the episodes that were there before it | `showtimes_db/src/models/project.rs` | Fixed, project events |
| Syncing the metadata removes unreleased episodes when every role is done, and keeps the ones nobody started | `showtimes_db/src/models/project.rs` | Fixed, project events |
| "My tasks" and "Ready to release" only look at the projects that the UI has loaded already, 20 at first | `../naoTimesUIV3/app/pages/dashboard/index.vue` | Fixed, after phase 5: the API filters them |
| Syncing the metadata replaces dates that were corrected by hand, and removes them when the source has none | `mutations/src/projects.rs` | Fixed, after phase 5 |

## RSS

| Issue | Where | State |
|---|---|---|
| Conditional requests send `Last-Modified`/`ETag` instead of `If-Modified-Since`/`If-None-Match`, so feeds are always downloaded in full | `showtimes/src/tasks.rs` | Fixed, phase 1 |
| A new feed announces its whole history on the first fetch | `showtimes/src/tasks.rs` | Fixed, phase 1 |
| Servers without premium count as premium, so they have no feed limit | `mutations/src/rss.rs` | Fixed, phase 1 |
| Removing a premium can disable feeds while another premium is active | `mutations/src/servers.rs` | Fixed, phase 1 |
| Changing the integrations of a feed checks those of the server | `mutations/src/rss.rs` | Fixed, phase 1 |
| A feed that never answers is never given up on | `showtimes_rss/src/lib.rs` | Fixed, phase 1 |
| A feed that is gone is fetched forever | `showtimes/src/tasks.rs` | Fixed, after phase 5: disabled after failing for a day |
| Links in the text of an entry lose their address | `showtimes_rss/src/markdown.rs` | Fixed, phase 1 |
| Fields with an underscore, like `{media_thumbnail}`, do not work in a message | `showtimes_rss/src/template.rs` | Fixed, phase 3 |
| Everything after a single `{` or `}` in a message is not filled in | `showtimes_rss/src/template.rs` | Fixed, phase 3 |
| Imported feeds without a message send the default one, and their embeds get an author | `showtimes/src/import/rss.rs` | Fixed, phase 4 |
| The message of a feed cannot be removed | `mutations/src/rss.rs` | Fixed, phase 4 |
| Servers with a short name, or a long one that is not in Latin letters, cannot be added | `mutations/src/servers.rs` | Fixed, phase 4 |
| A new poster keeps the main color of the old one | `mutations/src/projects.rs` | Fixed, phase 5 |

## Speed

| Issue | Where | State |
|---|---|---|
| Sessions and RSS each sit behind one global lock, so requests queue | `showtimes/src/state.rs` | Fixed, phase 1 |
| Anilist requests still share one lock, because its client tracks the rate limit | `showtimes/src/main.rs` | Fixed, after phase 5. Up to 5 run at the same time, and they wait together |
| Once the limit of Anilist is used up, the next request runs into its block of one minute | `showtimes_metadata/src/providers/anilist.rs` | Fixed, after phase 5 |
| Statistics load every project into memory to count them | `models/src/stats.rs` | Fixed, phase 1 |

## Other

| Issue | Where | State |
|---|---|---|
| Everything an owner of Showtimes does is in the event log without their name, as if the system did it | `mutations/src/common.rs` | Fixed, after phase 5 |
| The server crashes at the start when it was built without the history of git, like in Docker | `showtimes/src/main.rs` | Fixed, after phase 5 |
| The database logs `role "root" does not exist` every 5 seconds in Docker, from its health check | `compose.yaml` | Fixed, after phase 5 |
| With S3, a file that is not there is an error instead of missing, so a new bucket stops the start of the server and the covers of an import | `showtimes_fs/src/s3.rs` | Fixed, after phase 5 |
| The server starts with the example token of VNDB, and then every request to VNDB fails | `showtimes_shared/src/config.rs` | Fixed, after phase 5 |
| A movie with several parts on AniList gets only one, and an update from AniList removes the ones that were added by hand | `mutations/src/projects.rs` | Fixed, after phase 5 |
| `uv run` refuses to start the predictor scripts, they allowed a Python that is too old for numpy | `release-predictor-python/pyproject.toml` | Fixed, after phase 5 |
| The locked `aws-lc-fips-sys` 0.13.7 (through `jwt-lc-rs`) does not compile with current Apple clang | `Cargo.lock` | Fixed, phase 1 |
| Two session tests checked the refresh token instead of the session token, so they always failed | `showtimes_session/src/lib.rs` | Fixed, phase 1 |
| `config.toml.example` no longer matches the config structs | `config.toml.example` | Fixed, phase 1 |
| The UI connects subscriptions to `/graphql` instead of `/graphql/ws` | `../naoTimesUIV3/nuxt.config.ts` | Fixed, phase 5: it has no subscriptions anymore |
| A request for TMDb or VNDB metadata panics when that service is not configured | `mutations/src/projects.rs` | Fixed, phase 1 |
| An unexpected Anilist or TMDb reply with Japanese text can crash the request | `showtimes_metadata/src/errors.rs` | Fixed, phase 1 |
| The playground at `/graphql` stays on "Loading", because it loads the newest version of some scripts | `showtimes/assets/graphiql.html` | Fixed, phase 3 |
| The default images are never stored and have no route, so their links do not work | `showtimes/src/main.rs` | Fixed, phase 3 |
