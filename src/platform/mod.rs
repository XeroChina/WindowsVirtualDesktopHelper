pub mod desktop;
pub mod events;
pub mod input;
mod profiles;
pub mod recovery;
pub mod registry;
use std::path::{Path, PathBuf};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn data_dir_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let appdata = std::env::var_os("APPDATA");
    data_dir_path_for(registry::packaged(), exe.as_deref(), appdata.as_deref())
}
fn data_dir_path_for(
    packaged: bool,
    exe: Option<&Path>,
    appdata: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if packaged {
        Some(PathBuf::from(appdata?).join("WindowsVirtualDesktopHelper"))
    } else {
        Some(exe.and_then(Path::parent)?.join("Data"))
    }
}
pub fn data_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().ok();
    let appdata = std::env::var_os("APPDATA");
    data_dir_for(registry::packaged(), exe.as_deref(), appdata.as_deref())
}
fn data_dir_for(
    packaged: bool,
    exe: Option<&Path>,
    appdata: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    data_dir_path_for(packaged, exe, appdata).ok_or_else(|| {
        crate::i18n::text(if packaged {
            "appdata-is-unavailable"
        } else {
            "invalid-settings-path"
        })
        .into()
    })
}
pub fn report(s: &str) {
    eprintln!("{s}");
    log(s);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide(s).as_ptr(),
            wide("Windows Virtual Desktop Helper").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
pub fn log(s: &str) {
    use std::io::Write;
    if cfg!(test) {
        return;
    }
    if let Some(dir) = data_dir_path() {
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("app.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
            let _ = std::fs::rename(&path, dir.join("app.previous.log"));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{} [{}] {s}", timestamp(), process_role());
        }
    }
}
/// Local time as `2026-11-18 14:05:09.123`, readable without converting FILETIME intervals.
fn timestamp() -> String {
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format_time(&t)
}
fn format_time(t: &SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}
/// Settings runs in its own process and logs to the same file.
fn process_role() -> &'static str {
    if std::env::args().any(|a| a == "--settings-ui") {
        "settings"
    } else {
        "app"
    }
}
pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_timestamps_are_readable_local_time() {
        let t = SYSTEMTIME {
            wYear: 2026,
            wMonth: 11,
            wDayOfWeek: 3,
            wDay: 8,
            wHour: 9,
            wMinute: 5,
            wSecond: 7,
            wMilliseconds: 42,
        };
        assert_eq!(format_time(&t), "2026-11-08 09:05:07.042");
    }
    #[test]
    fn portable_data_dir_uses_data_subfolder_next_to_executable() {
        let exe = Path::new(r"D:\Portable\WVDH\WindowsVirtualDesktopHelper.exe");
        let appdata = std::ffi::OsStr::new(r"C:\Users\Test\AppData\Roaming");
        assert_eq!(
            data_dir_path_for(false, Some(exe), None),
            Some(PathBuf::from(r"D:\Portable\WVDH\Data"))
        );
        assert_eq!(data_dir_path_for(false, None, Some(appdata)), None);
        assert_eq!(
            data_dir_path_for(true, Some(exe), Some(appdata)),
            Some(PathBuf::from(
                r"C:\Users\Test\AppData\Roaming\WindowsVirtualDesktopHelper"
            ))
        );
        assert_eq!(data_dir_path_for(true, Some(exe), None), None);
        assert_eq!(
            data_dir_for(false, Some(exe), Some(appdata)).unwrap(),
            PathBuf::from(r"D:\Portable\WVDH\Data")
        );
        assert_eq!(
            data_dir_for(false, Some(exe), None).unwrap(),
            PathBuf::from(r"D:\Portable\WVDH\Data")
        );
        assert!(data_dir_for(false, None, Some(appdata)).is_err());
        assert_eq!(
            data_dir_for(true, Some(exe), Some(appdata)).unwrap(),
            PathBuf::from(r"C:\Users\Test\AppData\Roaming\WindowsVirtualDesktopHelper")
        );
        assert!(data_dir_for(true, Some(exe), None).is_err());
    }
}
