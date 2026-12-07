-- Ajustes propios de cada repo que la app recuerda entre sesiones (por
-- ejemplo, la rama objetivo de la predicción de conflictos).
CREATE TABLE repo_settings (
    repository_id INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    setting TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (repository_id, setting)
);
