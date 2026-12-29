# Self-hosting

This starts the API with Docker, and the [web panel](https://github.com/naoTimesdev/ui) next to it.

You need:

- A Linux server with Docker and Docker Compose. The published image is for x86-64, on ARM build it yourself with
  `docker compose build`
- A domain with HTTPS, for a panel that others can reach
- A [Discord application](https://discord.com/developers/applications)
- [Node.js](https://nodejs.org) 24.15 or newer and [pnpm](https://pnpm.io), for the panel

The examples use `panel.example.com` for the panel and `api.example.com` for the API.

## 1. Choose the addresses

| | Panel | API |
|---|---|---|
| Separate | `https://panel.example.com` | `https://api.example.com` |
| Shared | `https://panel.example.com` | `https://panel.example.com` |

They can run on different machines, but both names have to be under the same domain. Otherwise browsers do not send the
login to the API, and nobody stays logged in.

Choose the address of the panel well: passkeys stop working when its domain changes.

## 2. Discord application

1. Create an application, and copy the client ID and the client secret from the OAuth2 page.
2. Add the redirect `https://panel.example.com/callback/discord`, with the address of your panel.
3. Optional: copy the token of its bot, and invite the bot to your Discord server. With it people can find channels and
   members by name, and new projects can get their own Discord role.

## 3. Settings

```bash
git clone https://github.com/naoTimesdev/showtimes-rs.git
cd showtimes-rs
cp .env.example .env
cp config.toml.example config.toml
```

In `.env`:

| Name | Value |
|---|---|
| `POSTGRES_PASSWORD` | Make one with `openssl rand -hex 32`. Changing it after the first start does not change the database |
| `PORT` | `127.0.0.1:5560` when the reverse proxy runs on the same machine, so nobody can get around it |
| `DATA_DIR` | Where the databases and images are kept, `./data` if you leave it |
| `SHOWTIMES_IMAGE` | A fixed version like `ghcr.io/naotimesdev/showtimes-rs:1.0.0`. `latest` changes with every commit |

In `config.toml`:

| Name | Value |
|---|---|
| `ui_url` | The address of the panel, exactly as people open it and without a slash at the end |
| `trusted_proxy` | `true` behind a reverse proxy, otherwise everyone shares one limit for wrong passwords |
| `master_key` | Make one with `openssl rand -hex 32`. It can do **everything**, only the panel and the bot need it |
| `encryption_key` | Make one with `openssl rand -base64 32` |
| `[jwt] secret` | Make one with `openssl rand -hex 32` |
| `[discord]` | The client ID, the client secret and the redirect from step 2, and optionally `bot_token` |
| `[external]` | Tokens of [VNDB](https://vndb.org/u/tokens) and [TMDB](https://www.themoviedb.org/settings/api), the "API Read Access Token" there. Remove the line of the one you do not use. AniList needs none |
| `[email]` | Optional, an SMTP server to verify addresses and reset passwords |
| `[turnstile]` | Optional, Cloudflare Turnstile against bots that create accounts |
| `[storages.local]` | Leave the path as it is with Docker. For S3 remove this and use `[storages.s3]` |

`host`, `port` and `[database]` are not used with Docker, `compose.yaml` sets them. Every other setting is explained in
`config.toml.example`.

Both files contain secrets, so nobody else should be able to read them. The server runs as the user with the ID 1000,
which has to be able to read `config.toml`:

```bash
chmod 600 .env config.toml
sudo chown 1000 config.toml
```

## 4. Start the API

```bash
docker compose up -d
docker compose logs -f showtimes
curl http://127.0.0.1:5560/_/health   # OK
```

It creates and updates the tables of the database by itself.

## 5. Start the panel

```bash
git clone https://github.com/naoTimesdev/ui.git
cd ui
cp .env.example .env
```

| Name | Separate addresses | Shared address |
|---|---|---|
| `DOMAIN_URL` | `https://panel.example.com` | `https://panel.example.com` |
| `API_URL` | `https://api.example.com` | `https://panel.example.com` |
| `API_PRIVATE_URL` | Leave it out | `http://127.0.0.1:5560` |
| `API_KEY` | The `master_key` of the API | The `master_key` of the API |

```bash
pnpm install
pnpm build
pm2 start ecosystem.config.cjs   # or: node .output/server/index.mjs
```

These are read while building. Its [README](https://github.com/naoTimesdev/ui#production) says how to change them later.

## 6. Reverse proxy

These examples are for [Caddy](https://caddyserver.com), which also takes care of HTTPS. With another one, forward
WebSockets and set `X-Forwarded-For` to the address of the visitor.

Separate addresses, each block goes to the machine that runs that part:

```caddy
api.example.com {
	reverse_proxy 127.0.0.1:5560
}
```

```caddy
panel.example.com {
	reverse_proxy 127.0.0.1:5561
}
```

One shared address:

```caddy
panel.example.com {
	@api path /graphql /graphql/* /_/* /calendar/* /images/* /invalids/* /og/* /oauth2/*
	reverse_proxy @api 127.0.0.1:5560
	reverse_proxy 127.0.0.1:5561
}
```

If Cloudflare or another proxy is in front of Caddy, Caddy has to know its addresses. Otherwise all visitors look like
one. There is an example in the [working notes](05-staging-and-cutover.md#caddy-and-cloudflare).

## 7. Make yourself the owner

Create your account in the panel, then:

```bash
docker compose exec showtimes showtimes set-kind you@example.com owner
```

Instead of the email address you can use your Discord ID, or the ID of the account. The kinds are `user`, `admin` and
`owner`. Admins can see and change everything of every group.

## Updating

Make a [backup](#backups) first. The database is changed at the first start of a new version, and an older version may
not work with it anymore.

```bash
# Set the new version in .env first
docker compose up -d --pull always
```

Update the API before the panel.

## Backups

```bash
docker compose exec -T sh_database pg_dump -U showtimes -Fc showtimes > showtimes.dump
```

Also keep:

- The images in `data/storages`, unless you use S3
- `.env` and `config.toml`, but not in the same place as the database: `encryption_key` opens the secrets in there

To restore it into a new, empty installation:

```bash
docker compose up -d sh_database
docker compose exec -T sh_database pg_restore -U showtimes -d showtimes --clean --if-exists < showtimes.dump
docker compose up -d
```

Use your own `POSTGRES_USER` instead of `-U showtimes` if you changed it. Logins are in Valkey and not in this backup,
so people have to log in again.

To move everything to another machine, run `docker compose down` and copy the `data` folder, `.env` and `config.toml`.
Keep the owners of the files, for example with `sudo rsync -a`.

## Without Docker

[Build it from source](../README.md#building-from-source), and set `[database]` in `config.toml` to your own PostgreSQL 18
and Valkey. Redis 7.4 and newer are not supported.

The database needs a UTF-8 locale from libc like `en_US.UTF-8`, otherwise the search does not find Japanese titles. Check
it with this, the result must not be empty:

```sql
CREATE EXTENSION IF NOT EXISTS pg_trgm;
SELECT show_trgm('薬屋');
```

## If something does not work

| What you see | Why |
|---|---|
| The API stops right away | `docker compose logs showtimes` names the setting that is missing or still a placeholder |
| Login works, but you are logged out right after | `ui_url` is not exactly the address of the panel, or the API is under another domain |
| Discord says the redirect is invalid | `redirect_url` is not exactly the one in the Discord application |
| "Too many attempts" for everyone | `trusted_proxy` is `false`, or the proxy does not pass on the address of the visitor |
