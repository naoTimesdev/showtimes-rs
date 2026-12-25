-- News get a title, a text in Markdown and a date. One in the future is not shown before that.
ALTER TABLE news RENAME COLUMN message TO title;
ALTER TABLE news
    ADD COLUMN body text NOT NULL DEFAULT '',
    ADD COLUMN published_at timestamptz;
UPDATE news SET published_at = created;
ALTER TABLE news ALTER COLUMN published_at SET NOT NULL;
