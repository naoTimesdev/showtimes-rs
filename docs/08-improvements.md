# 08 - Improvements not in this work

- **More events for projects**: one for each thing that happens, like a role that is done, a release, a delay or a change
  of staff, instead of one that lists all changes of an episode. Best done before the cut-off: what is not in the event
  log from the start cannot be added later.
- **Predict the next release** of a project, from how fast the server usually is, or from the project itself.
  - The old data does not say when an episode was released, only that it was. So this can only learn from events after
    the cut-off, compared with when the episode aired.
  - Start with the median time from airing to release, of the project if it has a few episodes and of the server
    otherwise. PostgreSQL can calculate that. A trained model needs far more data than one server has.
- **Give premium time to a server**: the API can do it (`createOrUpdateServerPremium` and `deleteServerPremium`, only for
  admins), but the bot and the UI cannot. By hand comes first, with the bot port. Automatic is for much later.
  - Add time with a duration, like 30 days, instead of an end date. A date only adds time if it is before the current
    end. With 10 days left, a date 30 days from now gives 30 days in total, not 40.
  - Automatic, like from a payment or donation service: give it its own limited key instead of the master
    key, and save the ID of the payment, so that one that is sent twice only counts once.
  - Write it to the event log: who gave how much time to which server.
- **Webhooks**: `showtimes_webhooks` and the webhook model exist, but nothing sends them.
- **Several server instances**: live events stay inside one process. PostgreSQL `LISTEN/NOTIFY` or Valkey streams would
  allow more than one.
- **Encrypt stored Discord tokens**, or stop storing them if nothing beyond login needs them.
- **Accounts with only a passkey**: registering needs a password or Discord for now.
- **Emails in Indonesian**: the two emails for accounts are only in English.
- **Log changes of the email and password**: they are not in the event log, since events are shared with others.
- **Full UI parity**: see [07](07-ui-backlog.md).
- **Continuous integration**: there is none. Clippy, tests and `scripts/check_dependency_graph.py` would be a good start.
- **PostgreSQL extensions**: none are needed at the current size, and all but `pg_trgm` need a custom database image.
  - `pg_trgm` is used by the project search. It does not help with searches shorter than 3 characters: those read every
    project, which took about 10 ms with 20,000 of them. Many Japanese and Chinese searches are that short.
  - `pgroonga` is the one to try if search has to get better, mainly for short Japanese searches.
  - `timescaledb` could split `events` and `rss_entries` by time once they reach many millions of rows.
  - `pg_textsearch` ranks long text by relevance, which does not fit matching parts of short titles.
