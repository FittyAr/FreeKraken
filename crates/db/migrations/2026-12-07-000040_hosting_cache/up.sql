-- Caché de los datos de los proveedores de hosting (PRs, issues, detalles)
-- para trabajar sin conexión. El contenido es JSON; la clave incluye la
-- cuenta y el repo. Nunca guarda tokens.
CREATE TABLE hosting_cache (
    cache_key TEXT PRIMARY KEY NOT NULL,
    payload TEXT NOT NULL,
    fetched_at_ms BIGINT NOT NULL
);
