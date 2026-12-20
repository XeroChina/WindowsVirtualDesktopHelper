//! A short looping demo for the Tray icons page: open the hidden icons flyout, then drag
//! the helper's icons onto the taskbar as Previous, number, initial, Next.
use super::tray_preview::{color_image, DESKTOP_BLUE};
use eframe::egui;
use std::time::{Duration, Instant};

pub struct TrayAnimation {
    time: f64,
    last_frame: Option<Instant>,
    animated: bool,
    cursor_tex: Option<egui::TextureHandle>,
    icon_tex: Vec<egui::TextureHandle>,
    icons_revision: u64,
}

const WIDTH: f64 = 520.;
const HEIGHT: f64 = 230.;
const TASKBAR_TOP: f64 = 182.;
const TASKBAR_HEIGHT: f64 = 48.;
const FRAME: f64 = 0.04;
const LOOP: f64 = 12.;
const REST: (f64, f64) = (430., 110.);
/// Wi-Fi, volume and battery sit in 32-wide cells from here; the clock follows them.
const SYSTEM_ICONS: f64 = 342.;
const ROW: f64 = 206.;
/// Dropped icons always land right next to Wi-Fi, like pinning a tray icon in Windows.
const DROP: (f64, f64) = (SYSTEM_ICONS - 16., ROW);
/// The Show hidden icons arrow before any icon is pinned: just left of Wi-Fi.
const CHEVRON: (f64, f64) = DROP;
/// The flyout opens above the arrow's starting place.
const FLYOUT: (f64, f64, f64, f64) = (CHEVRON.0 - 68., 78., 136., 96.);
/// Flyout cells (column, row) where each icon starts; deliberately out of order.
const SOURCE: [(f64, f64); 4] = [(0., 1.), (2., 0.), (1., 1.), (0., 0.)];
// Moments in the loop, in seconds.
const OPEN: f64 = 1.5;
const FIRST_DRAG: f64 = 1.9;
const DRAG: f64 = 1.8;
const CLOSE: f64 = FIRST_DRAG + 4. * DRAG;
const RETURNED: f64 = CLOSE + 1.1;
const FADE: f64 = LOOP - 0.6;

fn cell((column, row): (f64, f64)) -> (f64, f64) {
    (FLYOUT.0 + 28. + 40. * column, FLYOUT.1 + 28. + 40. * row)
}
/// Centre of pinned icon `index` when `pinned` icons (fractional while room opens) sit
/// between the arrow and Wi-Fi; the newest is always next to Wi-Fi.
fn pinned_x(index: usize, pinned: f64) -> f64 {
    DROP.0 - 32. * (pinned - 1. - index as f64)
}
fn progress(t: f64, start: f64, duration: f64) -> f64 {
    let x = ((t - start) / duration).clamp(0., 1.);
    x * x * (3. - 2. * x)
}
fn mix(a: (f64, f64), b: (f64, f64), x: f64) -> (f64, f64) {
    (a.0 + (b.0 - a.0) * x, a.1 + (b.1 - a.1) * x)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Icon {
    InFlyout,
    Dragging(f64, f64),
    Pinned(f64),
}
#[derive(Debug, PartialEq)]
struct Scene {
    cursor: (f64, f64),
    pressed: bool,
    flyout: f64,
    chevron: f64,
    chevron_hover: bool,
    pinned_opacity: f64,
    icons: [Icon; 4],
}
fn scene(t: f64) -> Scene {
    let mut cursor = mix(REST, CHEVRON, progress(t, 0.6, 0.8));
    let mut pressed = (1.4..1.6).contains(&t);
    // Room for each icon opens while it is dragged in, before it is dropped.
    let pinned: f64 = (0..4)
        .map(|i| progress(t, FIRST_DRAG + DRAG * i as f64 + 1., 0.5))
        .sum();
    let mut icons = [Icon::InFlyout; 4];
    for (i, icon) in icons.iter_mut().enumerate() {
        let start = FIRST_DRAG + DRAG * i as f64;
        let source = cell(SOURCE[i]);
        if t >= start {
            cursor = mix(
                if i == 0 { CHEVRON } else { DROP },
                source,
                progress(t, start, 0.6),
            );
        }
        if (start + 0.6..start + 0.8).contains(&t) {
            pressed = true;
        }
        if t >= start + 0.8 {
            cursor = mix(source, DROP, progress(t, start + 0.8, 0.8));
            if t < start + 1.6 {
                pressed = true;
                *icon = Icon::Dragging(cursor.0, cursor.1);
            } else {
                *icon = Icon::Pinned(pinned_x(i, pinned));
            }
        }
    }
    if t >= CLOSE + 0.3 {
        cursor = mix(DROP, REST, progress(t, CLOSE + 0.3, 0.8));
    }
    // At the end the pinned icons fade where they are and the arrow slides back to Wi-Fi.
    let reset = progress(t, FADE, 0.6);
    Scene {
        cursor,
        pressed,
        flyout: progress(t, OPEN, 0.3) * (1. - progress(t, CLOSE, 0.3)),
        chevron: CHEVRON.0 - 32. * pinned * (1. - reset),
        chevron_hover: (1.2..FIRST_DRAG).contains(&t),
        pinned_opacity: 1. - reset,
        icons,
    }
}
/// The next moment worth drawing, skipping stretches where nothing moves.
fn next_time(t: f64) -> f64 {
    if t < 0.6 {
        0.6
    } else if (RETURNED..FADE).contains(&t) {
        FADE
    } else if t + FRAME >= LOOP {
        0.
    } else {
        t + FRAME
    }
}

fn animations_enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let mut enabled = 1i32;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        )
    };
    ok == 0 || enabled != 0
}

fn with_alpha(color: egui::Color32, opacity: f64) -> egui::Color32 {
    let alpha = (opacity.clamp(0., 1.) * 255.).round() as u8;
    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

impl TrayAnimation {
    pub fn new() -> Self {
        let animated = animations_enabled();
        Self {
            time: if animated { 0. } else { RETURNED },
            last_frame: None,
            animated,
            cursor_tex: None,
            icon_tex: Vec::new(),
            icons_revision: 0,
        }
    }
    pub fn invalidate(&mut self) {
        self.icons_revision = self.icons_revision.wrapping_add(1);
        self.icon_tex.clear();
    }
    pub fn show(&mut self, ui: &mut egui::Ui, dark: bool, icons: &[egui::ColorImage]) {
        if self.animated {
            let now = Instant::now();
            if let Some(prev) = self.last_frame {
                let dt = now.duration_since(prev).as_secs_f64();
                self.time = (self.time + dt) % LOOP;
            }
            self.last_frame = Some(now);
            let next = next_time(self.time);
            let wait = if next == 0. { FRAME } else { next - self.time };
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(wait.max(FRAME)));
        }
        let cursor_tex = self.cursor_tex.get_or_insert_with(|| {
            ui.ctx().load_texture(
                "tray_anim_cursor",
                cursor_image(),
                egui::TextureOptions::LINEAR,
            )
        });
        if self.icon_tex.len() != icons.len() {
            let rev = self.icons_revision;
            self.icon_tex = icons
                .iter()
                .enumerate()
                .map(|(i, img)| {
                    ui.ctx().load_texture(
                        format!("tray_anim_icon_{rev}_{i}"),
                        img.clone(),
                        egui::TextureOptions::LINEAR,
                    )
                })
                .collect();
        }
        let avail_w = ui.available_width().max(120.0) as f64;
        let scale = (avail_w / WIDTH).min(230.0 / HEIGHT);
        let draw_size = egui::vec2((WIDTH * scale) as f32, (HEIGHT * scale) as f32);
        let (canvas, _) = ui.allocate_exact_size(draw_size, egui::Sense::hover());
        let painter = ui.painter().with_clip_rect(canvas);
        let s = scale as f32;
        let origin = canvas.min;
        let pt = |x: f64, y: f64| origin + egui::vec2(x as f32 * s, y as f32 * s);
        let rc = |x: f64, y: f64, w: f64, h: f64| {
            egui::Rect::from_min_size(pt(x, y), egui::vec2(w as f32 * s, h as f32 * s))
        };
        let scene = scene(self.time);
        let (fg, bar, flyout_bg, hover) = if dark {
            (
                egui::Color32::from_rgb(240, 240, 240),
                egui::Color32::from_rgb(32, 32, 32),
                egui::Color32::from_rgb(44, 44, 44),
                egui::Color32::from_rgb(60, 60, 60),
            )
        } else {
            (
                egui::Color32::from_rgb(25, 25, 25),
                egui::Color32::from_rgb(243, 243, 243),
                egui::Color32::from_rgb(249, 249, 249),
                egui::Color32::from_rgb(225, 225, 225),
            )
        };
        let radius = |r: f32| egui::CornerRadius::same((r * s).round().max(1.0) as u8);
        painter.rect_filled(canvas, radius(8.0), DESKTOP_BLUE);
        painter.rect_filled(
            rc(0., TASKBAR_TOP, WIDTH, TASKBAR_HEIGHT),
            egui::CornerRadius::ZERO,
            bar,
        );
        // Show hidden icons chevron button.
        let chev_rect = rc(scene.chevron - 16., CHEVRON.1 - 16., 32., 32.);
        painter.rect_filled(
            chev_rect,
            radius(4.0),
            if scene.chevron_hover { hover } else { bar },
        );
        let cc = chev_rect.center();
        let chev_stroke = egui::Stroke::new((1.4 * s).max(1.0), fg);
        painter.line_segment(
            [
                cc + egui::vec2(-4.5 * s, 2.0 * s),
                cc + egui::vec2(0.0, -2.5 * s),
            ],
            chev_stroke,
        );
        painter.line_segment(
            [
                cc + egui::vec2(0.0, -2.5 * s),
                cc + egui::vec2(4.5 * s, 2.0 * s),
            ],
            chev_stroke,
        );
        // Simple vector system tray icons: Wi-Fi bars, speaker, battery.
        let wifi_c = pt(SYSTEM_ICONS + 16., ROW);
        let sys_stroke = egui::Stroke::new((1.2 * s).max(1.0), fg);
        for (i, h) in [3.0, 5.5, 8.0].into_iter().enumerate() {
            let x = wifi_c.x + (i as f32 - 1.0) * 3.5 * s;
            painter.line_segment(
                [
                    egui::pos2(x, wifi_c.y + 4.0 * s),
                    egui::pos2(x, wifi_c.y + (4.0 - h) * s),
                ],
                sys_stroke,
            );
        }
        let vol_c = pt(SYSTEM_ICONS + 32. + 16., ROW);
        painter.rect_filled(
            egui::Rect::from_center_size(
                vol_c + egui::vec2(-2.5 * s, 0.0),
                egui::vec2(4.0 * s, 5.5 * s),
            ),
            egui::CornerRadius::ZERO,
            fg,
        );
        painter.line_segment(
            [
                vol_c + egui::vec2(1.5 * s, -2.5 * s),
                vol_c + egui::vec2(1.5 * s, 2.5 * s),
            ],
            sys_stroke,
        );
        painter.line_segment(
            [
                vol_c + egui::vec2(4.0 * s, -4.0 * s),
                vol_c + egui::vec2(4.0 * s, 4.0 * s),
            ],
            sys_stroke,
        );
        let bat_rect = egui::Rect::from_center_size(
            pt(SYSTEM_ICONS + 64. + 16., ROW),
            egui::vec2(13.0 * s, 7.5 * s),
        );
        painter.rect_stroke(bat_rect, radius(1.0), sys_stroke, egui::StrokeKind::Inside);
        let fill_rect = egui::Rect::from_min_max(
            bat_rect.min + egui::vec2(2.0 * s, 2.0 * s),
            egui::pos2(bat_rect.right() - 4.0 * s, bat_rect.bottom() - 2.0 * s),
        );
        painter.rect_filled(fill_rect, egui::CornerRadius::ZERO, fg);
        // Clock.
        painter.text(
            pt(478., ROW),
            egui::Align2::CENTER_CENTER,
            "12:00",
            egui::FontId::proportional((12.0 * s).max(8.0)),
            fg,
        );
        // Hidden icons flyout.
        if scene.flyout > 0.01 {
            let flyout_rect = rc(FLYOUT.0, FLYOUT.1, FLYOUT.2, FLYOUT.3);
            painter.rect_filled(
                flyout_rect,
                radius(8.0),
                with_alpha(flyout_bg, scene.flyout),
            );
            painter.rect_stroke(
                flyout_rect,
                radius(8.0),
                egui::Stroke::new(
                    0.75,
                    with_alpha(egui::Color32::from_rgb(128, 128, 128), scene.flyout),
                ),
                egui::StrokeKind::Inside,
            );
            let muted = with_alpha(fg, scene.flyout * 0.65);
            for (pos, is_circle) in [((1., 0.), true), ((2., 1.), false)] {
                let (cx, cy) = cell(pos);
                let center = pt(cx, cy);
                if is_circle {
                    painter.circle_stroke(center, 6.0 * s, egui::Stroke::new(1.4 * s, muted));
                } else {
                    painter.rect_stroke(
                        egui::Rect::from_center_size(center, egui::vec2(12.0 * s, 12.0 * s)),
                        radius(2.0),
                        egui::Stroke::new(1.4 * s, muted),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        // The helper's icons draw last so a dragged icon passes over everything else.
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        for (i, tex) in self.icon_tex.iter().enumerate().take(4) {
            let ((x, y), opacity, icon_scale) = match scene.icons[i] {
                Icon::InFlyout => (cell(SOURCE[i]), scene.flyout, 1.),
                Icon::Dragging(x, y) => ((x + 4., y + 4.), 1., 1.15),
                Icon::Pinned(x) => ((x, ROW), scene.pinned_opacity, 1.),
            };
            if opacity <= 0.01 {
                continue;
            }
            let size = 20.0 * s * icon_scale as f32;
            let rect = egui::Rect::from_center_size(pt(x, y), egui::vec2(size, size));
            let tint =
                egui::Color32::from_white_alpha((opacity.clamp(0., 1.) * 255.).round() as u8);
            painter.image(tex.id(), rect, uv, tint);
        }
        if scene.pressed && self.animated {
            painter.circle_stroke(
                pt(scene.cursor.0, scene.cursor.1),
                11.0 * s,
                egui::Stroke::new((2.0 * s).max(1.0), with_alpha(egui::Color32::WHITE, 0.8)),
            );
        }
        if self.animated {
            let rect = rc(scene.cursor.0, scene.cursor.1, 14., 21.);
            painter.image(cursor_tex.id(), rect, uv, egui::Color32::WHITE);
        }
        painter.rect_stroke(
            canvas,
            radius(8.0),
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
            egui::StrokeKind::Inside,
        );
    }
}

/// A classic arrow pointer, white with a dark outline, drawn at 2x for a 14 x 21 DIP image.
fn cursor_image() -> egui::ColorImage {
    const W: i32 = 28;
    const H: i32 = 42;
    let shape = [
        (1.5, 1.5),
        (1.5, 33.5),
        (9.5, 26.),
        (15., 38.5),
        (20., 36.5),
        (14.5, 24.5),
        (24.5, 24.5),
    ];
    let inside = |x: f64, y: f64| {
        let mut hit = false;
        for i in 0..shape.len() {
            let (ax, ay) = shape[i];
            let (bx, by) = shape[(i + 1) % shape.len()];
            if (ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay) {
                hit = !hit;
            }
        }
        hit
    };
    // Points at least `r` inside every edge form the white fill.
    let inner = |x: f64, y: f64| {
        let r = 2.2;
        (0..8).all(|k| {
            let a = k as f64 * std::f64::consts::FRAC_PI_4;
            inside(x + r * a.cos(), y + r * a.sin())
        })
    };
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for py in 0..H {
        for px in 0..W {
            let (mut outer_hits, mut inner_hits) = (0u32, 0u32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = px as f64 + (sx as f64 + 0.5) / 4.;
                    let y = py as f64 + (sy as f64 + 0.5) / 4.;
                    if inside(x, y) {
                        outer_hits += 1;
                        if inner(x, y) {
                            inner_hits += 1;
                        }
                    }
                }
            }
            // Premultiplied ARGB: coverage is alpha, the white fill is the colour.
            let alpha = outer_hits * 255 / 16;
            let white = inner_hits * 255 / 16;
            pixels.push(alpha << 24 | white << 16 | white << 8 | white);
        }
    }
    color_image(W, H, &pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn demo_opens_the_flyout_and_pins_icons_in_order() {
        let start = scene(0.);
        assert_eq!(start.icons, [Icon::InFlyout; 4]);
        assert_eq!(start.flyout, 0.);
        assert_eq!(start.cursor, REST);
        // The arrow starts right next to Wi-Fi.
        assert_eq!(start.chevron + 16., SYSTEM_ICONS);
        let open = scene(FIRST_DRAG);
        assert_eq!(open.flyout, 1.);
        assert_eq!(open.cursor, CHEVRON);
        let second = scene(FIRST_DRAG + DRAG + 1.2);
        assert!(matches!(second.icons[0], Icon::Pinned(_)));
        assert!(matches!(second.icons[1], Icon::Dragging(..)));
        assert_eq!(second.icons[2], Icon::InFlyout);
        let done = scene(RETURNED);
        assert_eq!(done.flyout, 0.);
        assert_eq!(done.cursor, REST);
        // Previous, number, initial, Next from left to right, the last next to Wi-Fi,
        // with the arrow pushed left of them all.
        let xs: Vec<f64> = done
            .icons
            .iter()
            .map(|icon| match icon {
                Icon::Pinned(x) => *x,
                other => panic!("not pinned: {other:?}"),
            })
            .collect();
        assert_eq!(xs, [DROP.0 - 96., DROP.0 - 64., DROP.0 - 32., DROP.0]);
        assert_eq!(done.chevron, DROP.0 - 128.);
        let restart = scene(LOOP);
        assert_eq!(restart.pinned_opacity, 0.);
        assert_eq!(restart.chevron, CHEVRON.0);
    }
    #[test]
    fn room_opens_before_each_drop() {
        // Halfway through the first drag the arrow has not moved yet...
        assert_eq!(scene(FIRST_DRAG + 1.).chevron, CHEVRON.0);
        // ...and it has made a full icon of room just before the drop.
        assert_eq!(scene(FIRST_DRAG + 1.55).chevron, CHEVRON.0 - 32.);
        // An already pinned icon slides left while the next one comes in.
        let before = scene(FIRST_DRAG + DRAG + 0.9);
        let after = scene(FIRST_DRAG + DRAG + 1.55);
        assert_eq!(before.icons[0], Icon::Pinned(DROP.0));
        assert_eq!(after.icons[0], Icon::Pinned(DROP.0 - 32.));
    }
    #[test]
    fn idle_stretches_are_skipped_and_the_loop_restarts() {
        assert_eq!(next_time(0.), 0.6);
        assert_eq!(next_time(RETURNED), FADE);
        assert_eq!(next_time(LOOP - FRAME / 2.), 0.);
        assert!((next_time(2.) - (2. + FRAME)).abs() < 1e-9);
    }
    #[test]
    fn cursor_has_a_white_fill_and_dark_outline() {
        let image = cursor_image();
        let pixel = |x: usize, y: usize| image.pixels[y * 28 + x];
        assert_eq!(
            pixel(6, 20),
            egui::Color32::from_rgba_premultiplied(255, 255, 255, 255)
        );
        assert_eq!(
            [pixel(1, 20).r(), pixel(1, 20).g(), pixel(1, 20).b()],
            [0, 0, 0]
        );
        assert_eq!(pixel(27, 0).a(), 0);
    }
}
