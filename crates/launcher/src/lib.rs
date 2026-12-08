//! Lo que sale de la app: abrir un repo en un editor o una terminal externa,
//! mostrarlo en el gestor de archivos, los enlaces `freekraken://` y la
//! instancia única (una segunda ejecución pasa sus argumentos a la primera).
//!
//! Sin GPUI: se prueba sin interfaz.

mod agent;
mod agent_processes;
mod apps;
mod instance;
mod link;

pub use agent::agent_command;
pub use agent_processes::{FoundAgents, agent_program, find_agents};
pub use apps::{AppKind, ExternalApp, custom_app, detect, open_default, reveal};
pub use instance::{Instance, Listening, acquire, listen, socket_name};
pub use link::{LinkTarget, Request, clone_request, parse_args, parse_link};
