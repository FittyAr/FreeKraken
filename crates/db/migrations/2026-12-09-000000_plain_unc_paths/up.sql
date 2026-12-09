-- Las rutas de red se guardaban en su forma extendida (`\\?\UNC\servidor\…`)
-- y ahora se guardan como se escriben (`\\servidor\…`). Si el repo ya está
-- también con la ruta nueva, las dos entradas se funden en esa.
CREATE TEMP TABLE unc_paths AS
SELECT viejo.id AS old_id, nuevo.id AS new_id, '\\' || substr(viejo.path, 9) AS path
FROM repositories viejo
LEFT JOIN repositories nuevo ON nuevo.path = '\\' || substr(viejo.path, 9)
WHERE substr(viejo.path, 1, 8) = '\\?\UNC\';

UPDATE repositories SET
    alias = coalesce(repositories.alias, viejo.alias),
    favorite = max(repositories.favorite, viejo.favorite),
    created_at_ms = min(repositories.created_at_ms, viejo.created_at_ms),
    last_opened_at_ms = max(
        coalesce(repositories.last_opened_at_ms, viejo.last_opened_at_ms),
        coalesce(viejo.last_opened_at_ms, repositories.last_opened_at_ms)
    )
FROM unc_paths JOIN repositories viejo ON viejo.id = unc_paths.old_id
WHERE repositories.id = unc_paths.new_id;

INSERT OR IGNORE INTO repository_groups (repository_id, group_name)
SELECT new_id, group_name FROM repository_groups
JOIN unc_paths ON old_id = repository_id WHERE new_id IS NOT NULL;

INSERT OR IGNORE INTO repo_settings (repository_id, setting, value)
SELECT new_id, setting, value FROM repo_settings
JOIN unc_paths ON old_id = repository_id WHERE new_id IS NOT NULL;

INSERT OR IGNORE INTO repository_accounts (repository_id, account_id)
SELECT new_id, account_id FROM repository_accounts
JOIN unc_paths ON old_id = repository_id WHERE new_id IS NOT NULL;

UPDATE session_tabs SET repository_id = unc_paths.new_id
FROM unc_paths WHERE repository_id = old_id AND new_id IS NOT NULL;

UPDATE activity_log SET repository_id = unc_paths.new_id
FROM unc_paths WHERE repository_id = old_id AND new_id IS NOT NULL;

DELETE FROM repositories
WHERE id IN (SELECT old_id FROM unc_paths WHERE new_id IS NOT NULL);

UPDATE repositories SET path = unc_paths.path
FROM unc_paths WHERE repositories.id = old_id AND new_id IS NULL;

DROP TABLE unc_paths;

-- Borradores de commit, guardados con la ruta del repo en la clave.
UPDATE OR IGNORE app_state
SET state_key = 'commit-draft:\\' || substr(state_key, 22)
WHERE substr(state_key, 1, 21) = 'commit-draft:\\?\UNC\';
DELETE FROM app_state WHERE substr(state_key, 1, 21) = 'commit-draft:\\?\UNC\';
