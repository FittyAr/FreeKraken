-- Pequeños valores que la app recuerda entre sesiones: la última carpeta de
-- clonado y los borradores de mensaje de commit por repo y rama. El valor
-- es JSON.
CREATE TABLE app_state (
    state_key TEXT PRIMARY KEY NOT NULL,
    payload TEXT NOT NULL,
    updated_at_ms BIGINT NOT NULL
);
