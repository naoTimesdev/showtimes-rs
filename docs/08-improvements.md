# 08 - Improvements not in this work

Nothing here has to hold up the cut-off. Only the first part of "My tasks" and the release dates that get lost are
wrong today, so those are the best to have before it.

## Managing projects

The most useful first.

- **My tasks**, one list of everything that someone still has to do, in all of their servers.
  - Wrong today: the filters "My tasks" and "Ready to release" only look at the projects that are loaded already, 20 at
    first. Tasks in the others are missing, and nothing says so. The API has to do the filtering.
  - They also only look at the current episode of a project, so three episodes that wait for the same person look like
    one.
  - The oldest first, with a button on each row to mark it as done.
- **Release dates that stay corrected**. The date of one episode can be changed in "Edit episode", but only by those who
  manage the project.
  - Wrong today: "Update from AniList" (or TMDb, VNDB) replaces every date, also the ones that were corrected by hand.
    It removes a date when the source has none. Remember which dates were set by hand, and leave those alone.
  - Move several episodes at once, like "everything from episode 5 is a week later". Now it is one by one.
  - Check and change the first date while adding a project. It is only asked for when AniList does not have it.
  - Allow removing a date, for something that is delayed without a new one.
- **The usual staff**. A new project has nobody in it. Copy the staff of another project, or save who usually does what
  for a server.
- **Tell the next person that it is their turn**. The bot announces progress, but does not mention anyone.
  - When a role is done, mention who comes next. When all of them are done, mention who can release it.
  - Each server chooses the order of the roles, several can be at the same time. Everyone can turn it off for
    themselves, and nobody is mentioned for silent changes.
  - Needs the bot, so first try that on Discord.
- **What is stuck**, for those who manage a server: released by the source days ago and still waiting for a role, no
  progress for two weeks, or a role without anyone. Maybe also as a weekly message of the bot.
- **Someone else for one episode**, when who has the role cannot do it. Now it is the staff of the whole project or
  nobody.
- **Undo** right after marking something as done or released. A release that was announced already stays on Discord, so
  say that.
- **A calendar** of what comes out this week, also as an address for the calendar on a phone. That address needs its own
  key, since calendar apps cannot log in.

Not planned: comments, chat and sharing files. Groups have Discord and Drive for that.

## Users page for admins

It only has a search and a list by name.

- **Filter** by who has an account and who never logged in, and by admins, with how many there are of each. The API has
  no filter for it yet, only `registered` on each user.
- **Sort** by the newest too, not only by name.
- **More about each user** in the list: in how many servers they are, and how they can log in (Discord, password,
  passkey). Not the email address.
- **A page for each user**: their servers and rights, their roles in projects, and their entries in the event log.
- **When they were last active**. This is not saved yet, only when a passkey was used. One date for each user that
  changes at most once a day is enough.
- **Clean up** those who never logged in and are in no server or project anymore. Show them first, and never remove them
  automatically.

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
- **Webhooks**: `showtimes_webhooks` and the webhook model exist, but nothing sends them.
- **Several server instances**: live events stay inside one process. PostgreSQL `LISTEN/NOTIFY` or Valkey streams would
  allow more than one.
- **Change the encryption key without losing the Discord tokens**, with the old key next to the new one for a while.
- **Accounts with only a passkey**: registering needs a password or Discord for now.
- **Emails in Indonesian**: the two emails for accounts are only in English.
- **Full UI parity**: see [07](07-ui-backlog.md).
- **PostgreSQL extensions**: none are needed at the current size, and all but `pg_trgm` need a custom database image.
  - `pg_trgm` is used by the project search. It does not help with searches shorter than 3 characters: those read every
    project, which took about 10 ms with 20,000 of them. Many Japanese and Chinese searches are that short.
  - `pgroonga` is the one to try if search has to get better, mainly for short Japanese searches.
  - `timescaledb` could split `events` and `rss_entries` by time once they reach many millions of rows.
  - `pg_textsearch` ranks long text by relevance, which does not fit matching parts of short titles.
