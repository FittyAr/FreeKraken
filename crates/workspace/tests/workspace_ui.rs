//! Tests de UI de la ventana principal en una ventana sin pantalla.

#![allow(clippy::unwrap_used)]

extern crate gpui_kit as gpui;

use freekraken_settings::{Settings, ThemeChoice};
use freekraken_workspace::actions::{
    ToggleActivityLog, ToggleLeftPanel, ToggleRightPanel, ToggleTheme, ZoomIn, ZoomOut, ZoomReset,
};
use freekraken_workspace::{Services, Workspace};
use gpui::{Entity, TestAppContext, VisualTestContext};

struct Harness<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
    services: Services,
    _dir: tempfile::TempDir,
}

fn open(cx: &mut TestAppContext) -> Harness<'_> {
    cx.update(|cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let services = Services::for_tests(dir.path()).unwrap();
    let for_view = services.clone();
    let (workspace, cx) = cx.add_window_view(move |window, cx| {
        Workspace::new(for_view, Settings::default(), window, cx)
    });
    cx.run_until_parked();
    Harness {
        workspace,
        cx,
        services,
        _dir: dir,
    }
}

fn saved_settings(services: &Services) -> Settings {
    freekraken_settings::load(&services.paths.settings_file()).unwrap()
}

#[gpui::test]
fn panels_toggle_with_actions(cx: &mut TestAppContext) {
    let h = open(cx);
    let ws = h.workspace.clone();
    assert!(ws.read_with(h.cx, |w, _| w.is_left_open() && w.is_right_open()));

    h.cx.dispatch_action(ToggleLeftPanel);
    h.cx.dispatch_action(ToggleRightPanel);
    assert!(ws.read_with(h.cx, |w, _| !w.is_left_open() && !w.is_right_open()));

    h.cx.dispatch_action(ToggleActivityLog);
    h.cx.run_until_parked();
    assert!(ws.read_with(h.cx, |w, _| w.is_activity_open()));
}

#[gpui::test]
fn keyboard_shortcut_toggles_left_panel(cx: &mut TestAppContext) {
    let h = open(cx);
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-j"
    } else {
        "ctrl-j"
    };
    h.cx.simulate_keystrokes(shortcut);
    assert!(!h.workspace.read_with(h.cx, |w, _| w.is_left_open()));
}

#[gpui::test]
fn zoom_is_clamped_and_persisted(cx: &mut TestAppContext) {
    let h = open(cx);
    for _ in 0..3 {
        h.cx.dispatch_action(ZoomIn);
    }
    h.cx.run_until_parked();
    let zoom = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.zoom);
    assert!((zoom - 1.3).abs() < 1e-6, "zoom = {zoom}");
    assert!((saved_settings(&h.services).appearance.zoom - 1.3).abs() < 1e-6);

    for _ in 0..20 {
        h.cx.dispatch_action(ZoomOut);
    }
    let zoom = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.zoom);
    assert!((zoom - 0.8).abs() < 1e-6, "zoom = {zoom}");

    h.cx.dispatch_action(ZoomReset);
    let zoom = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.zoom);
    assert!((zoom - 1.0).abs() < 1e-6);
}

#[gpui::test]
fn theme_toggle_is_persisted(cx: &mut TestAppContext) {
    let h = open(cx);
    h.cx.dispatch_action(ToggleTheme);
    h.cx.run_until_parked();
    let saved = saved_settings(&h.services);
    let current = h
        .workspace
        .read_with(h.cx, |w, _| w.settings().appearance.theme);
    assert_eq!(saved.appearance.theme, current);
    assert_ne!(current, ThemeChoice::System);
}
