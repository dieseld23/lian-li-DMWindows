//! Light or dark mode and the accent colour, read from the per-user Windows
//! personalisation settings and re-read whenever they change.

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
    KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, RRF_RT_REG_DWORD,
};

pub const CHANGED_EVENT: &str = "desktop-appearance-changed";

const PERSONALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const DWM_KEY: &str = r"Software\Microsoft\Windows\DWM";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct DesktopAppearance {
    accent: Option<String>,
    color_scheme: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "key", content = "value", rename_all = "snake_case")]
pub enum AppearanceChange {
    Accent(Option<String>),
    ColorScheme(Option<&'static str>),
}

#[tauri::command]
pub async fn desktop_appearance() -> DesktopAppearance {
    tauri::async_runtime::spawn_blocking(read)
        .await
        .unwrap_or_default()
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub(crate) fn read_dword(key: &str, value: &str) -> Option<u32> {
    let (key, value) = (wide(key), wide(value));
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // The flags restrict the read to a DWORD, which fits `data` exactly.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            std::ptr::from_mut(&mut data).cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS).then_some(data)
}

fn color_scheme() -> Option<&'static str> {
    read_dword(PERSONALIZE_KEY, "AppsUseLightTheme").map(|light| match light {
        0 => "dark",
        _ => "light",
    })
}

/// The desktop window manager stores the accent as `0xAABBGGRR`.
fn accent_from(stored: u32) -> String {
    let [red, green, blue, _alpha] = stored.to_le_bytes();
    format!("#{red:02x}{green:02x}{blue:02x}")
}

fn accent() -> Option<String> {
    read_dword(DWM_KEY, "AccentColor").map(accent_from)
}

fn read() -> DesktopAppearance {
    DesktopAppearance {
        accent: accent(),
        color_scheme: color_scheme(),
    }
}

/// Blocks until something under `key` changes. Returns `false` when the key
/// cannot be watched.
fn wait_for_change(key: &str) -> bool {
    let name = wide(key);
    let mut handle: HKEY = std::ptr::null_mut();
    // The key handle is closed before returning.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, KEY_NOTIFY, &mut handle)
            != ERROR_SUCCESS
        {
            return false;
        }
        let status = RegNotifyChangeKeyValue(
            handle,
            0,
            REG_NOTIFY_CHANGE_LAST_SET,
            std::ptr::null_mut(),
            0,
        );
        RegCloseKey(handle);
        status == ERROR_SUCCESS
    }
}

fn watch_key<T: PartialEq + Clone + Send + 'static>(
    app: AppHandle,
    key: &'static str,
    read: fn() -> T,
    change: fn(T) -> AppearanceChange,
) {
    // Detached: the thread sleeps in the registry notification until the
    // setting changes and lives as long as the app.
    let spawned = std::thread::Builder::new()
        .name("appearance-watch".into())
        .spawn(move || {
            let mut shown = read();
            while wait_for_change(key) {
                let current = read();
                if current == shown {
                    continue;
                }
                if let Err(error) = app.emit(CHANGED_EVENT, change(current.clone())) {
                    tracing::debug!("Cannot forward desktop appearance change: {error}");
                }
                shown = current;
            }
        });
    if let Err(error) = spawned {
        tracing::debug!("Desktop appearance changes unavailable: {error}");
    }
}

pub fn watch(app: AppHandle) {
    watch_key(
        app.clone(),
        PERSONALIZE_KEY,
        color_scheme,
        AppearanceChange::ColorScheme,
    );
    watch_key(app, DWM_KEY, accent, AppearanceChange::Accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_accent_is_reordered_into_a_css_colour() {
        assert_eq!(accent_from(0xff_d4_78_00), "#0078d4");
        assert_eq!(accent_from(0x00_01_02_03), "#030201");
    }

    #[test]
    fn this_desktop_reports_a_scheme_and_an_accent() {
        let appearance = read();
        assert!(matches!(appearance.color_scheme, Some("dark" | "light")));
        let accent = appearance.accent.expect("accent colour");
        assert!(accent.len() == 7 && accent.starts_with('#'));
    }
}
