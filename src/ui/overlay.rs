use crate::{platform::wide, settings::Settings};
use std::{sync::Once, time::Instant};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::*,
        Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
        WindowsAndMessaging::*,
    },
};

const WM_MOUSELEAVE: u32 = 0x02A3;

/// Fades the alpha toward its goal at roughly 60 frames per second.
const FADE_TIMER: usize = 1;
/// Destroys a timed switch overlay once its display time has elapsed.
const HIDE_TIMER: usize = 2;
/// Alpha change per fade frame.
const FADE_STEP: u8 = 20;
/// Posted to the host window when the user right-clicks an interactive status label.
pub const STATUS_MENU: u32 = WM_APP + 40;
/// Posted to the host window with signed desktop-switch steps in `wParam`.
pub const STATUS_WHEEL: u32 = WM_APP + 41;
/// Posted to the host window when the user clicks the left zone of an interactive status label.
pub const STATUS_PREV: u32 = WM_APP + 42;
/// Posted to the host window when the user clicks the right zone of an interactive status label.
pub const STATUS_NEXT: u32 = WM_APP + 43;
/// Posted to the host window when the user double-clicks the center of an interactive status label.
pub const STATUS_MOVE_MENU: u32 = WM_APP + 44;

const HOVER_ACTIVE_MS: u32 = 50;
const HOVER_MOVED_MS: u32 = 200;
const HOVER_IDLE_SHORT_MS: u32 = 500;
const HOVER_IDLE_LONG_MS: u32 = 1000;
const HOVER_PROXIMITY_PX: i32 = 96;

static REGISTER_CLASS: Once = Once::new();

/// One appearance model for real overlay windows and the Settings preview.
#[derive(Clone)]
pub struct Appearance {
    pub width: i32,
    pub height: i32,
    pub offset: i32,
    pub position: String,
    pub fg: u32,
    pub bg: u32,
    pub accent: Option<u32>,
    pub font: String,
    pub font_size: f64,
    pub opacity: u8,
    pub radius: i32,
    pub border: bool,
    pub auto_width: bool,
    pub interactive_zones: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitZone {
    Left,
    Center,
    Right,
}

fn hit_zone(x: i32, width: i32) -> HitZone {
    if width <= 0 {
        HitZone::Center
    } else if x * 4 < width {
        HitZone::Left
    } else if x * 4 >= width * 3 {
        HitZone::Right
    } else {
        HitZone::Center
    }
}

pub fn format_status_label(
    settings: &Settings,
    current: usize,
    total: usize,
    name: &str,
) -> String {
    if settings.bool("feature.showDesktopStatusOverlay.showCount") && total > 0 {
        format!("{}/{total} · {name}", current + 1)
    } else {
        name.to_string()
    }
}

pub fn accent_color(settings: &Settings, index: usize, name: &str) -> Option<u32> {
    if !settings.bool("theme.status.accentBar") {
        return None;
    }
    let number = (index + 1).to_string();
    let mut palette = Vec::new();
    let mut override_color = None;
    for raw in settings.get("theme.status.accentColors").split([',', ';']) {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some((key, value)) = entry.split_once('=') {
            let key = key.trim();
            if key == number || key.eq_ignore_ascii_case(name) {
                if let Some(color) = super::parse_color(value) {
                    override_color = Some(color);
                }
            }
        } else if let Some(color) = super::parse_color(entry) {
            palette.push(color);
        }
    }
    override_color
        .or_else(|| (!palette.is_empty()).then(|| palette[index % palette.len()]))
        .or(Some(0x00d47800))
}

fn clamped_font_px(font_size_pt: f64, height: i32, scale_f: f64) -> i32 {
    let desired = (font_size_pt * 96.0 / 72.0 * scale_f).round().max(1.0) as i32;
    let max_px = ((height as f64) * 0.85)
        .round()
        .min((height - 2).max(1) as f64)
        .max(1.0) as i32;
    desired.min(max_px)
}

struct ZoneMetrics {
    bar_x: f64,
    bar_y: f64,
    bar_w: f64,
    left_pad: i32,
    right_pad: i32,
    chev_half_h: f64,
    chev_half_w: f64,
    left_chev_x: f64,
    right_chev_inset: f64,
}

fn zone_metrics(
    has_accent: bool,
    interactive_zones: bool,
    height: i32,
    scale_f: f64,
) -> ZoneMetrics {
    let hf = height as f64;
    let right_pad_base = (8.0 * scale_f).round().max(4.0) as i32;
    let (bar_x, bar_y, bar_w, left_pad_base) = if has_accent {
        let bx = (8.0 * scale_f).round().clamp(4.0, (hf * 0.5).max(4.0));
        let bw = (3.0 * scale_f).round().clamp(2.0, (hf * 0.22).max(2.0));
        let bg = (6.0 * scale_f).round().max(4.0);
        let by = (hf * 0.16)
            .clamp(2.0, 6.0 * scale_f)
            .min(((hf - bw) * 0.5).max(1.0));
        (bx, by, bw, (bx + bw + bg).round() as i32)
    } else {
        (0.0, 0.0, 0.0, right_pad_base)
    };
    let chev_half_h = (hf * 0.20).clamp(2.4, 5.5 * scale_f);
    let chev_half_w = chev_half_h * 0.55;
    let left_chev_x = if has_accent {
        bar_x + bar_w + (6.0 * scale_f).max(4.0) + chev_half_w
    } else {
        (10.0 * scale_f).max(6.0) + chev_half_w
    };
    let right_chev_inset = (10.0 * scale_f).max(6.0) + chev_half_w;
    let (left_pad, right_pad) = if interactive_zones {
        let gap = (6.0 * scale_f).max(4.0);
        (
            (left_chev_x + chev_half_w + gap).round() as i32,
            (right_chev_inset + chev_half_w + gap).round() as i32,
        )
    } else {
        (left_pad_base, right_pad_base)
    };
    ZoneMetrics {
        bar_x,
        bar_y,
        bar_w,
        left_pad,
        right_pad,
        chev_half_h,
        chev_half_w,
        left_chev_x,
        right_chev_inset,
    }
}

impl Appearance {
    pub fn new(settings: &Settings, status: bool) -> Self {
        let section = if status {
            "theme.status"
        } else {
            "theme.overlay"
        };
        let feature = if status {
            "feature.showDesktopStatusOverlay"
        } else {
            "feature.showDesktopSwitchOverlay"
        };
        let theme = if super::dark(settings) {
            "dark"
        } else {
            "light"
        };
        Self {
            width: settings.int(&format!("{section}.width")),
            height: settings.int(&format!("{section}.height")),
            offset: settings.int(&format!("{section}.offset")),
            position: settings.get(&format!("{feature}.position")).into(),
            fg: super::color(
                settings.get(&format!("{section}.overlayFG.{theme}")),
                0xffffff,
            ),
            bg: super::color(settings.get(&format!("{section}.overlayBG.{theme}")), 0),
            accent: None,
            font: settings.get(&format!("{section}.font")).into(),
            font_size: settings.number(&format!("{section}.fontSize")),
            opacity: if settings.bool(&format!("{feature}.translucent")) {
                153
            } else {
                255
            },
            radius: if settings.bool(&format!("{section}.roundedCorners")) {
                8
            } else {
                0
            },
            border: settings.bool(&format!("{section}.border")),
            auto_width: status && settings.bool("theme.status.autoWidth"),
            interactive_zones: status
                && !settings.bool("feature.showDesktopStatusOverlay.clickThrough"),
        }
    }
    pub fn for_desktop(settings: &Settings, status: bool, index: usize, name: &str) -> Self {
        let mut appearance = Self::new(settings, status);
        if status {
            appearance.accent = accent_color(settings, index, name);
        }
        appearance
    }
    pub fn measure_width(&self, label: &str, dpi: u32, height: i32, scale_f: f64) -> i32 {
        let _ = dpi;
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return (self.width as f64 * scale_f).round() as i32;
            }
            let font_px = clamped_font_px(self.font_size, height, scale_f);
            let font = super::font(&self.font, font_px, label, CLEARTYPE_QUALITY);
            let old = SelectObject(dc, font);
            let mut extent = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let text_w = wide(label);
            DrawTextW(
                dc,
                text_w.as_ptr(),
                (text_w.len() - 1) as i32,
                &mut extent,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            DeleteObject(font);
            DeleteDC(dc);
            let zm = zone_metrics(
                self.accent.is_some(),
                self.interactive_zones,
                height,
                scale_f,
            );
            let extra = (4.0 * scale_f).round() as i32;
            extent.right + zm.left_pad + zm.right_pad + extra
        }
    }
    pub fn bounds(&self, work: RECT, dpi: u32) -> RECT {
        let w = scale(self.width, dpi).min(work.right - work.left).max(1);
        let h = scale(self.height, dpi).min(work.bottom - work.top).max(1);
        let (x, y) = position(work, w, h, scale(self.offset, dpi), &self.position);
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
    pub fn bounds_for_label(&self, work: RECT, dpi: u32, label: &str) -> RECT {
        if !self.auto_width {
            return self.bounds(work, dpi);
        }
        let scale_f = dpi as f64 / 96.0;
        let h = scale(self.height, dpi).min(work.bottom - work.top).max(1);
        let min_w = scale(64, dpi);
        let max_w = (work.right - work.left).max(1);
        let w = self
            .measure_width(label, dpi, h, scale_f)
            .clamp(min_w.min(max_w), max_w);
        let (x, y) = position(work, w, h, scale(self.offset, dpi), &self.position);
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
}

fn rounded_rect_sdf(px: f64, py: f64, left: f64, top: f64, right: f64, bottom: f64, r: f64) -> f64 {
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5;
    let hx = ((right - left) * 0.5 - r).max(0.0);
    let hy = ((bottom - top) * 0.5 - r).max(0.0);
    let dx = (px - cx).abs() - hx;
    let dy = (py - cy).abs() - hy;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

fn rounded_rect_coverage(
    px: f64,
    py: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    r: f64,
) -> f64 {
    let dist = rounded_rect_sdf(px, py, left, top, right, bottom, r);
    (0.5 - dist).clamp(0.0, 1.0)
}

struct DibSurface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

fn colorref_to_rgb(c: u32) -> (f64, f64, f64) {
    (
        (c & 255) as f64,
        ((c >> 8) & 255) as f64,
        ((c >> 16) & 255) as f64,
    )
}

fn segment_dist(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

#[allow(clippy::too_many_arguments)]
fn chevron_coverage(
    px: f64,
    py: f64,
    cx: f64,
    cy: f64,
    half_w: f64,
    half_h: f64,
    half_stroke: f64,
    right: bool,
) -> f64 {
    let dir = if right { 1.0 } else { -1.0 };
    let tip_x = cx + dir * half_w;
    let end_x = cx - dir * half_w;
    let d1 = segment_dist(px, py, end_x, cy - half_h, tip_x, cy);
    let d2 = segment_dist(px, py, tip_x, cy, end_x, cy + half_h);
    let dist = d1.min(d2) - half_stroke;
    (0.5 - dist).clamp(0.0, 1.0)
}

fn render_dib(
    appearance: &Appearance,
    label: &str,
    width: i32,
    height: i32,
    scale_f: f64,
    base_alpha: u8,
    hover_zone: Option<HitZone>,
) -> Option<(DibSurface, *mut u32)> {
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        let full = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        super::fill(dc, &full, appearance.bg);

        let zm = zone_metrics(
            appearance.accent.is_some(),
            appearance.interactive_zones,
            height,
            scale_f,
        );
        let text_left = zm.left_pad.min(width);
        let text_right = (width - zm.right_pad).max(text_left);
        let text_rect = RECT {
            left: text_left,
            top: 0,
            right: text_right,
            bottom: height,
        };
        let font_px = clamped_font_px(appearance.font_size, height, scale_f);
        let font = super::font(&appearance.font, font_px, label, CLEARTYPE_QUALITY);
        super::text(
            dc,
            label,
            text_rect,
            appearance.fg,
            font,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        DeleteObject(font);
        GdiFlush();

        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (width * height) as usize);
        let wf = width as f64;
        let hf = height as f64;
        let radius = ((appearance.radius as f64 * scale_f).round())
            .min(wf * 0.5)
            .min(hf * 0.5);
        let stroke = scale_f.round().max(1.0);
        let (fg_r, fg_g, fg_b) = colorref_to_rgb(appearance.fg);
        let accent_rgb = appearance.accent.map(colorref_to_rgb);
        let bar_h = (hf - zm.bar_y * 2.0).max(zm.bar_w);
        let bar_r = zm.bar_w * 0.5;
        let inner_r = (radius - stroke).max(0.0);
        let left_edge = wf * 0.25;
        let right_edge = wf * 0.75;
        let div_top = (hf * 0.20).clamp(2.0, 8.0 * scale_f);
        let left_cx = zm.left_chev_x.min(left_edge - zm.chev_half_w - 2.0);
        let right_cx = (wf - zm.right_chev_inset).max(right_edge + zm.chev_half_w + 2.0);
        let cy = hf * 0.5;
        let half_stroke = (0.65 * scale_f).clamp(0.55, 1.0);
        let show_chevrons = appearance.interactive_zones && wf >= 64.0;
        let left_chev_alpha = if hover_zone == Some(HitZone::Left) {
            0.95
        } else {
            0.42
        };
        let right_chev_alpha = if hover_zone == Some(HitZone::Right) {
            0.95
        } else {
            0.42
        };
        let left_div_alpha = if matches!(hover_zone, Some(HitZone::Left | HitZone::Center)) {
            0.28
        } else {
            0.18
        };
        let right_div_alpha = if matches!(hover_zone, Some(HitZone::Right | HitZone::Center)) {
            0.28
        } else {
            0.18
        };

        for (i, slot) in pixels.iter_mut().enumerate() {
            let x = (i as i32 % width) as f64 + 0.5;
            let y = (i as i32 / width) as f64 + 0.5;
            let outer = if radius == 0.0 {
                1.0
            } else {
                rounded_rect_coverage(x, y, 0.0, 0.0, wf, hf, radius)
            };
            if outer <= 0.0 {
                *slot = 0;
                continue;
            }
            let src = *slot;
            let mut r = ((src >> 16) & 255) as f64;
            let mut g = ((src >> 8) & 255) as f64;
            let mut b = (src & 255) as f64;

            if appearance.interactive_zones {
                let tint = if x < left_edge {
                    if hover_zone == Some(HitZone::Left) {
                        0.20
                    } else {
                        0.07
                    }
                } else if x >= right_edge {
                    if hover_zone == Some(HitZone::Right) {
                        0.20
                    } else {
                        0.07
                    }
                } else if hover_zone == Some(HitZone::Center) {
                    0.06
                } else {
                    0.0
                };
                if tint > 0.0 {
                    r = r * (1.0 - tint) + fg_r * tint;
                    g = g * (1.0 - tint) + fg_g * tint;
                    b = b * (1.0 - tint) + fg_b * tint;
                }
                if y >= div_top && y <= hf - div_top {
                    let dl = (1.0 - (x - left_edge).abs()).clamp(0.0, 1.0);
                    let dr = (1.0 - (x - right_edge).abs()).clamp(0.0, 1.0);
                    let div_a = (dl * left_div_alpha).max(dr * right_div_alpha);
                    if div_a > 0.0 {
                        r = r * (1.0 - div_a) + fg_r * div_a;
                        g = g * (1.0 - div_a) + fg_g * div_a;
                        b = b * (1.0 - div_a) + fg_b * div_a;
                    }
                }
                if show_chevrons {
                    let lc = chevron_coverage(
                        x,
                        y,
                        left_cx,
                        cy,
                        zm.chev_half_w,
                        zm.chev_half_h,
                        half_stroke,
                        false,
                    ) * left_chev_alpha;
                    let rc = chevron_coverage(
                        x,
                        y,
                        right_cx,
                        cy,
                        zm.chev_half_w,
                        zm.chev_half_h,
                        half_stroke,
                        true,
                    ) * right_chev_alpha;
                    let cov = lc.max(rc);
                    if cov > 0.0 {
                        r = r * (1.0 - cov) + fg_r * cov;
                        g = g * (1.0 - cov) + fg_g * cov;
                        b = b * (1.0 - cov) + fg_b * cov;
                    }
                }
            }

            if appearance.border {
                let inner_dist =
                    rounded_rect_sdf(x, y, stroke, stroke, wf - stroke, hf - stroke, inner_r);
                let border_cov = (inner_dist + 0.5).clamp(0.0, 1.0);
                if border_cov > 0.0 {
                    r = r * (1.0 - border_cov) + fg_r * border_cov;
                    g = g * (1.0 - border_cov) + fg_g * border_cov;
                    b = b * (1.0 - border_cov) + fg_b * border_cov;
                }
            }
            if let Some((ar, ag, ab)) = accent_rgb {
                let bar_cov = rounded_rect_coverage(
                    x,
                    y,
                    zm.bar_x,
                    zm.bar_y,
                    zm.bar_x + zm.bar_w,
                    zm.bar_y + bar_h,
                    bar_r,
                );
                if bar_cov > 0.0 {
                    r = r * (1.0 - bar_cov) + ar * bar_cov;
                    g = g * (1.0 - bar_cov) + ag * bar_cov;
                    b = b * (1.0 - bar_cov) + ab * bar_cov;
                }
            }

            let alpha = (base_alpha as f64 * outer).round() as u32;
            let pr = ((r.round() as u32).min(255) * alpha / 255) << 16;
            let pg = ((g.round() as u32).min(255) * alpha / 255) << 8;
            let pb = (b.round() as u32).min(255) * alpha / 255;
            *slot = (alpha << 24) | pr | pg | pb;
        }
        Some((DibSurface { dc, bitmap, old }, bits.cast()))
    }
}

/// Rasterize the same GDI + SDF surface at preview resolution; premultiplied BGRA.
pub fn preview_pixels(
    appearance: &Appearance,
    label: &str,
    width: i32,
    height: i32,
    scale_f: f64,
) -> Vec<u32> {
    let Some((_surface, bits)) = render_dib(
        appearance,
        label,
        width,
        height,
        scale_f,
        appearance.opacity,
        None,
    ) else {
        return vec![0; (width * height) as usize];
    };
    unsafe { std::slice::from_raw_parts(bits, (width * height) as usize).to_vec() }
}

unsafe fn present(hwnd: HWND, s: &State) {
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: s.alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let src_pt = POINT { x: 0, y: 0 };
    UpdateLayeredWindow(
        hwnd,
        std::ptr::null_mut(),
        &s.pos,
        &s.size,
        s.surface.dc,
        &src_pt,
        0,
        &blend,
        ULW_ALPHA,
    );
}

fn hover_backoff_ms(any_hovered: bool, near_overlay: bool, moved: bool, idle_ms: u128) -> u32 {
    if any_hovered || (moved && near_overlay) {
        HOVER_ACTIVE_MS
    } else if moved {
        HOVER_MOVED_MS
    } else if idle_ms >= 10_000 {
        HOVER_IDLE_LONG_MS
    } else if idle_ms >= 2_000 {
        HOVER_IDLE_SHORT_MS
    } else {
        HOVER_MOVED_MS
    }
}

fn rect_near_point(r: &RECT, pt: POINT, pad: i32) -> bool {
    pt.x >= r.left - pad && pt.x <= r.right + pad && pt.y >= r.top - pad && pt.y <= r.bottom + pad
}

type LayoutSig = (bool, bool, bool, bool, Vec<([i32; 4], u32)>);

pub struct Overlays {
    windows: Vec<HWND>,
    host: HWND,
    live_status: bool,
    hover_fade: bool,
    layout_sig: Option<LayoutSig>,
    last_cursor: POINT,
    last_move: Instant,
}

impl Overlays {
    pub fn new() -> Self {
        Self {
            windows: Vec::new(),
            host: std::ptr::null_mut(),
            live_status: false,
            hover_fade: false,
            layout_sig: None,
            last_cursor: POINT { x: 0, y: 0 },
            last_move: Instant::now(),
        }
    }
    pub fn with_host(host: HWND) -> Self {
        let mut overlays = Self::new();
        overlays.host = host;
        overlays
    }
    pub fn needs_hover_timer(&self) -> bool {
        self.hover_fade && !self.windows.is_empty()
    }
    pub fn poll_hover(&mut self) -> u32 {
        if !self.needs_hover_timer() {
            return 0;
        }
        unsafe {
            let mut cursor = POINT { x: 0, y: 0 };
            if GetCursorPos(&mut cursor) == 0 {
                return HOVER_IDLE_SHORT_MS;
            }
            let moved = cursor.x != self.last_cursor.x || cursor.y != self.last_cursor.y;
            if moved {
                self.last_cursor = cursor;
                self.last_move = Instant::now();
            }
            let mut any_hovered = false;
            let mut near_overlay = false;
            for &hwnd in &self.windows {
                if IsWindow(hwnd) == 0 {
                    continue;
                }
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
                if ptr.is_null() {
                    continue;
                }
                let s = &mut *ptr;
                let hovered = s.hover_fade && PtInRect(&s.bounds, cursor) != 0;
                if hovered {
                    any_hovered = true;
                } else if rect_near_point(&s.bounds, cursor, HOVER_PROXIMITY_PX) {
                    near_overlay = true;
                }
                if hovered != s.hovered {
                    s.hovered = hovered;
                    SetTimer(hwnd, FADE_TIMER, 16, None);
                }
            }
            hover_backoff_ms(
                any_hovered,
                near_overlay,
                moved,
                self.last_move.elapsed().as_millis(),
            )
        }
    }
    pub fn clear(&mut self) {
        self.live_status = false;
        self.hover_fade = false;
        self.layout_sig = None;
        for hwnd in self.windows.drain(..) {
            unsafe {
                if IsWindow(hwnd) != 0 {
                    DestroyWindow(hwnd);
                }
            }
        }
    }
    pub fn show(&mut self, s: &Settings, label: &str, status: bool, duration: Option<u32>) {
        let appearance = Appearance::new(s, status);
        self.show_with_appearance(s, label, status, duration, appearance);
    }
    pub fn show_status(
        &mut self,
        s: &Settings,
        current: usize,
        total: usize,
        name: &str,
        duration: Option<u32>,
    ) {
        let label = format_status_label(s, current, total, name);
        let appearance = Appearance::for_desktop(s, true, current, name);
        self.show_with_appearance(s, &label, true, duration, appearance);
    }
    fn show_with_appearance(
        &mut self,
        s: &Settings,
        label: &str,
        status: bool,
        duration: Option<u32>,
        appearance: Appearance,
    ) {
        unsafe {
            let feature = if status {
                "feature.showDesktopStatusOverlay"
            } else {
                "feature.showDesktopSwitchOverlay"
            };
            let click_through = !status
                || self.host.is_null()
                || s.bool("feature.showDesktopStatusOverlay.clickThrough");
            let hover_fade =
                status && click_through && s.bool("feature.showDesktopStatusOverlay.fadeOnHover");
            let wheel_scroll =
                status && !click_through && s.bool("feature.showDesktopStatusOverlay.wheelScroll");
            let wheel_invert = s.bool("feature.showDesktopStatusOverlay.wheelInvert");
            let all_monitors = s.bool(&format!("{feature}.showOnAllMonitors"));
            let mut monitors = Vec::<(RECT, u32)>::new();
            if all_monitors {
                EnumDisplayMonitors(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    Some(monitor),
                    (&mut monitors as *mut Vec<(RECT, u32)>) as isize,
                );
            } else {
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of_val(&info) as u32;
                let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
                if GetMonitorInfoW(m, &mut info) != 0 {
                    monitors.push((info.rcWork, monitor_dpi(m)));
                }
            }

            let monitor_sig = monitors
                .iter()
                .map(|&(r, dpi)| ([r.left, r.top, r.right, r.bottom], dpi))
                .collect::<Vec<_>>();
            let sig = (status, click_through, hover_fade, wheel_scroll, monitor_sig);
            let mut cursor = POINT { x: 0, y: 0 };
            let has_cursor = GetCursorPos(&mut cursor) != 0;

            // Update permanent status overlays in place when monitor layout matches.
            if status
                && duration.is_none()
                && self.live_status
                && self.layout_sig.as_ref() == Some(&sig)
                && self.windows.len() == monitors.len()
                && self.windows.iter().all(|&h| IsWindow(h) != 0)
            {
                let mut updated = true;
                for (&hwnd, &(r, dpi)) in self.windows.iter().zip(&monitors) {
                    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
                    if ptr.is_null() {
                        updated = false;
                        break;
                    }
                    let bounds = appearance.bounds_for_label(r, dpi, label);
                    let (w, h) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
                    let scale_f = dpi as f64 / 96.0;
                    let hover_zone =
                        if !click_through && has_cursor && PtInRect(&bounds, cursor) != 0 {
                            Some(hit_zone(cursor.x - bounds.left, w))
                        } else {
                            None
                        };
                    let Some((surface, _)) =
                        render_dib(&appearance, label, w, h, scale_f, 255, hover_zone)
                    else {
                        updated = false;
                        break;
                    };
                    let st = &mut *ptr;
                    st.surface = surface;
                    st.appearance = appearance.clone();
                    st.label = label.to_string();
                    st.scale_f = scale_f;
                    st.bounds = bounds;
                    st.pos = POINT {
                        x: bounds.left,
                        y: bounds.top,
                    };
                    st.size = SIZE { cx: w, cy: h };
                    st.target = appearance.opacity;
                    st.hover_fade = hover_fade;
                    st.hover_zone = hover_zone;
                    st.wheel_invert = wheel_invert;
                    st.hovered = hover_fade && has_cursor && PtInRect(&bounds, cursor) != 0;
                    if st.hovered {
                        st.alpha = 0;
                    } else if st.alpha != st.target {
                        st.alpha = st.target;
                    }
                    SetWindowTextW(hwnd, wide(label).as_ptr());
                    present(hwnd, st);
                }
                if updated {
                    self.hover_fade = hover_fade;
                    if has_cursor {
                        self.last_cursor = cursor;
                    }
                    return;
                }
            }

            self.clear();
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide("WVDH.Overlay");
            REGISTER_CLASS.call_once(|| {
                let wc = WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(proc),
                    hInstance: instance,
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                    lpszClassName: class.as_ptr(),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wc);
            });
            let animate = s.bool(&format!("{feature}.animate"));
            for (r, dpi) in &monitors {
                let bounds = appearance.bounds_for_label(*r, *dpi, label);
                let (x, y, w, h) = (
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                );
                let scale_f = *dpi as f64 / 96.0;
                let hover_zone = if !click_through && has_cursor && PtInRect(&bounds, cursor) != 0 {
                    Some(hit_zone(cursor.x - bounds.left, w))
                } else {
                    None
                };
                let Some((surface, _)) =
                    render_dib(&appearance, label, w, h, scale_f, 255, hover_zone)
                else {
                    continue;
                };
                let target = appearance.opacity;
                // A label recreated under the pointer starts hidden instead of flashing in.
                let hovered = hover_fade && has_cursor && PtInRect(&bounds, cursor) != 0;
                let state = Box::new(State {
                    surface,
                    appearance: appearance.clone(),
                    label: label.to_string(),
                    scale_f,
                    bounds,
                    pos: POINT { x, y },
                    size: SIZE { cx: w, cy: h },
                    alpha: if animate || hovered { 0 } else { target },
                    target,
                    host: self.host,
                    click_through,
                    hover_fade,
                    hovered,
                    hover_zone,
                    tracking_leave: false,
                    wheel_scroll,
                    wheel_invert,
                    wheel_delta: 0,
                });
                let ptr = Box::into_raw(state);
                let ex_style = WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | if click_through { WS_EX_TRANSPARENT } else { 0 };
                let hwnd = CreateWindowExW(
                    ex_style,
                    class.as_ptr(),
                    wide(label).as_ptr(),
                    WS_POPUP,
                    x,
                    y,
                    w,
                    h,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    instance,
                    ptr.cast(),
                );
                if hwnd.is_null() {
                    drop(Box::from_raw(ptr));
                    continue;
                }
                let corner = DWMWCP_DONOTROUND;
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&corner as *const i32).cast(),
                    4,
                );
                present(hwnd, &*ptr);
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                if animate && !hovered {
                    SetTimer(hwnd, FADE_TIMER, 16, None);
                }
                if let Some(ms) = duration.filter(|ms| *ms > 0) {
                    SetTimer(hwnd, HIDE_TIMER, ms, None);
                }
                self.windows.push(hwnd);
            }
            self.live_status = status && duration.is_none() && !self.windows.is_empty();
            self.hover_fade = hover_fade && !self.windows.is_empty();
            self.layout_sig = self.live_status.then_some(sig);
            if has_cursor {
                self.last_cursor = cursor;
            }
            self.last_move = Instant::now();
        }
    }
}

impl Drop for Overlays {
    fn drop(&mut self) {
        self.clear();
    }
}

struct State {
    surface: DibSurface,
    appearance: Appearance,
    label: String,
    scale_f: f64,
    bounds: RECT,
    pos: POINT,
    size: SIZE,
    alpha: u8,
    target: u8,
    host: HWND,
    click_through: bool,
    hover_fade: bool,
    hovered: bool,
    hover_zone: Option<HitZone>,
    tracking_leave: bool,
    wheel_scroll: bool,
    wheel_invert: bool,
    wheel_delta: i32,
}

unsafe extern "system" fn monitor(m: HMONITOR, _: HDC, _: *mut RECT, data: isize) -> i32 {
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of_val(&info) as u32;
    if GetMonitorInfoW(m, &mut info) != 0 {
        (*(data as *mut Vec<(RECT, u32)>)).push((info.rcWork, monitor_dpi(m)));
    }
    1
}

unsafe fn monitor_dpi(m: HMONITOR) -> u32 {
    let (mut x, mut y) = (96, 96);
    if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) < 0 {
        96
    } else {
        x.max(96)
    }
}

fn scale(value: i32, dpi: u32) -> i32 {
    ((value as i64 * dpi as i64 + 48) / 96) as i32
}

pub fn position(r: RECT, w: i32, h: i32, offset: i32, pos: &str) -> (i32, i32) {
    let x = if pos.ends_with("left") {
        r.left + offset
    } else if pos.ends_with("right") {
        r.right - w - offset
    } else {
        r.left + (r.right - r.left - w) / 2
    };
    let y = if pos.starts_with("top") {
        r.top + offset
    } else if pos.starts_with("bottom") {
        r.bottom - h - offset
    } else {
        r.top + (r.bottom - r.top - h) / 2
    };
    (x.clamp(r.left, r.right - w), y.clamp(r.top, r.bottom - h))
}

/// Move one fade frame toward the goal without overshooting it.
fn fade_step(alpha: u8, goal: u8) -> u8 {
    if alpha < goal {
        alpha.saturating_add(FADE_STEP).min(goal)
    } else {
        alpha.saturating_sub(FADE_STEP).max(goal)
    }
}

/// Convert raw WM_MOUSEWHEEL delta into signed desktop-switch steps.
/// Scrolling up (positive delta) switches backward unless inverted.
fn wheel_steps(acc: &mut i32, delta: i16, invert: bool) -> i32 {
    let notch = WHEEL_DELTA as i32;
    *acc += delta as i32;
    let steps = *acc / notch;
    *acc -= steps * notch;
    if invert {
        steps
    } else {
        -steps
    }
}

unsafe fn set_hover_zone(hwnd: HWND, s: &mut State, zone: Option<HitZone>) {
    if zone == s.hover_zone {
        return;
    }
    s.hover_zone = zone;
    if let Some((surface, _)) = render_dib(
        &s.appearance,
        &s.label,
        s.size.cx,
        s.size.cy,
        s.scale_f,
        255,
        s.hover_zone,
    ) {
        s.surface = surface;
        present(hwnd, s);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    if msg == WM_NCCREATE {
        let cs = &*(l as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as _);
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    match msg {
        WM_NCHITTEST => {
            if (*ptr).click_through {
                HTTRANSPARENT as isize
            } else {
                HTCLIENT as isize
            }
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_SETCURSOR => {
            let s = &*ptr;
            if (l as u16) as u32 == HTCLIENT && !s.click_through {
                let cursor_id = if matches!(s.hover_zone, Some(HitZone::Left | HitZone::Right)) {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                SetCursor(LoadCursorW(std::ptr::null_mut(), cursor_id));
                1
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_MOUSEMOVE => {
            let s = &mut *ptr;
            if !s.click_through {
                let x = (l as u16) as i16 as i32;
                set_hover_zone(hwnd, s, Some(hit_zone(x, s.size.cx)));
                if !s.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme) != 0 {
                        s.tracking_leave = true;
                    }
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let s = &mut *ptr;
            s.tracking_leave = false;
            set_hover_zone(hwnd, s, None);
            0
        }
        WM_LBUTTONUP => {
            let s = &*ptr;
            if !s.click_through && !s.host.is_null() {
                let x = (l as u16) as i16 as i32;
                let y = ((l >> 16) as u16) as i16 as i32;
                if 0 <= x && x < s.size.cx && 0 <= y && y < s.size.cy {
                    match hit_zone(x, s.size.cx) {
                        HitZone::Left => {
                            PostMessageW(s.host, STATUS_PREV, 0, 0);
                        }
                        HitZone::Right => {
                            PostMessageW(s.host, STATUS_NEXT, 0, 0);
                        }
                        HitZone::Center => {}
                    }
                }
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let s = &*ptr;
            if !s.click_through && !s.host.is_null() {
                let x = (l as u16) as i16 as i32;
                let y = ((l >> 16) as u16) as i16 as i32;
                if 0 <= x
                    && x < s.size.cx
                    && 0 <= y
                    && y < s.size.cy
                    && hit_zone(x, s.size.cx) == HitZone::Center
                {
                    PostMessageW(s.host, STATUS_MOVE_MENU, 0, 0);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let s = &*ptr;
            if !s.click_through && !s.host.is_null() {
                PostMessageW(s.host, STATUS_MENU, 0, 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let s = &mut *ptr;
            if !s.click_through && s.wheel_scroll && !s.host.is_null() {
                let delta = ((w >> 16) as u16) as i16;
                let steps = wheel_steps(&mut s.wheel_delta, delta, s.wheel_invert);
                if steps != 0 {
                    PostMessageW(s.host, STATUS_WHEEL, steps as isize as usize, 0);
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            let s = &mut *ptr;
            match w {
                HIDE_TIMER => {
                    KillTimer(hwnd, HIDE_TIMER);
                    DestroyWindow(hwnd);
                }
                _ => {
                    let goal = if s.hovered { 0 } else { s.target };
                    s.alpha = fade_step(s.alpha, goal);
                    present(hwnd, s);
                    if s.alpha == goal {
                        KillTimer(hwnd, FADE_TIMER);
                    }
                }
            }
            0
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            DefWindowProcW(hwnd, msg, w, l)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn appearance_presets_offsets_and_preview_alpha_match_overlay_contract() {
        let mut settings = Settings {
            config: Default::default(),
            arguments: Default::default(),
            path: Default::default(),
        };
        settings.set("theme.overlay.width", "small");
        settings.set("theme.overlay.height", "small");
        settings.set("theme.overlay.offset", "24");
        settings.set("feature.showDesktopSwitchOverlay.position", "bottomright");
        let appearance = Appearance::new(&settings, false);
        let work = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        let bounds = appearance.bounds(work, 144);
        assert_eq!(
            (bounds.left, bounds.top, bounds.right, bounds.bottom),
            (-516, 860, -36, 1004)
        );
        let pixels = preview_pixels(&appearance, "", 320, 96, 1.);
        assert_eq!(pixels[0] >> 24, 0);
        assert_eq!(pixels[48 * 320 + 160] >> 24, 153);
        settings.set("theme.overlay.roundedCorners", "false");
        settings.set("feature.showDesktopSwitchOverlay.translucent", "false");
        settings.set("theme.overlay.border", "true");
        let square = Appearance::new(&settings, false);
        let pixels = preview_pixels(&square, "", 320, 96, 1.);
        assert_eq!(pixels[0] >> 24, 255);
        assert_eq!(pixels[0] & 0xffffff, 0xffffff);
        assert_eq!(pixels[48 * 320 + 160] & 0xffffff, 0);
        // The permanent label resolves its own presets and styling independently.
        settings.set("theme.status.width", "large");
        settings.set("theme.status.fontSize", "large");
        let status = Appearance::new(&settings, true);
        assert_eq!(
            (status.width, status.height, status.font_size),
            (340, 40, 16.)
        );
        assert_eq!(status.opacity, 153);
    }
    #[test]
    fn fade_steps_reach_both_goals_without_overshooting() {
        assert_eq!(fade_step(0, 153), 20);
        assert_eq!(fade_step(150, 153), 153);
        assert_eq!(fade_step(153, 0), 133);
        assert_eq!(fade_step(10, 0), 0);
        assert_eq!(fade_step(153, 153), 153);
        let mut alpha = 153;
        let mut frames = 0;
        while alpha != 0 {
            alpha = fade_step(alpha, 0);
            frames += 1;
        }
        assert_eq!(frames, 8);
    }
    #[test]
    fn status_label_and_accent_colors_support_palette_and_overrides() {
        let mut s = Settings {
            config: Default::default(),
            arguments: Default::default(),
            path: Default::default(),
        };
        assert_eq!(format_status_label(&s, 1, 5, "Work"), "Work");
        s.set("feature.showDesktopStatusOverlay.showCount", "true");
        assert_eq!(format_status_label(&s, 1, 5, "Work"), "2/5 · Work");
        assert_eq!(format_status_label(&s, 0, 0, "Work"), "Work");
        assert_eq!(accent_color(&s, 0, "Work"), None);

        s.set("theme.status.accentBar", "true");
        s.set(
            "theme.status.accentColors",
            "#112233, #445566; 2=#ff0000, work=green, invalid",
        );
        assert_eq!(accent_color(&s, 0, "Home"), Some(0x00332211));
        assert_eq!(accent_color(&s, 2, "Home"), Some(0x00332211));
        assert_eq!(accent_color(&s, 1, "Other"), Some(0x000000ff));
        assert_eq!(accent_color(&s, 0, "Work"), Some(0x00008000));
        s.set("theme.status.accentColors", "not-a-color");
        assert_eq!(accent_color(&s, 0, "Home"), Some(0x00d47800));

        // Verify the inset capsule accent bar renders cleanly inside rounded corners.
        s.set("theme.status.roundedCorners", "true");
        s.set("feature.showDesktopStatusOverlay.translucent", "false");
        s.set("theme.status.accentColors", "#ff0000");
        let app = Appearance::for_desktop(&s, true, 0, "Work");
        let pixels = preview_pixels(&app, "", 80, 32, 1.0);
        // Outer top-left corner is transparent; bar sits inset at x=8..11.5, y=6..26.
        assert_eq!(pixels[0] >> 24, 0);
        assert_eq!(pixels[16 * 80 + 9] & 0xffffff, 0xff0000);
        assert_eq!(pixels[16 * 80 + 40] & 0xffffff, 0x000000);
    }
    #[test]
    fn hover_backoff_and_font_clamping_behave_safely() {
        assert_eq!(hover_backoff_ms(true, false, false, 99_000), 50);
        assert_eq!(hover_backoff_ms(false, true, true, 0), 50);
        assert_eq!(hover_backoff_ms(false, false, true, 0), 200);
        assert_eq!(hover_backoff_ms(false, false, false, 500), 200);
        assert_eq!(hover_backoff_ms(false, false, false, 3_000), 500);
        assert_eq!(hover_backoff_ms(false, false, false, 15_000), 1000);
        assert_eq!(clamped_font_px(24.0, 24, 1.0), 20);
        assert_eq!(clamped_font_px(12.0, 15, 1.0), 13);
        assert!(clamped_font_px(1.0, 40, 1.0) >= 1);
    }
    #[test]
    fn wheel_steps_accumulates_fractional_deltas_and_respects_invert() {
        let mut acc = 0;
        assert_eq!(wheel_steps(&mut acc, 60, false), 0);
        assert_eq!(wheel_steps(&mut acc, 60, false), -1);
        assert_eq!(acc, 0);
        assert_eq!(wheel_steps(&mut acc, -120, false), 1);
        assert_eq!(wheel_steps(&mut acc, 240, true), 2);
        assert_eq!(wheel_steps(&mut acc, -180, true), -1);
        assert_eq!(acc, -60);
    }
    #[test]
    fn positions_respect_monitor_origin_and_offset() {
        let r = RECT {
            left: -1920,
            top: -100,
            right: 0,
            bottom: 980,
        };
        assert_eq!(position(r, 250, 40, 10, "topleft"), (-1910, -90));
        assert_eq!(position(r, 250, 40, 10, "bottomright"), (-260, 930));
        assert_eq!(position(r, 250, 40, 0, "middlecenter"), (-1085, 420));
        assert_eq!(scale(100, 144), 150);
        assert_eq!(scale(40, 192), 80);
        assert_eq!(position(r, 250, 40, 5000, "bottomright"), (-1920, -100));
    }
    #[test]
    fn hit_zone_splits_left_center_right_quarters() {
        assert_eq!(hit_zone(0, 100), HitZone::Left);
        assert_eq!(hit_zone(24, 100), HitZone::Left);
        assert_eq!(hit_zone(25, 100), HitZone::Center);
        assert_eq!(hit_zone(74, 100), HitZone::Center);
        assert_eq!(hit_zone(75, 100), HitZone::Right);
        assert_eq!(hit_zone(99, 100), HitZone::Right);
        assert_eq!(hit_zone(0, 0), HitZone::Center);
        assert_eq!(hit_zone(5, -10), HitZone::Center);
    }
    #[test]
    fn interactive_zones_tint_sides_without_changing_click_through() {
        let mut s = Settings {
            config: Default::default(),
            arguments: Default::default(),
            path: Default::default(),
        };
        s.set("feature.showDesktopStatusOverlay.translucent", "false");
        s.set("theme.status.roundedCorners", "false");
        s.set("theme.status.border", "false");
        s.set("theme.status.accentBar", "false");
        s.set("feature.showDesktopStatusOverlay.clickThrough", "true");
        let passive = Appearance::new(&s, true);
        let passive_px = preview_pixels(&passive, "", 120, 32, 1.0);
        assert_eq!(passive_px[16 * 120 + 4] & 0xffffff, 0x000000);
        assert_eq!(passive_px[16 * 120 + 60] & 0xffffff, 0x000000);

        s.set("feature.showDesktopStatusOverlay.clickThrough", "false");
        let interactive = Appearance::new(&s, true);
        assert!(interactive.interactive_zones);
        let interactive_px = preview_pixels(&interactive, "", 120, 32, 1.0);
        assert!((interactive_px[16 * 120 + 4] & 0xff) > 0);
        assert_eq!(interactive_px[16 * 120 + 60] & 0xffffff, 0x000000);
        assert!((interactive_px[16 * 120 + 115] & 0xff) > 0);
    }
}
