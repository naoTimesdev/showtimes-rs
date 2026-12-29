# 03 - Changes

What changed, was replaced or was removed. Newest phase last.

## Phase 0

- Added `AGENTS.md` (loaded by Claude Code through `CLAUDE.md`) and this `docs/` folder.

## Phase 1

### Dependencies

| Before | Now | Why |
|---|---|---|
| Own `async-graphql` fork | Upstream `async-graphql` 8.0.0-rc.5, pinned to a commit | The fork only changed the hash map returned by data loaders. Types need a written out `name`: this version turns `UserGQL` into `UserGql` |
| `jwt-lc-rs` | `jsonwebtoken` 12 with `aws-lc-rs` in FIPS mode | Maintained upstream, and it compiles with current toolchains |
| `ahash` | The standard `HashMap` | Only needed because of the fork |
| `image` | `gambaran`, with only AVIF, GIF, JPEG, JPEG XL, PNG and WebP | Our own decoder. Images can be AVIF and JPEG XL now |
| `anyhow` | `color-eyre` | Better error reports |
| `reqwest` 0.12, `redis` 0.32, `rusty-s3` 0.7, `feed-rs` 2, `htmd` 0.2, `ulid` 1, `toml` 0.8 | Their latest versions | `ring` and the second TLS stack are gone |
| `axum-extra`, `tower-layer`, `tower-service`, `urlencoding`, `serde_repr`, `quick-xml`, `tokio-cron-scheduler` | A few lines, or crates that were already there | Fewer crates |

- The poster color comes from a copy of at most 256x256 pixels, instead of from every pixel.
- `showtimes_fansubdb`, `showtimes_i18n` and `showtimes_webhooks` are not built: nothing uses them. Their files are kept.
- The connection to Valkey is restored by itself. Restarting Valkey used to break logins until the server restarted.
- Every GraphQL request is limited in size, not only uploads that announce their size.
- Signing with `ES256K` (`mode = "es256k1"`) is gone: `jsonwebtoken` does not support it.
- Development builds no longer use LTO, and skip debug info for dependencies. They are much faster to build.
- The minimum Rust version is now 1.95, and building on x86-64 needs `nasm`.

### Storage

| Before | Now |
|---|---|
| MongoDB, one handler struct for each collection | PostgreSQL, plain query functions. See [02](02-database.md) |
| ClickHouse event log, written after the change | `events` and `rss_entries`, written in the same transaction |
| Meilisearch mirror (`showtimes_search`, `SearchModel` derive) | Removed. Search uses a trigram index on titles and aliases |
| `showtimes_gql/paginator` | Removed. Paging is part of `showtimes_db` |
| Sessions and RSS behind a global lock | A shared connection without a lock |
| `tokio-cron-scheduler` | A timer for each of the two RSS jobs. At most 16 feeds are fetched at once |

- Statistics are counted by the database.
- The mutations went from about 7,450 to 4,320 lines, mostly search mirroring and repeated permission checks.
- `[database] mongodb` is now `postgres`. The `[search]` and `[events]` sections of `config.toml` are gone.
- `compose.yaml` starts PostgreSQL, Valkey and the server, and keeps their data in a local folder. The port, the login
  of the database and the folder are set in `.env`, see `.env.example`.
- `SHOWTIMES_HOST`, `SHOWTIMES_PORT`, `SHOWTIMES_POSTGRES` and `SHOWTIMES_REDIS` replace what `config.toml` says.
- CI in `.github/workflows/ci.yml` checks the formatting, clippy and all tests. Once they pass, and a container with the
  image starts, it publishes `ghcr.io/naotimesdev/showtimes-rs`. See [05](05-staging-and-cutover.md#images).
- The old `showtimes_migrate` is gone, the import of phase 3 replaces it.
- `showtimes_gql/mutations/tests/api.rs` tests permissions, collaborations and deletes through the API.

## Phase 2: accounts and API additions

- Accounts with an email and password, and connecting, merging and disconnecting Discord. See
  [09](09-accounts-and-login.md).
- Logging in with Discord fills in a missing email.
- Passkeys, as another way to log in.
- Discord tokens are encrypted in PostgreSQL, and Valkey only has hashes of session tokens. See
  [02](02-database.md#secrets).
- New settings: `encryption_key` for that, `ui_url` for logins, passkeys and the links in emails, and the optional
  `trusted_proxy` and `[email]`.
- Two new crates: `argon2` for passwords and `lettre` for emails. Passkeys are checked in
  `showtimes_session/src/passkey.rs` with AWS-LC, which is there already: `webauthn-rs` brings 93 crates, mostly a second
  crypto stack to check the brand of a device.
- Staff can mark their own role as done, and the QC can release, like the bot allows today.
- Members of a server can be managed, and the bot can find servers and people by their Discord ID.

## Phase 3: importer

- `showtimes import-legacy` and `showtimes import-rss` bring the old data over. How to use them is in
  [05](05-staging-and-cutover.md), the code is in `showtimes/src/import`.
- They are part of the server binary, so they use its `config.toml` and add no crates. The files of `mongodump` are read
  directly, folders and archives, so nothing here can connect to MongoDB.
- The images for servers and projects without their own are stored when the server starts, and served at `/invalids`.
- A post counts as sent when its ID or its link is known. The old bot only remembered links.
- `tools/backup_fsrss.py` of the bot also saves the links of posts that were sent already.

## Finer project events

- One event for each thing that changes in a project, instead of one with everything before and after. They are found in
  one place, `ProjectChange::find_all`, by comparing the project before and after a mutation. So a mutation cannot
  forget one, and saving something that is the same already makes none.
- What it looks like in the API is in [06](06-api-changes.md).

## Phase 4: bot port

What the server got for it, the bot has its own docs:

- Only the owner of a Discord server can link it to Showtimes, and only the bot can link to FansubDB.
- The feeds and the open collaboration invites of a server can be listed.
- A preview of a feed works before there is a new post, and shows what templates can use.
- The QC can explain a delay, and staff can make silent changes, like the bot allows today.

## Phase 5: UI

In `../naoTimesUIV3`, on `master`. What is still missing is in [07](07-ui-backlog.md).

| Before | Now |
|---|---|
| Nuxt 3, Tailwind 3, `radix-vue` | Nuxt 4 with its `app/` folder, Tailwind 4, `reka-ui` |
| Apollo and types written by hand | One small request function, with types and checks from `schema.graphql` (`gql.tada`) |
| Meilisearch for the embed | The API, asked by the server of the UI |
| ESLint and Prettier | oxlint and oxfmt |
| Bun and Yarn | pnpm, and Node to run it |

- It has a look of its own: sections in panels, the pink of the logo for the main button, the current page and progress,
  and the poster behind the title of a project. The embed looks the same as before.
- The logo is new: a clock with twelve petals for twelve episodes, the striped one is
  pending. Icons of 48 pixels and less have eight petals. In the UI, `logo.svg` and
  `logo-dark.svg` have no background, for pages. `logo-icon.svg` and `favicon.svg` are the sources of the icons.
  The API has the same one with pink and lime swapped, and braces for hands, from `icon.svg` and `icon-small.svg`.
  `LogoClock.vue` is the one that runs, next to the login, and `spa-loading-template.html` the broken one while the site
  loads. It stays broken while the API is offline.
- The API draws the picture of a link to the embed, at `/og/{server id}`, instead of `og-api.naoti.me`. It is a fixed
  background, `showtimes/assets/og/card.png`, with the name and numbers written on it, in the language of the
  embed. The words are in `preview.ftl` of `showtimes_i18n`, which has Malay now.
- The dashboard opens on the projects, with the roles of the current episode and the release right there. A release can be
  undone from the notice that follows.
- Many episodes, or all positions of a project with one entry, can be changed at once: progress, releases and delays,
  finished and unfinished together. It is saved with one request, and the bot sends one message for it.
- Managers have a page with every collaboration of their server, and the invites that wait for an answer.
- The newest entry of a feed is shown before the feed is added, and the embed next to its code.
- The front page starts with the numbers of the projects. The newest news are above it until they are read, and
  all of them have a page.
- A game, visual novel, film, OVA or book with only one entry has a page without episodes: one list of what is to do
  and who does it. With a second entry it becomes a list like the others.
- An episode can have a title, which is shown instead of its number.
- A release can have a link, which is in its announcement and on the page of the project.
- The login is in cookies that no script can read, and the server renews it. A login of Discord only counts in the
  browser that started it.
- The server has the error codes `1027` and `1028` for linking a Discord server. The `reason` that was meant for this never
  arrived, because the name of the code replaced it.
- The database has what each user allowed at Discord (`users.discord_scopes`). When we ask for more later, they are told
  to connect it again.
- With the token of the bot in the config, channels are chosen by name instead of typing an ID, and a new project can get
  its own Discord role. The legacy UI asked the bot for this.
- API keys have a name and a date, and can be deleted without knowing the key.
- News for the dashboard are in the database (`news`) and written by admins. In the legacy UI they were a part of its
  code.
- People are found by their name on Discord when they are added, with the token of the bot.

## Schema rework (pre-deploy squash)

- Squashed migrations `0001`–`0007` into a single clean `0001_init.sql` with `encrypted_text` validated from the start.
- Normalized JSONB metadata out of hot tables:
  - `users.avatar`, `servers.avatar`, and `projects.poster` flattened into typed columns (`poster_color` is 24-bit RGB
    `integer`).
  - `servers.integrations`, `projects.integrations`, and `rss_feeds.integrations` moved into a shared `integrations` table
    (`metadata jsonb` for future shared entity metadata) plus `server_integrations`, `project_integrations`, and
    `rss_feed_integrations` junction tables with `ON DELETE CASCADE`.
  - `project_episodes` renamed to `project_progress` (`aired` → `scheduled_at`), and `statuses jsonb` normalized into
    `project_progress_statuses` with FKs to `project_progress` and `project_roles`.
  - Kept `rss_feeds.display`, `rss_entries.entries`, and `events.data` as `jsonb`. Added indexed `change_type`,
    `project_id`, `server_id`, and `batch_id` columns on `events`.
- All enum values stored in PostgreSQL (and serialized by serde) are now `snake_case`, while Rust enum variants stay
  `PascalCase`.
- Replaced `episode`-specific naming across the schema, Rust models, events, and GraphQL API with media-neutral terms
  (`progress`, `item`/`number`, `scheduled_at`/`scheduledAt`, `releasedItems`, `waitingItems`, `totalCount`).
- Added built-in `unaccent` (via `immutable_unaccent`) and `pg_trgm` `word_similarity` (`<%`) matching/ranking to
  search (keeping wildcard queries literal and cursor pagination consistent).
- Default role names are now backed by `showtimes_i18n` (`ProjectKind::default_roles_for`), defaulting to Indonesian
  (`id-ID`) with `en-US`, `ja-JP`, `jv-ID`, and `su-ID` bundled.
- Added `project_role_translations` so roles (including custom roles) can store custom names for any locale tag, exposed
  via `RoleGQL.translations`, `RoleGQL.localizedName(locale)`, `ProjectRoleInputGQL.translations`, and
  `ProjectCreateInputGQL.locale`.
- Enabled `color-eyre` `capture-spantrace` with `tracing_error::ErrorLayer` so error reports include tracing span traces
  alongside caller locations and backtraces.
- Added optional `order` to `ProjectRoleInputGQL` so roles can be reordered via `createProject` and `updateProject`.
- Added `showtimes set-kind <ulid|email|discord-id> <user|admin|owner>` CLI subcommand to promote or demote accounts
  and emit a `user_updated` event transactionally.
- Normalized `server_members.extras uuid[]` into `server_member_projects` with foreign keys and `ON DELETE CASCADE`
  (`0002_server_member_projects.sql`), and cleaned up orphaned integrations when deleting RSS feeds.
- Added `integrations::get_cached_metadata` and `integrations::set_metadata` helpers for caching shared non-secret
  external metadata with a freshness cutoff.
- Localized verification and password-reset emails in `showtimes_session::mail` (Indonesian by default, English when
  requested) and added passkey-only signup (`startPasskeySignup` / `finishPasskeySignup`) with lockout protection.
- Integrated the pure-Rust `STMP` v2 release-time and role-duration predictor in its own `showtimes_predictor` crate
  (default library has zero external dependencies; `--features cli` adds the cronjob trainer binary
  `showtimes-predictor`), with optional `[predictor]` config (`model_path`, `watch_interval`), automatic background
  hot-reload, and GraphQL fields `ProjectGQL.predictedRelease` and `ProjectGQL.estimatedRoleDuration`.
- Upgraded the predictor to `STMP` v3 (per-`(server, kind)` hierarchy, kind-relative clamped `user_role_offset`,
  `sibling_role_med` unseen-role fallback), wired live DB features (`prev_lag_hours`, `prev_med_3_hours`,
  `time_since_last_role_h`, `server_workload`), added admin-only `predictorInfo`, and documented systemd timer / Docker
  cron setup in [10](10-predictor.md).
- Cloudflare Turnstile can keep bots from registering and from asking for password resets, with `[turnstile]` in the
  config. It is off without that.
- Admins can replace missing pictures on the status page of the UI: covers with the ones from Anilist (`refreshCovers`),
  server pictures with the icon of their Discord server (`refreshServerAvatars`), and user pictures with the ones from
  Discord (`refreshUserAvatars`). Logging in with Discord or connecting it also fills in a missing user picture.
- An RSS feed that only failed for a day, like with a 404, is disabled and not fetched anymore
  (`0003_rss_failures.sql`). It is enabled again with a working address, or by hand.
- Added admin-only `serverInfo` query (`version`, `commit`, `startedAt`) so the dashboard can show version info and
  live uptime.
- Admins can read the event log in the UI, with everything that was saved about each event (`events { log }`). Admins of a
  server can read the one of their server (`serverEvents`). New projects and collaborations are saved with their server
  for that, events from before this are missing there.
- The event log also has changes of RSS feeds, of the translations and the order of roles, and of the link of something that
  is released already. When a role is removed, it says who had it.
- The log for admins of Showtimes also has changes of news, and of how someone logs in: the password, email address and
  passkeys. It only says what changed, never the password or address. New accounts say how they were made, deleted and
  merged ones keep their name, and collaborations say with which servers. Feeds that are turned off because premium ended
  are in it too, and saving something without a change is not anymore.
- An update from AniList, TMDb or VNDB leaves dates alone that someone chose, and episodes with such a date
  (`0005_manual_dates.sql`). It also does not remove a date anymore when the source has none. For dates that were chosen
  before this, nobody knows that they were.
- A date can be removed, and an episode can follow the source of its project again. A new project can start on another day
  than its source says, everything after the first episode moves with it.
- The API can list only the projects with something to do, and filter users by who logged in before and who is an admin.
- Admins can see when someone used Showtimes the last time (`0006_user_activity.sql`), about a day exact. It also counts
  if they used the bot. They can see everything about one user on a page: servers, roles and event log. They can delete
  everyone at once who never logged in and is in no server or project, but not those who were added in the last day.
- Someone else can do a role in only one episode (`0007_substitutes.sql`). There they can do the same as who has the
  role in the project, and they can see the project. The list of staff does not change.
- The API can list episodes of every project at once: what someone still has to do, what is stuck, or a range of dates.
- Everyone can create an address for a calendar app (`0008_calendars.sql`). It has its own key, because those cannot
  log in. The key is not in the logs of the API, but it can be in those of a reverse proxy.
- Events remember if they came through a service with the master key, like the bot, or directly from someone.
- A movie can be worked on in parts, like an anthology. A new one from AniList gets all its parts, on the same day. The
  parts are worked on at the same time, so each of them counts for what someone still has to do. An update from AniList
  never adds or removes parts, because someone chose if it is released as one movie.
