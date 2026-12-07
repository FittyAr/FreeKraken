//! Cliente de askpass para los tests de integración: hace lo mismo que el
//! ejecutable de FreeKraken cuando git o ssh lo lanzan como askpass. La
//! release no lo incluye (solo se compila el paquete `freekraken`).

fn main() {
    std::process::exit(freekraken_askpass::client_main().unwrap_or(2));
}
