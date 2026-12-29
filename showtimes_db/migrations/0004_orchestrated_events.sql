-- If a service with the master key made the change, like the bot. Nobody knows that about older events.
ALTER TABLE events ADD COLUMN orchestrated boolean NOT NULL DEFAULT false;
