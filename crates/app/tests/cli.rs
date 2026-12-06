//! Opciones de línea de comando que terminan sin abrir la ventana.

#![allow(clippy::unwrap_used)]

use std::process::Command;

fn run(data: &std::path::Path, args: &[&str]) {
    let status = Command::new(env!("CARGO_BIN_EXE_freekraken"))
        // Variables de los instaladores: no son preferencias.
        .env("FREEKRAKEN_VERSION", "9.9.9")
        .env("FREEKRAKEN_AUTO_UPDATE", "0")
        .arg("--data-dir")
        .arg(data)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success());
}

fn auto_update(data: &std::path::Path) -> bool {
    let file = freekraken_settings::AppPaths::under(data).settings_file();
    freekraken_settings::load(&file).unwrap().updates.check
}

/// Los instaladores guardan si el usuario quiere actualizaciones
/// automáticas; el resto de las preferencias no se toca.
#[test]
fn installers_can_turn_auto_update_on_and_off() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    assert!(auto_update(data), "por defecto está activada");

    run(data, &["--auto-update", "off"]);
    assert!(!auto_update(data));

    let file = freekraken_settings::AppPaths::under(data).settings_file();
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("# mío\n{text}")).unwrap();
    run(data, &["--auto-update", "on"]);
    assert!(auto_update(data));
    assert!(std::fs::read_to_string(&file).unwrap().starts_with("# mío"));
}
