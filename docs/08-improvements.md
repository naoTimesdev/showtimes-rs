# 08 - Improvements not in this work

- **Predict the next release** of a project, from how fast the server usually is, or from the project itself.
  - The old data does not say when an episode was released, only that it was. So this can only learn from events after
    the cut-off, compared with when the item was scheduled.
  - Start with the median time from scheduling to release, of the project if it has a few items and of the server
    otherwise. PostgreSQL can calculate that: the `progress_release_changed` events have both times. Both the pure-Rust
    `STMP` v2 trainer/CLI (`cargo build -p showtimes-predictor --features cli`) and the hot-reloading server loader are
    integrated via `[predictor]` in `config.toml`.
- **Give premium time automatically**, like from a payment or donation service. By hand it works, with `/ntpremium` of the
  bot. Give it its own limited key instead of the master key, and save the ID of the payment, so that one that is sent
  twice only counts once.
- **Webhooks**: `showtimes_webhooks` and the webhook model exist, but nothing sends them.
- **Several server instances**: live events stay inside one process. PostgreSQL `LISTEN/NOTIFY` or Valkey streams would
  allow more than one.
- **Change the encryption key without losing the Discord tokens**, with the old key next to the new one for a while.
- **Accounts with only a passkey**: registering needs a password or Discord for now.
- **Emails in Indonesian**: the two emails for accounts are only in English.
- **Log changes of the email and password**: they are not in the event log, since events are shared with others.
- **Full UI parity**: see [07](07-ui-backlog.md).
- **PostgreSQL extensions**: none are needed at the current size, and all but `pg_trgm` need a custom database image.
  - `pg_trgm` is used by the project search. It does not help with searches shorter than 3 characters: those read every
    project, which took about 10 ms with 20,000 of them. Many Japanese and Chinese searches are that short.
  - `pgroonga` is the one to try if search has to get better, mainly for short Japanese searches.
  - `timescaledb` could split `events` and `rss_entries` by time once they reach many millions of rows.
  - `pg_textsearch` ranks long text by relevance, which does not fit matching parts of short titles.
