-- Text that only the server can read: `enc:v1:` and then the base64 of the nonce, the encrypted text and the tag.
-- The key is `encryption_key` in the config of the server, PostgreSQL never sees it. Use this type for every secret that
-- has to be read again. Secrets that are only compared are stored as a hash instead.
CREATE DOMAIN encrypted_text AS text;

ALTER TABLE users
    ALTER COLUMN discord_access_token TYPE encrypted_text,
    ALTER COLUMN discord_refresh_token TYPE encrypted_text;

-- From now on nothing else can be saved. NOT VALID means that older rows can still be plain text: the server encrypts
-- them right after this and then validates the constraint, see `showtimes_db/src/encryption.rs`.
ALTER DOMAIN encrypted_text ADD CONSTRAINT encrypted_text_check
    CHECK (VALUE ~ '^enc:v1:[A-Za-z0-9+/]+={0,2}$') NOT VALID;
