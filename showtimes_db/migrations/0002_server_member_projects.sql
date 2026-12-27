-- Normalize server_members.extras uuid[] into a proper junction table with foreign keys.
CREATE TABLE server_member_projects (
    server_id  uuid NOT NULL,
    user_id    uuid NOT NULL,
    project_id uuid NOT NULL REFERENCES projects ON DELETE CASCADE,
    PRIMARY KEY (server_id, user_id, project_id),
    FOREIGN KEY (server_id, user_id) REFERENCES server_members (server_id, user_id) ON DELETE CASCADE
);
CREATE INDEX server_member_projects_project_id_idx ON server_member_projects (project_id);

-- Backfill existing assignments, skipping any stale IDs that no longer reference a project.
INSERT INTO server_member_projects (server_id, user_id, project_id)
SELECT sm.server_id, sm.user_id, e.project_id
FROM server_members sm
CROSS JOIN LATERAL unnest(sm.extras) AS e (project_id)
JOIN projects p ON p.id = e.project_id
ON CONFLICT DO NOTHING;

ALTER TABLE server_members DROP COLUMN extras;
