-- Where a released episode can be found
ALTER TABLE project_episodes ADD COLUMN release_url text CHECK (release_url ~ '^https?://');
