-- Short news for everyone who uses the dashboard, written by admins
CREATE TABLE news (
    id      uuid PRIMARY KEY,
    message text NOT NULL,
    link    text CHECK (link ~ '^https?://'),
    created timestamptz NOT NULL,
    updated timestamptz NOT NULL
);
