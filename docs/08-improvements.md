# 08 - Improvements not in this work

- **Webhooks**: `showtimes_webhooks` and the webhook model exist, but nothing sends them.
- **Several server instances**: live events stay inside one process. PostgreSQL `LISTEN/NOTIFY` or Valkey streams would
  allow more than one.
- **Encrypt stored Discord tokens**, or stop storing them if nothing beyond login needs them.
- **Full UI parity**: see [07](07-ui-backlog.md).
- **Continuous integration**: there is none. Clippy, tests and `scripts/check_dependency_graph.py` would be a good start.
- **PostgreSQL extensions**: none are needed at the current size, and all but `pg_trgm` need a custom database image.
  - `pg_trgm` is installed, but `projects_title_idx` is not used: the search also looks at aliases, in the same `OR`.
    With 20,000 test projects it took 0.08 ms in one server and 25 ms over all of them. Either drop the index or
    index titles and aliases together. Trigrams do not help with searches shorter than 3 characters.
  - `pgroonga` is the one to try if search has to get better, mainly for short Japanese searches.
  - `timescaledb` could split `events` and `rss_entries` by time once they reach many millions of rows.
  - `pg_textsearch` ranks long text by relevance, which does not fit matching parts of short titles.
