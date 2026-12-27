//! The notification-area icon, built on Tauri's tray support. The request
//! types and quit handling mirror the Linux StatusNotifier implementation.

use crate::command_error::CommandError;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, Wry};

const ICON_LIGHT: &[u8] = include_bytes!("../../icons/tray/light.png");
const ICON_LIGHT_WARNING: &[u8] = include_bytes!("../../icons/tray/light-warning.png");
const ICON_LIGHT_OFFLINE: &[u8] = include_bytes!("../../icons/tray/light-offline.png");
const ICON_DARK: &[u8] = include_bytes!("../../icons/tray/dark.png");
const ICON_DARK_WARNING: &[u8] = include_bytes!("../../icons/tray/dark-warning.png");
const ICON_DARK_OFFLINE: &[u8] = include_bytes!("../../icons/tray/dark-offline.png");
const QUIT_REQUESTED_EVENT: &str = "app://quit-requested";
const TRAY_ID: &str = "lianli";
const OPEN_ITEM: &str = "open";
const QUIT_ITEM: &str = "quit";
const START_HIDDEN_GRACE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrayGlyph {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrayState {
    Normal,
    Warning,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TrayStatus {
    status: String,
    warning: Option<String>,
    tooltip: String,
    open: String,
    quit: String,
    glyph: TrayGlyph,
    state: TrayState,
    visible: bool,
}

/// The icon is shown while the frontend asks for it or while the main window
/// is hidden because it was minimized.
#[derive(Default)]
struct Tray {
    icon: Option<(TrayIcon, TrayStatus)>,
    requested: Option<TrayStatus>,
    minimized: bool,
}

impl Tray {
    /// The window started hidden and the frontend has not yet asked for the
    /// icon that brings it back.
    fn awaiting_first_icon(&self) -> bool {
        self.minimized && self.requested.is_none()
    }
}

#[derive(Default)]
struct TraySlot(Mutex<Tray>);

#[derive(Default)]
struct EditorDraft(AtomicBool);

fn icon_bytes(glyph: TrayGlyph, state: TrayState) -> &'static [u8] {
    match (glyph, state) {
        (TrayGlyph::Light, TrayState::Normal) => ICON_LIGHT,
        (TrayGlyph::Light, TrayState::Warning) => ICON_LIGHT_WARNING,
        (TrayGlyph::Light, TrayState::Offline) => ICON_LIGHT_OFFLINE,
        (TrayGlyph::Dark, TrayState::Normal) => ICON_DARK,
        (TrayGlyph::Dark, TrayState::Warning) => ICON_DARK_WARNING,
        (TrayGlyph::Dark, TrayState::Offline) => ICON_DARK_OFFLINE,
    }
}

fn icon(status: &TrayStatus) -> tauri::Result<Image<'static>> {
    Image::from_bytes(icon_bytes(status.glyph, status.state))
}

/// Windows reads `&` in a menu label as a keyboard shortcut marker.
fn label(text: &str) -> String {
    text.replace('&', "&&")
}

fn menu(app: &AppHandle, status: &TrayStatus) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    let disabled =
        |id: &str, text: &str| MenuItem::with_id(app, id, label(text), false, None::<&str>);
    menu.append(&disabled("status", &status.status)?)?;
    if let Some(warning) = &status.warning {
        menu.append(&disabled("warning", warning)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    for (id, text) in [(OPEN_ITEM, &status.open), (QUIT_ITEM, &status.quit)] {
        menu.append(&MenuItem::with_id(
            app,
            id,
            label(text),
            true,
            None::<&str>,
        )?)?;
    }
    Ok(menu)
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = crate::main_window(app) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if let Some(slot) = app.try_state::<TraySlot>() {
        if let Ok(mut tray) = slot.0.lock() {
            if std::mem::take(&mut tray.minimized) {
                let _ = apply(app, &mut tray);
            }
        }
    }
    let _ = app.emit("tray://shown", ());
}

/// Sends a minimized main window to the notification area. The window is
/// only hidden once its icon exists, so it can always be brought back.
pub fn minimized(window: &tauri::Window) {
    let app = window.app_handle();
    let Some(slot) = app.try_state::<TraySlot>() else {
        return;
    };
    let Ok(mut tray) = slot.0.lock() else {
        return;
    };
    if tray.minimized || tray.requested.is_none() {
        return;
    }
    tray.minimized = true;
    if apply(app, &mut tray).is_ok() && tray.icon.is_some() && window.hide().is_ok() {
        let _ = app.emit("tray://hidden", ());
    } else {
        tray.minimized = false;
        let _ = apply(app, &mut tray);
    }
}

pub fn init(app: &AppHandle) {
    app.manage(TraySlot::default());
    app.manage(EditorDraft::default());
}

fn mark_hidden(app: &AppHandle) -> bool {
    let Some(slot) = app.try_state::<TraySlot>() else {
        return false;
    };
    let Ok(mut tray) = slot.0.lock() else {
        return false;
    };
    tray.minimized = true;
    true
}

fn stranded(app: &AppHandle) -> bool {
    let Some(slot) = app.try_state::<TraySlot>() else {
        return true;
    };
    let waiting = slot.0.lock().map(|tray| tray.awaiting_first_icon());
    waiting.unwrap_or(true)
}

/// The main window is created hidden. This shows it, unless the user chose to
/// start minimized, in which case it stays hidden until its icon is used.
pub fn show_at_start(app: &AppHandle) {
    let start_hidden = crate::launch_options::start_minimized() && mark_hidden(app);
    if !start_hidden {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
        }
        return;
    }
    let handle = app.clone();
    // Detached: it wakes once and ends. A window whose page never loads would
    // otherwise stay hidden with no icon to open it.
    let spawned = std::thread::Builder::new()
        .name("start-hidden-grace".into())
        .spawn(move || {
            std::thread::sleep(START_HIDDEN_GRACE);
            if stranded(&handle) {
                show_main_window(&handle);
            }
        });
    if spawned.is_err() {
        show_main_window(app);
    }
}

fn request_exit(app: &AppHandle) {
    let dirty = app
        .try_state::<EditorDraft>()
        .is_some_and(|draft| draft.0.load(Ordering::Acquire));
    match app.get_webview_window("editor") {
        Some(editor) if dirty => {
            let _ = editor.unminimize();
            let _ = editor.show();
            let _ = editor.set_focus();
            let _ = app.emit_to("editor", QUIT_REQUESTED_EVENT, ());
        }
        _ => app.exit(0),
    }
}

pub fn clear_editor_draft(app: &AppHandle) {
    if let Some(draft) = app.try_state::<EditorDraft>() {
        draft.0.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub fn set_editor_draft(app: AppHandle, window: WebviewWindow, dirty: bool) {
    if window.label() != "editor" {
        return;
    }
    if let Some(draft) = app.try_state::<EditorDraft>() {
        draft.0.store(dirty, Ordering::Release);
    }
}

pub fn hide(app: &AppHandle) {
    let Some(slot) = app.try_state::<TraySlot>() else {
        return;
    };
    if let Ok(mut tray) = slot.0.lock() {
        tray.minimized = false;
        if tray.icon.take().is_some() {
            drop(app.remove_tray_by_id(TRAY_ID));
        }
    };
}

#[tauri::command]
pub fn tray_available() -> bool {
    true
}

fn create(app: &AppHandle, status: &TrayStatus) -> tauri::Result<TrayIcon> {
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(status)?)
        .tooltip(&status.tooltip)
        .menu(&menu(app, status)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN_ITEM => show_main_window(app),
            QUIT_ITEM if app.get_webview_window("main").is_none() => request_exit(app),
            QUIT_ITEM => drop(app.emit("tray://quit", ())),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)
}

fn update(
    app: &AppHandle,
    tray: &TrayIcon,
    shown: &TrayStatus,
    next: &TrayStatus,
) -> tauri::Result<()> {
    if shown.glyph != next.glyph || shown.state != next.state {
        tray.set_icon(Some(icon(next)?))?;
    }
    if shown.tooltip != next.tooltip {
        tray.set_tooltip(Some(&next.tooltip))?;
    }
    tray.set_menu(Some(menu(app, next)?))
}

/// Creates, updates or removes the icon to match what is currently wanted.
fn apply(app: &AppHandle, tray: &mut Tray) -> tauri::Result<()> {
    let wanted = tray
        .requested
        .as_ref()
        .filter(|status| status.visible || tray.minimized)
        .map(|status| TrayStatus {
            visible: true,
            ..status.clone()
        });
    let Some(wanted) = wanted else {
        if tray.icon.take().is_some() {
            drop(app.remove_tray_by_id(TRAY_ID));
        }
        return Ok(());
    };
    match tray.icon.as_mut() {
        Some((_, shown)) if *shown == wanted => {}
        Some((icon, shown)) => {
            update(app, icon, shown, &wanted)?;
            *shown = wanted;
        }
        None => tray.icon = Some((create(app, &wanted)?, wanted)),
    }
    Ok(())
}

#[tauri::command]
pub fn set_tray_status(app: AppHandle, status: TrayStatus) -> Result<(), CommandError> {
    let Some(slot) = app.try_state::<TraySlot>() else {
        return Ok(());
    };
    let mut tray = slot
        .0
        .lock()
        .map_err(|_| CommandError::from("Tray state is unavailable"))?;
    let started_hidden = tray.awaiting_first_icon();
    tray.requested = Some(status);
    let applied = apply(&app, &mut tray).map_err(|error| CommandError::from(error.to_string()));
    if started_hidden {
        if tray.icon.is_some() {
            let _ = app.emit("tray://hidden", ());
        } else {
            drop(tray);
            show_main_window(&app);
        }
    }
    applied
}

#[tauri::command]
pub fn quit_app(app: AppHandle, force: Option<bool>) {
    if force.unwrap_or(false) {
        app.exit(0);
    } else {
        request_exit(&app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tray_icon_is_a_decodable_image() {
        for glyph in [TrayGlyph::Light, TrayGlyph::Dark] {
            for state in [TrayState::Normal, TrayState::Warning, TrayState::Offline] {
                let image = Image::from_bytes(icon_bytes(glyph, state)).unwrap();
                assert!(image.width() > 0 && image.height() > 0);
            }
        }
    }

    #[test]
    fn menu_labels_keep_literal_ampersands() {
        assert_eq!(label("Fans & lighting"), "Fans && lighting");
    }
}
