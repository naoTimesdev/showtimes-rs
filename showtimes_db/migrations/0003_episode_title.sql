-- Another name for an episode, chapter or part. Without one it is shown by its number.
ALTER TABLE project_episodes ADD COLUMN title text CHECK (title <> '');
