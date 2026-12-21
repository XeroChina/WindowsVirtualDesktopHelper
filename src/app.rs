use crate::{
    hotkeys::{self, Action, Hotkeys},
    platform::{
        self,
        desktop::{Desktop, DesktopManager, History, Snapshot},
        recovery::{DesktopConnection, RetryTimer},
        wide,
    },
    settings::Settings,
    ui,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicIsize, Ordering},
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::{
    Foundation::*,
    System::{Com::*, LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{Accessibility::*, HiDpi::*, WindowsAndMessaging::*},
};
thread_local! { static PENDING: RefCell<Vec<(u32,usize,isize)>> = const { RefCell::new(Vec::new()) }; }
static HOST: AtomicIsize = AtomicIsize::new(0);
const FOCUS: u32 = 0x8002;
const CONNECTION_RETRY: usize = 7;
const TRAY_RETRY: usize = 8;
const HOVER_TIMER: usize = 9;
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}
struct Hook(HWINEVENTHOOK);
impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            UnhookWinEvent(self.0);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundaryStep {
    Switch(usize),
    CreateAndSwitch,
    None,
}
fn boundary_step(current: usize, total: usize, forward: bool, mode: &str) -> BoundaryStep {
    if total == 0 {
        return BoundaryStep::None;
    }
    if forward {
        if current + 1 < total {
            BoundaryStep::Switch(current + 1)
        } else if mode == "wrap" && total > 1 {
            BoundaryStep::Switch(0)
        } else if mode == "create" {
            BoundaryStep::CreateAndSwitch
        } else {
            BoundaryStep::None
        }
    } else if current > 0 {
        BoundaryStep::Switch(current - 1)
    } else if mode == "wrap" && total > 1 {
        BoundaryStep::Switch(total - 1)
    } else {
        BoundaryStep::None
    }
}
enum ApplyError {
    ShortcutConflict(String),
    Other(String),
}
impl From<String> for ApplyError {
    fn from(value: String) -> Self {
        Self::Other(value)
    }
}
struct App {
    settings: Settings,
    connection: DesktopConnection,
    snapshot: Snapshot,
    history: History,
    hotkeys: Hotkeys,
    tray: ui::tray::Tray,
    status: ui::overlay::Overlays,
    overlay: ui::overlay::Overlays,
    settings_process: Option<ui::settings_process::SettingsProcess>,
    hwnd: HWND,
    taskbar: u32,
    focused: HashMap<u128, HWND>,
    tray_retry: RetryTimer,
    focus_hook: Option<Hook>,
    hover_timer_ms: u32,
    env_sig: (bool, u32, i32),
}
impl App {
    fn refresh(&mut self) -> Result<(), String> {
        let connected = self.connection.manager().is_some();
        let next = match self.connection.snapshot() {
            Ok(next) => next,
            Err(error) => {
                self.update_ui();
                return Err(error);
            }
        };
        // Recovery isn't a user desktop switch: don't steal focus or show a
        // switching notification just because Explorer recreated its desktops.
        let switched = connected && next.active().id != self.snapshot.active().id;
        let changed = !connected
            || switched
            || next.desktops != self.snapshot.desktops
            || next.current != self.snapshot.current;
        self.history.record(&next);
        self.focused
            .retain(|id, _| next.desktops.iter().any(|d| d.id == *id));
        self.snapshot = next;
        if changed {
            self.update_ui();
            if switched {
                if self.settings.bool("feature.showDesktopSwitchOverlay") {
                    self.overlay.show(
                        &self.settings,
                        &self.snapshot.active().name,
                        false,
                        Some(
                            self.settings
                                .int("feature.showDesktopSwitchOverlay.duration")
                                as u32,
                        ),
                    );
                }
                if self.settings.bool("feature.restorePreviousWindowFocus") {
                    if let Some(h) = self.focused.get(&self.snapshot.active().id) {
                        unsafe {
                            if IsWindow(*h) != 0
                                && self.connection.manager().is_some_and(|m| {
                                    m.window_desktop(*h).ok() == Some(self.snapshot.active().id)
                                })
                            {
                                SetForegroundWindow(*h);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn update_ui(&mut self) {
        let connected = self.connection.manager().is_some();
        if !connected || !self.settings.bool("feature.showDesktopSwitchOverlay") {
            self.overlay.clear();
        }
        self.update_tray();
        if connected && self.settings.bool("feature.showDesktopStatusOverlay") {
            self.status.show_status(
                &self.settings,
                self.snapshot.current,
                self.snapshot.desktops.len(),
                &self.snapshot.active().name,
                None,
            );
        } else {
            self.status.clear();
        }
        self.sync_hover_timer();
        let m = ui::tray::metrics();
        self.env_sig = (m.dark, m.dpi, m.size);
    }
    fn sync_hover_timer(&mut self) {
        unsafe {
            if self.status.needs_hover_timer() {
                if self.hover_timer_ms == 0 {
                    self.hover_timer_ms = 50;
                    SetTimer(self.hwnd, HOVER_TIMER, self.hover_timer_ms, None);
                }
            } else if self.hover_timer_ms != 0 {
                KillTimer(self.hwnd, HOVER_TIMER);
                self.hover_timer_ms = 0;
            }
        }
    }
    fn sync_focus_hook(&mut self) {
        let want = self.settings.bool("feature.restorePreviousWindowFocus");
        if want && self.focus_hook.is_none() {
            unsafe {
                let handle = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    std::ptr::null_mut(),
                    Some(foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if !handle.is_null() {
                    self.focus_hook = Some(Hook(handle));
                }
            }
        } else if !want {
            self.focus_hook = None;
            self.focused.clear();
        }
    }
    fn update_tray(&mut self) {
        if self.tray.update(
            &self.settings,
            &self.snapshot,
            self.connection.manager().is_some(),
        ) {
            self.tray_retry.reset();
        } else {
            self.tray_retry.failed();
        }
    }
    fn reconnect(&mut self) {
        self.connection.restart();
        self.tray_retry.reset();
        self.tray.invalidate();
        // Restore Settings/Retry/Exit access before making any COM calls.
        self.update_ui();
        let _ = self.refresh();
    }
    fn create_and_switch_desktop(&mut self) -> Result<usize, String> {
        let new_id = self
            .connection
            .manager()
            .ok_or_else(|| crate::i18n::text("desktop-connection-is-unavailable").to_string())
            .and_then(DesktopManager::create_desktop)?;
        self.refresh()?;
        let idx = self
            .snapshot
            .desktops
            .iter()
            .position(|d| d.id == new_id)
            .or_else(|| self.snapshot.desktops.len().checked_sub(1))
            .ok_or_else(|| crate::i18n::text("invalid-virtual-desktop-count").to_string())?;
        if let Some(m) = self.connection.manager() {
            m.switch(idx)?;
        }
        let _ = self.refresh();
        Ok(idx)
    }
    fn show_brief_feedback(&mut self, text: &str) {
        if self.settings.bool("feature.showDesktopSwitchOverlay") {
            let duration = self
                .settings
                .int("feature.showDesktopSwitchOverlay.duration") as u32;
            self.overlay
                .show(&self.settings, text, false, Some(duration));
        }
    }
    fn show_pin_feedback(&mut self, pinned: bool) {
        let text = crate::i18n::text(if pinned {
            "pinned-to-all-desktops"
        } else {
            "unpinned-from-all-desktops"
        });
        self.show_brief_feedback(text);
    }
    fn execute(&mut self, action: Action) {
        if self.refresh().is_err() {
            return;
        }
        let i = self.snapshot.current;
        let total = self.snapshot.desktops.len();
        let boundary = self.settings.get("feature.desktopSwitchBoundary");
        if matches!(action, Action::PinWindow) {
            let Some(target_hwnd) = (unsafe { foreground_movable_window() }) else {
                return;
            };
            let result = self
                .connection
                .manager()
                .ok_or_else(|| crate::i18n::text("desktop-connection-is-unavailable").to_string())
                .and_then(|m| m.toggle_window_pin(target_hwnd));
            match result {
                Ok(pinned) => self.show_pin_feedback(pinned),
                Err(e) => platform::log(&e),
            }
            return;
        }
        if matches!(
            action,
            Action::MoveToDesktop(_) | Action::MoveWindowForward | Action::MoveWindowBackward
        ) {
            let Some(target_hwnd) = (unsafe { foreground_movable_window() }) else {
                return;
            };
            let follow = self
                .settings
                .bool("feature.useHotKeyToMoveWindowToDesktopNumber.follow");
            let step = match action {
                Action::MoveToDesktop(n) if n < total => BoundaryStep::Switch(n),
                Action::MoveWindowForward => boundary_step(i, total, true, boundary),
                Action::MoveWindowBackward => boundary_step(i, total, false, boundary),
                _ => BoundaryStep::None,
            };
            let result: Result<(), String> = match step {
                BoundaryStep::None => return,
                BoundaryStep::Switch(n) => self
                    .connection
                    .manager()
                    .ok_or_else(|| {
                        crate::i18n::text("desktop-connection-is-unavailable").to_string()
                    })
                    .and_then(|m| {
                        m.move_window_to_desktop(target_hwnd, n)?;
                        if follow {
                            m.switch(n)?;
                        }
                        Ok(())
                    }),
                BoundaryStep::CreateAndSwitch => (|| {
                    let new_id = self
                        .connection
                        .manager()
                        .ok_or_else(|| {
                            crate::i18n::text("desktop-connection-is-unavailable").to_string()
                        })
                        .and_then(DesktopManager::create_desktop)?;
                    self.refresh()?;
                    let idx = self
                        .snapshot
                        .desktops
                        .iter()
                        .position(|d| d.id == new_id)
                        .or_else(|| self.snapshot.desktops.len().checked_sub(1))
                        .ok_or_else(|| {
                            crate::i18n::text("invalid-virtual-desktop-count").to_string()
                        })?;
                    if let Some(m) = self.connection.manager() {
                        m.move_window_to_desktop(target_hwnd, idx)?;
                        if follow {
                            m.switch(idx)?;
                        }
                    }
                    Ok(())
                })(),
            };
            if let Err(e) = result {
                platform::log(&e);
            }
            let _ = self.refresh();
            return;
        }
        let step = match action {
            Action::Desktop(n) => BoundaryStep::Switch(n),
            Action::Forward => boundary_step(i, total, true, boundary),
            Action::Backward => boundary_step(i, total, false, boundary),
            Action::Previous => self
                .history
                .previous(&self.snapshot)
                .map_or(BoundaryStep::None, BoundaryStep::Switch),
            _ => BoundaryStep::None,
        };
        let n = match step {
            BoundaryStep::None => return,
            BoundaryStep::CreateAndSwitch => {
                if let Err(e) = self.create_and_switch_desktop() {
                    platform::log(&e);
                }
                return;
            }
            BoundaryStep::Switch(n) => n,
        };
        let result = self
            .connection
            .manager()
            .ok_or_else(|| crate::i18n::text("desktop-connection-is-unavailable").to_string())
            .and_then(|m| m.switch(n));
        if let Err(e) = result {
            self.connection.failed(&e);
            self.update_ui();
            let result = match action {
                Action::Forward if n == i + 1 => platform::input::chord(&[0x11, 0x5b], 0x27),
                Action::Backward if n + 1 == i => platform::input::chord(&[0x11, 0x5b], 0x25),
                _ => Err(e),
            };
            if let Err(e) = result {
                platform::log(&e);
            }
        } else {
            let _ = self.refresh();
        }
    }
    fn open_settings(&mut self) {
        self.open_settings_page(false);
    }
    fn open_settings_page(&mut self, about: bool) {
        if self
            .settings_process
            .as_mut()
            .is_some_and(|p| p.activate(about))
        {
            return;
        }
        match ui::settings_process::SettingsProcess::open(self.hwnd, &self.settings, about) {
            Ok(child) => self.settings_process = Some(child),
            Err(e) => platform::report(&e),
        }
    }
    fn register_hotkeys(&mut self) {
        match hotkeys::bindings(&self.settings) {
            Ok(bindings) => {
                let errors = self.hotkeys.replace(bindings);
                if !errors.is_empty() {
                    platform::report(&crate::i18n::format(
                        "shortcuts-in-use",
                        &[("shortcuts", (errors.join("\n")).to_string().into())],
                    ));
                }
            }
            Err(e) => platform::report(&e),
        }
    }
    fn apply(&mut self, s: Settings) -> Result<(), ApplyError> {
        s.validate()?;
        let bindings = hotkeys::bindings(&s)?;
        let old = self
            .hotkeys
            .registered
            .iter()
            .map(|(_, b)| b.clone())
            .collect::<Vec<_>>();
        let errors = self.hotkeys.replace(bindings);
        if !errors.is_empty() {
            self.hotkeys.replace(old);
            return Err(ApplyError::ShortcutConflict(crate::i18n::format(
                "shortcut-conflict",
                &[("shortcuts", errors.join(", ").into())],
            )));
        }
        let startup_changed = s.bool("general.startupWithWindows")
            != self.settings.bool("general.startupWithWindows");
        let result: Result<(), String> = (|| {
            if startup_changed {
                platform::registry::startup(s.bool("general.startupWithWindows"))?;
            }
            s.save()
        })();
        if let Err(e) = result {
            self.hotkeys.replace(old);
            if startup_changed {
                let _ =
                    platform::registry::startup(self.settings.bool("general.startupWithWindows"));
            }
            return Err(e.into());
        }
        crate::i18n::configure(s.get("general.language"));
        self.settings = s;
        self.sync_focus_hook();
        let _ = self.refresh();
        self.update_ui();
        Ok(())
    }
    unsafe fn menu(&mut self) {
        let menu = CreatePopupMenu();
        for (id, label) in [
            (1, crate::i18n::text("settings")),
            (2, crate::i18n::text("previous-desktop")),
            (3, crate::i18n::text("next-desktop")),
            (4, crate::i18n::text("most-recent-desktop")),
            (5, crate::i18n::text("retry-connection")),
            (6, crate::i18n::text("open-configuration-folder")),
            (7, crate::i18n::text("about")),
            (8, crate::i18n::text("donate")),
            (9, crate::i18n::text("exit")),
        ] {
            AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr());
        }
        let mut pt = std::mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(self.hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            self.hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        PostMessageW(self.hwnd, WM_NULL, 0, 0);
        match cmd {
            1 => self.open_settings(),
            2 => self.execute(Action::Backward),
            3 => self.execute(Action::Forward),
            4 => self.execute(Action::Previous),
            5 => self.reconnect(),
            6 => {
                if let Some(p) = self.settings.path.parent() {
                    let _ = std::fs::create_dir_all(p);
                    ui::open_url(self.hwnd, &p.to_string_lossy());
                }
            }
            7 => self.open_settings_page(true),
            8 => ui::open_url(
                self.hwnd,
                "https://www.paypal.com/donate/?hosted_button_id=BG5FYMAHFG9V6",
            ),
            9 => {
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
    unsafe fn status_menu(&mut self) {
        // Capture the user's active window before focusing the host for TrackPopupMenu.
        let active_win = foreground_movable_window();
        let _ = self.refresh();
        let menu = CreatePopupMenu();
        for (i, d) in self.snapshot.desktops.iter().enumerate() {
            let flags = MF_STRING
                | if i == self.snapshot.current {
                    MF_CHECKED
                } else {
                    0
                };
            AppendMenuW(menu, flags, 100 + i, wide(&d.name).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        let can_rename = self
            .connection
            .manager()
            .is_some_and(DesktopManager::can_rename);
        let can_remove = self.snapshot.desktops.len() > 1;
        let can_pin = active_win.is_some()
            && self
                .connection
                .manager()
                .is_some_and(DesktopManager::can_pin);
        let is_pinned = active_win
            .and_then(|h| self.connection.manager()?.is_window_pinned(h).ok())
            .unwrap_or(false);
        AppendMenuW(
            menu,
            MF_STRING,
            1,
            wide(crate::i18n::text("new-desktop")).as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING | if can_rename { 0 } else { MF_GRAYED },
            2,
            wide(crate::i18n::text("rename-desktop")).as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING | if can_remove { 0 } else { MF_GRAYED },
            3,
            wide(crate::i18n::text("delete-desktop")).as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING
                | if !can_pin {
                    MF_GRAYED
                } else if is_pinned {
                    MF_CHECKED
                } else {
                    0
                },
            5,
            wide(crate::i18n::text("pin-window-to-all-desktops")).as_ptr(),
        );
        let connected = self.connection.manager().is_some();
        let can_restore = connected && crate::backup::default_path_exists();
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(
            menu,
            MF_STRING | if connected { 0 } else { MF_GRAYED },
            6,
            wide(crate::i18n::text("backup-desktops")).as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING | if can_restore { 0 } else { MF_GRAYED },
            7,
            wide(crate::i18n::text("restore-desktops")).as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(
            menu,
            MF_STRING,
            4,
            wide(crate::i18n::text("settings")).as_ptr(),
        );
        let mut pt = std::mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(self.hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            self.hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(menu);
        PostMessageW(self.hwnd, WM_NULL, 0, 0);
        match cmd {
            n if n >= 100 => self.execute(Action::Desktop(n - 100)),
            1 => {
                if let Err(e) = self.create_and_switch_desktop() {
                    platform::report(&e);
                }
            }
            5 => {
                if let Some(hwnd) = active_win {
                    let result = self
                        .connection
                        .manager()
                        .ok_or_else(|| {
                            crate::i18n::text("desktop-connection-is-unavailable").to_string()
                        })
                        .and_then(|m| m.toggle_window_pin(hwnd));
                    match result {
                        Ok(pinned) => self.show_pin_feedback(pinned),
                        Err(e) => platform::log(&e),
                    }
                }
            }
            2 => {
                let current_idx = self.snapshot.current;
                let current_name = self.snapshot.active().name.clone();
                if let Some(name) =
                    ui::rename_dialog::prompt(&current_name, ui::dark(&self.settings))
                {
                    let result = self
                        .connection
                        .manager()
                        .ok_or_else(|| {
                            crate::i18n::text("desktop-connection-is-unavailable").to_string()
                        })
                        .and_then(|m| m.rename_desktop(current_idx, &name));
                    match result {
                        Ok(()) => {
                            let _ = self.refresh();
                        }
                        Err(e) => platform::report(&e),
                    }
                }
            }
            3 => {
                let current_idx = self.snapshot.current;
                let result = self
                    .connection
                    .manager()
                    .ok_or_else(|| {
                        crate::i18n::text("desktop-connection-is-unavailable").to_string()
                    })
                    .and_then(|m| m.remove_desktop(current_idx));
                match result {
                    Ok(()) => {
                        let _ = self.refresh();
                    }
                    Err(e) => platform::report(&e),
                }
            }
            6 => {
                let result = (|| {
                    let path = crate::backup::default_path()?;
                    let manager = self.connection.manager().ok_or_else(|| {
                        crate::i18n::text("desktop-connection-is-unavailable").to_string()
                    })?;
                    let backup = crate::backup::backup_to(manager, &path)?;
                    platform::log(&format!(
                        "Backed up {} desktops to {}",
                        backup.desktops.len(),
                        path.display()
                    ));
                    Ok::<_, String>(backup.desktops.len())
                })();
                match result {
                    Ok(count) => {
                        let msg =
                            crate::i18n::format("desktops-backed-up", &[("count", count.into())]);
                        self.show_brief_feedback(&msg);
                    }
                    Err(e) => platform::report(&e),
                }
            }
            7 => {
                let result = (|| {
                    let path = crate::backup::default_path()?;
                    let backup = crate::backup::load_from_file(&path)?;
                    let manager = self.connection.manager().ok_or_else(|| {
                        crate::i18n::text("desktop-connection-is-unavailable").to_string()
                    })?;
                    let summary = crate::backup::restore(manager, &backup, false)?;
                    platform::log(&format!(
                        "Restored {} desktops from {} (created={}, wp_ok={}, wp_skip={})",
                        summary.total,
                        path.display(),
                        summary.created,
                        summary.wallpaper_applied,
                        summary.wallpaper_skipped
                    ));
                    Ok::<_, String>(summary.total)
                })();
                match result {
                    Ok(count) => {
                        let _ = self.refresh();
                        let msg =
                            crate::i18n::format("desktops-restored", &[("count", count.into())]);
                        self.show_brief_feedback(&msg);
                    }
                    Err(e) => platform::report(&e),
                }
            }
            4 => self.open_settings(),
            _ => {}
        }
    }
    unsafe fn status_move_menu(&mut self) {
        // Capture the user's active window before focusing the host for TrackPopupMenu.
        let active_win = foreground_movable_window();
        let _ = self.refresh();
        let win_desktop_idx = active_win
            .and_then(|h| self.connection.manager()?.window_desktop(h).ok())
            .and_then(|id| self.snapshot.desktops.iter().position(|d| d.id == id));
        let menu = CreatePopupMenu();
        let header = match active_win {
            Some(h) => {
                let title = window_title(h);
                if title.is_empty() {
                    crate::i18n::text("send-window-to-desktop").to_string()
                } else {
                    crate::i18n::format("send-named-window-to-desktop", &[("title", title.into())])
                }
            }
            None => crate::i18n::text("no-active-window-to-move").to_string(),
        };
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&header).as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        for (i, d) in self.snapshot.desktops.iter().enumerate() {
            let flags = MF_STRING
                | if active_win.is_none() {
                    MF_GRAYED
                } else if win_desktop_idx == Some(i) {
                    MF_CHECKED | MF_GRAYED
                } else {
                    0
                };
            let label = format!("{}. {}", i + 1, d.name);
            AppendMenuW(menu, flags, 100 + i, wide(&label).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        let can_create = active_win.is_some() && self.connection.manager().is_some();
        AppendMenuW(
            menu,
            MF_STRING | if can_create { 0 } else { MF_GRAYED },
            1,
            wide(crate::i18n::text("send-to-new-desktop")).as_ptr(),
        );
        let mut pt = std::mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(self.hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTBUTTON,
            pt.x,
            pt.y,
            0,
            self.hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(menu);
        PostMessageW(self.hwnd, WM_NULL, 0, 0);
        let Some(target_hwnd) = active_win else {
            return;
        };
        if cmd == 0 {
            SetForegroundWindow(target_hwnd);
            return;
        }
        let follow = self
            .settings
            .bool("feature.useHotKeyToMoveWindowToDesktopNumber.follow");
        match cmd {
            n if n >= 100 => {
                let idx = n - 100;
                let result = self
                    .connection
                    .manager()
                    .ok_or_else(|| {
                        crate::i18n::text("desktop-connection-is-unavailable").to_string()
                    })
                    .and_then(|m| {
                        m.move_window_to_desktop(target_hwnd, idx)?;
                        if follow {
                            m.switch(idx)?;
                        }
                        Ok(())
                    });
                if let Err(e) = result {
                    platform::log(&e);
                }
                let _ = self.refresh();
            }
            1 => {
                let result: Result<(), String> = (|| {
                    let new_id = self
                        .connection
                        .manager()
                        .ok_or_else(|| {
                            crate::i18n::text("desktop-connection-is-unavailable").to_string()
                        })
                        .and_then(DesktopManager::create_desktop)?;
                    self.refresh()?;
                    let idx = self
                        .snapshot
                        .desktops
                        .iter()
                        .position(|d| d.id == new_id)
                        .or_else(|| self.snapshot.desktops.len().checked_sub(1))
                        .ok_or_else(|| {
                            crate::i18n::text("invalid-virtual-desktop-count").to_string()
                        })?;
                    if let Some(m) = self.connection.manager() {
                        m.move_window_to_desktop(target_hwnd, idx)?;
                        if follow {
                            m.switch(idx)?;
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = result {
                    platform::report(&e);
                }
                let _ = self.refresh();
            }
            _ => {}
        }
    }
}
unsafe fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len <= 0 {
        return String::new();
    }
    let raw = String::from_utf16_lossy(&buf[..len as usize]);
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let clipped: String = chars.by_ref().take(36).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}
unsafe fn foreground_movable_window() -> Option<HWND> {
    let hwnd = GetForegroundWindow();
    if hwnd.is_null() || IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
        return None;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == GetCurrentProcessId() {
        return None;
    }
    let mut buf = [0u16; 128];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len > 0 {
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if matches!(
            name.as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
        ) {
            return None;
        }
    }
    Some(hwnd)
}
pub fn run() -> Result<(), String> {
    let settings = Settings::load()?;
    unsafe {
        // Read-only diagnostics are useful to packaging/compatibility checks, without
        // changing startup registration or opening application windows.
        let diagnostics = settings.bool("diagnostics");
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if hr < 0 {
            return Err(crate::i18n::format(
                "com-init-error",
                &[("code", format!("{hr:X}").into())],
            ));
        }
        let _apartment = Apartment;
        if diagnostics {
            let manager = DesktopManager::connect()?;
            let snapshot = manager.snapshot()?;
            let text = format!(
                "{}\nCurrent: {}\nDesktops: {}\n",
                manager.profile(),
                snapshot.current + 1,
                snapshot.desktops.len()
            );
            println!("{text}");
            if !settings.get("diagnostics.output").is_empty() {
                std::fs::write(settings.get("diagnostics.output"), text)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        let mutex = platform::Handle(CreateMutexW(
            std::ptr::null(),
            0,
            wide("Local\\WindowsVirtualDesktopHelper.Rust").as_ptr(),
        ));
        if mutex.0.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if settings.bool("debug.singleInstance") && GetLastError() == ERROR_ALREADY_EXISTS {
            return Err(
                crate::i18n::text("windows-virtual-desktop-helper-is-already-running").into(),
            );
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide("WVDH.Host");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        // Hidden top-level window receives Explorer's broadcast TaskbarCreated.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            wide("Windows Virtual Desktop Helper").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        if taskbar == 0 {
            let error = std::io::Error::last_os_error().to_string();
            DestroyWindow(hwnd);
            return Err(error);
        }
        let app = Box::new(RefCell::new(App {
            settings,
            connection: DesktopConnection::new(hwnd, CONNECTION_RETRY, "Desktop connection"),
            // Used only for cached icon selection before the first connection.
            // Disconnected icons show '?' and never use this for desktop actions.
            snapshot: Snapshot {
                desktops: vec![Desktop {
                    id: 0,
                    name: crate::i18n::text("desktop").into(),
                }],
                current: 0,
            },
            history: History::default(),
            hotkeys: Hotkeys::new(hwnd),
            tray: ui::tray::Tray::new(hwnd),
            status: ui::overlay::Overlays::with_host(hwnd),
            overlay: ui::overlay::Overlays::new(),
            settings_process: None,
            hwnd,
            taskbar,
            focused: HashMap::new(),
            tray_retry: RetryTimer::new(hwnd, TRAY_RETRY),
            focus_hook: None,
            hover_timer_ms: 0,
            env_sig: {
                let m = ui::tray::metrics();
                (m.dark, m.dpi, m.size)
            },
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*app as *const RefCell<App>) as _);
        HOST.store(hwnd as isize, Ordering::Release);
        let mut app_ref = app.borrow_mut();
        let app_state = &mut *app_ref;

        app_state.register_hotkeys();
        app_state.sync_focus_hook();
        // Refresh connects and updates the tray/overlays once without flashing '?'.
        let _ = app_state.refresh();
        if app_state.settings.bool("feature.showSplashScreen")
            && app_state.settings.bool("feature.showDesktopSwitchOverlay")
            && app_state.connection.manager().is_some()
        {
            app_state.overlay.show(
                &app_state.settings,
                app_state.settings.get("feature.showSplashScreen.text"),
                false,
                Some(app_state.settings.int("feature.showSplashScreen.duration") as u32),
            );
        }
        if app_state.settings.bool("settings") {
            app_state.open_settings();
        }
        if let Some(message) = app_state.settings.arguments.get("notify") {
            if app_state
                .tray
                .notify(crate::i18n::text("virtual-desktop-helper-updated"), message)
            {
                platform::log("Completion notification sent to Windows");
            } else {
                platform::log("Could not send completion notification");
            }
        }
        drop(app_ref);
        let mut message: MSG = std::mem::zeroed();
        loop {
            let ret = GetMessageW(&mut message, std::ptr::null_mut(), 0, 0);
            if ret <= 0 {
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        HOST.store(0, Ordering::Release);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(app);
        DestroyWindow(hwnd);
        Ok(())
    }
}
unsafe extern "system" fn foreground(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let host = HOST.load(Ordering::Acquire);
    if host != 0 {
        PostMessageW(host as HWND, FOCUS, hwnd as usize, 0);
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<App>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let Ok(mut app_ref) = (*ptr).try_borrow_mut() else {
        // Modal dialogs pump messages. Defer owned commands until the outer
        // dispatch releases its borrow; never alias mutable application state.
        if matches!(
            msg,
            0x8001
                ..=0x8004
                    | ui::overlay::STATUS_MENU
                    | ui::overlay::STATUS_WHEEL
                    | ui::overlay::STATUS_PREV
                    | ui::overlay::STATUS_NEXT
                    | ui::overlay::STATUS_MOVE_MENU
                    | WM_HOTKEY
                    | WM_SETTINGCHANGE
                    | WM_THEMECHANGED
                    | WM_DISPLAYCHANGE
        ) || msg >= 0xc000
            || (msg == WM_TIMER && matches!(w, CONNECTION_RETRY | TRAY_RETRY))
        {
            PENDING.with(|p| {
                let mut pending = p.borrow_mut();
                if !pending.contains(&(msg, w, l)) {
                    pending.push((msg, w, l));
                }
            });
            return 0;
        }
        return DefWindowProcW(hwnd, msg, w, l);
    };
    let result = dispatch(&mut app_ref, hwnd, msg, w, l);
    drop(app_ref);
    let pending = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    for (msg, w, l) in pending {
        PostMessageW(hwnd, msg, w, l);
    }
    result
}
unsafe fn dispatch(app: &mut App, hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    if msg == app.taskbar {
        app.reconnect();
        return 0;
    }
    match msg {
        platform::events::DESKTOP_CHANGED => {
            if w != 0 {
                app.reconnect();
                return 0;
            }
            let _ = app.refresh();
            0
        }
        FOCUS => {
            if app.settings.bool("feature.restorePreviousWindowFocus") {
                let h = w as HWND;
                if IsWindow(h) != 0
                    && IsWindowVisible(h) != 0
                    && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW) == 0
                {
                    let mut name = [0u16; 128];
                    let len = GetClassNameW(h, name.as_mut_ptr(), name.len() as i32);
                    let name = if len > 0 {
                        String::from_utf16_lossy(&name[..len as usize])
                    } else {
                        String::new()
                    };
                    if !name.starts_with("Shell_")
                        && !name.starts_with("Progman")
                        && !name.starts_with("WorkerW")
                    {
                        if let Some(manager) = app.connection.manager() {
                            if let Ok(id) = manager.window_desktop(h) {
                                app.focused.insert(id, h);
                            }
                        }
                    }
                }
            }
            0
        }
        WM_HOTKEY => {
            let action = app
                .hotkeys
                .registered
                .iter()
                .find(|(id, _)| *id == w as i32)
                .map(|(_, b)| b.action.clone());
            if let Some(action) = action {
                app.execute(action);
            }
            0
        }
        WM_COPYDATA => {
            if l == 0 {
                return 0;
            }
            let data = &*(l as *const COPYDATASTRUCT);
            if ![
                ui::settings_process::SETTINGS_MESSAGE,
                ui::settings_process::RESET_MESSAGE,
            ]
            .contains(&data.dwData)
                || data.cbData > 1_048_576
                || (data.cbData != 0 && data.lpData.is_null())
            {
                return 0;
            }
            let bytes = if data.cbData == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize)
            };
            let Ok(text) = std::str::from_utf8(bytes) else {
                return 0;
            };
            let mut candidate = app.settings.clone();
            if data.dwData == ui::settings_process::RESET_MESSAGE {
                if candidate.reset(text.lines()).is_err() {
                    return 0;
                }
            } else {
                let Ok(config) = crate::settings::parse(text) else {
                    return 0;
                };
                candidate.config = config;
            }
            match app.apply(candidate) {
                Ok(()) => 1,
                Err(e) => match e {
                    ApplyError::ShortcutConflict(message) => {
                        platform::log(&message);
                        2
                    }
                    ApplyError::Other(message) => {
                        platform::log(&message);
                        0
                    }
                },
            }
        }
        ui::tray::MESSAGE => {
            if l as u32 == windows_sys::Win32::UI::Shell::NIN_BALLOONSHOW {
                platform::log("Windows displayed the completion notification");
            } else if l as u32 == WM_RBUTTONUP {
                app.menu();
            } else if l as u32 == WM_LBUTTONUP {
                match w {
                    3 => app.execute(Action::Backward),
                    4 => app.execute(Action::Forward),
                    1 | 2 => {
                        if app.connection.manager().is_none() {
                            app.open_settings();
                        } else if app
                            .settings
                            .bool("feature.showDesktopNumberInIconTray.clickToOpenTaskView")
                        {
                            if let Err(e) = platform::input::chord(&[0x5b], 9) {
                                platform::report(&e);
                            }
                        } else {
                            app.open_settings();
                        }
                    }
                    _ => app.open_settings(),
                }
            }
            0
        }
        ui::overlay::STATUS_MENU => {
            app.status_menu();
            0
        }
        ui::overlay::STATUS_PREV => {
            app.execute(Action::Backward);
            0
        }
        ui::overlay::STATUS_NEXT => {
            app.execute(Action::Forward);
            0
        }
        ui::overlay::STATUS_MOVE_MENU => {
            app.status_move_menu();
            0
        }
        ui::overlay::STATUS_WHEEL => {
            let steps = w as isize;
            if steps > 0 {
                for _ in 0..steps.min(8) {
                    app.execute(Action::Forward);
                }
            } else if steps < 0 {
                for _ in 0..(-steps).min(8) {
                    app.execute(Action::Backward);
                }
            }
            0
        }
        WM_SETTINGCHANGE => {
            let m = ui::tray::metrics();
            let sig = (m.dark, m.dpi, m.size);
            if sig != app.env_sig {
                app.update_ui();
            }
            0
        }
        WM_THEMECHANGED | WM_DISPLAYCHANGE => {
            app.update_ui();
            0
        }
        WM_TIMER => {
            if w == HOVER_TIMER {
                let next_ms = app.status.poll_hover();
                if next_ms == 0 {
                    KillTimer(hwnd, HOVER_TIMER);
                    app.hover_timer_ms = 0;
                } else if next_ms != app.hover_timer_ms {
                    app.hover_timer_ms = next_ms;
                    SetTimer(hwnd, HOVER_TIMER, next_ms, None);
                }
            } else if app.connection.retry_due(w) {
                let _ = app.refresh();
            } else if app.tray_retry.due(w) {
                app.update_tray();
            }
            0
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if w != 0 {
                PostQuitMessage(0);
            }
            0
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundary_step_handles_stop_wrap_and_create() {
        assert_eq!(boundary_step(0, 0, true, "wrap"), BoundaryStep::None);
        assert_eq!(boundary_step(0, 1, true, "wrap"), BoundaryStep::None);
        assert_eq!(boundary_step(0, 1, false, "wrap"), BoundaryStep::None);
        assert_eq!(
            boundary_step(0, 1, true, "create"),
            BoundaryStep::CreateAndSwitch
        );
        assert_eq!(boundary_step(0, 1, false, "create"), BoundaryStep::None);
        assert_eq!(boundary_step(2, 3, true, "stop"), BoundaryStep::None);
        assert_eq!(boundary_step(0, 3, false, "stop"), BoundaryStep::None);
        assert_eq!(boundary_step(2, 3, true, "wrap"), BoundaryStep::Switch(0));
        assert_eq!(boundary_step(0, 3, false, "wrap"), BoundaryStep::Switch(2));
        assert_eq!(
            boundary_step(2, 3, true, "create"),
            BoundaryStep::CreateAndSwitch
        );
        assert_eq!(boundary_step(1, 3, true, "create"), BoundaryStep::Switch(2));
        assert_eq!(boundary_step(0, 3, false, "create"), BoundaryStep::None);
    }
}
