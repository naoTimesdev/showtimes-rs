# API

Showtimes has a GraphQL API. The panel and the Discord bot use the same one, so everything they can do is in it.

| Address | What it is |
|---|---|
| `POST /graphql` | Queries and mutations |
| `GET /graphql` | A playground to try them in the browser |
| `/_/schema.graphql` | The schema, with a description of every field |

The examples use `https://api.example.com`. Replace it with the address of the server you use.

## Your first request

1. Open **Account** in the panel and create an API key. It is only shown once.
2. Choose only the capabilities that your program needs, here `QUERY_PROJECTS`.
3. Send it with the word `Token` in front:

```bash
curl https://api.example.com/graphql \
  -H "Authorization: Token $SHOWTIMES_KEY" \
  -H "Content-Type: application/json" \
  -d '{"query": "{ projects(perPage: 5) { nodes { id title } } }"}'
```

```json
{
  "data": {
    "projects": { "nodes": [{ "id": "01MB0F6XWWEEN8MCSQPT2ZMJ13", "title": "GROTESQQQUE" }] }
  }
}
```

A key sees what you see, and never more than its capabilities allow. Keep it secret: do not put it in a website or a public
repository. If it leaked, delete it in the panel, it stops working right away.

Browsers can only call the API from the panel. For your own website, call it from your server or use the
[embed](https://naoti.me/docs/integrasi/website).

## Capabilities

| Capability | Allows |
|---|---|
| `QUERY_SERVERS` | Read your servers (groups), and find others by name |
| `QUERY_PROJECTS` | Read projects and episodes |
| `QUERY_STATS` | Read statistics |
| `QUERY_SEARCH` | Search AniList, TMDB and VNDB |
| `MANAGE_SERVERS` | Create and change servers and their members |
| `MANAGE_PROJECTS` | Create and change projects, their episodes and progress |
| `MANAGE_RSS` | Read, create, change and delete feeds |
| `MANAGE_COLLABORATION` | Invite, accept, deny and end collaborations |
| `MANAGE_USERS` | Change your account |
| `DELETE_SERVERS` | Delete servers |
| `DELETE_PROJECTS` | Delete projects |

Your privilege in a server still counts. For example, `MANAGE_PROJECTS` does not let you change a project that you could
not change in the panel.

Passwords, passkeys, API keys and the calendar cannot be changed with an API key.

## Examples

### What is not finished

`progress(limitLatest: 1)` is the current episode of each project:

```graphql
query Current {
  projects(status: ACTIVE, sort: UPDATED_AT_DESC, perPage: 20) {
    nodes {
      id
      title
      progress(limitLatest: 1) {
        number
        title
        scheduledAt
        statuses { role { key name } finished }
      }
    }
    pageInfo { total nextCursor }
  }
}
```

A movie in parts is not worked on in order. `parts` has all of them, and is `null` for everything else.

`projects` can also be filtered:

| Argument | Only projects |
|---|---|
| `search` | With this title or alias |
| `serverIds` | Of these servers |
| `status` | That are `ACTIVE`, `PAUSED` or `ARCHIVED` |
| `todo` | That wait for you (`MINE`), are ready to release (`RELEASE`) or got stuck (`STUCK`) |
| `integrations` | With this ID, for example `[{ kind: PVD_ANILIST, id: "178972" }]` |

### The schedule

Episodes of all your projects between two dates:

```graphql
query Schedule($from: DateTimeGQL!, $until: DateTimeGQL!) {
  episodes(released: false, from: $from, until: $until, limit: 50) {
    nodes {
      project { id title }
      progress { number title scheduledAt }
    }
    total
  }
}
```

### Mark a role as done

This needs `MANAGE_PROJECTS`. Only what you send is changed:

```graphql
mutation Done($id: UlidGQL!) {
  updateProject(
    id: $id
    input: { progress: [{ number: 1, statuses: [{ role: "TL", finished: true }] }] }
  ) {
    id
    progress { number finished statuses { role { key } finished } }
  }
}
```

To release the episode send `{ number: 1, finished: true, releaseUrl: "https://example.com/01" }`. With `silent: true` the
change is not announced on Discord.

## IDs and dates

- IDs are [ULIDs](https://github.com/ulid/spec), sent as text. Discord IDs are text too, they are too long for a number in
  JavaScript.
- Dates are like `2026-11-05T15:00:00Z`.

## Pages

Lists return 20 entries. `perPage` can be 2 to 100, and `sort` is `ID`, `NAME`, `CREATED_AT` or `UPDATED_AT` followed by
`_ASC` or `_DESC`.

To get the next page send `pageInfo.nextCursor` as `cursor`, with everything else the same. It is `null` on the last page.

## Errors

Most errors also have the HTTP status 200, so always look at `errors` first:

```json
{
  "data": null,
  "errors": [
    {
      "message": "API key does not have the required capability",
      "path": ["servers"],
      "extensions": { "code": 133, "reason": "api_key_missing_capability", "capability": "QUERY_SERVERS" }
    }
  ]
}
```

Use `extensions.code` or `extensions.reason` in your program, the `message` can change. A query with a mistake in it has
no `extensions`.

| Code | Reason | What to do |
|---|---|---|
| 101 | `unauthorized` | Send the `Authorization` header |
| 105 | `too_many_requests` | Wait 15 minutes, there were too many logins |
| 133 | `api_key_missing_capability` | Make a key with the capability in `extensions.capability` |
| 134 | `api_key_not_allowed` | This cannot be done with an API key |
| 1001 | `user_not_found` | At a request with a key: the key is wrong or deleted |
| 1005 | `user_insufficient_privilege` | You are not allowed to do this in that server |

## Images

`url` of an image is a path like `/images/…`, add the address of the API in front.

Uploads use the [multipart request](https://github.com/jaydenseric/graphql-multipart-request-spec) format. Images can have
2 MB, and 2048 pixels on each side.

## For admins and services

The rest needs an admin of the whole instance, or its `master_key`.

- **Subscriptions** are at `/graphql/ws`, with the `graphql-transport-ws` or `graphql-ws` protocol. Send the key as
  `{ "token": "…" }` in `connection_init`. They are only for admins.
- **The master key** is sent like an API key, `Authorization: Token <master key>`, and can do everything.
- **For someone else**: a service with the master key, like the bot, adds `X-Orchestrator: Discord <Discord ID>` or
  `X-Orchestrator: ID <ULID>`. The request then has exactly the permissions of that person.
