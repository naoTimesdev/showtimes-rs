-- Someone else who does a role in only one progress item, instead of `project_roles.assignee_id`
ALTER TABLE project_progress_statuses ADD COLUMN substitute_id uuid REFERENCES users ON DELETE SET NULL;
CREATE INDEX project_progress_statuses_substitute_id_idx
    ON project_progress_statuses (substitute_id) WHERE substitute_id IS NOT NULL;
-- The list of episodes starts with the oldest
CREATE INDEX project_progress_scheduled_at_idx ON project_progress (scheduled_at);
