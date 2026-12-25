# 05 - Staging and cut-off

The import commands do not exist yet; this is the agreed procedure. Exact commands are added in phase 3.

## Staging

A full copy of the new stack that shares nothing with production.

| Part | Needs its own |
|---|---|
| Server | PostgreSQL, Valkey, storage, master key, JWT secret |
| Bot | Discord application and token, Redis database, `slash_test_guild`. Invited to test guilds only |
| UI | URL, with its callback registered on the staging Discord application |

1. Load the staging data into a staging MongoDB and Redis, then run the real import on it. Do not fill PostgreSQL any
   other way: the import is part of what is being tested.
2. Turn FansubDB writes off. The bot updates the live FansubDB site, so testing `/rilis` would change real entries.
3. Click through every Showtimes command, login and account linking, the dashboard and RSS posting.
4. Import one recent production dump. Note how long it takes: that is the expected downtime.

### Go/no-go

- [ ] Source and imported counts match
- [ ] No open bug that blocks release
- [ ] Every Showtimes command clicked through
- [ ] Both imports repeated cleanly
- [ ] Rollback practised once

## Cut-off

1. Beforehand: PostgreSQL, configs and builds ready. Users told about the downtime and the new login.
2. Stop the old bot and the React UI, so nothing writes to MongoDB. Take the final `mongodump` and RSS dump.
3. Import. Stop here if the counts do not match.
4. Start the server, then the bot, then the UI. Smoke test: log in, `/beres` on a test project, the embed page, one RSS
   fetch.
5. Point the old UI's address at V3 and merge the three branches.

## Rollback

MongoDB and the old Redis data are left untouched, so restart the old bot and UI. Changes made after the cut-off are
lost, so decide the same day. Keep the old data for 30 days.
