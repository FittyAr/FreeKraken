-- Al volver atrás, cada repo conserva solo el primero de sus grupos.
ALTER TABLE repositories ADD COLUMN group_name TEXT;

UPDATE repositories SET group_name = (
    SELECT MIN(group_name) FROM repository_groups WHERE repository_id = repositories.id
);

DROP TABLE repository_groups;
