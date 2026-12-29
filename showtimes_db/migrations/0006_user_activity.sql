-- Changes at most once a day. Nobody knows it about the time before this.
ALTER TABLE users ADD COLUMN last_active timestamptz;
-- To show what someone did
CREATE INDEX events_actor_id_idx ON events (actor, id) WHERE actor IS NOT NULL;
