# 08 - Improvements not in this work

Nothing here has to hold up the cut-off.

## Managing projects

- **Tell the next person that it is their turn**. The bot announces progress, but does not mention anyone. Waits until the
  bot has proven itself on real Discord.
  - A server has a list of steps, each with one or more roles, like `TL + ENC`, `TLC`, `ED + TM`, `TS`, `QC`. Without one
    nobody is mentioned, so every server chooses this. It is a new column of `servers`, changed in the settings of the UI.
  - A role is open once every role in the steps before it is done. The listener of the bot knows what just changed, so it
    mentions who has the roles that opened with that. When all are done, that is the QC, who can release it.
  - The substitute is mentioned instead of who has the role. Roles that are in no step are left out, and nobody is
    mentioned for silent changes, for undoing something, or if they did the step before themselves.
  - Mentions go in the text of the announcement that is sent anyway: in an embed they do not notify anyone. Only these
    people can be notified by it.
  - Everyone can turn it off for themselves, in the profile of the UI and with a command, as many only use Discord.
- **Copy the whole setup for the next season**: custom roles and staff can be copied from another project. The aliases, the
  Discord role and the collaboration cannot.

Not planned:

- Comments, chat and sharing files. Groups have Discord and Drive for that.
- What is stuck as a weekly message of the bot. The website has a list of it.

## Everything else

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
- **Discord webhooks**, to post progress for groups that do not want the bot. `showtimes_webhooks` and the webhook model
  exist, but nothing sends them.
- **Several server instances**: live events stay inside one process. PostgreSQL `LISTEN/NOTIFY` or Valkey streams would
  allow more than one.
- **Change the encryption key without losing the Discord tokens**, with the old key next to the new one for a while.
- **Full UI parity**: see [07](07-ui-backlog.md).
- **PostgreSQL extensions**: none are needed at the current size, and all but `pg_trgm` need a custom database image.
  - `pg_trgm` is used by the project search. It does not help with searches shorter than 3 characters: those read every
    project, which took about 10 ms with 20,000 of them. Many Japanese and Chinese searches are that short.
  - `pgroonga` is the one to try if search has to get better, mainly for short Japanese searches.
  - `timescaledb` could split `events` and `rss_entries` by time once they reach many millions of rows.
  - `pg_textsearch` ranks long text by relevance, which does not fit matching parts of short titles.
