-- Vistas filtradas guardadas del Launchpad: qué se muestra (todo, PRs,
-- issues, WIPs o pospuestos) y el texto del filtro.
CREATE TABLE launchpad_views (
    name TEXT PRIMARY KEY NOT NULL,
    show TEXT NOT NULL,
    filter TEXT NOT NULL,
    created_at_ms BIGINT NOT NULL
);
