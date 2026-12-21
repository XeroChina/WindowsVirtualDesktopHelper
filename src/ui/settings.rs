//! Pure Rust egui/eframe Settings UI, hosted only while Settings is open.
use crate::{
    platform::registry,
    settings::{Settings, DEFAULTS},
};
use eframe::egui;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::HWND, System::Com::*};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingRow {
    Card,
    Child,
}
use SettingRow::{Card, Child};

const PAGES: [(&str, &str); 6] = [
    ("general", "general"),
    ("tray", "tray-icons"),
    ("overlays", "desktop-overlays"),
    ("hotkeys", "keyboard-shortcuts"),
    ("advanced", "advanced"),
    ("about", "about"),
];
const POS: [(&str, &str); 9] = [
    ("topleft", "top-left"),
    ("topcenter", "top-center"),
    ("topright", "top-right"),
    ("middleleft", "center-left"),
    ("middlecenter", "center"),
    ("middleright", "center-right"),
    ("bottomleft", "bottom-left"),
    ("bottomcenter", "bottom-center"),
    ("bottomright", "bottom-right"),
];
const THEME: [(&str, &str); 3] = [
    ("auto", "use-windows-setting"),
    ("light", "light"),
    ("dark", "dark"),
];
const FONT_STYLES: [(&str, &str); 5] = [
    ("", "font-style-regular"),
    ("light", "font-style-light"),
    ("bold", "font-style-bold"),
    ("italic", "font-style-italic"),
    ("bold-italic", "font-style-bold-italic"),
];
const BOUNDARY: [(&str, &str); 3] = [
    ("stop", "boundary-stop"),
    ("wrap", "boundary-wrap"),
    ("create", "boundary-create"),
];
const MODIFIERS: [(&str, &str); 5] = [
    ("Alt", "Alt"),
    ("Ctrl + Alt", "Ctrl + Alt"),
    ("Ctrl + Shift", "Ctrl + Shift"),
    ("Win + Alt", "Win + Alt"),
    ("Ctrl + Alt + Shift", "Ctrl + Alt + Shift"),
];
const SYMBOL_PAIRS: [(&str, &str, &str); 5] = [
    ("\u{2039}", "\u{203a}", "chevrons"),
    ("\u{2190}", "\u{2192}", "arrows"),
    ("\u{25c0}", "\u{25b6}", "triangles"),
    ("\u{00ab}", "\u{00bb}", "double-chevrons"),
    ("<", ">", "angles"),
];

enum UiEvent {
    RefreshTray(super::tray_preview::Refresh),
    ShowAbout,
    Captured(Option<String>),
}

enum Action {
    Set(&'static str, String),
    SetMany(Vec<(&'static str, String)>),
    Reset(Vec<String>),
    Preview(bool),
    Capture(&'static str),
    OpenEditor,
    Folder,
    Startup,
    Log,
    Link(&'static str),
    Page(&'static str),
}

struct RowMeta<'a> {
    style: SettingRow,
    title: &'a str,
    description: &'a str,
    key: &'a str,
    enabled: bool,
}

struct OverlaySpec<'a> {
    status: bool,
    title: &'a str,
    feature: &'static str,
    position: &'static str,
    all_monitors: &'static str,
    animate: &'static str,
    translucent: &'static str,
    border: &'static str,
    corners: &'static str,
    dimensions: &'static [&'static str],
    custom_key: &'static str,
    font_key: &'static str,
    text_size: &'static [&'static str],
    offset: &'static str,
}

struct SystemFonts {
    loaded: Vec<(String, Arc<egui::FontData>)>,
    locale: String,
}

impl SystemFonts {
    fn load(locale: &str) -> Self {
        let root = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        let normalized = locale.replace('_', "-");
        let primary_cjk: (&str, &[&str]) = if normalized.starts_with("ja") {
            ("yugothic", &["YuGothM.ttc", "YuGothR.ttc", "meiryo.ttc"])
        } else if normalized.starts_with("ko") {
            ("malgun", &["malgun.ttf"])
        } else if normalized.starts_with("zh-Hant")
            || normalized.starts_with("zh-TW")
            || normalized.starts_with("zh-HK")
            || normalized.starts_with("zh-MO")
        {
            ("msjh", &["msjh.ttc", "msjh.ttf"])
        } else {
            ("msyh", &["msyh.ttc", "msyh.ttf"])
        };
        let candidates: [(&str, &[&str]); 4] = [
            ("segoeui", &["segoeui.ttf"]),
            primary_cjk,
            ("seguisym", &["seguisym.ttf"]),
            ("consola", &["consola.ttf"]),
        ];
        let mut loaded = Vec::new();
        for (name, files) in candidates {
            for file in files {
                if let Ok(bytes) = std::fs::read(root.join(file)) {
                    loaded.push((
                        name.to_string(),
                        Arc::new(egui::FontData::from_owned(bytes)),
                    ));
                    break;
                }
            }
        }
        Self {
            loaded,
            locale: String::new(),
        }
    }
    fn apply_if_needed(&mut self, ctx: &egui::Context) {
        let locale = crate::i18n::locale();
        if self.locale == locale {
            return;
        }
        let reloaded = Self::load(locale);
        self.loaded = reloaded.loaded;
        let mut fonts = egui::FontDefinitions::default();
        let has = |name: &str| self.loaded.iter().any(|(n, _)| n == name);
        let cjk_names = ["yugothic", "malgun", "msjh", "msyh"];
        for (name, data) in &self.loaded {
            fonts.font_data.insert(name.clone(), data.clone());
        }
        let proportional = fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default();
        let mut front = Vec::new();
        if has("segoeui") {
            front.push("segoeui".to_string());
        }
        for name in cjk_names {
            if has(name) {
                front.push(name.to_string());
            }
        }
        if has("seguisym") {
            front.push("seguisym".to_string());
        }
        for (idx, name) in front.into_iter().enumerate() {
            proportional.insert(idx, name);
        }
        let monospace = fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default();
        let mut mono_front = Vec::new();
        if has("consola") {
            mono_front.push("consola".to_string());
        }
        for name in cjk_names {
            if has(name) {
                mono_front.push(name.to_string());
            }
        }
        for (idx, name) in mono_front.into_iter().enumerate() {
            monospace.insert(idx, name);
        }
        ctx.set_fonts(fonts);
        self.locale = locale.to_string();
    }
}

struct SettingsApp {
    settings: Settings,
    parent: usize,
    page: String,
    error: String,
    edits: BTreeMap<String, String>,
    flush_at: Option<Instant>,
    auto_preview_at: Option<Instant>,
    preview: super::overlay::Overlays,
    tray_preview: super::tray_preview::Preview,
    tray_animation: super::tray_animation::TrayAnimation,
    editor: super::config_editor::EditorWindow,
    capture: Option<super::shortcut_capture::Capture>,
    capture_key: Option<&'static str>,
    events_tx: mpsc::Sender<UiEvent>,
    events_rx: mpsc::Receiver<UiEvent>,
    fonts: SystemFonts,
    installed_fonts: Vec<String>,
    cached_dark: bool,
    applied_dark: Option<bool>,
    cached_os_dark: bool,
    caption_theme: String,
    caption_locale: String,
    caption_os_dark: bool,
    pending_actions: Vec<Action>,
}

impl SettingsApp {
    fn new(cc: &eframe::CreationContext<'_>, settings: Settings) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let obs_tx = events_tx.clone();
        let obs_ctx = cc.egui_ctx.clone();
        let tray_preview = super::tray_preview::Preview::new(&settings, move |reconnect| {
            let _ = obs_tx.send(match reconnect {
                Some(refresh) => UiEvent::RefreshTray(refresh),
                None => UiEvent::ShowAbout,
            });
            obs_ctx.request_repaint();
        });
        let mut fonts = SystemFonts::load(crate::i18n::locale());
        fonts.apply_if_needed(&cc.egui_ctx);
        let cached_os_dark = registry::apps_dark();
        let cached_dark = effective_dark(&settings);
        apply_theme(&cc.egui_ctx, cached_dark);
        let installed_fonts = super::installed_font_families();
        let page = PAGES
            .iter()
            .find(|p| p.0 == settings.get("ui-page"))
            .map_or("general", |p| p.0)
            .to_string();
        let parent = settings.get("ui-parent").parse().unwrap_or(0);
        Self {
            settings,
            parent,
            page,
            error: String::new(),
            edits: BTreeMap::new(),
            flush_at: None,
            auto_preview_at: None,
            preview: super::overlay::Overlays::new(),
            tray_preview,
            tray_animation: super::tray_animation::TrayAnimation::new(),
            editor: super::config_editor::EditorWindow::new(),
            capture: None,
            capture_key: None,
            events_tx,
            events_rx,
            fonts,
            installed_fonts,
            cached_dark,
            applied_dark: Some(cached_dark),
            cached_os_dark,
            caption_theme: String::new(),
            caption_locale: String::new(),
            caption_os_dark: false,
            pending_actions: Vec::new(),
        }
    }
    fn drain_events(&mut self) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                UiEvent::RefreshTray(refresh) => {
                    self.cached_os_dark = registry::apps_dark();
                    self.cached_dark = effective_dark(&self.settings);
                    self.tray_preview.refresh(&self.settings, refresh);
                    self.tray_animation.invalidate();
                }
                UiEvent::ShowAbout => self.switch_page("about"),
                UiEvent::Captured(value) => {
                    self.capture = None;
                    if let (Some(key), Some(value)) = (self.capture_key.take(), value) {
                        let mut candidate = self.settings.clone();
                        candidate.set(key, value);
                        self.commit(candidate);
                    }
                }
            }
        }
    }
    fn tick_timers(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(at) = self.flush_at {
            if now >= at {
                self.flush();
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if let Some(at) = self.auto_preview_at {
            if now >= at {
                self.auto_preview_at = None;
                if self.settings.bool("feature.showDesktopSwitchOverlay") {
                    let duration = self
                        .settings
                        .int("feature.showDesktopSwitchOverlay.duration");
                    self.preview.show(
                        &self.settings,
                        self.tray_preview.desktop_name(),
                        false,
                        Some(if duration == 0 { 2200 } else { duration as u32 }),
                    );
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
    }
    fn switch_page(&mut self, page: &str) {
        if self.page == page {
            return;
        }
        self.flush();
        self.tray_preview
            .refresh(&self.settings, super::tray_preview::Refresh::Change);
        self.tray_animation.invalidate();
        self.page = page.to_string();
        self.capture = None;
        self.capture_key = None;
    }
    fn commit(&mut self, candidate: Settings) -> bool {
        match super::settings_process::publish(&candidate, self.parent as HWND) {
            Ok(()) => {
                self.accept(candidate);
                true
            }
            Err(e) => {
                self.error = e;
                false
            }
        }
    }
    fn accept(&mut self, candidate: Settings) {
        if switch_preview_changed(&self.settings, &candidate) {
            self.preview.clear();
            self.auto_preview_at = Some(Instant::now() + Duration::from_millis(500));
        }
        crate::i18n::configure(candidate.get("general.language"));
        self.settings = candidate;
        self.cached_os_dark = registry::apps_dark();
        self.cached_dark = effective_dark(&self.settings);
        self.tray_preview
            .refresh(&self.settings, super::tray_preview::Refresh::Change);
        self.tray_animation.invalidate();
        self.caption_theme.clear();
        self.caption_locale.clear();
        self.error.clear();
    }
    fn flush(&mut self) {
        self.flush_at = None;
        if self.edits.is_empty() {
            return;
        }
        let mut candidate = self.settings.clone();
        for (key, value) in &self.edits {
            candidate.set(key, value.clone());
        }
        if self.commit(candidate) {
            self.edits.clear();
        }
    }
    fn run_actions(&mut self, ctx: &egui::Context) {
        let actions = std::mem::take(&mut self.pending_actions);
        for action in actions {
            match action {
                Action::Page(page) => self.switch_page(page),
                Action::Set(key, value) => {
                    self.flush();
                    if self.settings.get(key) != value {
                        let mut candidate = self.settings.clone();
                        candidate.set(key, value);
                        self.commit(candidate);
                    }
                }
                Action::SetMany(values) => {
                    if values
                        .iter()
                        .any(|(key, value)| self.settings.get(key) != value)
                    {
                        self.flush();
                        let mut candidate = self.settings.clone();
                        for (key, value) in values {
                            candidate.set(key, value);
                        }
                        self.commit(candidate);
                    }
                }
                Action::Reset(keys) => {
                    self.flush();
                    if self.edits.is_empty() {
                        let mut candidate = self.settings.clone();
                        let result =
                            candidate
                                .reset(keys.iter().map(String::as_str))
                                .and_then(|()| {
                                    super::settings_process::reset(
                                        &candidate,
                                        self.parent as HWND,
                                        &keys,
                                    )
                                });
                        match result {
                            Ok(()) => self.accept(candidate),
                            Err(error) => self.error = error,
                        }
                    }
                }
                Action::Preview(status) => {
                    self.auto_preview_at = None;
                    if status {
                        let (idx, total, name) = self.tray_preview.desktop_info();
                        self.preview
                            .show_status(&self.settings, idx, total, name, Some(2200));
                    } else {
                        self.preview.show(
                            &self.settings,
                            self.tray_preview.desktop_name(),
                            false,
                            Some(2200),
                        );
                    }
                }
                Action::Capture(key) => {
                    self.capture = None;
                    self.capture_key = Some(key);
                    let tx = self.events_tx.clone();
                    let repaint = ctx.clone();
                    match super::shortcut_capture::Capture::start(move |value| {
                        let _ = tx.send(UiEvent::Captured(value));
                        repaint.request_repaint();
                    }) {
                        Ok(c) => self.capture = Some(c),
                        Err(e) => {
                            self.capture_key = None;
                            self.error = e;
                        }
                    }
                }
                Action::OpenEditor => {
                    self.flush();
                    if self.edits.is_empty() {
                        self.editor.open(&self.settings);
                    }
                }
                Action::Folder => super::settings_process::open_folder(&self.settings),
                Action::Startup => super::settings_process::startup_settings(),
                Action::Log => {
                    let path = self.settings.path.with_file_name("app.log");
                    if path.exists() {
                        unsafe {
                            super::open_url(std::ptr::null_mut(), &path.to_string_lossy());
                        }
                    } else {
                        self.error = crate::i18n::text("no-log-has-been-created-yet").into();
                    }
                }
                Action::Link(url) => unsafe {
                    super::open_url(std::ptr::null_mut(), url);
                },
            }
        }
    }
    fn enabled(&self, key: &str) -> bool {
        !self.settings.arguments.contains_key(key) && self.active(key)
    }
    fn active(&self, key: &str) -> bool {
        if key == "feature.showDesktopNumberInIconTray.clickToOpenTaskView" {
            return self.settings.bool("feature.showDesktopNumberInIconTray")
                || self.settings.bool("feature.showDesktopNameInIconTray");
        }
        if key == "feature.showDesktopStatusOverlay.fadeOnHover" {
            return self.settings.bool("feature.showDesktopStatusOverlay")
                && self
                    .settings
                    .bool("feature.showDesktopStatusOverlay.clickThrough");
        }
        if key == "feature.showDesktopStatusOverlay.wheelScroll" {
            return self.settings.bool("feature.showDesktopStatusOverlay")
                && !self
                    .settings
                    .bool("feature.showDesktopStatusOverlay.clickThrough");
        }
        if key == "feature.showDesktopStatusOverlay.wheelInvert" {
            return self.settings.bool("feature.showDesktopStatusOverlay")
                && !self
                    .settings
                    .bool("feature.showDesktopStatusOverlay.clickThrough")
                && self
                    .settings
                    .bool("feature.showDesktopStatusOverlay.wheelScroll");
        }
        if key == "feature.useHotKeyToMoveWindowToDesktopNumber.follow" {
            return self
                .settings
                .bool("feature.useHotKeyToMoveWindowToDesktopNumber")
                || self.settings.bool("feature.useHotKeyToMoveWindowForward")
                || self.settings.bool("feature.useHotKeyToMoveWindowBackward");
        }
        if key == "theme.status.accentColors" {
            return self.settings.bool("feature.showDesktopStatusOverlay")
                && self.settings.bool("theme.status.accentBar");
        }
        let parent = if key.starts_with("theme.overlay.") {
            Some("feature.showDesktopSwitchOverlay")
        } else if key.starts_with("theme.status.") {
            Some("feature.showDesktopStatusOverlay")
        } else {
            [
                "feature.showPrevNextIcons",
                "feature.showDesktopNameInIconTray",
                "feature.showDesktopSwitchOverlay",
                "feature.showDesktopStatusOverlay",
                "feature.useHotKeyToJumpToDesktopNumber",
                "feature.useHotKeyToJumpToPreviousDesktop",
                "feature.useHotKeyToSwitchDesktopForward",
                "feature.useHotKeyToSwitchDesktopBackward",
                "feature.useHotKeyToMoveWindowToDesktopNumber",
                "feature.useHotKeyToMoveWindowForward",
                "feature.useHotKeyToMoveWindowBackward",
                "feature.useHotKeyToPinWindow",
            ]
            .into_iter()
            .find(|p| key.strip_prefix(p).is_some_and(|s| s.starts_with('.')))
        };
        parent.is_none_or(|key| self.settings.bool(key))
    }
    fn dark(&self) -> bool {
        self.cached_dark
    }
    fn managed(
        &mut self,
        ui: &mut egui::Ui,
        keys: &[&str],
        supported: bool,
        add_control: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let overridden = keys
            .iter()
            .any(|key| self.settings.arguments.contains_key(*key));
        add_control(self, ui);
        if overridden || !supported {
            let values = keys
                .iter()
                .map(|key| format!("{key}: {}", self.settings.get(key)))
                .collect::<Vec<_>>()
                .join("\n");
            let title = if overridden {
                crate::i18n::text("set-by-command-line-options")
            } else {
                crate::i18n::text("custom-configuration")
            };
            let msg = format!(
                "{}\n{values}",
                if overridden {
                    crate::i18n::text(
                        "reset-restores-the-default-for-this-session-launch-options-apply-again-a",
                    )
                } else {
                    crate::i18n::text(
                        "edit-this-value-in-advanced-or-reset-it-to-use-the-options-here",
                    )
                }
            );
            ui.add_space(4.0);
            let reset_keys: Vec<String> = keys.iter().map(|k| (*k).to_string()).collect();
            let clicked = info_banner_with_action(ui, title, &msg, crate::i18n::text("reset"));
            if clicked {
                self.pending_actions.push(Action::Reset(reset_keys));
            }
        }
    }
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        meta: RowMeta<'_>,
        add_control: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let key = meta.key;
        if key.is_empty() {
            self.setting_row(ui, meta, add_control);
        } else {
            self.managed(ui, &[key], true, |app, ui| {
                app.setting_row(ui, meta, add_control);
            });
        }
    }
    fn setting_row(
        &mut self,
        ui: &mut egui::Ui,
        meta: RowMeta<'_>,
        add_control: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        match meta.style {
            Card => {
                card_frame(self.dark()).show(ui, |ui| {
                    self.row_content(ui, &meta, add_control);
                });
            }
            Child => {
                ui.add_space(3.0);
                self.row_content(ui, &meta, add_control);
                ui.add_space(3.0);
            }
        }
    }
    fn row_content(
        &mut self,
        ui: &mut egui::Ui,
        meta: &RowMeta<'_>,
        add_control: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let muted = !meta.enabled;
        let text_color = if muted {
            ui.visuals().weak_text_color()
        } else {
            ui.visuals().text_color()
        };
        let desc_color = ui.visuals().weak_text_color();
        ui.horizontal(|ui| {
            let max_text_w = (ui.available_width() - 220.0).max(120.0);
            ui.allocate_ui_with_layout(
                egui::vec2(max_text_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_min_width(max_text_w);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(meta.title).size(14.0).color(text_color),
                        )
                        .wrap(),
                    );
                    if !meta.description.is_empty() {
                        let color = if muted {
                            desc_color.linear_multiply(0.65)
                        } else {
                            desc_color
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(meta.description)
                                    .size(12.0)
                                    .color(color),
                            )
                            .wrap(),
                        );
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                add_control(self, ui);
            });
        });
    }
    fn toggle(
        &mut self,
        ui: &mut egui::Ui,
        key: &'static str,
        style: SettingRow,
        title: &str,
        description: &str,
    ) {
        let enabled = self.enabled(key);
        let value = self.settings.bool(key);
        self.row(
            ui,
            RowMeta {
                style,
                title,
                description,
                key,
                enabled,
            },
            |app, ui| {
                if toggle_switch(ui, value, enabled) && enabled {
                    app.pending_actions
                        .push(Action::Set(key, (!value).to_string()));
                }
            },
        );
    }
    fn toggle_group(
        &mut self,
        ui: &mut egui::Ui,
        key: &'static str,
        title: &str,
        description: &str,
        add_children: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let enabled = self.enabled(key);
        let value = self.settings.bool(key);
        self.managed(ui, &[key], true, |app, ui| {
            let dark = app.dark();
            let divider_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
            card_frame(dark).show(ui, |ui| {
                let meta = RowMeta {
                    style: Child,
                    title,
                    description,
                    key,
                    enabled,
                };
                app.row_content(ui, &meta, |app, ui| {
                    if toggle_switch(ui, value, enabled) && enabled {
                        app.pending_actions
                            .push(Action::Set(key, (!value).to_string()));
                    }
                });
                ui.add_space(6.0);
                let sep_size = egui::vec2(ui.available_width(), 1.0);
                let (sep, _) = ui.allocate_exact_size(sep_size, egui::Sense::hover());
                ui.painter()
                    .rect_filled(sep, egui::CornerRadius::ZERO, divider_color);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(28.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        add_children(app, ui);
                    });
                });
            });
        });
    }
    fn choice(
        &mut self,
        ui: &mut egui::Ui,
        key: &'static str,
        style: SettingRow,
        title: &str,
        description: &str,
        choices: &[(&str, &str)],
    ) {
        let current = if key == "general.language" {
            crate::i18n::resolve(self.settings.get(key)).unwrap_or(self.settings.get(key))
        } else {
            self.settings.get(key)
        };
        let selected = choices.iter().position(|(value, _)| *value == current);
        let enabled = self.enabled(key) && selected.is_some();
        let selected_label = selected
            .map(|i| crate::i18n::text(choices[i].1))
            .unwrap_or_else(|| crate::i18n::text("custom"));
        self.managed(ui, &[key], selected.is_some(), |app, ui| {
            let meta = RowMeta {
                style,
                title,
                description,
                key: "",
                enabled,
            };
            app.setting_row(ui, meta, |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    egui::ComboBox::from_id_salt(key)
                        .width(200.0)
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (i, (val, label)) in choices.iter().enumerate() {
                                let text = crate::i18n::text(label);
                                if ui.selectable_label(selected == Some(i), text).clicked() {
                                    app.pending_actions
                                        .push(Action::Set(key, (*val).to_string()));
                                }
                            }
                        });
                });
            });
        });
    }
    fn number(
        &mut self,
        ui: &mut egui::Ui,
        key: &'static str,
        title: &str,
        description: &str,
        min: f64,
        max: f64,
    ) {
        let enabled = self.enabled(key);
        let mut value = self.settings.number(key);
        self.row(
            ui,
            RowMeta {
                style: Child,
                title,
                description,
                key,
                enabled,
            },
            |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    let range = min.min(value)..=max.max(value);
                    let drag = egui::DragValue::new(&mut value).range(range).speed(10.0);
                    if ui.add(drag).changed() {
                        app.pending_actions
                            .push(Action::Set(key, format!("{value:.0}")));
                    }
                });
            },
        );
    }
    fn text_setting(
        &mut self,
        ui: &mut egui::Ui,
        key: &'static str,
        style: SettingRow,
        title: &str,
        description: &str,
    ) {
        let enabled = self.enabled(key);
        let mut text = self
            .edits
            .get(key)
            .cloned()
            .unwrap_or_else(|| self.settings.get(key).to_string());
        let mut lost_focus = false;
        let mut changed = false;
        self.row(
            ui,
            RowMeta {
                style,
                title,
                description,
                key,
                enabled,
            },
            |_app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    let resp = ui.add(egui::TextEdit::singleline(&mut text).desired_width(200.0));
                    changed = resp.changed();
                    lost_focus = resp.lost_focus();
                });
            },
        );
        if changed {
            if text == self.settings.get(key) && !self.edits.contains_key(key) {
                return;
            }
            self.edits.insert(key.to_string(), text);
            self.flush_at = Some(Instant::now() + Duration::from_millis(600));
        } else if lost_focus && self.edits.contains_key(key) {
            self.flush();
        }
    }
    fn font_picker(&mut self, ui: &mut egui::Ui, key: &'static str) {
        let enabled = self.enabled(key);
        let current = self.settings.get(key).to_string();
        let (family, style) = super::parse_font_spec(&current);
        let family = family.to_string();
        let style = style.to_string();
        self.row(
            ui,
            RowMeta {
                style: Child,
                title: crate::i18n::text("font"),
                description: "",
                key,
                enabled,
            },
            |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    egui::ComboBox::from_id_salt(format!("{key}_family"))
                        .width(200.0)
                        .selected_text(&family)
                        .show_ui(ui, |ui| {
                            for name in &app.installed_fonts {
                                if ui.selectable_label(*name == family, name).clicked() {
                                    let spec = super::format_font_spec(name, &style);
                                    app.pending_actions.push(Action::Set(key, spec));
                                }
                            }
                        });
                });
            },
        );
        let style_label = FONT_STYLES
            .iter()
            .find(|(id, _)| *id == style)
            .map(|(_, label)| crate::i18n::text(label))
            .unwrap_or_else(|| crate::i18n::text("font-style-regular"));
        self.setting_row(
            ui,
            RowMeta {
                style: Child,
                title: crate::i18n::text("font-style"),
                description: "",
                key: "",
                enabled,
            },
            |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    egui::ComboBox::from_id_salt(format!("{key}_style"))
                        .width(200.0)
                        .selected_text(style_label)
                        .show_ui(ui, |ui| {
                            for (id, label_key) in FONT_STYLES {
                                let label = crate::i18n::text(label_key);
                                if ui.selectable_label(style == id, label).clicked() {
                                    let spec = super::format_font_spec(&family, id);
                                    app.pending_actions.push(Action::Set(key, spec));
                                }
                            }
                        });
                });
            },
        );
    }
    fn font_size_picker(&mut self, ui: &mut egui::Ui, key: &'static str) {
        let enabled = self.enabled(key);
        let preset = crate::settings::preset_index(&self.settings, &[key]);
        let mut value = self
            .edits
            .get(key)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_else(|| self.settings.number(key));
        let labels = [
            crate::i18n::text("small"),
            crate::i18n::text("medium"),
            crate::i18n::text("large"),
            crate::i18n::text("custom"),
        ];
        let selected = preset.unwrap_or(3);
        self.managed(ui, &[key], true, |app, ui| {
            let meta = RowMeta {
                style: Child,
                title: crate::i18n::text("text-size"),
                description: "",
                key: "",
                enabled,
            };
            app.setting_row(ui, meta, |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.horizontal(|ui| {
                        let range = 6.0..=72.0_f64.max(value);
                        let drag = egui::DragValue::new(&mut value)
                            .range(range)
                            .speed(0.5)
                            .suffix(" pt");
                        let drag_resp = ui.add(drag);
                        if drag_resp.changed() {
                            app.edits.insert(key.into(), format!("{value:.1}"));
                            app.flush_at = Some(Instant::now() + Duration::from_millis(250));
                        }
                        if drag_resp.drag_stopped() || drag_resp.lost_focus() {
                            app.flush();
                        }
                        egui::ComboBox::from_id_salt(key)
                            .width(120.0)
                            .selected_text(labels[selected])
                            .show_ui(ui, |ui| {
                                for (i, label) in labels.iter().enumerate().take(3) {
                                    if ui.selectable_label(selected == i, *label).clicked() {
                                        let val = crate::settings::SIZES[i];
                                        app.edits.remove(key);
                                        app.pending_actions.push(Action::Set(key, val.into()));
                                    }
                                }
                            });
                    });
                });
            });
        });
    }
    fn overlay_size(
        &mut self,
        ui: &mut egui::Ui,
        dimensions: &'static [&'static str],
        custom_key: &'static str,
    ) {
        let keys = [dimensions[0], dimensions[1], custom_key];
        let enabled = keys.iter().all(|key| self.enabled(key));
        let selected = if self.settings.bool(custom_key) {
            3
        } else {
            crate::settings::preset_index(&self.settings, dimensions).unwrap_or(3)
        };
        let labels = [
            crate::i18n::text("small"),
            crate::i18n::text("medium"),
            crate::i18n::text("large"),
            crate::i18n::text("custom"),
        ];
        let numeric: Vec<(&'static str, String)> = dimensions
            .iter()
            .map(|key| (*key, format!("{:.0}", self.settings.number(key))))
            .collect();
        self.managed(ui, &keys, true, |app, ui| {
            let meta = RowMeta {
                style: Child,
                title: crate::i18n::text("size"),
                description: "",
                key: "",
                enabled,
            };
            app.setting_row(ui, meta, |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.horizontal(|ui| {
                        if selected == 3 && ui.button(crate::i18n::text("reset")).clicked() {
                            let reset_keys = keys.iter().map(|k| (*k).to_string()).collect();
                            app.pending_actions.push(Action::Reset(reset_keys));
                        }
                        let combo_w = if selected == 3 { 130.0 } else { 200.0 };
                        egui::ComboBox::from_id_salt(custom_key)
                            .width(combo_w)
                            .selected_text(labels[selected])
                            .show_ui(ui, |ui| {
                                for (i, label) in labels.iter().enumerate() {
                                    if ui.selectable_label(selected == i, *label).clicked()
                                        && i != selected
                                    {
                                        let mut values = if i == 3 {
                                            numeric.clone()
                                        } else {
                                            dimensions
                                                .iter()
                                                .map(|k| (*k, crate::settings::SIZES[i].into()))
                                                .collect()
                                        };
                                        values.push((custom_key, (i == 3).to_string()));
                                        app.pending_actions.push(Action::SetMany(values));
                                    }
                                }
                            });
                    });
                });
            });
        });
        if selected == 3 {
            for (key, title, minimum, maximum) in [
                (
                    dimensions[0],
                    crate::i18n::text("width"),
                    40.0_f64,
                    1920.0_f64,
                ),
                (
                    dimensions[1],
                    crate::i18n::text("height"),
                    12.0_f64,
                    1080.0_f64,
                ),
            ] {
                let mut value = self
                    .edits
                    .get(key)
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or_else(|| self.settings.number(key));
                let row_enabled = self.enabled(key) && self.enabled(custom_key);
                self.row(
                    ui,
                    RowMeta {
                        style: Child,
                        title,
                        description: "",
                        key,
                        enabled: row_enabled,
                    },
                    |app, ui| {
                        ui.add_enabled_ui(row_enabled, |ui| {
                            ui.horizontal(|ui| {
                                let range = minimum.min(value)..=maximum.max(value);
                                let drag = egui::DragValue::new(&mut value)
                                    .range(range.clone())
                                    .speed(2.0)
                                    .suffix(" px");
                                let drag_resp = ui.add(drag);
                                let slider = egui::Slider::new(&mut value, range)
                                    .step_by(1.0)
                                    .show_value(false);
                                let slider_resp = ui.add_sized([130.0, 18.0], slider);
                                if drag_resp.changed() || slider_resp.changed() {
                                    app.edits.insert(key.into(), format!("{value:.0}"));
                                    app.edits.insert(custom_key.into(), "true".into());
                                    app.flush_at =
                                        Some(Instant::now() + Duration::from_millis(250));
                                }
                                if drag_resp.drag_stopped()
                                    || slider_resp.drag_stopped()
                                    || drag_resp.lost_focus()
                                {
                                    app.flush();
                                }
                            });
                        });
                    },
                );
            }
        }
    }
    fn distance(&mut self, ui: &mut egui::Ui, key: &'static str, position: &str) {
        let mut value = self
            .edits
            .get(key)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_else(|| self.settings.number(key));
        let supported = (0. ..=200.).contains(&value);
        let relevant = self.settings.get(position) != "middlecenter";
        let enabled = self.enabled(key) && supported && relevant;
        let desc = if relevant {
            ""
        } else {
            crate::i18n::text("not-used-with-the-center-position")
        };
        self.managed(ui, &[key], supported, |app, ui| {
            let meta = RowMeta {
                style: Child,
                title: crate::i18n::text("distance-from-screen-edge"),
                description: desc,
                key: "",
                enabled,
            };
            app.setting_row(ui, meta, |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.horizontal(|ui| {
                        let mut clamped = value.clamp(0.0, 200.0);
                        let drag = egui::DragValue::new(&mut clamped)
                            .range(0.0..=200.0)
                            .speed(1.0)
                            .suffix(" px");
                        let drag_resp = ui.add(drag);
                        let slider = egui::Slider::new(&mut clamped, 0.0..=200.0)
                            .step_by(1.0)
                            .show_value(false);
                        let slider_resp = ui.add_sized([130.0, 18.0], slider);
                        if drag_resp.changed() || slider_resp.changed() {
                            value = clamped;
                            app.edits.insert(key.into(), format!("{value:.0}"));
                            app.flush_at = Some(Instant::now() + Duration::from_millis(250));
                        }
                        if drag_resp.drag_stopped()
                            || slider_resp.drag_stopped()
                            || drag_resp.lost_focus()
                        {
                            app.flush();
                        }
                    });
                });
            });
        });
    }
    fn symbols(&mut self, ui: &mut egui::Ui) {
        const KEYS: [&str; 2] = [
            "feature.showPrevNextIcons.prevChar",
            "feature.showPrevNextIcons.nextChar",
        ];
        let selected = SYMBOL_PAIRS.iter().position(|(prev, next, _)| {
            self.settings.get(KEYS[0]) == *prev && self.settings.get(KEYS[1]) == *next
        });
        let enabled = selected.is_some() && KEYS.iter().all(|key| self.enabled(key));
        let selected_label = selected
            .map(|i| crate::i18n::text(SYMBOL_PAIRS[i].2))
            .unwrap_or_else(|| crate::i18n::text("custom"));
        self.managed(ui, &KEYS, selected.is_some(), |app, ui| {
            let meta = RowMeta {
                style: Child,
                title: crate::i18n::text("previous-next-symbol"),
                description: crate::i18n::text("choose-a-matching-pair-of-navigation-symbols"),
                key: "",
                enabled,
            };
            app.setting_row(ui, meta, |app, ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    egui::ComboBox::from_id_salt("prev_next_symbols")
                        .width(200.0)
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (i, (prev, next, label)) in SYMBOL_PAIRS.iter().enumerate() {
                                let text = crate::i18n::text(label);
                                if ui.selectable_label(selected == Some(i), text).clicked() {
                                    app.pending_actions.push(Action::SetMany(vec![
                                        (KEYS[0], (*prev).into()),
                                        (KEYS[1], (*next).into()),
                                    ]));
                                }
                            }
                        });
                });
            });
        });
    }
    fn shortcut(
        &mut self,
        ui: &mut egui::Ui,
        enabled_key: &'static str,
        key: &'static str,
        title: &str,
        description: &str,
    ) {
        let recording = self.capture_key == Some(key);
        let key_enabled = self.enabled(key);
        let switch_enabled = self.enabled(enabled_key);
        let is_on = self.settings.bool(enabled_key);
        self.managed(ui, &[enabled_key, key], true, |app, ui| {
            let meta = RowMeta {
                style: Card,
                title,
                description,
                key: "",
                enabled: key_enabled,
            };
            app.setting_row(ui, meta, |app, ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if toggle_switch(ui, is_on, switch_enabled) && switch_enabled {
                        app.pending_actions
                            .push(Action::Set(enabled_key, (!is_on).to_string()));
                    }
                    let label = if recording {
                        crate::i18n::text("press-shortcut")
                    } else {
                        app.settings.get(key)
                    };
                    let mut button =
                        egui::Button::new(egui::RichText::new(label).color(if recording {
                            egui::Color32::WHITE
                        } else {
                            ui.visuals().text_color()
                        }))
                        .min_size(egui::vec2(150.0, 28.0));
                    if recording {
                        button = button.fill(ui.visuals().selection.bg_fill);
                    }
                    if ui.add_enabled(key_enabled, button).clicked() {
                        app.pending_actions.push(Action::Capture(key));
                    }
                });
            });
        });
    }
    fn page_general(&mut self, ui: &mut egui::Ui) {
        let dark = self.dark();
        card_frame(dark).show(ui, |ui| {
            self.tray_preview.show_desktop_preview(ui, &self.settings);
        });
        group_title(ui, crate::i18n::text("personalization"));
        self.choice(
            ui,
            "general.theme",
            Card,
            crate::i18n::text("app-theme"),
            crate::i18n::text("choose-a-look-or-follow-windows"),
            &THEME,
        );
        let languages = crate::i18n::choices();
        let lang_refs: Vec<(&str, &str)> = languages
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        self.choice(
            ui,
            "general.language",
            Card,
            crate::i18n::text("language"),
            crate::i18n::text("language-description"),
            &lang_refs,
        );
        group_title(ui, crate::i18n::text("startup-and-behavior"));
        if registry::packaged() {
            self.row(
                ui,
                RowMeta {
                    style: Card,
                    title: crate::i18n::text("start-with-windows"),
                    description: crate::i18n::text("manage-this-app-in-windows-startup-apps"),
                    key: "",
                    enabled: true,
                },
                |app, ui| {
                    if ui
                        .button(crate::i18n::text("open-windows-settings"))
                        .clicked()
                    {
                        app.pending_actions.push(Action::Startup);
                    }
                },
            );
        } else {
            self.toggle(
                ui,
                "general.startupWithWindows",
                Card,
                crate::i18n::text("start-with-windows"),
                crate::i18n::text("have-your-desktop-tools-ready-when-you-sign-in"),
            );
        }
        self.toggle(
            ui,
            "feature.showSplashScreen",
            Card,
            crate::i18n::text("welcome-message"),
            crate::i18n::text("show-a-brief-overlay-when-the-helper-starts"),
        );
        self.toggle(
            ui,
            "feature.restorePreviousWindowFocus",
            Card,
            crate::i18n::text("restore-window-focus"),
            crate::i18n::text("return-to-the-last-active-window-when-you-switch-desktops"),
        );
        self.choice(
            ui,
            "feature.desktopSwitchBoundary",
            Card,
            crate::i18n::text("desktop-switch-boundary"),
            crate::i18n::text("what-happens-when-switching-past-the-first-or-last-desktop"),
            &BOUNDARY,
        );
    }
    fn page_tray(&mut self, ui: &mut egui::Ui) {
        let dark = self.dark();
        card_frame(dark).show(ui, |ui| {
            self.tray_preview.show_tray_hero(ui);
        });
        card_frame(dark).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(
                    egui::RichText::new(crate::i18n::text("arrange-your-tray-icons"))
                        .size(18.0)
                        .strong(),
                );
                ui.add(
                    egui::Label::new(crate::i18n::text(
                        "windows-decides-where-new-tray-icons-appear-so-these-icons-may-start-out",
                    ))
                    .wrap(),
                );
                let (anim_dark, anim_icons) = self.tray_preview.animation_input(&self.settings);
                self.tray_animation.show(ui, anim_dark, &anim_icons);
            });
        });
        group_title(ui, crate::i18n::text("indicators"));
        self.toggle(
            ui,
            "feature.showDesktopNumberInIconTray",
            Card,
            crate::i18n::text("desktop-number"),
            crate::i18n::text("see-the-current-desktop-at-a-glance"),
        );
        self.toggle_group(
            ui,
            "feature.showDesktopNameInIconTray",
            crate::i18n::text("desktop-initial"),
            crate::i18n::text("use-the-first-character-of-the-desktop-name"),
            |app, ui| {
                app.toggle(
                    ui,
                    "feature.showDesktopNameInIconTray.uppercase",
                    Child,
                    crate::i18n::text("uppercase-desktop-initial"),
                    "",
                );
            },
        );
        self.toggle(
            ui,
            "feature.showDesktopNumberInIconTray.clickToOpenTaskView",
            Card,
            crate::i18n::text("click-to-open-task-view"),
            crate::i18n::text("click-the-desktop-indicator-to-see-all-your-desktops"),
        );
        group_title(ui, crate::i18n::text("navigation"));
        self.toggle_group(
            ui,
            "feature.showPrevNextIcons",
            crate::i18n::text("previous-and-next-buttons"),
            crate::i18n::text("switch-desktops-directly-from-the-tray"),
            |app, ui| {
                app.toggle(
                    ui,
                    "feature.showPrevNextIcons.automaticallyHidePrevNextOnBounds",
                    Child,
                    crate::i18n::text("hide-unavailable-arrows"),
                    crate::i18n::text("hide-previous-on-the-first-desktop-and-next-on-the-last"),
                );
                app.symbols(ui);
            },
        );
    }
    fn page_overlays(&mut self, ui: &mut egui::Ui) {
        let dark = self.dark();
        card_frame(dark).show(ui, |ui| {
            self.tray_preview.show_desktop_preview(ui, &self.settings);
        });
        let specs = [
            OverlaySpec {
                status: false,
                title: crate::i18n::text("when-switching-desktops"),
                feature: "feature.showDesktopSwitchOverlay",
                position: "feature.showDesktopSwitchOverlay.position",
                all_monitors: "feature.showDesktopSwitchOverlay.showOnAllMonitors",
                animate: "feature.showDesktopSwitchOverlay.animate",
                translucent: "feature.showDesktopSwitchOverlay.translucent",
                border: "theme.overlay.border",
                corners: "theme.overlay.roundedCorners",
                dimensions: &["theme.overlay.width", "theme.overlay.height"],
                custom_key: "theme.overlay.customSize",
                font_key: "theme.overlay.font",
                text_size: &["theme.overlay.fontSize"],
                offset: "theme.overlay.offset",
            },
            OverlaySpec {
                status: true,
                title: crate::i18n::text("always-visible-desktop-name"),
                feature: "feature.showDesktopStatusOverlay",
                position: "feature.showDesktopStatusOverlay.position",
                all_monitors: "feature.showDesktopStatusOverlay.showOnAllMonitors",
                animate: "feature.showDesktopStatusOverlay.animate",
                translucent: "feature.showDesktopStatusOverlay.translucent",
                border: "theme.status.border",
                corners: "theme.status.roundedCorners",
                dimensions: &["theme.status.width", "theme.status.height"],
                custom_key: "theme.status.customSize",
                font_key: "theme.status.font",
                text_size: &["theme.status.fontSize"],
                offset: "theme.status.offset",
            },
        ];
        for spec in specs {
            group_title(ui, spec.title);
            let group_title_text = if spec.status {
                crate::i18n::text("show-desktop-name")
            } else {
                crate::i18n::text("show-desktop-notification")
            };
            let group_desc = if spec.status {
                crate::i18n::text("keep-the-current-desktop-name-visible")
            } else {
                crate::i18n::text("briefly-show-the-desktop-name-after-switching")
            };
            let preview_enabled = self.settings.bool(spec.feature);
            self.toggle_group(ui, spec.feature, group_title_text, group_desc, |app, ui| {
                if spec.status {
                    app.toggle(
                        ui,
                        "theme.status.autoWidth",
                        Child,
                        crate::i18n::text("auto-width"),
                        crate::i18n::text("fit-the-label-width-to-the-desktop-name"),
                    );
                }
                app.overlay_size(ui, spec.dimensions, spec.custom_key);
                app.font_picker(ui, spec.font_key);
                app.font_size_picker(ui, spec.text_size[0]);
                app.choice(
                    ui,
                    spec.position,
                    Child,
                    crate::i18n::text("position"),
                    "",
                    &POS,
                );
                app.distance(ui, spec.offset, spec.position);
                app.toggle(
                    ui,
                    spec.border,
                    Child,
                    crate::i18n::text("border"),
                    crate::i18n::text("outline-the-desktop-label"),
                );
                app.toggle(
                    ui,
                    spec.corners,
                    Child,
                    crate::i18n::text("rounded-corners"),
                    crate::i18n::text("soften-the-edges-of-the-label"),
                );
                app.toggle(
                    ui,
                    spec.translucent,
                    Child,
                    crate::i18n::text("translucent"),
                    crate::i18n::text("let-the-desktop-show-through"),
                );
                app.toggle(
                    ui,
                    spec.animate,
                    Child,
                    crate::i18n::text("animation"),
                    crate::i18n::text("fade-the-label-in-smoothly"),
                );
                app.toggle(
                    ui,
                    spec.all_monitors,
                    Child,
                    crate::i18n::text("show-on-every-monitor"),
                    crate::i18n::text("use-the-same-appearance-across-your-screens"),
                );
                if spec.status {
                    app.toggle(
                        ui,
                        "feature.showDesktopStatusOverlay.clickThrough",
                        Child,
                        crate::i18n::text("click-through"),
                        crate::i18n::text(
                            "let-clicks-pass-through-the-label-turn-off-to-right-click-or-scroll",
                        ),
                    );
                    app.toggle(
                        ui,
                        "feature.showDesktopStatusOverlay.fadeOnHover",
                        Child,
                        crate::i18n::text("fade-out-on-hover"),
                        crate::i18n::text("hide-the-label-while-the-pointer-is-over-it"),
                    );
                    app.toggle(
                        ui,
                        "feature.showDesktopStatusOverlay.wheelScroll",
                        Child,
                        crate::i18n::text("scroll-wheel-switching"),
                        crate::i18n::text("scroll-on-the-label-to-switch-desktops"),
                    );
                    app.toggle(
                        ui,
                        "feature.showDesktopStatusOverlay.wheelInvert",
                        Child,
                        crate::i18n::text("invert-scroll-wheel"),
                        crate::i18n::text("reverse-the-scroll-wheel-direction"),
                    );
                    app.toggle(
                        ui,
                        "feature.showDesktopStatusOverlay.showCount",
                        Child,
                        crate::i18n::text("show-desktop-count"),
                        crate::i18n::text(
                            "prefix-the-label-with-the-current-and-total-desktop-count",
                        ),
                    );
                    app.toggle(
                        ui,
                        "theme.status.accentBar",
                        Child,
                        crate::i18n::text("desktop-accent-color"),
                        crate::i18n::text("show-a-color-bar-for-each-desktop"),
                    );
                    app.text_setting(
                        ui,
                        "theme.status.accentColors",
                        Child,
                        crate::i18n::text("accent-colors"),
                        crate::i18n::text("comma-separated-colors-or-name-color-overrides"),
                    );
                } else {
                    app.number(
                        ui,
                        "feature.showDesktopSwitchOverlay.duration",
                        crate::i18n::text("display-time"),
                        crate::i18n::text(
                            "milliseconds-use-0-to-keep-visible-until-the-next-switch",
                        ),
                        0.0,
                        60000.0,
                    );
                }
                let meta = RowMeta {
                    style: Child,
                    title: crate::i18n::text("preview-on-desktop"),
                    description: crate::i18n::text("try-the-current-appearance-and-placement"),
                    key: "",
                    enabled: preview_enabled,
                };
                app.setting_row(ui, meta, |app, ui| {
                    if ui
                        .add_enabled(
                            preview_enabled,
                            egui::Button::new(crate::i18n::text("preview")),
                        )
                        .clicked()
                    {
                        app.pending_actions.push(Action::Preview(spec.status));
                    }
                });
            });
        }
    }
    fn page_hotkeys(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::Label::new(
                egui::RichText::new(crate::i18n::text(
                    "click-a-shortcut-to-record-a-new-key-combination-use-ctrl-alt-shift-or-w",
                ))
                .size(12.5)
                .weak(),
            )
            .wrap(),
        );
        info_banner(
            ui,
            crate::i18n::text("some-shortcuts-belong-to-windows"),
            crate::i18n::text(
                "windows-reserves-some-key-combinations-for-itself-such-as-win-l-or-ctrl",
            ),
        );
        group_title(ui, crate::i18n::text("switch-desktops"));
        self.shortcut(
            ui,
            "feature.useHotKeyToJumpToPreviousDesktop",
            "feature.useHotKeyToJumpToPreviousDesktop.hotkey",
            crate::i18n::text("most-recent-desktop"),
            crate::i18n::text("toggle-between-the-two-desktops-you-used-most-recently"),
        );
        self.shortcut(
            ui,
            "feature.useHotKeyToSwitchDesktopForward",
            "feature.useHotKeyToSwitchDesktopForward.hotkey",
            crate::i18n::text("next-desktop"),
            crate::i18n::text("move-one-desktop-to-the-right"),
        );
        self.shortcut(
            ui,
            "feature.useHotKeyToSwitchDesktopBackward",
            "feature.useHotKeyToSwitchDesktopBackward.hotkey",
            crate::i18n::text("previous-desktop"),
            crate::i18n::text("move-one-desktop-to-the-left"),
        );
        group_title(ui, crate::i18n::text("jump-to-a-desktop-number"));
        self.toggle_group(
            ui,
            "feature.useHotKeyToJumpToDesktopNumber",
            crate::i18n::text("number-shortcuts"),
            crate::i18n::text("jump-directly-to-desktops-1-9"),
            |app, ui| {
                app.choice(
                    ui,
                    "feature.useHotKeyToJumpToDesktopNumber.hotkey",
                    Child,
                    crate::i18n::text("modifier-keys"),
                    crate::i18n::text("hold-these-keys-while-pressing-a-desktop-number"),
                    &MODIFIERS,
                );
                app.toggle(
                    ui,
                    "feature.useHotKeyToJumpToDesktopNumber.useDigits",
                    Child,
                    crate::i18n::text("number-row"),
                    crate::i18n::text("use-the-1-9-keys-above-the-letters"),
                );
                app.toggle(
                    ui,
                    "feature.useHotKeyToJumpToDesktopNumber.useNumpadDigits",
                    Child,
                    crate::i18n::text("number-pad"),
                    crate::i18n::text("use-the-1-9-keys-on-the-number-pad"),
                );
                app.toggle(
                    ui,
                    "feature.useHotKeyToJumpToDesktopNumber.useFunctionKeys",
                    Child,
                    crate::i18n::text("function-keys"),
                    crate::i18n::text("use-f1-f9-to-select-the-corresponding-desktop"),
                );
            },
        );
        group_title(ui, crate::i18n::text("move-active-window"));
        self.shortcut(
            ui,
            "feature.useHotKeyToMoveWindowForward",
            "feature.useHotKeyToMoveWindowForward.hotkey",
            crate::i18n::text("move-window-to-next-desktop"),
            crate::i18n::text("send-the-active-window-one-desktop-to-the-right"),
        );
        self.shortcut(
            ui,
            "feature.useHotKeyToMoveWindowBackward",
            "feature.useHotKeyToMoveWindowBackward.hotkey",
            crate::i18n::text("move-window-to-previous-desktop"),
            crate::i18n::text("send-the-active-window-one-desktop-to-the-left"),
        );
        self.toggle_group(
            ui,
            "feature.useHotKeyToMoveWindowToDesktopNumber",
            crate::i18n::text("move-window-number-shortcuts"),
            crate::i18n::text("send-the-active-window-directly-to-desktops-1-9"),
            |app, ui| {
                app.choice(
                    ui,
                    "feature.useHotKeyToMoveWindowToDesktopNumber.hotkey",
                    Child,
                    crate::i18n::text("modifier-keys"),
                    crate::i18n::text("hold-these-keys-while-pressing-a-desktop-number"),
                    &MODIFIERS,
                );
                app.toggle(
                    ui,
                    "feature.useHotKeyToMoveWindowToDesktopNumber.useDigits",
                    Child,
                    crate::i18n::text("number-row"),
                    crate::i18n::text("use-the-1-9-keys-above-the-letters"),
                );
                app.toggle(
                    ui,
                    "feature.useHotKeyToMoveWindowToDesktopNumber.useNumpadDigits",
                    Child,
                    crate::i18n::text("number-pad"),
                    crate::i18n::text("use-the-1-9-keys-on-the-number-pad"),
                );
                app.toggle(
                    ui,
                    "feature.useHotKeyToMoveWindowToDesktopNumber.useFunctionKeys",
                    Child,
                    crate::i18n::text("function-keys"),
                    crate::i18n::text("use-f1-f9-to-select-the-corresponding-desktop"),
                );
            },
        );
        self.toggle(
            ui,
            "feature.useHotKeyToMoveWindowToDesktopNumber.follow",
            Card,
            crate::i18n::text("follow-moved-window"),
            crate::i18n::text("switch-to-the-target-desktop-after-moving-a-window"),
        );
        self.shortcut(
            ui,
            "feature.useHotKeyToPinWindow",
            "feature.useHotKeyToPinWindow.hotkey",
            crate::i18n::text("pin-window-to-all-desktops"),
            crate::i18n::text("show-or-hide-the-active-window-on-every-desktop"),
        );
    }
    fn page_advanced(&mut self, ui: &mut egui::Ui) {
        self.row(
            ui,
            RowMeta {
                style: Card,
                title: crate::i18n::text("configuration-and-logs"),
                description: crate::i18n::text(
                    "open-the-folder-containing-your-settings-and-app-log",
                ),
                key: "",
                enabled: true,
            },
            |app, ui| {
                if ui.button(crate::i18n::text("open-folder")).clicked() {
                    app.pending_actions.push(Action::Folder);
                }
            },
        );
        self.text_setting(
            ui,
            "theme.icons.font",
            Card,
            crate::i18n::text("tray-font"),
            crate::i18n::text("the-font-used-for-desktop-numbers"),
        );
        self.text_setting(
            ui,
            "theme.overlay.font",
            Card,
            crate::i18n::text("notification-font"),
            crate::i18n::text("the-font-used-for-switch-notifications"),
        );
        self.text_setting(
            ui,
            "theme.status.font",
            Card,
            crate::i18n::text("status-font"),
            crate::i18n::text("the-font-used-for-the-permanent-label"),
        );
        self.row(
            ui,
            RowMeta {
                style: Card,
                title: crate::i18n::text("configuration-editor"),
                description: crate::i18n::text(
                    "edit-all-settings-colors-and-custom-hotkeys-in-a-separate-window",
                ),
                key: "",
                enabled: true,
            },
            |app, ui| {
                if ui.button(crate::i18n::text("open-editor")).clicked() {
                    app.pending_actions.push(Action::OpenEditor);
                }
            },
        );
    }
    fn page_about(&mut self, ui: &mut egui::Ui) {
        let dark = self.dark();
        card_frame(dark).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let (badge, _) =
                    ui.allocate_exact_size(egui::vec2(68.0, 68.0), egui::Sense::hover());
                let accent = ui.visuals().selection.bg_fill;
                let p = ui.painter();
                p.rect_filled(badge, egui::CornerRadius::same(14), accent);
                let stroke = egui::Stroke::new(2.0, egui::Color32::WHITE);
                let r1 = egui::Rect::from_min_size(
                    badge.min + egui::vec2(14.0, 16.0),
                    egui::vec2(28.0, 22.0),
                );
                let r2 = egui::Rect::from_min_size(
                    badge.min + egui::vec2(26.0, 28.0),
                    egui::vec2(28.0, 22.0),
                );
                p.rect_stroke(
                    r1,
                    egui::CornerRadius::same(3),
                    stroke,
                    egui::StrokeKind::Inside,
                );
                p.rect_filled(r2, egui::CornerRadius::same(3), accent);
                p.rect_stroke(
                    r2,
                    egui::CornerRadius::same(3),
                    stroke,
                    egui::StrokeKind::Inside,
                );
                ui.label(
                    egui::RichText::new("Windows Virtual Desktop Helper")
                        .size(22.0)
                        .strong(),
                );
                let credit = crate::i18n::format(
                    "version-credit",
                    &[("version", env!("CARGO_PKG_VERSION").into())],
                );
                ui.label(egui::RichText::new(credit).size(12.5).weak());
                ui.add(
                    egui::Label::new(crate::i18n::text(
                        "know-which-desktop-you-re-on-move-between-workspaces-with-tray-icons-des",
                    ))
                    .wrap(),
                );
                ui.horizontal(|ui| {
                    if ui.button(crate::i18n::text("view-on-github")).clicked() {
                        self.pending_actions.push(Action::Link(
                            "https://github.com/dankrusi/WindowsVirtualDesktopHelper",
                        ));
                    }
                    if ui.button(crate::i18n::text("donate")).clicked() {
                        self.pending_actions.push(Action::Link(
                            "https://www.paypal.com/donate/?hosted_button_id=BG5FYMAHFG9V6",
                        ));
                    }
                });
            });
        });
        group_title(ui, crate::i18n::text("support-and-diagnostics"));
        self.row(
            ui,
            RowMeta {
                style: Card,
                title: crate::i18n::text("contact"),
                description: "dan@dankrusi.com",
                key: "",
                enabled: true,
            },
            |app, ui| {
                if ui.button(crate::i18n::text("email-dan")).clicked() {
                    app.pending_actions
                        .push(Action::Link("mailto:dan@dankrusi.com"));
                }
            },
        );
        self.row(
            ui,
            RowMeta {
                style: Card,
                title: crate::i18n::text("report-an-issue"),
                description: crate::i18n::text("share-a-bug-report-or-suggest-an-improvement"),
                key: "",
                enabled: true,
            },
            |app, ui| {
                if ui.button(crate::i18n::text("github-issues")).clicked() {
                    app.pending_actions.push(Action::Link(
                        "https://github.com/dankrusi/WindowsVirtualDesktopHelper/issues",
                    ));
                }
            },
        );
        self.row(
            ui,
            RowMeta {
                style: Card,
                title: crate::i18n::text("application-log"),
                description: crate::i18n::text("view-recent-activity-and-connection-errors"),
                key: "",
                enabled: true,
            },
            |app, ui| {
                if ui.button(crate::i18n::text("show-log")).clicked() {
                    app.pending_actions.push(Action::Log);
                }
            },
        );
        self.row(
            ui,
            RowMeta {
                style: Card,
                title: crate::i18n::text("configuration"),
                description: crate::i18n::text("inspect-settings-colors-and-custom-shortcuts"),
                key: "",
                enabled: true,
            },
            |app, ui| {
                if ui.button(crate::i18n::text("show-configuration")).clicked() {
                    app.pending_actions.push(Action::Page("advanced"));
                }
            },
        );
        group_title(ui, crate::i18n::text("open-source"));
        card_frame(dark).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(egui::RichText::new("Made with Rust and egui").strong());
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "GPL-3.0. VirtualDesktopAPI: MIT. windows-sys: MIT / Apache-2.0. \
                             eframe / egui: MIT / Apache-2.0. uuid: MIT. Fluent, unic-langid, \
                             unicode-segmentation: MIT / Apache-2.0.",
                        )
                        .size(12.0)
                        .weak(),
                    )
                    .wrap(),
                );
                if ui.button(crate::i18n::text("license-and-source")).clicked() {
                    self.pending_actions.push(Action::Link(
                        "https://github.com/dankrusi/WindowsVirtualDesktopHelper",
                    ));
                }
            });
        });
    }
}

impl Drop for SettingsApp {
    fn drop(&mut self) {
        self.auto_preview_at = None;
        self.flush();
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.tick_timers(ctx);
        self.fonts.apply_if_needed(ctx);
        let dark = self.cached_dark;
        let os_dark = self.cached_os_dark;
        let theme = self.settings.get("general.theme");
        let locale = crate::i18n::locale();
        if self.applied_dark != Some(dark) {
            apply_theme(ctx, dark);
            self.applied_dark = Some(dark);
        }
        if self.caption_theme != theme
            || self.caption_locale != locale
            || self.caption_os_dark != os_dark
        {
            super::settings_process::update_caption(&self.settings);
            self.caption_theme = theme.to_string();
            self.caption_locale = locale.to_string();
            self.caption_os_dark = os_dark;
        }
        if ctx.input(|i| i.viewport().close_requested())
            && self.editor.is_open()
            && self.editor.is_dirty()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.editor.request_close();
        }
        let nav_bg = if dark {
            egui::Color32::from_rgb(32, 32, 32)
        } else {
            egui::Color32::from_rgb(240, 240, 240)
        };
        let content_bg = if dark {
            egui::Color32::from_rgb(28, 28, 28)
        } else {
            egui::Color32::from_rgb(245, 245, 245)
        };
        let compact = ctx.screen_rect().width() < 860.0;
        let nav_width = if compact { 168.0 } else { 220.0 };
        egui::SidePanel::left("nav_pane")
            .exact_width(nav_width)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(nav_bg)
                    .inner_margin(egui::Margin::symmetric(10, 16)),
            )
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for (id, label_key) in PAGES {
                        let selected = self.page == id;
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 34.0),
                            egui::Sense::click(),
                        );
                        let key_activate = resp.has_focus()
                            && ui.input(|i| {
                                i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter)
                            });
                        let radius = egui::CornerRadius::same(6);
                        let fill = if selected {
                            if dark {
                                egui::Color32::from_rgb(48, 48, 48)
                            } else {
                                egui::Color32::from_rgb(225, 225, 225)
                            }
                        } else if resp.hovered() {
                            if dark {
                                egui::Color32::from_rgb(40, 40, 40)
                            } else {
                                egui::Color32::from_rgb(232, 232, 232)
                            }
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        if fill != egui::Color32::TRANSPARENT {
                            ui.painter().rect_filled(rect, radius, fill);
                        }
                        if selected {
                            let pill = egui::Rect::from_center_size(
                                egui::pos2(rect.left() + 3.0, rect.center().y),
                                egui::vec2(3.0, 16.0),
                            );
                            ui.painter().rect_filled(
                                pill,
                                egui::CornerRadius::same(2),
                                ui.visuals().selection.bg_fill,
                            );
                        }
                        if resp.has_focus() {
                            ui.painter().rect_stroke(
                                rect,
                                radius,
                                egui::Stroke::new(1.5, ui.visuals().selection.bg_fill),
                                egui::StrokeKind::Inside,
                            );
                        }
                        let text_color = if selected {
                            ui.visuals().strong_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.painter().text(
                            egui::pos2(rect.left() + 14.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            crate::i18n::text(label_key),
                            egui::FontId::proportional(14.0),
                            text_color,
                        );
                        if resp.clicked() || key_activate {
                            self.pending_actions.push(Action::Page(id));
                        }
                    }
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(concat!(
                            "Virtual Desktop Helper ",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .size(11.5)
                        .weak(),
                    );
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(content_bg)
                    .inner_margin(egui::Margin::same(0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .inner_margin(egui::Margin::symmetric(28, 22))
                            .show(ui, |ui| {
                                let max_w = ui.available_width().min(900.0);
                                ui.set_max_width(max_w);
                                ui.spacing_mut().item_spacing.y = 8.0;
                                let title = PAGES
                                    .iter()
                                    .find(|p| p.0 == self.page)
                                    .map(|p| crate::i18n::text(p.1))
                                    .unwrap_or_else(|| crate::i18n::text("general"));
                                let description = match self.page.as_str() {
                                    "tray" => crate::i18n::text(
                                        "know-where-you-are-without-opening-task-view",
                                    ),
                                    "overlays" => crate::i18n::text(
                                        "choose-when-and-where-desktop-names-appear",
                                    ),
                                    "hotkeys" => crate::i18n::text(
                                        "move-between-desktops-without-leaving-the-keyboard",
                                    ),
                                    "advanced" => crate::i18n::text(
                                        "fine-tune-your-setup-and-manage-configuration",
                                    ),
                                    "about" => crate::i18n::text(
                                        "a-little-more-clarity-for-your-windows-desktops",
                                    ),
                                    _ => crate::i18n::text(
                                        "make-your-virtual-desktops-feel-like-home",
                                    ),
                                };
                                ui.label(egui::RichText::new(title).size(26.0).strong());
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(description).size(12.5).weak(),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                                if !self.error.is_empty()
                                    && error_banner(
                                        ui,
                                        crate::i18n::text("change-wasn-t-saved"),
                                        &self.error,
                                        true,
                                    )
                                {
                                    self.error.clear();
                                }
                                match self.page.as_str() {
                                    "tray" => self.page_tray(ui),
                                    "overlays" => self.page_overlays(ui),
                                    "hotkeys" => self.page_hotkeys(ui),
                                    "advanced" => self.page_advanced(ui),
                                    "about" => self.page_about(ui),
                                    _ => self.page_general(ui),
                                }
                                ui.add_space(16.0);
                            });
                    });
            });
        self.run_actions(ctx);
        if let Some(saved) = self.editor.show(ctx, &self.settings, self.parent as HWND) {
            self.accept(saved);
        }
    }
}

pub(super) fn effective_dark(settings: &Settings) -> bool {
    match settings.get("general.theme") {
        "dark" => true,
        "light" => false,
        _ => registry::apps_dark(),
    }
}

pub(super) fn apply_theme(ctx: &egui::Context, dark: bool) {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    if dark {
        visuals.panel_fill = egui::Color32::from_rgb(28, 28, 28);
        visuals.window_fill = egui::Color32::from_rgb(36, 36, 36);
        visuals.extreme_bg_color = egui::Color32::from_rgb(22, 22, 22);
        visuals.selection.bg_fill = egui::Color32::from_rgb(0, 120, 212);
        visuals.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_rgb(56, 56, 56));
    } else {
        visuals.panel_fill = egui::Color32::from_rgb(245, 245, 245);
        visuals.window_fill = egui::Color32::from_rgb(250, 250, 250);
        visuals.extreme_bg_color = egui::Color32::from_rgb(255, 255, 255);
        visuals.selection.bg_fill = egui::Color32::from_rgb(0, 103, 192);
        visuals.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_rgb(220, 220, 220));
    }
    let r = egui::CornerRadius::same(5);
    visuals.widgets.inactive.corner_radius = r;
    visuals.widgets.hovered.corner_radius = r;
    visuals.widgets.active.corner_radius = r;
    ctx.set_visuals(visuals);
}

fn card_frame(dark: bool) -> egui::Frame {
    let (fill, stroke) = if dark {
        (
            egui::Color32::from_rgb(43, 43, 43),
            egui::Color32::from_rgb(58, 58, 58),
        )
    } else {
        (
            egui::Color32::from_rgb(252, 252, 252),
            egui::Color32::from_rgb(226, 226, 226),
        )
    };
    egui::Frame::NONE
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(18, 14))
}

fn group_title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(text).size(14.0).strong());
}

fn toggle_switch(ui: &mut egui::Ui, on: bool, enabled: bool) -> bool {
    let desired = egui::vec2(40.0, 20.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(desired, sense);
    let key_toggle = enabled
        && response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter));
    if ui.is_rect_visible(rect) {
        let dark = ui.visuals().dark_mode;
        let hovered = enabled && response.hovered();
        let accent = ui.visuals().selection.bg_fill;
        let track_fill = if on {
            if !enabled {
                accent.linear_multiply(0.45)
            } else if hovered {
                accent.gamma_multiply(1.12)
            } else {
                accent
            }
        } else if dark {
            if hovered {
                egui::Color32::from_rgb(72, 72, 72)
            } else {
                egui::Color32::from_rgb(58, 58, 58)
            }
        } else if hovered {
            egui::Color32::from_rgb(206, 206, 206)
        } else {
            egui::Color32::from_rgb(220, 220, 220)
        };
        let border = if response.has_focus() {
            accent
        } else if on {
            track_fill
        } else if enabled {
            ui.visuals().weak_text_color()
        } else {
            ui.visuals().weak_text_color().linear_multiply(0.45)
        };
        let radius = egui::CornerRadius::same(10);
        ui.painter().rect_filled(rect, radius, track_fill);
        let stroke_w = if response.has_focus() { 2.0 } else { 1.0 };
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(stroke_w, border),
            egui::StrokeKind::Inside,
        );
        let knob_x = if on {
            rect.right() - 10.0
        } else {
            rect.left() + 10.0
        };
        let knob_color = if on {
            if enabled {
                egui::Color32::WHITE
            } else {
                egui::Color32::from_white_alpha(170)
            }
        } else if enabled {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let knob_r = if hovered { 6.5 } else { 6.0 };
        ui.painter()
            .circle_filled(egui::pos2(knob_x, rect.center().y), knob_r, knob_color);
    }
    response.clicked() || key_toggle
}

pub(super) fn error_banner(ui: &mut egui::Ui, title: &str, message: &str, closable: bool) -> bool {
    let dark = ui.visuals().dark_mode;
    let (bg, border) = if dark {
        (
            egui::Color32::from_rgb(68, 39, 38),
            egui::Color32::from_rgb(138, 68, 66),
        )
    } else {
        (
            egui::Color32::from_rgb(253, 231, 233),
            egui::Color32::from_rgb(225, 160, 165),
        )
    };
    let mut dismissed = false;
    egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(title).strong());
                    ui.add(egui::Label::new(egui::RichText::new(message).size(12.5)).wrap());
                });
                if closable {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("×").clicked() {
                            dismissed = true;
                        }
                    });
                }
            });
        });
    dismissed
}

fn info_banner(ui: &mut egui::Ui, title: &str, message: &str) {
    let _ = info_banner_with_action(ui, title, message, "");
}

fn info_banner_with_action(ui: &mut egui::Ui, title: &str, message: &str, action: &str) -> bool {
    let dark = ui.visuals().dark_mode;
    let (bg, border) = if dark {
        (
            egui::Color32::from_rgb(40, 48, 58),
            egui::Color32::from_rgb(68, 86, 108),
        )
    } else {
        (
            egui::Color32::from_rgb(235, 243, 252),
            egui::Color32::from_rgb(185, 210, 238),
        )
    };
    let mut clicked = false;
    egui::Frame::NONE
        .fill(bg)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let text_w = if action.is_empty() {
                    ui.available_width()
                } else {
                    (ui.available_width() - 96.0).max(120.0)
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(text_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.label(egui::RichText::new(title).strong());
                        ui.add(egui::Label::new(egui::RichText::new(message).size(12.0)).wrap());
                    },
                );
                if !action.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(action).clicked() {
                            clicked = true;
                        }
                    });
                }
            });
        });
    clicked
}

fn switch_preview_changed(before: &Settings, after: &Settings) -> bool {
    DEFAULTS.iter().any(|(key, _)| {
        (*key == "feature.showDesktopSwitchOverlay"
            || key.starts_with("feature.showDesktopSwitchOverlay.")
            || (key.starts_with("theme.overlay.") && *key != "theme.overlay.customSize"))
            && before.get(key) != after.get(key)
    })
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn run() -> Result<(), String> {
    let settings = Settings::load()?;
    let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    if hr < 0 {
        return Err(crate::i18n::format(
            "com-init-error",
            &[("code", format!("{hr:X}").into())],
        ));
    }
    let _apartment = Apartment;
    let width = settings
        .get("ui-width")
        .parse::<f32>()
        .unwrap_or(1080.0)
        .clamp(680.0, 1600.0);
    let height = settings
        .get("ui-height")
        .parse::<f32>()
        .unwrap_or(780.0)
        .clamp(540.0, 2400.0);
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_title(crate::i18n::text("settings-virtual-desktop-helper"))
            .with_inner_size([width, height])
            .with_min_inner_size([680.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Windows Virtual Desktop Helper Settings",
        options,
        Box::new(move |cc| Ok(Box::new(SettingsApp::new(cc, settings)))),
    )
    .map_err(|e| format!("Settings could not start: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_preview_tracks_effective_switch_settings_only() {
        let before = Settings {
            config: BTreeMap::new(),
            arguments: BTreeMap::new(),
            path: Default::default(),
        };
        for (key, value, expected) in [
            ("theme.overlay.width", "600", true),
            ("theme.overlay.roundedCorners", "false", true),
            (
                "feature.showDesktopSwitchOverlay.position",
                "topcenter",
                true,
            ),
            ("feature.showDesktopSwitchOverlay.duration", "4000", true),
            ("feature.showDesktopSwitchOverlay", "false", true),
            ("theme.overlay.customSize", "true", false),
            ("theme.status.width", "600", false),
            ("feature.showDesktopStatusOverlay", "true", false),
            ("theme.overlay.width", "480", false),
        ] {
            let mut after = before.clone();
            after.set(key, value);
            assert_eq!(switch_preview_changed(&before, &after), expected, "{key}");
        }
        let mut overridden = before.clone();
        overridden
            .arguments
            .insert("theme.overlay.width".into(), "800".into());
        let mut after = overridden.clone();
        after.set("theme.overlay.width", "600");
        assert!(!switch_preview_changed(&overridden, &after));
    }
}
