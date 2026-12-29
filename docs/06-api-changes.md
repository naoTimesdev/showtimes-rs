# 06 - API changes

What the bot and the UI will notice. The current schema is served at `/_/schema.graphql`.

## Requests

- `X-Orchestrator` works for every query, mutation and subscription, and only with the master key. The request then has
  exactly the permissions of that user. `ID <ULID>` and `Discord <ID>` are the only accepted forms: anything else is
  refused. An unknown user is a user without any access.
- A WebSocket connection is authenticated by `{"token": "…"}` in the payload of `connection_init`, or by the same headers
  as HTTP. The path is `/graphql/ws`. Guarded subscriptions work now.
- The UI is logged in with cookies, see [09](09-accounts-and-login.md). `UserSessionGQL.token` is `null` there. Anything
  else that logs in still gets a `token` for the `Authorization` header.
- `refreshToken`, `X-Refresh-Token` and `X-Refreshed-Token` are gone: the server renews the session of the UI by itself.
- Web pages can only use the API from `ui_url`, which is required now.
- Internal database errors are no longer part of the error message. Use `extensions.code`.
- When a required field fails, `data` is `null` as a whole, also if other fields in the same request worked. This is what
  the GraphQL specification says. Check `errors` first.

## Accounts

The rules are in [09](09-accounts-and-login.md).

| Mutation | What it does |
|---|---|
| `registerUser`, `loginWithPassword` | Return a session, like `auth` does |
| `setPassword` | Sets or changes the password, and the email. Every other session ends, and a new one starts |
| `requestEmailVerification`, `verifyEmail` | Needs SMTP. The link in the email is `{ui_url}/verify-email?token=…` |
| `requestPasswordReset`, `resetPassword` | Needs SMTP. The link in the email is `{ui_url}/reset-password?token=…` |
| `discordConnectUrl` | The page of Discord to send a signed-in user to |
| `connectDiscord` | Use this instead of `auth` when the user returns from there. If `merge` is set, show `merge.user` and ask first |
| `confirmAccountMerge` | Merges, with `merge.token`. It works once and for 10 minutes |
| `disconnectDiscord` | Needs a password |
| `deleteUser` | Deletes the own account, with `currentPassword` if it has one. Admins can delete others by `id` |
| `startPasskeyRegistration`, `finishPasskeyRegistration` | Add a passkey |
| `startPasskeySignup`, `finishPasskeySignup` | Create an account with a passkey only (optional `email` and `locale`) |
| `startPasskeyLogin`, `loginWithPasskey` | Log in with a passkey, without asking for a name |
| `removePasskey` | Removes one of `User.passkeys` (refuses removing the last way to log in) |

- Passkeys in the browser: give `options` to `PublicKeyCredential.parseCreationOptionsFromJSON` (or
  `parseRequestOptionsFromJSON` for a login), and send `credential.toJSON()` back with `token`.
- Discord returns to the same page after a login and after connecting. The UI has to remember which one it started.
- `User` has `email`, `emailVerified`, `hasPassword`, `discord` and `passkeys`. They are `null` for other users,
  but the master key and admins of Showtimes always see `discord`.
- New error codes: `105` too many attempts, `1020` wrong email or password, `1021` log in with the password and connect
  Discord, `1022` another Discord user is connected, `1023` the Discord user belongs to an account with a password,
  `1024` the server cannot send emails, `1025` it has no passkeys, `1026` the passkey is unknown or was refused, `1027`
  Discord has to be connected or signed in with again, `1028` only the owner of the Discord server can do this.
- `userMerged` and `watchUserMerged` tell which user ID became which.

## Queries

- `projects` has a `search` argument: part of the title or of an alias, ignoring case and full-width or half-width forms.
- `projects` has a `status` argument.
- `projects` has a `todo` argument for the current episode: `MINE` if a role of the user is not done, `RELEASE` if all of
  them are. Archived projects are never in it. `STUCK` is for managers: the current episode was scheduled more than 3 days
  ago, nothing in the project changed for 2 weeks, or there is a role that nobody does.
- `episodes(serverIds, todo, released, from, until, unscheduled, limit)` lists episodes of every project that the user
  can see, each with its `project`. Paused and archived projects only have the episodes that were released. The oldest first and those without a date last. `todo` looks at every episode
  here, not only at the current one, except for `STUCK`. There are no pages: at most 500, and `total` has how many there
  are.
- `RoleStatusGQL.substitute` is someone else who does the role only in this episode, `null` if it is who has it in the
  project. So show and mention `substitute` first, then the one from `assignees`.
- `ProjectProgressStatusUpdateInputGQL` has `substitute`, `null` takes it back. Only who manages the project can change
  it. `finished` is optional now.
- The new change `ProgressStaffChangedGQL` in `ProjectChangeGQL` tells about it, in the event log it is
  `progress_staff_changed`. `ProgressRoleChangedGQL.user` is the substitute if there is one.
- `createCalendar` returns the path of an iCalendar file for calendar apps, like `/calendar/<key>.ics`. It is only shown
  once and replaces the one from before. `deleteCalendar` deletes it, and `UserGQL.hasCalendar` tells if there is one. The
  reverse proxy has to send `/calendar/*` to the API.
- `users` has `registered`, `admin` and `unused` arguments. Unused ones never logged in and are in no server or project,
  `deleteUnusedUsers` deletes all of them.
- `UserGQL` has `lastActive`, and `work` with the number of `servers` and `projects`. Admins can see both of anyone, and
  also `hasPassword` and `passkeys`.
- `servers` has a `member` argument that only works for admins, `projects` has `staff`, and `events { log }` has `user`.
- `ProjectProgressGQL.scheduledManually` tells that someone chose the date. `syncMetadata` does not change those.
  With `followSource: true` in the `progress` of `updateProject` it does again, also in the same update. If the source has
  no date for that episode, nothing changes. `unsetSchedule: true` removes the date.
- The `startDate` of `createProject` also works if the source knows the dates already: everything moves by as many days as
  the first one. The time of the day stays. It was ignored before.
- The `totalCount` of `createProject` also works if the source knows how many there are, and for TMDB and VNDB. It was
  ignored before. It has to be from 1 to 2000. `ExternalSearch.totalCount` has the chapters of a manga and the
  volumes of a novel that is finished. New projects for novels used the chapters before.
- `projects(integrations: [{id, kind}])` finds the projects for these IDs on Anilist, TMDB or VNDB.
- `projects(unpaged:)` is optional.
- `projects` also returns projects where the user has a role, without being a member of the server.
- `discordGuilds` lists the Discord servers that the user owns, and if they are `registered` here. It fails with `1027`
  like linking one does.
- `Server.people` lists the members and everyone with a role in a project, for members of the server.
- `search { sources }` tells which of Anilist, TMDB and VNDB the server is set up for.
- `search { defaultRoles(locale) }` is backed by `showtimes_i18n`, defaulting to Indonesian (`"id"`) with `en`, `ja`, `jv`,
  and `su` bundled. `createProject(input: { locale })` also uses this when `roles` is omitted.
- `RoleGQL` exposes `translations` (`[{ locale, name }]`) and `localizedName(locale)`. `ProjectRoleInputGQL` accepts
  optional `order` (for reordering roles) and optional `translations` (empty list clears custom translations on update).
- An ONA on Anilist with only one episode is a movie, in the search and for new projects.
- `users(search:)` finds a part of the name, or a whole Discord ID. `users` is still only for admins.
- `searchServers(query:)` gives the name and picture of up to 10 servers, by a part of the name, or a whole ID of the
  server or its Discord server.
- `ProjectProgressGQL.title` is another name for a progress item. Show the number when it is `null`.
- `ProjectProgressGQL.releaseUrl` is where a released item can be found, or `null`.
- `ProjectGQL.predictedRelease(number)` returns `{ p25, p50, p80, source }` for an unreleased item when a prediction
  model is configured (defaults to the first unreleased item, `null` otherwise, including 1-item projects that only
  have a global fallback).
- `ProgressCreateInputGQL.title` accepts an optional item title (up to 128 characters) when adding progress items.
- `ProjectGQL.estimatedRoleDuration(role)` returns `{ p50Hours, p80Hours, source }` for how long a role on the project
  usually takes when a prediction model is configured.
- `predictorInfo` (admins only) returns `{ loaded, sampleCount, projectCount }` for the active prediction model.
- `serverInfo` (admins only) returns `{ version, commit, startedAt }` for the running server.
- `ProjectProgressGQL.scheduledAt` replaces `airDate`.
- `ExternalSearch.totalCount` replaces `episodes`.
- `servers(search:)` finds the same way, but only the servers that the user may see: their own, or all for admins.
- `servers(integration: {id, kind})` finds the server that belongs to a Discord server.
- `Server.rssFeeds` lists the feeds for admins of the server, `Server.collaborationInvites` the open invites from and to
  it for managers, `Server.collaboratingProjects` its projects that are made together with others.
- Filters are combined with *and*. Asking for project IDs and servers used to return either for admins.
- Page cursors follow the sort order, and `pageInfo.total` counts what the filter matches.
- A user without any server gets an empty list instead of an error.

## Mutations

- `updateProject` works for staff, but only for `progress`: everyone may change `statuses` of their own roles, and the QC
  may change `finished`, `releaseUrl`, `delayReason` and `unsetDelay`. Both can be `silent`. Anything else in the same
  request refuses all of it.
- `ProjectProgressUpdateInputGQL.scheduledAt` and `ProgressCreateInputGQL.scheduledAt` replace `aired`.
- `ProjectCreateMetadataInputGQL.totalCount` replaces `episode`.
- `updateProjectProgressAdd(id, items)` replaces `episodes`, and `updateProjectProgressRemove(id, numbers)` replaces
  `episodes`.
- `GQLErrorCode::ProjectEmptyProgress` replaces `ProjectEmptyEpisodes` (still code `3006`).
- `releaseUrl` of a progress item in `progress` is a http or https link of at most 512 characters, an empty one removes
  it. It is ignored for an item that is not released, and undoing a release removes it.
- `setServerMember` adds or changes a member, `removeServerMember` removes one. It needs an admin of the server, who can
  only change members below them. Everyone can leave. Making someone the owner turns the old owner into an admin.
- `ensureDiscordUser` returns the user with this Discord ID, or creates one that waits for them to log in. It needs the
  master key **without** `X-Orchestrator`, or the `serverId` of a server that the user is a member of (100 times an hour).
- `deleteUser` fails with `1029` as long as the user owns a server: give it to someone else or delete it first.
- `collaborateProjects` without a `targetProject` takes the project of the target with the same ID on Anilist, TMDB or
  VNDB. Only if there is none, accepting makes a copy. It fails with `4002` if the target already takes part, and with
  `5002` if it is invited already.
- `createSession` needs an admin or the master key.
- `updateProject` fails with `3007` when it adds a role that exists already.
- `createProject` takes the ID of VNDB with or without the `v`.
- New projects have the English title of AniList, TMDb or VNDB, without one the romanized title, and then the original.
  The others are aliases. `search` uses the same order, unless `preferTitle` says something else. Projects that exist
  already keep their title.
- `createServer` has no `owners` input anymore. The owner is whoever makes the request. With the master key and without
  `X-Orchestrator`, `owner` says who it is.
- `DISCORD_GUILD` can only be added to a server by the owner of that Discord server, and every Discord server has one
  server here (`2002`). Discord is asked who the owner is, so the user must be connected and signed in recently. If not,
  the error is `1027`, and it is `1028` for someone else's server. With the master key anyone can be linked, so the bot
  has to check it.
- The integrations of FansubDB can only be added with the master key, because the bot changes whatever they point to.
- `addServerPremium(id, seconds)` replaces `createOrUpdateServerPremium`. The time always goes on top of what is left. It
  never ends if that goes past the year 9999.
- `deleteServerPremium` takes the ID of the premium.
- Updating or removing an integration that does not exist is an error.
- Accepting an invite for a project that already is in a collaboration is an error.
- The limit of enabled feeds for each server now works, and `previewRssFeed` needs access to the server.
- `turnstileSiteKey`, without a login, is the key for the widget of Cloudflare Turnstile. If it is not `null`,
  `registerUser`, `startPasskeySignup` and `requestPasswordReset` need the token of the widget as `captcha`. Each token
  works once. Code `106` is a missing or wrong one, `107` means that it cannot be checked right now.
- `refreshCovers`, `refreshServerAvatars` and `refreshUserAvatars`, only for admins, replace pictures that are the default
  one or whose file is gone. Uploaded ones stay. Each request does up to 10, call it with `nextCursor` as the `cursor`
  until that is `null`. `failed` lists what still has none and why. The last two need the `bot_token` of Discord.
- A user without an `avatar` gets the one from Discord when they log in with it or connect it.
- `enabled` of a feed turns `false` by itself once every fetch failed for a day. `updateRssFeed` with `enable: true` tries
  again, and a working `url` enables it too if the server has a place left.
- `previewRssFeed` gets the feed if the server has not seen a new post yet, previews the saved display without an
  `input`, and lists what templates can use in `fields`. `previewRssUrl` does the same for an address that is not added
  yet.
- Uploads can be AVIF (`avif`) and JPEG XL (`jxl`) too. Images are served as they were uploaded, and not everything can
  show JPEG XL or the new AV2 kind of AVIF, so the UI and bot need a fallback.
- Metadata from TMDb or VNDB is an error when that service has no API key. It used to crash the request.

## Events

- `watchProjectChanged` and `events { projectChanged }` replace `watchProjectUpdated`, `watchProjectEpisodeUpdated` and
  their queries. Each event is one change, in `change`:

  | Type | Fields |
  |---|---|
  | `ProgressRoleChangedGQL` | `number`, `role`, `finished`, `user` who has the role |
  | `ProgressReleaseChangedGQL` | `number`, `released`, `scheduledAt`, `url` of the release or `null` |
  | `ProgressDelayChangedGQL` | `number`, `oldReason`, `newReason`: `null` without a delay |
  | `ProgressRenamedGQL` | `number`, `oldTitle`, `newTitle`: `null` when it only has its number |
  | `ProgressRescheduledGQL` | `number`, `oldScheduledAt`, `newScheduledAt` |
  | `ProgressAddedGQL`, `ProgressRemovedGQL` | `number`, and `scheduledAt` of a new one |
  | `ProjectStaffChangedGQL` | `role`, `oldUser`, `newUser` |
  | `ProjectRoleAddedGQL`, `ProjectRoleRemovedGQL`, `ProjectRoleRenamedGQL` | `key`, and `name` or `oldName` and `newName` |
  | `ProjectRenamedGQL`, `ProjectAliasesChangedGQL`, `ProjectIntegrationsChangedGQL`, `ProjectStatusChangedGQL` | the old and new value |
  | `ProjectPosterChangedGQL` | `poster` |

  - `batch` is the same for everything that one request changed, also in the projects of a collaboration. Use it to make
    one message of many changes.
  - `silent` means that nobody should be told: it was asked for, or the project is archived and only follows another
    one.
  - `serverId` and `server` say where it belongs. `project` and `server` are `null` once they are deleted.
  - Setting something to what it is already makes no event.
  - New: `ProjectRoleTranslatedGQL`, `ProjectRolesReorderedGQL` and `ProgressLinkChangedGQL`, and
    `ProjectRoleRemovedGQL.user`. Skip the ones you do not know, there can be more later.
  - `actor` is the ID of owners of Showtimes too, it was `null` before. Now that is only the system and the master key.
- `events { log(kind, perPage, cursor) }` (admins only, not with an API key) has the events of every kind, the newest
  first and in pages. `data` is what was saved as JSON, in `snake_case` and without the hashes of API keys. `actorUser`,
  `user`, `project` and `server` are `null` once they are deleted. `people` has the names for the user IDs in `data`.
  New posts of RSS feeds are not in it. `orchestrated` is `true` if it came from a service with the master key, like the
  bot: for the `actor`, or by itself if there is none. It is `false` for events from before this was saved.
  `FEED_CREATED`, `FEED_UPDATED` and `FEED_DELETED` are only in the log, they have no query or subscription. The address
  in them ends at the `?`, private feeds have their key there.
  The same goes for `NEWS_CREATED`, `NEWS_UPDATED`, `NEWS_DELETED` and `USER_SECURITY_CHANGED`. The last one has a `type`:
  `password_set`, `password_changed`, `password_reset`, `email_changed`, `email_verified`, `passkey_added` or
  `passkey_removed`, those two with the `name` of the passkey. `partners` has the names of the other servers of a
  collaboration.
- `UserUpdated` and `ServerUpdated` are not sent anymore when nothing changed, like for logging in with Discord again.
- `serverEvents(id, kind, perPage, cursor)` is the same for one server, only for its admins and owner, and not with an API
  key.
  - It only has events of that server. A collaboration event belongs to the server that acted: the invite is in the log
    of who sent it, the answer in the one of who gave it.
  - Projects in a collaboration share their changes and staff. Who made a change is hidden if they are not in this
    server, then `byOutsider` is `true`. Someone who had a role but is not in the server now is `hidden` in `data`.
- `events { serverPremiumChanged }` tells who gave how much premium time to which server, or took it away.
- `projectDeleted` and `watchProjectDeleted` have the `serverId` and `title` too.
- A project that is copied by accepting a collaboration has a "created" event.
- `watchRSS` has an optional `feedId`. Without it, one subscription gets the entries of every feed.
- Users who log in with Discord get the verified email from there, if they have none. So `email` does not mean that there
  is a password: check `hasPassword`.
- User events never contain Discord tokens, and new API keys only appear as a hash.
- After a reconnect, resume a little earlier than the last event you saw and ignore the ones you know. Two changes at
  the same time can be saved in a different order than their IDs.

## Episode titles

- `updateProject` takes a `title` for each episode in `progress`, at most 128 characters. An empty one goes back to only
  the number. Only people who manage the project can set it, not its staff.

## API keys

- `createAPIKey` needs a `name`, at most 64 characters. The answer is the only time that the key is shown.
- `UserGQL.apiKey` has the `id`, `name` and `created` of each key. `deleteAPIKey(id, userId)` removes one.
- `updateUser(input: { apiKeys })` is gone: it could only find a key by its secret. To reset one, delete it and make another.
- An API key cannot make or delete keys.

## Discord scopes

- `DiscordUserGQL.reconnect` is true if the user allowed less than we ask for now. Send them through Discord again. It is
  true once for everyone who logged in before this was saved.

## Looking things up on Discord

These need `bot_token` under `[discord]` in the config, the same token as the bot uses.

- `ServerGQL.discordChannels` has the text channels of the linked Discord server, for admins. It is `null` if they cannot
  be looked up, so let people type an ID then.
- `ServerGQL.discordMembers(search)` finds people in the linked Discord server by the start of their username or
  nickname, for everyone who can add people there. Bots are left out, and it is `null` like the channels. Discord
  allows this without the members intent.
- `createProject(input: { createDiscordRole: true })` makes a role with the title of the project. If that fails, the
  project is still created, but without a `DISCORD_ROLE` integration.
- `watchProjectDeleted` has the `integrations` of the project, and `shared` if it was in a collaboration.

## Statistics

- `projectStats(serverIds)` counts the projects that `projects` would find: `total`, `finished`, `ongoing`,
  `releasedItems`, and `waitingItems` whose scheduled date has passed but are not released.
- `stats.projects` has the same numbers. `unfinished` is gone, `ongoing` leaves out paused and archived projects.

## News

- `news` has the latest news for everyone who is logged in, the newest `publishedAt` first. News with a date in the future
  are only shown to admins, with `upcoming: true`.
- `createNews(input)`, `updateNews(id, input)` and `deleteNews(id)` are only for admins. The input has a `title` with at
  most 150 characters, and optional: a `body` in Markdown with at most 10000, a `http` or `https` `link`, and
  `publishedAt`. The error codes are `8000` to `8014`.

## Movies in parts

- `createProject` makes every part of a movie that AniList knows, on the same day. Send `totalCount: 1` for one release.
- `ProjectGQL.parts` has every part of a movie with 2 to 20 of them, and is `null` for everything else.
- With `todo`, `projects` looks at every part of a movie that is not released, not only at the first one.
- `syncMetadata` never adds or removes parts of a movie.
- `ExternalSearch.synonyms` are other titles from AniList, the names of the parts are often in there.

## Images

- `ImageMetadataGQL.url` of a default image, `/invalids/<server or project>/default.png`, now works on the server too.
- `/og/{server id}` is a PNG of 1280×720 for link previews, with the name of the server and how many of its projects are
  not done. It needs no login, like the embed, and is `404` for an unknown server. Caches keep it for 10 minutes,
  and then ask with its `ETag` if anything on it changed.
  - `?lang=` is one of the languages of the embed, and Indonesian without it. `ms-Arab` is Malay in Latin letters, Jawi
    cannot be drawn yet.
