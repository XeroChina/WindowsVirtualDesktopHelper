//! Settings uses the same selection and pixels as the tray, with event-driven desktop updates.
use super::tray;
use crate::{
    platform::{desktop::Snapshot, events::DESKTOP_CHANGED, recovery::DesktopConnection, wide},
    settings::Settings,
};
use eframe::egui;
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

const PREVIEW_RETRY: usize = 7;
pub const DESKTOP_BLUE: egui::Color32 = egui::Color32::from_rgb(28, 57, 89);

/// Previews show Previous on the left and Next on the right, with the desktop number and
/// initial between them. Windows decides the real tray order; this is the suggested layout.
fn preview_order(id: u32) -> u32 {
    match id {
        3 => 0,
        4 => 3,
        5 => 4,
        id => id,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    Change,
    Restart,
    Retry,
}

struct OverlayLayer {
    rect_norm: egui::Rect,
    texture: egui::TextureHandle,
}

struct MonitorLayout {
    screen: RECT,
    work: RECT,
    taskbar: RECT,
}

pub struct Preview {
    snapshot: Option<Snapshot>,
    observer: Option<Observer>,
    icon_images: Vec<(u32, egui::ColorImage)>,
    icon_textures: Vec<(u32, egui::TextureHandle)>,
    overlay_cache: Vec<OverlayLayer>,
    anim_cache: Option<(bool, Vec<egui::ColorImage>)>,
    layout: MonitorLayout,
    textures_dirty: bool,
    desktop_cache_dirty: bool,
    metrics: tray::Metrics,
}

impl Preview {
    pub fn new(settings: &Settings, changed: impl Fn(Option<Refresh>) + 'static) -> Self {
        let mut result = Self {
            snapshot: None,
            observer: Observer::new(changed).ok(),
            icon_images: Vec::new(),
            icon_textures: Vec::new(),
            overlay_cache: Vec::new(),
            anim_cache: None,
            layout: monitor_layout(),
            textures_dirty: true,
            desktop_cache_dirty: true,
            metrics: tray::metrics(),
        };
        result.refresh(settings, Refresh::Change);
        result
    }
    pub fn refresh(&mut self, settings: &Settings, reason: Refresh) {
        if let Some(connection) = self
            .observer
            .as_mut()
            .and_then(|observer| observer.connection.as_mut())
        {
            match reason {
                Refresh::Restart => connection.restart(),
                Refresh::Retry if !connection.retry_due(PREVIEW_RETRY) => return,
                _ => {}
            }
            self.snapshot = connection.snapshot().ok();
        }
        self.render(settings);
    }
    pub fn render(&mut self, settings: &Settings) {
        self.metrics = tray::metrics();
        self.layout = monitor_layout();
        self.icon_images = self
            .snapshot
            .as_ref()
            .map(|snap| {
                tray::icon_specs(settings, snap)
                    .into_iter()
                    .map(|(id, label, enabled)| {
                        let pixels = tray::pixels(&label, settings, enabled, id >= 3, self.metrics);
                        (
                            id,
                            color_image(self.metrics.size, self.metrics.size, &pixels),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.icon_images.sort_by_key(|(id, _)| preview_order(*id));
        self.anim_cache = Some(self.build_animation_input(settings));
        self.textures_dirty = true;
        self.desktop_cache_dirty = true;
    }
    pub fn desktop_info(&self) -> (usize, usize, &str) {
        self.snapshot
            .as_ref()
            .map(|s| (s.current, s.desktops.len(), s.active().name.as_str()))
            .unwrap_or((0, 1, crate::i18n::text("desktop-preview")))
    }
    pub fn desktop_name(&self) -> &str {
        self.desktop_info().2
    }
    fn ensure_icon_textures(&mut self, ctx: &egui::Context) {
        if !self.textures_dirty {
            return;
        }
        self.icon_textures = self
            .icon_images
            .iter()
            .map(|(id, image)| {
                let handle = ctx.load_texture(
                    format!("tray_icon_{id}"),
                    image.clone(),
                    egui::TextureOptions::LINEAR,
                );
                (*id, handle)
            })
            .collect();
        self.textures_dirty = false;
    }
    fn ensure_overlay_cache(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        layout: &MonitorLayout,
    ) {
        if !self.desktop_cache_dirty {
            return;
        }
        let width = (layout.screen.right - layout.screen.left) as f64;
        let height = (layout.screen.bottom - layout.screen.top) as f64;
        const DETAIL_SCALE: f64 = 2.25;
        let dpi_scale = self.metrics.dpi as f64 / 96.;
        let raster_scale = (1200. / width).min(1.);
        let mut layers = Vec::new();
        for status in [false, true] {
            let feature = if status {
                "feature.showDesktopStatusOverlay"
            } else {
                "feature.showDesktopSwitchOverlay"
            };
            if !settings.bool(feature) {
                continue;
            }
            let (idx, total, name) = self.desktop_info();
            let mut appearance = if status {
                super::overlay::Appearance::for_desktop(settings, true, idx, name)
            } else {
                super::overlay::Appearance::new(settings, false)
            };
            appearance.width = (appearance.width as f64 * DETAIL_SCALE).round() as i32;
            appearance.height = (appearance.height as f64 * DETAIL_SCALE).round() as i32;
            appearance.offset = (appearance.offset as f64 * DETAIL_SCALE).round() as i32;
            appearance.radius = (appearance.radius as f64 * DETAIL_SCALE).round() as i32;
            appearance.font_size *= DETAIL_SCALE;
            let label = if status {
                super::overlay::format_status_label(settings, idx, total, name)
            } else {
                name.to_string()
            };
            let bounds = if status && appearance.auto_width {
                let h = ((appearance.height as f64 * self.metrics.dpi as f64 + 48.0) / 96.0) as i32;
                let h = h.min(layout.work.bottom - layout.work.top).max(1);
                let measured =
                    appearance.measure_width(&label, self.metrics.dpi, h, DETAIL_SCALE * dpi_scale);
                appearance.width = (measured as f64 / (DETAIL_SCALE * dpi_scale)).round() as i32;
                let old_auto = appearance.auto_width;
                appearance.auto_width = false;
                appearance.width = (appearance.width as f64 * DETAIL_SCALE).round() as i32;
                let b = appearance.bounds(layout.work, self.metrics.dpi);
                appearance.auto_width = old_auto;
                b
            } else {
                appearance.bounds(layout.work, self.metrics.dpi)
            };
            let w = (((bounds.right - bounds.left) as f64 * raster_scale).round() as i32).max(1);
            let h = (((bounds.bottom - bounds.top) as f64 * raster_scale).round() as i32).max(1);
            let pixels =
                super::overlay::preview_pixels(&appearance, &label, w, h, dpi_scale * raster_scale);
            let image = color_image(w, h, &pixels);
            let name = if status {
                "overlay_preview_status"
            } else {
                "overlay_preview_switch"
            };
            let texture = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
            let rect_norm = egui::Rect::from_min_max(
                egui::pos2(
                    ((bounds.left - layout.screen.left) as f64 / width) as f32,
                    ((bounds.top - layout.screen.top) as f64 / height) as f32,
                ),
                egui::pos2(
                    ((bounds.right - layout.screen.left) as f64 / width) as f32,
                    ((bounds.bottom - layout.screen.top) as f64 / height) as f32,
                ),
            );
            layers.push(OverlayLayer { rect_norm, texture });
        }
        self.overlay_cache = layers;
        self.desktop_cache_dirty = false;
    }
    pub fn show_tray_hero(&mut self, ui: &mut egui::Ui) {
        let Some(snapshot) = self.snapshot.clone() else {
            ui.label(crate::i18n::text(
                "tray-preview-is-unavailable-until-the-desktop-connection-is-restored",
            ));
            return;
        };
        self.ensure_icon_textures(ui.ctx());
        let size = (self.metrics.size as f64 * 96. / self.metrics.dpi as f64) as f32;
        let strip_bg = if self.metrics.dark {
            egui::Color32::from_rgb(32, 32, 32)
        } else {
            egui::Color32::from_rgb(243, 243, 243)
        };
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(
                egui::RichText::new(crate::i18n::text("current-tray-icons"))
                    .size(18.0)
                    .strong(),
            );
            ui.label(crate::i18n::format(
                "tray-preview-summary",
                &[
                    ("number", (snapshot.current + 1).into()),
                    ("total", (snapshot.desktops.len()).into()),
                    ("name", (snapshot.active().name).to_string().into()),
                ],
            ));
            egui::Frame::NONE
                .fill(strip_bg)
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (_, tex) in &self.icon_textures {
                            let (cell, _) = ui
                                .allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                            let icon_rect =
                                egui::Rect::from_center_size(cell.center(), egui::vec2(size, size));
                            ui.painter().image(
                                tex.id(),
                                icon_rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                egui::Color32::WHITE,
                            );
                        }
                    });
                });
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(crate::i18n::text("icon-detail"))
                    .size(12.0)
                    .weak(),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for (_, tex) in &self.icon_textures {
                    let (box_rect, _) =
                        ui.allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(box_rect, egui::CornerRadius::same(8), strip_bg);
                    let icon_rect =
                        egui::Rect::from_center_size(box_rect.center(), egui::vec2(32.0, 32.0));
                    ui.painter().image(
                        tex.id(),
                        icon_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
            });
        });
    }
    /// Example icons for the arrange demo, styled like the real ones: Previous, number,
    /// initial, Next. They show all four even when some are turned off.
    pub fn animation_input(&mut self, settings: &Settings) -> (bool, Vec<egui::ColorImage>) {
        if let Some(cached) = &self.anim_cache {
            return cached.clone();
        }
        let built = self.build_animation_input(settings);
        self.anim_cache = Some(built.clone());
        built
    }
    fn build_animation_input(&self, settings: &Settings) -> (bool, Vec<egui::ColorImage>) {
        // Match the tray taskbar theme so previews on the Tray page agree visually.
        let metrics = self.metrics;
        let dark = metrics.dark;
        let (number, initial) = self
            .snapshot
            .as_ref()
            .map(|s| {
                (
                    (s.current + 1).to_string(),
                    tray::desktop_initial(settings, &s.active().name),
                )
            })
            .unwrap_or(("2".into(), "W".into()));
        let icons = [
            (settings.get("feature.showPrevNextIcons.prevChar"), true),
            (number.as_str(), false),
            (initial.as_str(), false),
            (settings.get("feature.showPrevNextIcons.nextChar"), true),
        ]
        .into_iter()
        .map(|(label, symbol)| {
            let pixels = tray::pixels(label, settings, true, symbol, metrics);
            color_image(metrics.size, metrics.size, &pixels)
        })
        .collect();
        (dark, icons)
    }
    pub fn show_desktop_preview(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let layout = &self.layout;
        let layout = MonitorLayout {
            screen: layout.screen,
            work: layout.work,
            taskbar: layout.taskbar,
        };
        self.ensure_icon_textures(ui.ctx());
        self.ensure_overlay_cache(ui.ctx(), settings, &layout);
        let screen_w = (layout.screen.right - layout.screen.left) as f32;
        let screen_h = (layout.screen.bottom - layout.screen.top) as f32;
        let aspect = (screen_w / screen_h.max(1.0)).max(0.5);
        let avail_w = ui.available_width().max(120.0);
        let max_h = 300.0_f32;
        let draw_w = avail_w.min(max_h * aspect);
        let draw_h = draw_w / aspect;
        let scale = draw_w / screen_w.max(1.0);
        let dark = self.metrics.dark;
        const DETAIL_SCALE: f32 = 2.25;
        let dpi_scale = self.metrics.dpi as f32 / 96.0;
        let detail_scale = dpi_scale * DETAIL_SCALE;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(
                egui::RichText::new(crate::i18n::text("desktop-appearance"))
                    .size(18.0)
                    .strong(),
            );
            let (canvas, _) =
                ui.allocate_exact_size(egui::vec2(draw_w, draw_h), egui::Sense::hover());
            let painter = ui.painter().with_clip_rect(canvas);
            painter.rect_filled(canvas, egui::CornerRadius::same(8), DESKTOP_BLUE);
            let tb_rect = egui::Rect::from_min_max(
                egui::pos2(
                    canvas.left() + (layout.taskbar.left - layout.screen.left) as f32 * scale,
                    canvas.top() + (layout.taskbar.top - layout.screen.top) as f32 * scale,
                ),
                egui::pos2(
                    canvas.left() + (layout.taskbar.right - layout.screen.left) as f32 * scale,
                    canvas.top() + (layout.taskbar.bottom - layout.screen.top) as f32 * scale,
                ),
            );
            let (bar_bg, fg) = if dark {
                (
                    egui::Color32::from_rgb(32, 32, 32),
                    egui::Color32::from_rgb(240, 240, 240),
                )
            } else {
                (
                    egui::Color32::from_rgb(243, 243, 243),
                    egui::Color32::from_rgb(25, 25, 25),
                )
            };
            painter.rect_filled(
                tb_rect,
                egui::CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: 8,
                    se: 8,
                },
                bar_bg,
            );
            // Simple centered Windows-style 4-pane emblem in the miniature taskbar.
            let win_size = (12.0 * detail_scale * scale).max(4.0);
            let win_center = tb_rect.center();
            let gap = (win_size * 0.12).max(1.0);
            let half = (win_size - gap) * 0.5;
            let accent = egui::Color32::from_rgb(0, 120, 212);
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let c = egui::pos2(
                    win_center.x + dx * (half + gap) * 0.5,
                    win_center.y + dy * (half + gap) * 0.5,
                );
                painter.rect_filled(
                    egui::Rect::from_center_size(c, egui::vec2(half, half)),
                    egui::CornerRadius::ZERO,
                    accent,
                );
            }
            let clock_margin = 24.0 * detail_scale * scale;
            painter.text(
                egui::pos2(tb_rect.right() - clock_margin, tb_rect.center().y),
                egui::Align2::RIGHT_CENTER,
                "12:00",
                egui::FontId::proportional((12.0 * detail_scale * scale).max(7.0)),
                fg,
            );
            let cell_w = 32.0 * detail_scale * scale;
            let icon_px = self.metrics.size as f32 * DETAIL_SCALE * scale;
            let right_edge = tb_rect.right() - 100.0 * detail_scale * scale;
            let count = self.icon_textures.len();
            for (i, (_, tex)) in self.icon_textures.iter().enumerate() {
                let cx = right_edge - (count - i) as f32 * cell_w + cell_w * 0.5;
                let rect = egui::Rect::from_center_size(
                    egui::pos2(cx, tb_rect.center().y),
                    egui::vec2(icon_px, icon_px),
                );
                painter.image(
                    tex.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            for layer in &self.overlay_cache {
                let rect = egui::Rect::from_min_max(
                    egui::pos2(
                        canvas.left() + layer.rect_norm.left() * canvas.width(),
                        canvas.top() + layer.rect_norm.top() * canvas.height(),
                    ),
                    egui::pos2(
                        canvas.left() + layer.rect_norm.right() * canvas.width(),
                        canvas.top() + layer.rect_norm.bottom() * canvas.height(),
                    ),
                );
                painter.image(
                    layer.texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            painter.rect_stroke(
                canvas,
                egui::CornerRadius::same(8),
                egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                egui::StrokeKind::Inside,
            );
            let caption = self
                .snapshot
                .as_ref()
                .map(|snapshot| {
                    crate::i18n::format(
                        "desktop-preview-summary",
                        &[
                            ("number", (snapshot.current + 1).into()),
                            ("total", (snapshot.desktops.len()).into()),
                        ],
                    )
                })
                .unwrap_or_else(|| crate::i18n::text("desktop-preview").into());
            ui.label(egui::RichText::new(caption).size(12.0).weak());
        });
    }
}

fn monitor_layout() -> MonitorLayout {
    let (screen, mut work) = unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of_val(&info) as u32;
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            (info.rcMonitor, info.rcWork)
        } else {
            (
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                },
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1032,
                },
            )
        }
    };
    const DETAIL_SCALE: f64 = 2.25;
    let edge = |distance: i32, limit: i32| {
        ((distance as f64 * DETAIL_SCALE).round() as i32).min(limit / 4)
    };
    work.left = screen.left + edge(work.left - screen.left, screen.right - screen.left);
    work.right = screen.right - edge(screen.right - work.right, screen.right - screen.left);
    work.top = screen.top + edge(work.top - screen.top, screen.bottom - screen.top);
    work.bottom = screen.bottom - edge(screen.bottom - work.bottom, screen.bottom - screen.top);
    let taskbar = if work.bottom < screen.bottom {
        RECT {
            left: screen.left,
            top: work.bottom,
            right: screen.right,
            bottom: screen.bottom,
        }
    } else if work.top > screen.top {
        RECT {
            left: screen.left,
            top: screen.top,
            right: screen.right,
            bottom: work.top,
        }
    } else if work.left > screen.left {
        RECT {
            left: screen.left,
            top: screen.top,
            right: work.left,
            bottom: screen.bottom,
        }
    } else if work.right < screen.right {
        RECT {
            left: work.right,
            top: screen.top,
            right: screen.right,
            bottom: screen.bottom,
        }
    } else {
        RECT {
            left: screen.left,
            top: screen.bottom - 2,
            right: screen.right,
            bottom: screen.bottom,
        }
    };
    MonitorLayout {
        screen,
        work,
        taskbar,
    }
}

/// Convert premultiplied BGRA u32 pixels to an `egui::ColorImage`.
pub(super) fn color_image(width: i32, height: i32, pixels: &[u32]) -> egui::ColorImage {
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for &p in pixels {
        rgba.push(((p >> 16) & 0xff) as u8);
        rgba.push(((p >> 8) & 0xff) as u8);
        rgba.push((p & 0xff) as u8);
        rgba.push(((p >> 24) & 0xff) as u8);
    }
    egui::ColorImage::from_rgba_premultiplied([width as usize, height as usize], &rgba)
}

struct Observer {
    hwnd: HWND,
    connection: Option<DesktopConnection>,
}
struct Callback {
    changed: Box<dyn Fn(Option<Refresh>)>,
    taskbar: u32,
}
impl Observer {
    fn new(changed: impl Fn(Option<Refresh>) + 'static) -> Result<Self, String> {
        unsafe {
            let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            if taskbar == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let class = wide("WVDH.SettingsPreviewObserver");
            let instance = GetModuleHandleW(std::ptr::null());
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            });
            // Set user data after creation so failed creation has a single owner.
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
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
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                Box::into_raw(Box::new(Callback {
                    changed: Box::new(changed),
                    taskbar,
                })) as _,
            );
            Ok(Self {
                hwnd,
                connection: Some(DesktopConnection::new(
                    hwnd,
                    PREVIEW_RETRY,
                    "Settings preview connection",
                )),
            })
        }
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        self.connection = None;
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Callback;
    if !ptr.is_null() {
        if msg == (*ptr).taskbar {
            ((*ptr).changed)(Some(Refresh::Restart));
            return 0;
        }
        match msg {
            DESKTOP_CHANGED | WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DISPLAYCHANGE => {
                ((*ptr).changed)(Some(if msg == DESKTOP_CHANGED && w != 0 {
                    Refresh::Restart
                } else {
                    Refresh::Change
                }))
            }
            WM_TIMER if w == PREVIEW_RETRY => ((*ptr).changed)(Some(Refresh::Retry)),
            super::settings_process::SHOW_ABOUT => ((*ptr).changed)(None),
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, w, l)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_observer_handles_shell_restart_watcher_failure_and_retry() {
        use std::{cell::RefCell, rc::Rc};
        let events = Rc::new(RefCell::new(Vec::new()));
        let recorded = events.clone();
        let observer = Observer::new(move |event| recorded.borrow_mut().push(event)).unwrap();
        unsafe {
            // Only our own invisible test window receives these messages.
            let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            SendMessageW(observer.hwnd, taskbar, 0, 0);
            SendMessageW(observer.hwnd, DESKTOP_CHANGED, 1, 0);
            SendMessageW(observer.hwnd, WM_TIMER, PREVIEW_RETRY, 0);
            SendMessageW(observer.hwnd, DESKTOP_CHANGED, 0, 0);
        }
        assert_eq!(
            *events.borrow(),
            vec![
                Some(Refresh::Restart),
                Some(Refresh::Restart),
                Some(Refresh::Retry),
                Some(Refresh::Change)
            ]
        );
    }
    #[test]
    fn preview_encoding_preserves_alpha_and_color() {
        let image = color_image(2, 2, &[0, 0x80402010, 0xffffffff, 0xff000000]);
        assert_eq!(image.size, [2, 2]);
        assert_eq!(
            image.pixels[0],
            egui::Color32::from_rgba_premultiplied(0, 0, 0, 0)
        );
        assert_eq!(
            image.pixels[1],
            egui::Color32::from_rgba_premultiplied(64, 32, 16, 128)
        );
        assert_eq!(
            image.pixels[2],
            egui::Color32::from_rgba_premultiplied(255, 255, 255, 255)
        );
        assert_eq!(
            image.pixels[3],
            egui::Color32::from_rgba_premultiplied(0, 0, 0, 255)
        );
    }
}
