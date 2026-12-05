//! Iconos embebidos: los de los componentes de gpui-kit más los que usa la app.

use std::borrow::Cow;

use gpui_kit::{AssetSource, SharedString};

gpui_kit::assets::icon_assets!(pub AppIcons, [
    Activity,
    Archive,
    ArchiveRestore,
    ArrowDownToLine,
    ArrowLeft,
    ArrowUpFromLine,
    Check,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    CircleAlert,
    Columns2,
    Command,
    Cloud,
    Copy,
    Crosshair,
    Eye,
    EyeOff,
    FileClock,
    FileText,
    Folder,
    Folders,
    FolderGit2,
    FolderOpen,
    GitBranch,
    GitCommitHorizontal,
    GitFork,
    GitMerge,
    GripVertical,
    House,
    Inbox,
    Laptop,
    Layers,
    LoaderCircle,
    Minus,
    Moon,
    Package,
    PanelLeft,
    PanelRight,
    Pencil,
    Pin,
    PinOff,
    Plus,
    Redo2,
    Rows2,
    RefreshCw,
    ScanText,
    Search,
    SquareTerminal,
    Star,
    StarFill,
    Sun,
    Tag,
    Trash,
    TextWrap,
    Undo2,
    UnfoldVertical,
    User,
    X,
]);

/// Fuente de assets de la aplicación.
#[derive(Clone, Copy, Debug, Default)]
pub struct FreeKrakenAssets;

impl AssetSource for FreeKrakenAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = AppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut all = AppIcons.list(path)?;
        all.extend(gpui_kit::assets::Assets.list(path)?);
        Ok(all)
    }
}
