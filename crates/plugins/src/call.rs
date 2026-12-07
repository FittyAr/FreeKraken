//! Mensajes entre la app y el hilo de cada plugin.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::manifest::Hook;
use crate::panel::{Panel, PanelEvent};

/// Sobre qué se invocó un comando.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum Target {
    Palette,
    Commit {
        oid: String,
    },
    Branch {
        name: String,
        remote: Option<String>,
    },
    File {
        path: String,
    },
}

/// Commit que se pasa a una columna del grafo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnCommit {
    pub oid: String,
    pub summary: String,
    pub author: String,
}

/// Llamada a un plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Command {
        id: String,
        target: Target,
    },
    /// Hook de ciclo de vida; `data` va tal cual al plugin.
    Hook {
        hook: Hook,
        data: serde_json::Value,
    },
    /// Proveedor del mensaje de commit.
    CommitMessage {
        data: serde_json::Value,
    },
    Column {
        id: String,
        commits: Vec<ColumnCommit>,
    },
    DiffAction {
        id: String,
        path: String,
        diff: String,
    },
    PanelRender {
        id: String,
    },
    PanelEvent {
        id: String,
        event: PanelEvent,
    },
}

impl Call {
    /// Nombre corto para los logs.
    pub fn describe(&self) -> String {
        match self {
            Self::Command { id, .. } => format!("commands.{id}"),
            Self::Hook { hook, .. } => format!("hooks.{}", hook.as_str()),
            Self::CommitMessage { .. } => "commit_message".to_owned(),
            Self::Column { id, .. } => format!("columns.{id}"),
            Self::DiffAction { id, .. } => format!("diff_actions.{id}"),
            Self::PanelRender { id } | Self::PanelEvent { id, .. } => format!("panels.{id}"),
        }
    }
}

/// Contexto de una llamada: el repo de la pestaña activa, si hay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallContext {
    pub repo: Option<PathBuf>,
}

/// Respuesta de un plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Done,
    /// `before_commit`: `Some(motivo)` cancela el commit.
    Veto(Option<String>),
    /// Mensaje de commit propuesto.
    Message(Option<String>),
    /// Texto de la columna por commit.
    Cells(BTreeMap<String, String>),
    /// Panel a dibujar (`None`: dejar el que estaba).
    Panel(Option<Panel>),
}

/// Nivel de un aviso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warning,
    Error,
}

/// Operación que un plugin con `repo:write` pide a la app. Pasa por las
/// operaciones normales, con su diario y su deshacer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RepoOp {
    CreateBranch {
        name: String,
        #[serde(default = "head")]
        start: String,
        #[serde(default)]
        checkout: bool,
    },
    Checkout {
        branch: String,
    },
    CreateTag {
        name: String,
        #[serde(default = "head")]
        target: String,
        #[serde(default)]
        message: Option<String>,
    },
    Stage {
        paths: Vec<String>,
    },
    Unstage {
        paths: Vec<String>,
    },
    Fetch {
        #[serde(default)]
        remote: Option<String>,
    },
    Stash {
        #[serde(default)]
        message: Option<String>,
    },
}

fn head() -> String {
    "HEAD".to_owned()
}

/// Lo que un plugin manda a la app sin que se lo pidan.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginEvent {
    Notify {
        plugin: String,
        level: Level,
        message: String,
    },
    /// Operación pedida con `freekraken.repo.run`.
    Operation {
        plugin: String,
        repo: PathBuf,
        op: RepoOp,
    },
    /// El plugin pide abrir uno de sus paneles.
    OpenPanel { plugin: String, panel: String },
    /// Escribe el mensaje de commit en la caja del WIP.
    SetCommitMessage { plugin: String, message: String },
    /// El plugin falló o superó un límite y quedó desactivado.
    Failed { plugin: String, reason: String },
}
