//! Acciones globales y atajos por defecto (ver docs/UI.md §14).

use gpui_kit::{App, KeyBinding, actions};

/// Contexto de teclado de la ventana principal.
pub const CONTEXT: &str = "Workspace";

actions!(
    freekraken,
    [
        Quit,
        ToggleLeftPanel,
        ToggleRightPanel,
        ToggleActivityLog,
        ToggleTheme,
        ToggleFullscreen,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        OpenRepository,
        CloseTab,
        NextTab,
        PreviousTab,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectLastTab,
        Refresh,
        FocusFilter,
        ToggleCommandPalette,
        QuickOpen,
        SwitchRepository,
        SwitchBranch,
        FindFile,
        CommitChanges,
        StageAllAndCommit,
        StageAll,
        UnstageAll,
        NewTab,
        Undo,
        Redo,
        Fetch,
        Pull,
        Push,
        StashChanges,
        PopStash,
        NewBranch,
        CloneRepository,
        InitRepository,
        ContinueOperation,
        AbortOperation,
        SkipCommit,
        ApplyPatchFile,
        ApplyPatchToWorkingTree,
        UpdateSubmodules,
        RepoSettings,
        LfsPull,
        ManageAccounts,
        ManageSshKeys,
        ConfigureIssueTracker,
        ToggleLaunchpad,
        RefreshHosting,
        CreatePullRequest,
        CreateIssue,
        PublishRepository,
        ForkRepository,
        ToggleTerminal,
        NewTerminal,
        OpenInEditor,
        OpenInDiffTool,
        OpenInTerminal,
        RevealRepository,
        RunMaintenance,
        NewFile,
        ChooseTheme,
        ShowWelcome,
        OpenTutorial,
        GenerateCommitMessage,
        ExplainCommit,
        SetAiKey,
        OpenPreferences,
        ShowAbout,
        SwitchProfile,
        ExplainRange,
        AiStashChanges,
        ComposeCommits,
        AiResolveConflict,
        MergeBranch,
        RebaseBranch,
        CompareBranch,
        UpdateFromDefault,
        FocusCommitMessage,
        ShowHome,
        ExplainWorkingChanges,
        ExplainBranch,
        RunGc,
        ToggleAgents,
        NewAgentTask,
        ShowShortcuts,
    ]
);

/// Tecla modificadora principal: ⌘ en macOS y Ctrl en el resto.
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// Registra los atajos y las acciones que no dependen de una ventana.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(primary!("q"), Quit, None),
        KeyBinding::new(primary!("j"), ToggleLeftPanel, ctx),
        KeyBinding::new(primary!("shift-j"), ToggleRightPanel, ctx),
        KeyBinding::new(primary!("="), ZoomIn, ctx),
        KeyBinding::new(primary!("+"), ZoomIn, ctx),
        KeyBinding::new(primary!("-"), ZoomOut, ctx),
        KeyBinding::new(primary!("0"), ZoomReset, ctx),
        KeyBinding::new("f11", ToggleFullscreen, ctx),
        KeyBinding::new(primary!("o"), OpenRepository, ctx),
        KeyBinding::new(primary!("w"), CloseTab, ctx),
        KeyBinding::new("ctrl-tab", NextTab, ctx),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, ctx),
        // Ctrl+1…8 van a esa pestaña; Ctrl+9, a la última.
        KeyBinding::new(primary!("1"), SelectTab1, ctx),
        KeyBinding::new(primary!("2"), SelectTab2, ctx),
        KeyBinding::new(primary!("3"), SelectTab3, ctx),
        KeyBinding::new(primary!("4"), SelectTab4, ctx),
        KeyBinding::new(primary!("5"), SelectTab5, ctx),
        KeyBinding::new(primary!("6"), SelectTab6, ctx),
        KeyBinding::new(primary!("7"), SelectTab7, ctx),
        KeyBinding::new(primary!("8"), SelectTab8, ctx),
        KeyBinding::new(primary!("9"), SelectLastTab, ctx),
        KeyBinding::new("f5", Refresh, ctx),
        KeyBinding::new(primary!("r"), Refresh, ctx),
        KeyBinding::new(primary!("alt-f"), FocusFilter, ctx),
        KeyBinding::new(primary!("shift-p"), ToggleCommandPalette, ctx),
        KeyBinding::new("f1", ToggleCommandPalette, ctx),
        KeyBinding::new(primary!("p"), QuickOpen, ctx),
        KeyBinding::new(primary!("shift-h"), FindFile, ctx),
        KeyBinding::new(primary!("shift-o"), SwitchRepository, ctx),
        KeyBinding::new("ctrl-`", ToggleTerminal, ctx),
        KeyBinding::new(
            "ctrl-`",
            ToggleTerminal,
            Some(freekraken_terminal_view::CONTEXT),
        ),
        KeyBinding::new("ctrl-shift-`", NewTerminal, ctx),
        KeyBinding::new(
            "ctrl-shift-`",
            NewTerminal,
            Some(freekraken_terminal_view::CONTEXT),
        ),
        KeyBinding::new(
            primary!("enter"),
            CommitChanges,
            Some(crate::wip::COMMIT_CONTEXT),
        ),
        KeyBinding::new(
            primary!("shift-enter"),
            StageAllAndCommit,
            Some(crate::wip::COMMIT_CONTEXT),
        ),
        KeyBinding::new(primary!("shift-enter"), StageAllAndCommit, ctx),
        KeyBinding::new(primary!("shift-s"), StageAll, ctx),
        KeyBinding::new(primary!("shift-u"), UnstageAll, ctx),
        KeyBinding::new(primary!("t"), NewTab, ctx),
        KeyBinding::new(primary!("z"), Undo, ctx),
        KeyBinding::new(primary!("shift-z"), Redo, ctx),
        KeyBinding::new(primary!("y"), Redo, ctx),
        KeyBinding::new(primary!("shift-l"), Pull, ctx),
        KeyBinding::new(primary!("shift-k"), Push, ctx),
        KeyBinding::new(primary!("b"), NewBranch, ctx),
        KeyBinding::new(primary!("shift-m"), MergeBranch, ctx),
        KeyBinding::new(primary!("shift-e"), RebaseBranch, ctx),
        KeyBinding::new(primary!(","), OpenPreferences, ctx),
        KeyBinding::new(primary!("alt-a"), ToggleAgents, ctx),
        KeyBinding::new(primary!("alt-n"), NewAgentTask, ctx),
        KeyBinding::new(primary!("/"), ShowShortcuts, ctx),
        KeyBinding::new(primary!("n"), InitRepository, ctx),
        KeyBinding::new(primary!("l"), Fetch, ctx),
        KeyBinding::new(primary!("e"), SwitchBranch, ctx),
        KeyBinding::new(primary!("k"), FocusCommitMessage, ctx),
        KeyBinding::new(primary!("shift-a"), OpenInEditor, ctx),
        KeyBinding::new(primary!("shift-b"), CompareBranch, ctx),
        KeyBinding::new(primary!("alt-s"), StashChanges, ctx),
        KeyBinding::new(primary!("alt-shift-s"), PopStash, ctx),
        KeyBinding::new(primary!("alt-u"), UpdateFromDefault, ctx),
        KeyBinding::new(primary!("alt-p"), CreatePullRequest, ctx),
        KeyBinding::new(primary!("alt-o"), ShowHome, ctx),
        KeyBinding::new("alt-o", RevealRepository, ctx),
        KeyBinding::new("alt-t", OpenInTerminal, ctx),
    ]);
    crate::daily::init(cx);
    crate::rebase::init(cx);
    freekraken_graph_view::init(cx);
    freekraken_diff_view::init(cx);
    freekraken_editor_view::init(cx);
    freekraken_history_view::init(cx);
    freekraken_jj_view::init(cx);
    crate::keymap::capture_defaults(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
}
