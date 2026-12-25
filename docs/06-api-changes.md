# 06 - API changes

What the bot and the UI will notice. The current schema is served at `/_/schema.graphql`.

## Requests

- `X-Orchestrator` works for every query, mutation and subscription, and only with the master key. The request then has
  exactly the permissions of that user. `ID <ULID>` and `Discord <ID>` are the only accepted forms: anything else is
  refused. An unknown user is a user without any access.
- A WebSocket connection is authenticated by `{"token": "…"}` in the payload of `connection_init`, or by the same headers
  as HTTP. The path is `/graphql/ws`. Guarded subscriptions work now.
- A refreshed session (`X-Refresh-Token` in, `X-Refreshed-Token` out) can really be used now.
- Internal database errors are no longer part of the error message. Use `extensions.code`.

## Queries

- `projects` has a `search` argument: part of the title or of an alias, ignoring case and full-width or half-width forms.
- `projects(unpaged:)` is optional.
- Filters are combined with *and*. Asking for project IDs and servers used to return either for admins.
- Page cursors follow the sort order, and `pageInfo.total` counts what the filter matches.
- A user without any server gets an empty list instead of an error.

## Mutations

- `createSession` needs an admin or the master key.
- `createServer` has no `owners` input anymore. It was ignored: the owner is whoever makes the request.
- `deleteServerPremium` takes the ID of the premium.
- Updating or removing an integration that does not exist is an error.
- Accepting an invite for a project that already is in a collaboration is an error.
- The limit of enabled feeds for each server now works, and `previewRssFeed` needs access to the server.
- Uploads can be AVIF (`avif`) and JPEG XL (`jxl`) too. Images are served as they were uploaded, and not everything can
  show JPEG XL or the new AV2 kind of AVIF, so the UI and bot need a fallback.
- Metadata from TMDb or VNDB is an error when that service has no API key. It used to crash the request.

## Events

- `watchRSS` has an optional `feedId`. Without it, one subscription gets the entries of every feed.
- User events never contain Discord tokens, and new API keys only appear as a hash.
- After a reconnect, resume a little earlier than the last event you saw and ignore the ones you know. Two changes at
  the same time can be saved in a different order than their IDs.
