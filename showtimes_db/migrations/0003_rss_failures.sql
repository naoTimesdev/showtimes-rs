-- Failed fetches in a row. After too many the feed is disabled, so one that is disabled and has some was given up.
ALTER TABLE rss_feeds ADD COLUMN failures integer NOT NULL DEFAULT 0;
