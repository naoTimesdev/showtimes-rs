# 05 - Staging and cut-off

## Importing the old data

The two commands are part of the server and use its `config.toml`. They only read files, nothing is written to MongoDB or
to the Redis of the bot. The server must not be running, and its PostgreSQL needs a UTF-8 locale from libc, see
[02](02-database.md).

```bash
# On the machine with the old data. Without --gzip, those files cannot be read. An archive works too
mongodump --uri "$MONGODB_URI" --db naotimesdb --out _dumps/mongo
# In the repository of the bot
python tools/backup_fsrss.py config.json ../showtimes-rs/_dumps/fansubrss.json

# In the folder of the new server, always try it first
showtimes import-legacy _dumps/mongo/naotimesdb --dry-run
showtimes import-legacy _dumps/mongo/naotimesdb
# From an archive the name of the database is needed too, `naotimesdb_dev` is the staging data
showtimes import-legacy _dumps/full.archive naotimesdb_dev --dry-run
showtimes import-rss _dumps/fansubrss.json --dry-run
showtimes import-rss _dumps/fansubrss.json
```

The dumps contain passwords and login tokens: keep them in `_dumps/`, and delete them when they are not needed anymore.

- Both print what they found, left out and saved, and fail without saving anything if that does not add up.
- Both refuse to run when there is data already. `--reset` deletes it first: `import-legacy --reset` deletes
  **everything**, also accounts and feeds, so run `import-rss` again after it.
- IDs stay the same when an import is repeated, and covers that are stored already are not downloaded again.
- A cover that cannot be downloaded is replaced by the default one, and listed at the end.

With the production data of 2026-12-23 it took 35 seconds on a laptop, mostly for 387 covers. It has 59 servers, 460
projects, 5930 episodes and 198 people.

What to know about the result:

- Everyone is a placeholder until they log in with Discord, or connect it to the account they registered. Passwords and
  Discord tokens are not copied.
- People with the privilege `owner` or `admin` in the old UI become admins here. They are listed, check them.
- The first `serverowner` becomes the owner of the server, the others become admins.
- A project is only shared with a server that shares it back. Others are listed.
- The old data does not say when a project was added, or if it is a series. The first is set to a day before the last
  change, and everything with more than one episode is a series.
- Someone on a role who has a name but no Discord ID cannot be kept. They are listed. IDs like `0` or `123` without a
  name mean nobody, those are only counted.
- An episode that is there twice is kept once, the first one like in the old bot.
- Feeds without a list of sent posts treat everything in the feed at the first fetch as sent.
- `{author}`, `{tags}` and `{description}` in messages are renamed. Other fields that do not exist anymore are listed.

## Staging

A full copy of the new stack that shares nothing with production.

| Part | Needs its own |
|---|---|
| Server | PostgreSQL, Valkey, storage, master key, JWT secret, encryption key |
| Bot | Discord application and token, Redis database, `slash_test_guild`. Invited to test guilds only |
| UI | URL, with its callback registered on the staging Discord application. Its `API_KEY` is the master key of the staging server. The API needs an address on the same domain, and `ui_url` has to be exactly the address of the UI |

1. Import the staging data, `naotimesdb_dev`, with the commands above. Do not fill PostgreSQL any other way: the
   import is part of what is being tested.
2. Turn FansubDB writes off by leaving `fansubdb` out of the `config.json` of the bot. It updates the live FansubDB
   site, so testing `/rilis` would change real entries.
3. Click through every Showtimes command, login and account linking, the dashboard and RSS posting.
4. Import one recent production dump. Note how long it takes: that is the expected downtime.

### Images

CI publishes an image for x86-64 after each push that passes:

| Tag | From |
|---|---|
| `refactor-postgresql` | The newest commit of that branch, for staging |
| `latest` | The newest commit of `master` |
| `1.2.3` | The git tag `v1.2.3` |
| `sha-1a2b3c4` | One commit, to go back to it |

Set `SHOWTIMES_IMAGE` in `.env` to one of them, then update with `docker compose up -d --pull always`. The other
settings are in there too, see the [README](../README.md#docker).

The importer is in it too. Stop the server first, and the dumps have to be readable for the user with the ID 1000:

```bash
docker compose stop showtimes
docker compose run --rm -v ./_dumps:/showtimes/_dumps:ro showtimes showtimes import-legacy _dumps/mongo/naotimesdb_dev
```

### Go/no-go

- [ ] Source and imported counts match, and everything that is listed as left out is fine
- [ ] No open bug that blocks release
- [ ] Every Showtimes command clicked through
- [ ] Both imports repeated cleanly
- [ ] Rollback practised once

## Cut-off

1. Beforehand: PostgreSQL, configs and builds ready. Users told about the downtime and the new login.
2. Stop the old bot and the React UI, so nothing writes to MongoDB. Take the final `mongodump` and RSS dump.
3. Run `import-legacy`, then `import-rss`. Stop here if one of them fails.
4. Start the server, then the bot with `showtimes` in its `config.json`, then the UI. Smoke test: log in, `/beres` on a
   test project, the embed page, one RSS fetch.
5. Point the old UI's address at V3 and merge the three branches.

## Rollback

MongoDB and the old Redis data are left untouched, so restart the old bot and UI. Changes made after the cut-off are
lost, so decide the same day. Keep the old data for 30 days.
