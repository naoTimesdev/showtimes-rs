# 08 - Improvements not in this work

- **Webhooks**: `showtimes_webhooks` and the webhook model exist, but nothing sends them.
- **Several server instances**: live events stay inside one process. PostgreSQL `LISTEN/NOTIFY` or Valkey streams would
  allow more than one.
- **Encrypt stored Discord tokens**, or stop storing them if nothing beyond login needs them.
- **Full UI parity**: see [07](07-ui-backlog.md).
- **Continuous integration**: there is none. Clippy, tests and `scripts/check_dependency_graph.py` would be a good start.
