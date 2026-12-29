-- Calendar apps cannot log in, so the address of a calendar has a key in it. Like for API keys, only the hash is stored.
CREATE TABLE user_calendars (
    user_id  uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    key_hash text NOT NULL UNIQUE,
    created  timestamptz NOT NULL DEFAULT now()
);
