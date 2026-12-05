//! Recompila el crate cuando cambian las traducciones: `rust_i18n::i18n!`
//! las incrusta al compilar y Cargo no sabe que dependen de esos archivos.

fn main() {
    println!("cargo:rerun-if-changed=../../locales");
    println!("cargo:rerun-if-changed=../../locales/es.yml");
    println!("cargo:rerun-if-changed=../../locales/en.yml");
}
