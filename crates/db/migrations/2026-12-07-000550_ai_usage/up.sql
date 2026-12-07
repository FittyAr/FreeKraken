-- Registro local de uso del asistente de IA: cuándo, qué función, a qué
-- proveedor y modelo, cuánto se envió y recibió y cuántos secretos se
-- taparon. Nunca guarda el contenido. No sale del equipo.
CREATE TABLE ai_usage (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    at_ms BIGINT NOT NULL,
    feature TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    sent_bytes BIGINT NOT NULL,
    received_bytes BIGINT NOT NULL,
    redacted INTEGER NOT NULL,
    ok BOOLEAN NOT NULL
);
CREATE INDEX ai_usage_at ON ai_usage (at_ms);
