//! El corrector con diccionarios Hunspell reales (los de los paquetes
//! `hunspell-*` o los de `LibreOffice`), no con los de prueba.
//!
//! Se ignora por defecto porque necesita los diccionarios instalados. La CI
//! de Linux instala `hunspell-en-us` y `hunspell-es` y lo ejecuta con
//! `cargo nextest run -p freekraken-spell --run-ignored only real_dictionaries`.
//! A mano, `FREEKRAKEN_TEST_DICTIONARIES` apunta a una carpeta con
//! `en_US.{aff,dic}` y `es_ES.{aff,dic}`; sin ella se buscan en las carpetas
//! del sistema.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use freekraken_spell::{Speller, find_dictionaries, pick, system_dirs};

fn real_speller() -> Speller {
    let dirs = std::env::var_os("FREEKRAKEN_TEST_DICTIONARIES")
        .map_or_else(system_dirs, |dir| vec![PathBuf::from(dir)]);
    let found = find_dictionaries(&dirs);
    let wanted = ["es".to_owned(), "en".to_owned()];
    let picked = pick(&found, &wanted);
    assert_eq!(
        picked.len(),
        2,
        "faltan diccionarios de español o inglés en {dirs:?} (hay: {:?})",
        found.iter().map(|d| &d.language).collect::<Vec<_>>()
    );
    let start = Instant::now();
    let speller = Speller::load(picked).expect("los diccionarios no se pudieron leer");
    // Se cargan en segundo plano, pero no deberían tardar una eternidad.
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "cargar los diccionarios tardó {:?}",
        start.elapsed()
    );
    speller
}

#[test]
#[ignore = "necesita diccionarios Hunspell reales instalados"]
fn real_dictionaries_accept_a_bilingual_commit_message() {
    let speller = real_speller();
    let message = "Corrige el cálculo de la vista previa del diff\n\n\
        Las líneas añadidas se pintaban dos veces. Fixes the double \
        rendering of added lines in `DiffView::render`.";
    let wrong: Vec<_> = speller
        .misspelled(message)
        .into_iter()
        .map(|m| m.word)
        .collect();
    assert!(wrong.is_empty(), "palabras marcadas por error: {wrong:?}");
}

#[test]
#[ignore = "necesita diccionarios Hunspell reales instalados"]
fn real_dictionaries_flag_and_suggest_typos() {
    let speller = real_speller();
    let wrong: Vec<_> = speller
        .misspelled("Corije la sincronizacion y recieve los cambios")
        .into_iter()
        .map(|m| m.word)
        .collect();
    assert_eq!(wrong, ["Corije", "sincronizacion", "recieve"]);
    let es = speller.suggest("sincronizacion", 5);
    assert!(es.iter().any(|s| s == "sincronización"), "{es:?}");
    let en = speller.suggest("recieve", 5);
    assert!(en.iter().any(|s| s == "receive"), "{en:?}");
}
