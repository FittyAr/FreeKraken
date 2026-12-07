//! `freekraken plugin new | check | pack`: herramientas para escribir y
//! publicar plugins, sin abrir la ventana.

use std::path::PathBuf;

use anyhow::Context as _;
use freekraken_plugins::devtools;

/// Herramientas de desarrollo de plugins.
#[derive(Debug, clap::Subcommand)]
pub enum PluginCommand {
    /// Crea un plugin nuevo a partir de la plantilla.
    New {
        /// Nombre del plugin: minúsculas, números, `-` y `_`.
        name: String,
        /// Autor (tu usuario de GitHub).
        #[arg(long, default_value = "me")]
        author: String,
        /// Carpeta donde crearlo (por defecto, la actual).
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Comprueba manifiesto, permisos, traducciones y `main.lua`.
    Check {
        /// Carpeta del plugin (por defecto, la actual).
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Prepara el plugin para el registro: `sha256.sum`, la tabla `[files]`
    /// del manifiesto y su entrada en `index.toml`.
    Pack {
        /// Carpeta del plugin (por defecto, la actual).
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Checkout de la rama `plugin-registry` (por defecto, `./dist`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
}

fn here(dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    match dir {
        Some(dir) => Ok(dir),
        None => std::env::current_dir().context("no se pudo leer la carpeta actual"),
    }
}

#[allow(
    clippy::print_stdout,
    reason = "salida de una herramienta de línea de comandos"
)]
fn print_report(report: &devtools::Report) {
    for warning in &report.warnings {
        println!("aviso: {warning}");
    }
    for error in &report.errors {
        println!("error: {error}");
    }
}

/// Ejecuta el subcomando.
#[allow(
    clippy::print_stdout,
    reason = "salida de una herramienta de línea de comandos"
)]
pub fn run(command: PluginCommand) -> anyhow::Result<()> {
    match command {
        PluginCommand::New { name, author, dir } => {
            let parent = here(dir)?;
            let created = devtools::new_plugin(&parent, &name, &author)?;
            println!("Plugin creado en {}", created.display());
            println!(
                "Siguiente paso: freekraken plugin check {}",
                created.display()
            );
        }
        PluginCommand::Check { dir } => {
            let dir = here(dir)?;
            let report = devtools::check(&dir);
            print_report(&report);
            anyhow::ensure!(
                report.is_ok(),
                "{} errores en {}",
                report.errors.len(),
                dir.display()
            );
            println!("Todo en orden ({} avisos).", report.warnings.len());
        }
        PluginCommand::Pack { dir, out } => {
            let dir = here(dir)?;
            let out = match out {
                Some(out) => out,
                None => here(None)?.join("dist"),
            };
            let report = devtools::check(&dir);
            print_report(&report);
            let target = devtools::pack(&dir, &out)?;
            println!("Empaquetado en {}", target.display());
            println!("Abre un PR contra la rama plugin-registry: el CI lo firmará al fusionarlo.");
        }
    }
    Ok(())
}
