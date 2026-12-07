-- Un repo puede estar en varios grupos (espacios de trabajo) a la vez.
CREATE TABLE repository_groups (
    repository_id INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    group_name TEXT NOT NULL,
    PRIMARY KEY (repository_id, group_name)
);

INSERT INTO repository_groups (repository_id, group_name)
SELECT id, group_name FROM repositories WHERE group_name IS NOT NULL;

ALTER TABLE repositories DROP COLUMN group_name;
