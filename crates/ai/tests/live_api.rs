//! Prueba contra la API real de Anthropic. Ignorada por defecto: gasta
//! tokens y necesita una clave. Para ejecutarla:
//!
//! ```sh
//! ANTHROPIC_API_KEY=... cargo nextest run -p freekraken-ai --run-ignored only live_api
//! ```
//!
//! Opcional: `FREEKRAKEN_AI_MODEL` para probar otro modelo.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use freekraken_ai::{Config, Provider, complete, prompts};

const DIFF: &str = "diff --git a/src/saludo.rs b/src/saludo.rs
--- a/src/saludo.rs
+++ b/src/saludo.rs
@@ -1,3 +1,3 @@
 pub fn saludo(nombre: &str) -> String {
-    format!(\"Hola {nombre}\")
+    format!(\"Hola, {nombre}!\")
 }
";

#[test]
#[ignore = "llama a la API real: necesita ANTHROPIC_API_KEY y gasta tokens"]
fn writes_a_commit_message_with_the_real_api() {
    let key = std::env::var("ANTHROPIC_API_KEY").expect("falta ANTHROPIC_API_KEY");
    let model = std::env::var("FREEKRAKEN_AI_MODEL").ok();
    let config = Config::resolve(Provider::Anthropic, model.as_deref(), None).unwrap();
    let request = prompts::commit_message(DIFF, &[], "English");
    let reply = complete(&config, Some(&key), &request).unwrap();
    let message = prompts::clean_message(&reply);
    let (title, _) = prompts::split_title(&message);
    assert!(!title.is_empty(), "respuesta vacía: {reply:?}");
    assert!(
        title.chars().count() <= 100,
        "título demasiado largo: {title}"
    );
    assert!(!title.starts_with("```"), "el título trae formato: {title}");
}
