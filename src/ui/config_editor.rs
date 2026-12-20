//! A dedicated egui viewport window with a local draft and explicit, validated saves.
mod document;

use crate::settings::Settings;
use document::Document;
use eframe::egui;
use windows_sys::Win32::Foundation::HWND;

const TITLE: &str = "configuration-virtual-desktop-helper";

pub(super) struct EditorWindow {
    open: bool,
    document: Option<Document>,
    error: String,
    confirm_close: bool,
    just_saved: bool,
    focus_requested: bool,
    caption_theme: String,
    caption_locale: String,
    caption_os_dark: bool,
}

impl EditorWindow {
    pub fn new() -> Self {
        Self {
            open: false,
            document: None,
            error: String::new(),
            confirm_close: false,
            just_saved: false,
            focus_requested: false,
            caption_theme: String::new(),
            caption_locale: String::new(),
            caption_os_dark: false,
        }
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn is_dirty(&self) -> bool {
        self.document.as_ref().is_some_and(Document::dirty)
    }
    pub fn open(&mut self, settings: &Settings) {
        if self.open {
            self.focus_requested = true;
            return;
        }
        self.document = Some(Document::new(settings));
        self.error.clear();
        self.confirm_close = false;
        self.just_saved = false;
        self.open = true;
        self.focus_requested = true;
        self.caption_theme.clear();
        self.caption_locale.clear();
    }
    pub fn request_close(&mut self) {
        if !self.open {
            return;
        }
        if self.is_dirty() {
            self.confirm_close = true;
            self.focus_requested = true;
        } else {
            self.close();
        }
    }
    fn close(&mut self) {
        self.open = false;
        self.document = None;
        self.error.clear();
        self.confirm_close = false;
        self.just_saved = false;
        self.focus_requested = false;
    }
    fn save(&mut self, latest: &Settings, parent: HWND) -> Option<Settings> {
        let document = self.document.as_mut()?;
        if !document.dirty() {
            return None;
        }
        let result = document.candidate(latest).and_then(|candidate| {
            super::settings_process::publish(&candidate, parent)?;
            Ok(candidate)
        });
        match result {
            Ok(candidate) => {
                document.saved(&candidate);
                self.error.clear();
                self.just_saved = true;
                self.caption_theme.clear();
                self.caption_locale.clear();
                Some(candidate)
            }
            Err(error) => {
                self.error = error;
                None
            }
        }
    }
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        latest: &Settings,
        parent: HWND,
    ) -> Option<Settings> {
        if !self.open {
            return None;
        }
        let mut saved = None;
        let title = crate::i18n::text(TITLE).to_string();
        let builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([960.0, 720.0])
            .with_min_inner_size([640.0, 480.0]);
        let viewport_id = egui::ViewportId::from_hash_of("wvdh_config_editor");
        ctx.show_viewport_immediate(viewport_id, builder, |vctx, _class| {
            let dark = super::settings::effective_dark(latest);
            let os_dark = crate::platform::registry::apps_dark();
            let theme = latest.get("general.theme");
            let locale = crate::i18n::locale();
            super::settings::apply_theme(vctx, dark);
            if self.caption_theme != theme
                || self.caption_locale != locale
                || self.caption_os_dark != os_dark
            {
                super::settings_process::update_caption_for(2, latest);
                self.caption_theme = theme.to_string();
                self.caption_locale = locale.to_string();
                self.caption_os_dark = os_dark;
            }
            if self.focus_requested {
                vctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                vctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.focus_requested = false;
            }
            let save_shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
            if !self.confirm_close && vctx.input_mut(|i| i.consume_shortcut(&save_shortcut)) {
                if let Some(candidate) = self.save(latest, parent) {
                    saved = Some(candidate);
                }
            }
            if vctx.input(|i| i.viewport().close_requested()) {
                if self.is_dirty() {
                    vctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.confirm_close = true;
                } else {
                    self.close();
                    return;
                }
            }
            let bg = vctx.style().visuals.panel_fill;
            egui::TopBottomPanel::top("editor_header")
                .frame(
                    egui::Frame::NONE
                        .fill(bg)
                        .inner_margin(egui::Margin::symmetric(24, 16)),
                )
                .show(vctx, |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.label(
                            egui::RichText::new(crate::i18n::text("configuration-editor"))
                                .size(22.0)
                                .strong(),
                        );
                        ui.label(
                            egui::RichText::new(latest.path.to_string_lossy().as_ref())
                                .size(12.0)
                                .weak(),
                        );
                        if !self.error.is_empty() {
                            ui.add_space(8.0);
                            super::settings::error_banner(
                                ui,
                                crate::i18n::text("configuration-wasn-t-saved"),
                                &self.error,
                                false,
                            );
                        }
                    });
                });
            let dirty = self.is_dirty();
            let mut want_close = false;
            let mut want_save = false;
            egui::TopBottomPanel::bottom("editor_footer")
                .frame(
                    egui::Frame::NONE
                        .fill(bg)
                        .inner_margin(egui::Margin::symmetric(24, 16)),
                )
                .show(vctx, |ui| {
                    ui.horizontal(|ui| {
                        let status = if dirty {
                            crate::i18n::text("unsaved-changes")
                        } else if self.just_saved {
                            crate::i18n::text("saved")
                        } else {
                            ""
                        };
                        if !status.is_empty() {
                            ui.label(egui::RichText::new(status).size(12.5).weak());
                        }
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                let accent = ui.visuals().selection.bg_fill;
                                let save_btn = egui::Button::new(
                                    egui::RichText::new(crate::i18n::text("save-ctrl-s"))
                                        .color(if dirty {
                                            egui::Color32::WHITE
                                        } else {
                                            ui.visuals().weak_text_color()
                                        }),
                                )
                                .fill(if dirty {
                                    accent
                                } else {
                                    ui.visuals().widgets.inactive.weak_bg_fill
                                })
                                .min_size(egui::vec2(116.0, 30.0));
                                if ui.add_enabled(dirty, save_btn).clicked() {
                                    want_save = true;
                                }
                                let close_btn = egui::Button::new(crate::i18n::text("close"))
                                    .min_size(egui::vec2(84.0, 30.0));
                                if ui.add(close_btn).clicked() {
                                    want_close = true;
                                }
                            },
                        );
                    });
                });
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(bg)
                        .inner_margin(egui::Margin::symmetric(24, 0)),
                )
                .show(vctx, |ui| {
                    if let Some(document) = self.document.as_mut() {
                        let edit_bg = if dark {
                            egui::Color32::from_rgb(30, 30, 30)
                        } else {
                            egui::Color32::from_rgb(255, 255, 255)
                        };
                        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
                        egui::Frame::NONE
                            .fill(edit_bg)
                            .stroke(stroke)
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                egui::ScrollArea::both().auto_shrink([false, false]).show(
                                    ui,
                                    |ui| {
                                        let response = ui.add_sized(
                                            ui.available_size(),
                                            egui::TextEdit::multiline(&mut document.text)
                                                .code_editor()
                                                .frame(false)
                                                .desired_width(f32::INFINITY),
                                        );
                                        if response.changed() {
                                            self.just_saved = false;
                                            self.error.clear();
                                        }
                                    },
                                );
                            });
                    }
                });
            if want_save && !self.confirm_close {
                if let Some(candidate) = self.save(latest, parent) {
                    saved = Some(candidate);
                }
            }
            if want_close {
                self.request_close();
            }
            if self.confirm_close {
                let mut action: Option<u8> = None;
                egui::Window::new(crate::i18n::text("save-your-changes"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .show(vctx, |ui| {
                        ui.label(crate::i18n::text(
                            "you-have-unsaved-changes-to-the-configuration",
                        ));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui.button(crate::i18n::text("save")).clicked() {
                                action = Some(1);
                            }
                            if ui.button(crate::i18n::text("discard")).clicked() {
                                action = Some(2);
                            }
                            if ui.button(crate::i18n::text("keep-editing")).clicked() {
                                action = Some(3);
                            }
                        });
                    });
                match action {
                    Some(1) => {
                        self.confirm_close = false;
                        if let Some(candidate) = self.save(latest, parent) {
                            saved = Some(candidate);
                            self.close();
                        }
                    }
                    Some(2) => self.close(),
                    Some(3) => self.confirm_close = false,
                    _ => {}
                }
            }
            if !self.open {
                vctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        saved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, fs};

    #[test]
    fn editor_validates_saves_and_protects_unsaved_drafts() {
        let path = std::env::temp_dir().join(format!(
            "wvdh-editor-{}-{}.config",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut settings = Settings {
            config: BTreeMap::new(),
            arguments: BTreeMap::new(),
            path: path.clone(),
        };
        settings.set("theme.overlay.width", "480");
        settings.save().unwrap();

        let mut editor = EditorWindow::new();
        assert!(!editor.is_open());
        editor.open(&settings);
        assert!(editor.is_open());
        assert!(!editor.is_dirty());

        // Closing a clean editor closes immediately.
        editor.request_close();
        assert!(!editor.is_open());

        // Reopen and make an invalid edit.
        editor.open(&settings);
        editor.document.as_mut().unwrap().edit("invalid".into());
        assert!(editor.is_dirty());
        assert!(editor.save(&settings, std::ptr::null_mut()).is_none());
        assert!(!editor.error.is_empty());

        // Requesting close on a dirty draft asks for confirmation instead of closing.
        editor.request_close();
        assert!(editor.is_open());
        assert!(editor.confirm_close);

        // Correcting and saving writes to disk and clears dirty state.
        let valid = "theme.overlay.width: \"600\"\ncustom.note: \"ok\"\n".to_string();
        editor.document.as_mut().unwrap().edit(valid);
        editor.error.clear();
        editor.confirm_close = false;
        let saved = editor.save(&settings, std::ptr::null_mut()).unwrap();
        assert_eq!(saved.int("theme.overlay.width"), 600);
        assert_eq!(saved.get("custom.note"), "ok");
        assert!(!editor.is_dirty());
        let file = crate::settings::parse(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["theme.overlay.width"], "600");
        assert_eq!(file["custom.note"], "ok");

        fs::remove_file(path).unwrap();
    }
}
