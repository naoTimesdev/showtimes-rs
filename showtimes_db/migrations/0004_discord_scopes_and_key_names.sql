-- What the user allowed at the last login with Discord. Empty for logins from before this, so they are asked once more.
ALTER TABLE users ADD COLUMN discord_scopes text[] NOT NULL DEFAULT '{}';

-- To tell keys apart: the key itself is only shown once
ALTER TABLE user_api_keys
    ADD COLUMN id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    ADD COLUMN name text NOT NULL DEFAULT 'API key',
    ADD COLUMN created timestamptz NOT NULL DEFAULT now();
-- Only for the keys that existed already
ALTER TABLE user_api_keys
    ALTER COLUMN id DROP DEFAULT,
    ALTER COLUMN name DROP DEFAULT,
    ALTER COLUMN created DROP DEFAULT;
