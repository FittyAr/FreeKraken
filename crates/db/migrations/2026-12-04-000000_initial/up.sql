-- Esquema inicial (Fase 0). Las marcas de tiempo son milisegundos Unix (UTC).

CREATE TABLE repositories (
    id INTEGER PRIMARY KEY NOT NULL,
    path TEXT NOT NULL UNIQUE,
    alias TEXT,
    favorite BOOLEAN NOT NULL DEFAULT 0,
    missing BOOLEAN NOT NULL DEFAULT 0,
    created_at_ms BIGINT NOT NULL,
    last_opened_at_ms BIGINT
);

CREATE TABLE session_tabs (
    id INTEGER PRIMARY KEY NOT NULL,
    profile TEXT NOT NULL DEFAULT 'default',
    position INTEGER NOT NULL,
    repository_id INTEGER NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    alias TEXT,
    active BOOLEAN NOT NULL DEFAULT 0,
    UNIQUE (profile, position)
);

CREATE TABLE activity_log (
    id INTEGER PRIMARY KEY NOT NULL,
    at_ms BIGINT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('app', 'repo')),
    repository_id INTEGER REFERENCES repositories(id) ON DELETE SET NULL,
    level TEXT NOT NULL CHECK (level IN ('error', 'warn', 'info', 'debug')),
    message TEXT NOT NULL,
    duration_ms BIGINT,
    details TEXT
);
CREATE INDEX activity_log_at ON activity_log (at_ms);

-- Registro de auditoría: solo admite inserciones. Las filas con menos de un día
-- no se pueden borrar; la purga por retención borra siempre filas más antiguas.
CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY NOT NULL,
    at_ms BIGINT NOT NULL,
    origin TEXT NOT NULL CHECK (origin IN ('user', 'background', 'ai', 'system')),
    repository_path TEXT,
    operation TEXT NOT NULL,
    command TEXT,
    exit_code INTEGER,
    refs_before TEXT,
    refs_after TEXT
);
CREATE INDEX audit_log_at ON audit_log (at_ms);

CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log
BEGIN
    SELECT RAISE(ABORT, 'audit_log es append-only');
END;

CREATE TRIGGER audit_log_no_recent_delete BEFORE DELETE ON audit_log
WHEN OLD.at_ms > (unixepoch('now') - 86400) * 1000
BEGIN
    SELECT RAISE(ABORT, 'audit_log: solo se pueden purgar entradas de más de un día');
END;

CREATE TABLE telemetry_queue (
    id INTEGER PRIMARY KEY NOT NULL,
    at_ms BIGINT NOT NULL,
    name TEXT NOT NULL,
    payload TEXT NOT NULL
);
