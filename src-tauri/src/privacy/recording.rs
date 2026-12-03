//! FNDR's one menu bar item: the ⌘ mark, the capture state beside it, and a
//! menu to pause capture, open the command bar, or open FNDR.

use crate::AppState;
use parking_lot::Mutex;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

const TRAY_ID: &str = "fndr-menu-bar";
pub const PAUSE_SHORTCUT: &str = "Control+Alt+P";
const MENU_TOGGLE_CAPTURE: &str = "menu-bar:toggle-capture";
const MENU_COMMAND_BAR: &str = "menu-bar:command-bar";
const MENU_OPEN_FNDR: &str = "menu-bar:open-fndr";
const MENU_QUIT: &str = "menu-bar:quit";

/// The ⌘ mark, black on transparency, 22 pt at 2x: raw RGBA of
/// `icons/tray-template.png` (regenerate both together).
const MENU_BAR_TEMPLATE_RGBA: &[u8] = include_bytes!("../../icons/tray-template.rgba");
const MENU_BAR_ICON_SIZE: u32 = 44;

static REGISTERED_SHORTCUT_ID: once_cell::sync::Lazy<Mutex<Option<u32>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(None));
/// Screen Guide's bounded phase glyph and tooltip while a question is live.
static SCREEN_GUIDE_STATUS: Mutex<Option<(&'static str, &'static str)>> = Mutex::new(None);
/// The capture state the menu was last built for, so it is rebuilt only on change.
static MENU_BUILT_FOR: Mutex<Option<CaptureState>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureState {
    Recording,
    Paused,
    Private,
    Idle,
}

fn capture_state(user_paused: bool, private_mode: bool, capturing: bool) -> CaptureState {
    if private_mode {
        CaptureState::Private
    } else if user_paused {
        CaptureState::Paused
    } else if capturing {
        CaptureState::Recording
    } else {
        CaptureState::Idle
    }
}

/// Title beside the ⌘ mark and its tooltip. Capture stays visible at a glance;
/// a live Screen Guide question takes the slot until it ends.
fn indicator_copy(state: CaptureState) -> (&'static str, &'static str) {
    match state {
        CaptureState::Private => (
            " Private",
            "FNDR Private Mode is on. Control+Option+P toggles capture pause.",
        ),
        CaptureState::Paused => (
            " Paused",
            "FNDR screen context capture is paused. Control+Option+P to resume.",
        ),
        CaptureState::Recording => (
            " ●",
            "FNDR screen context capture is on. Control+Option+P to pause.",
        ),
        CaptureState::Idle => (
            "",
            "FNDR screen context capture is temporarily idle. Control+Option+P to pause.",
        ),
    }
}

/// First, disabled line of the menu, and the label of the toggle under it.
fn menu_copy(state: CaptureState) -> (&'static str, &'static str) {
    match state {
        CaptureState::Recording => ("Capture is on", "Pause Capture"),
        CaptureState::Idle => ("Capture is on, waiting for activity", "Pause Capture"),
        CaptureState::Paused => ("Capture is paused", "Resume Capture"),
        CaptureState::Private => ("Private Mode is on", "Resume Capture"),
    }
}

fn current_state(state: &AppState) -> CaptureState {
    capture_state(
        state.is_user_capture_paused(),
        state.is_incognito.load(Ordering::SeqCst),
        state.is_capturing(),
    )
}

fn build_menu<R: tauri::Runtime>(
    app: &AppHandle<R>,
    state: CaptureState,
) -> tauri::Result<Menu<R>> {
    let (status, toggle) = menu_copy(state);
    Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "menu-bar:status", status, false, None::<&str>)?,
            &MenuItem::with_id(app, MENU_TOGGLE_CAPTURE, toggle, true, Some("Ctrl+Alt+P"))?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(
                app,
                MENU_COMMAND_BAR,
                "Search or Do…",
                true,
                Some("Alt+Space"),
            )?,
            &MenuItem::with_id(app, MENU_OPEN_FNDR, "Open FNDR", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, MENU_QUIT, "Quit FNDR", true, Some("Cmd+Q"))?,
        ],
    )
}

fn on_menu_event<R: tauri::Runtime>(app: &AppHandle<R>, event: MenuEvent) {
    match event.id().as_ref() {
        MENU_TOGGLE_CAPTURE => {
            let state = app.state::<Arc<AppState>>();
            if let Err(error) = crate::ipc::commands::stats::toggle_capture_for_user(state.inner())
            {
                tracing::warn!(%error, "menu bar capture toggle failed");
            }
            crate::ipc::commands::emit_capture_status(state.inner());
        }
        MENU_COMMAND_BAR => crate::ipc::commands::toggle_omnibar(app),
        MENU_OPEN_FNDR => {
            if let Some(main) = app.get_webview_window("main") {
                let _ = main.show();
                let _ = main.unminimize();
                let _ = main.set_focus();
            }
        }
        MENU_QUIT => app.exit(0),
        _ => {}
    }
}

fn apply<R: tauri::Runtime>(app: &AppHandle<R>, capture: CaptureState) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let (title, tooltip) = SCREEN_GUIDE_STATUS
        .lock()
        .unwrap_or_else(|| indicator_copy(capture));
    if let Err(error) = tray.set_title(Some(title)) {
        tracing::warn!(%error, "menu bar title update failed");
    }
    if let Err(error) = tray.set_tooltip(Some(tooltip)) {
        tracing::warn!(%error, "menu bar tooltip update failed");
    }
    let mut built_for = MENU_BUILT_FOR.lock();
    if *built_for != Some(capture) {
        match build_menu(app, capture) {
            Ok(menu) => {
                if let Err(error) = tray.set_menu(Some(menu)) {
                    tracing::warn!(%error, "menu bar menu update failed");
                } else {
                    *built_for = Some(capture);
                }
            }
            Err(error) => tracing::warn!(%error, "menu bar menu could not be built"),
        }
    }
}

pub fn refresh_indicator<R: tauri::Runtime>(app: &AppHandle<R>, state: &AppState) {
    apply(app, current_state(state));
}

/// Screen Guide shows its phase glyph in the shared item; `None` hands the
/// slot back to the capture state.
pub fn set_screen_guide_status<R: tauri::Runtime>(
    app: &AppHandle<R>,
    status: Option<(&'static str, &'static str)>,
) {
    *SCREEN_GUIDE_STATUS.lock() = status;
    let state = app.state::<Arc<AppState>>();
    refresh_indicator(app, state.inner());
}

pub fn create_indicator<R: tauri::Runtime>(app: &AppHandle<R>, state: &AppState) {
    if app.tray_by_id(TRAY_ID).is_none() {
        // A template image is drawn from its alpha alone, so it must be the
        // glyph on transparency, not the opaque app icon.
        let icon = tauri::image::Image::new(
            MENU_BAR_TEMPLATE_RGBA,
            MENU_BAR_ICON_SIZE,
            MENU_BAR_ICON_SIZE,
        );
        if let Err(error) = TrayIconBuilder::with_id(TRAY_ID)
            .icon(icon)
            .icon_as_template(true)
            .tooltip("FNDR")
            .show_menu_on_left_click(true)
            .on_menu_event(on_menu_event)
            .build(app)
        {
            tracing::warn!(%error, "menu bar item could not start");
            return;
        }
        *MENU_BUILT_FOR.lock() = None;
    }
    refresh_indicator(app, state);
}

pub fn register_pause_shortcut<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let shortcut: Shortcut = PAUSE_SHORTCUT
        .parse()
        .map_err(|error| format!("Invalid capture pause shortcut: {error}"))?;
    if app.global_shortcut().is_registered(shortcut) {
        if *REGISTERED_SHORTCUT_ID.lock() == Some(shortcut.id()) {
            return Ok(());
        }
        return Err("Capture pause shortcut is already used by another FNDR feature".to_string());
    }
    let handle = app.clone();
    app.global_shortcut()
        .on_shortcut(shortcut, move |_app, _shortcut, event| {
            if event.state() != ShortcutState::Pressed {
                return;
            }
            let state = handle.state::<Arc<AppState>>();
            if let Err(error) = crate::ipc::commands::stats::toggle_capture_for_user(state.inner())
            {
                tracing::warn!(%error, "capture pause shortcut failed");
            }
            crate::ipc::commands::emit_capture_status(state.inner());
        })
        .map_err(|error| error.to_string())?;
    *REGISTERED_SHORTCUT_ID.lock() = Some(shortcut.id());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicator_distinguishes_recording_pause_private_and_internal_idle() {
        assert_eq!(capture_state(false, false, true), CaptureState::Recording);
        assert_eq!(capture_state(true, false, false), CaptureState::Paused);
        assert_eq!(capture_state(true, true, false), CaptureState::Private);
        assert_eq!(capture_state(false, false, false), CaptureState::Idle);
        assert_eq!(indicator_copy(CaptureState::Recording).0, " ●");
        assert_eq!(indicator_copy(CaptureState::Paused).0, " Paused");
        assert_eq!(indicator_copy(CaptureState::Private).0, " Private");
        assert_eq!(indicator_copy(CaptureState::Idle).0, "");
        assert!(indicator_copy(CaptureState::Recording)
            .1
            .contains("Control+Option+P"));
    }

    #[test]
    fn the_menu_offers_resume_whenever_capture_is_stopped() {
        assert_eq!(menu_copy(CaptureState::Recording).1, "Pause Capture");
        assert_eq!(menu_copy(CaptureState::Idle).1, "Pause Capture");
        assert_eq!(menu_copy(CaptureState::Paused).1, "Resume Capture");
        assert_eq!(menu_copy(CaptureState::Private).1, "Resume Capture");
    }

    #[test]
    fn menu_bar_icon_is_a_glyph_on_transparency() {
        let size = MENU_BAR_ICON_SIZE as usize;
        assert_eq!(MENU_BAR_TEMPLATE_RGBA.len(), size * size * 4);
        let alpha = |x: usize, y: usize| MENU_BAR_TEMPLATE_RGBA[(y * size + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "corners are transparent, not a square");
        assert!(
            MENU_BAR_TEMPLATE_RGBA.chunks(4).any(|px| px[3] > 200),
            "the glyph is drawn"
        );
    }
}
