-- Cuentas de proveedores de hosting (Fase 4). Los tokens no están aquí: van
-- al llavero del sistema.
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    host TEXT NOT NULL,
    username TEXT NOT NULL,
    api_base TEXT,
    created_at_ms BIGINT NOT NULL,
    UNIQUE (kind, host, username)
);

-- Cuenta elegida para un repo cuando hay varias del mismo proveedor.
CREATE TABLE repository_accounts (
    repository_id INTEGER PRIMARY KEY NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE
);

-- Elementos del Launchpad fijados o pospuestos.
CREATE TABLE launchpad_items (
    item_key TEXT PRIMARY KEY NOT NULL,
    pinned BOOLEAN NOT NULL DEFAULT 0,
    snoozed_until_ms BIGINT
);
