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
    FileText,
    Folder,
    FolderGit2,
    FolderOpen,
    FolderPlus,
    FolderSearch,
    Folders,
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
    Laptop,
    Layers,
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
