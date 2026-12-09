//! Iconos embebidos: los de los componentes de gpui-kit más los que usa la app.

use std::borrow::Cow;

use gpui_kit::{AssetSource, SharedString};

gpui_kit::assets::icon_assets!(pub AppIcons, [
    Activity,
    Archive,
    ArchiveRestore,
    ArrowDown,
    ArrowDownToLine,
    ArrowLeft,
    ArrowRightToLine,
    ArrowUp,
    ArrowUpFromLine,
    Ban,
    Blend,
    Bot,
    Bug,
    Check,
    ChevronDown,
    ChevronRight,
    ChevronUp,
    ChevronsUpDown,
    CircleAlert,
    CircleCheck,
    CircleDot,
    CircleX,
    Clock,
    Cloud,
    Columns2,
    Command,
    Copy,
    Crosshair,
    Download,
    Ellipsis,
    ExternalLink,
    Eye,
    EyeOff,
    FileClock,
    FileDiff,
    FilePlus,
    FileText,
    Folder,
    FolderGit2,
    FolderOpen,
    FolderPlus,
    FolderSearch,
    Folders,
    Funnel,
    GitBranch,
    GitCommitHorizontal,
    GitCompare,
    GitFork,
    GitMerge,
    GitPullRequest,
    GitPullRequestArrow,
    Github,
    Globe,
    GraduationCap,
    GripVertical,
    HardDrive,
    House,
    Inbox,
    Info,
    KeyRound,
    Keyboard,
    Laptop,
    Layers,
    Link,
    ListOrdered,
    LoaderCircle,
    Map,
    LogOut,
    Maximize2,
    MessageSquare,
    Minimize2,
    Minus,
    Moon,
    Package,
    Palette,
    PanelLeft,
    PanelRight,
    Pencil,
    Pin,
    PinOff,
    Play,
    Plus,
    Puzzle,
    Redo2,
    RefreshCw,
    RotateCcw,
    Rows2,
    Scale,
    ScanText,
    Search,
    Server,
    Settings,
    ShieldAlert,
    ShieldCheck,
    SkipForward,
    Space,
    Sparkles,
    SquareSplitHorizontal,
    SquareTerminal,
    Star,
    StarFill,
    Sun,
    Tag,
    TextWrap,
    ThumbsUp,
    Trash,
    TriangleAlert,
    Undo,
    Undo2,
    UnfoldVertical,
    User,
    UserPlus,
    Users,
    Wrench,
    X,
]);

/// Logotipos de los proveedores de hosting, monocromos (se tiñen con el
/// color del texto). Salen de Simple Icons (CC0 1.0, ver
/// `assets/logos/README.md`); Azure DevOps no está porque Simple Icons quitó
/// los logotipos de Microsoft a petición de la marca.
const LOGOS: [(&str, &[u8]); 4] = [
    ("github", include_bytes!("../assets/logos/github.svg")),
    ("gitlab", include_bytes!("../assets/logos/gitlab.svg")),
    ("bitbucket", include_bytes!("../assets/logos/bitbucket.svg")),
    ("gitea", include_bytes!("../assets/logos/gitea.svg")),
];

/// Carpeta de los logotipos entre los assets.
const LOGO_DIR: &str = "logos/";

/// Ruta del logotipo `name` (`github`, `gitlab`, `bitbucket`, `gitea`) para
/// `svg().path(…)`, si existe.
pub fn logo_path(name: &str) -> Option<SharedString> {
    LOGOS
        .iter()
        .any(|(logo, _)| *logo == name)
        .then(|| SharedString::from(format!("{LOGO_DIR}{name}.svg")))
}

fn load_logo(path: &str) -> Option<&'static [u8]> {
    let name = path.strip_prefix(LOGO_DIR)?.strip_suffix(".svg")?;
    LOGOS
        .iter()
        .find(|(logo, _)| *logo == name)
        .map(|(_, bytes)| *bytes)
}

/// Fuente de assets de la aplicación.
#[derive(Clone, Copy, Debug, Default)]
pub struct FreeKrakenAssets;

impl AssetSource for FreeKrakenAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = load_logo(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = AppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut all = AppIcons.list(path)?;
        all.extend(gpui_kit::assets::Assets.list(path)?);
        all.extend(
            LOGOS
                .iter()
                .map(|(name, _)| SharedString::from(format!("{LOGO_DIR}{name}.svg")))
                .filter(|logo| logo.starts_with(path)),
        );
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logos_load_as_svg() {
        for (name, _) in LOGOS {
            let path = logo_path(name).expect("logotipo");
            let bytes = FreeKrakenAssets
                .load(&path)
                .expect("cargar")
                .expect("existe");
            let text = std::str::from_utf8(&bytes).expect("utf-8");
            assert!(text.starts_with("<svg") && text.contains("<path"), "{name}");
        }
        assert!(logo_path("azure").is_none());
        assert!(
            FreeKrakenAssets
                .list("logos/")
                .expect("lista")
                .iter()
                .any(|p| p.as_ref() == "logos/github.svg")
        );
    }
}
