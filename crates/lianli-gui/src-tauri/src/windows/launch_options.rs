//! Whether the app opens when the user signs in to Windows, and whether it
//! opens hidden in the notification area. Both are per-user registry settings.

use crate::command_error::CommandError;
use crate::desktop_appearance::{read_dword, wide};
use lianli_shared::ui_message::UiMessage;
use serde::{Deserialize, Serialize};
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ,
    RRF_RT_ANY, RRF_RT_REG_BINARY,
};

const ENTRY: &str = "Lian Li DM";
const START_MINIMIZED: &str = "StartMinimized";

struct Keys<'a> {
    run: &'a str,
    approved: &'a str,
    settings: &'a str,
}

const USER: Keys<'static> = Keys {
    run: r"Software\Microsoft\Windows\CurrentVersion\Run",
    approved: r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
    settings: r"Software\Lian Li DM",
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchOptions {
    run_at_startup: bool,
    start_minimized: bool,
}

fn has_value(key: &str, value: &str) -> bool {
    let (key, value) = (wide(key), wide(value));
    // No buffer is passed, so the call only reports whether the value exists.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_ANY,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    status == ERROR_SUCCESS
}

/// Task Manager and Settings turn a startup app off by storing a record whose
/// first byte is odd, and leave the app's own entry in place.
fn approval_disables(first_byte: u8) -> bool {
    first_byte & 1 == 1
}

fn turned_off_in_windows(key: &str) -> bool {
    let (key, value) = (wide(key), wide(ENTRY));
    let mut record = [0u8; 32];
    let mut size = record.len() as u32;
    // `size` holds the length of `record`, which bounds what is written to it.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            record.as_mut_ptr().cast(),
            &mut size,
        )
    };
    status == ERROR_SUCCESS && size > 0 && approval_disables(record[0])
}

fn set_value(key: &str, value: &str, kind: u32, data: &[u8]) -> Result<(), u32> {
    let (key, value) = (wide(key), wide(value));
    // The data pointer and its length describe the same slice.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            kind,
            data.as_ptr().cast(),
            data.len() as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

fn delete_value(key: &str, value: &str) -> Result<(), u32> {
    let (key, value) = (wide(key), wide(value));
    // Both strings are NUL-terminated and outlive the call.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        failure => Err(failure),
    }
}

fn run_command(program: &Path) -> String {
    format!("\"{}\"", program.display())
}

fn read(keys: &Keys) -> LaunchOptions {
    LaunchOptions {
        run_at_startup: has_value(keys.run, ENTRY) && !turned_off_in_windows(keys.approved),
        start_minimized: read_dword(keys.settings, START_MINIMIZED).is_some_and(|on| on != 0),
    }
}

fn write(keys: &Keys, options: LaunchOptions, program: &Path) -> Result<(), u32> {
    if options.run_at_startup {
        let command: Vec<u8> = wide(&run_command(program))
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        set_value(keys.run, ENTRY, REG_SZ, &command)?;
    } else {
        delete_value(keys.run, ENTRY)?;
    }
    // A record left by Windows would keep a newly written entry turned off.
    delete_value(keys.approved, ENTRY)?;
    set_value(
        keys.settings,
        START_MINIMIZED,
        REG_DWORD,
        &u32::from(options.start_minimized).to_le_bytes(),
    )
}

pub fn start_minimized() -> bool {
    read(&USER).start_minimized
}

/// `None` on platforms where the desktop starts the app, so the settings are not offered.
#[tauri::command]
pub fn launch_options() -> Option<LaunchOptions> {
    Some(read(&USER))
}

#[tauri::command]
pub fn set_launch_options(options: LaunchOptions) -> Result<LaunchOptions, CommandError> {
    std::env::current_exe()
        .and_then(|program| {
            write(&USER, options, &program)
                .map_err(|code| std::io::Error::from_raw_os_error(code as i32))
        })
        .map_err(|error| {
            CommandError::ui(
                format!("Cannot save the startup settings: {error}"),
                UiMessage::new("gui.launch.saveFailed").param("error", error),
            )
        })?;
    Ok(read(&USER))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyW, RegDeleteTreeW, REG_BINARY, RRF_RT_REG_SZ,
    };

    const PROGRAM: &str = r"C:\Program Files\Lian Li DM\lianli-gui.exe";

    /// Registry keys of this test alone, removed again when it ends.
    struct Scratch {
        root: String,
        run: String,
        approved: String,
        settings: String,
    }

    impl Scratch {
        fn new(test: &str) -> Self {
            let root = format!(r"Software\Lian Li DM test {} {test}", std::process::id());
            Self {
                run: format!(r"{root}\Run"),
                approved: format!(r"{root}\Approved"),
                settings: format!(r"{root}\Settings"),
                root,
            }
        }

        fn keys(&self) -> Keys<'_> {
            Keys {
                run: &self.run,
                approved: &self.approved,
                settings: &self.settings,
            }
        }

        fn save(&self, run_at_startup: bool, start_minimized: bool) {
            let options = LaunchOptions {
                run_at_startup,
                start_minimized,
            };
            write(&self.keys(), options, Path::new(PROGRAM)).unwrap();
        }

        fn read(&self) -> (bool, bool) {
            let options = read(&self.keys());
            (options.run_at_startup, options.start_minimized)
        }

        fn stored_command(&self) -> Option<String> {
            let (key, value) = (wide(&self.run), wide(ENTRY));
            let mut text = [0u16; 260];
            let mut size = std::mem::size_of_val(&text) as u32;
            let status = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    text.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            let length = text.iter().position(|unit| *unit == 0)?;
            (status == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..length]))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let root = wide(&self.root);
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, root.as_ptr());
                RegDeleteKeyW(HKEY_CURRENT_USER, root.as_ptr());
            }
        }
    }

    #[test]
    fn nothing_saved_reads_as_both_settings_off() {
        assert_eq!(Scratch::new("fresh").read(), (false, false));
    }

    #[test]
    fn running_at_startup_stores_the_quoted_program_and_turning_it_off_removes_it() {
        let scratch = Scratch::new("run");
        scratch.save(true, false);
        assert_eq!(scratch.read(), (true, false));
        assert_eq!(scratch.stored_command(), Some(format!("\"{PROGRAM}\"")));

        scratch.save(false, false);
        assert_eq!(scratch.read(), (false, false));
        assert_eq!(scratch.stored_command(), None);
    }

    #[test]
    fn an_entry_turned_off_in_windows_reads_as_off_until_it_is_saved_on_again() {
        let scratch = Scratch::new("approved");
        scratch.save(true, false);
        let turned_off = [3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        set_value(&scratch.approved, ENTRY, REG_BINARY, &turned_off).unwrap();
        assert_eq!(scratch.read(), (false, false));

        scratch.save(true, false);
        assert_eq!(scratch.read(), (true, false));
    }

    #[test]
    fn windows_marks_a_startup_app_as_off_with_an_odd_first_byte() {
        assert!(!approval_disables(2));
        assert!(approval_disables(3));
        assert!(!approval_disables(6));
        assert!(approval_disables(7));
    }

    #[test]
    fn starting_minimized_is_saved_apart_from_running_at_startup() {
        let scratch = Scratch::new("minimized");
        scratch.save(false, true);
        assert_eq!(scratch.read(), (false, true));
        assert_eq!(scratch.stored_command(), None);

        scratch.save(true, false);
        assert_eq!(scratch.read(), (true, false));
    }
}
