-- If someone chose the date, then an update from AniList, TMDB or VNDB leaves it alone. Nobody knows that about older ones.
ALTER TABLE project_progress ADD COLUMN scheduled_manually boolean NOT NULL DEFAULT false;
