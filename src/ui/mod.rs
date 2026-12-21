mod colors;
mod config_editor;
pub mod overlay;
pub mod rename_dialog;
pub mod settings;
pub mod settings_process;
pub mod shortcut_capture;
pub mod tray;
mod tray_animation;
mod tray_preview;
use crate::platform::{registry, wide};
use crate::settings::Settings;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::WindowsAndMessaging::*,
};
pub fn dark(s: &Settings) -> bool {
    match s.get("general.theme") {
        "dark" => true,
        "light" => false,
        _ => registry::dark(),
    }
}
pub unsafe fn theme(hwnd: HWND, dark: bool) {
    let mode = i32::from(dark);
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
        (&mode as *const i32).cast(),
        4,
    );
    let corner = 2i32;
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE as u32,
        (&corner as *const i32).cast(),
        4,
    );
}
pub fn parse_color(s: &str) -> Option<u32> {
    let s = s.trim().to_lowercase();
    if let Some((_, value)) = colors::COLORS.iter().find(|(name, _)| *name == s) {
        return Some(*value);
    }
    let hex = s.strip_prefix('#')?;
    let hex = if hex.len() == 3 {
        hex.chars().flat_map(|c| [c, c]).collect::<String>()
    } else if hex.len() == 6 {
        hex.to_string()
    } else {
        return None;
    };
    u32::from_str_radix(&hex, 16)
        .ok()
        .map(|rgb| ((rgb & 255) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 255))
}
pub fn color(s: &str, default: u32) -> u32 {
    parse_color(s).unwrap_or(default)
}
pub fn parse_font_spec(spec: &str) -> (&str, &'static str) {
    let mut parts = spec.split(',').map(str::trim);
    let family = parts.next().unwrap_or("");
    let (mut light, mut bold, mut italic) = (false, false, false);
    for token in parts {
        for word in token.split_whitespace() {
            if word.eq_ignore_ascii_case("light") {
                light = true;
            } else if word.eq_ignore_ascii_case("bold") {
                bold = true;
            } else if word.eq_ignore_ascii_case("italic") {
                italic = true;
            }
        }
    }
    let style = match (bold, italic, light) {
        (true, true, _) => "bold-italic",
        (true, false, _) => "bold",
        (false, true, _) => "italic",
        (false, false, true) => "light",
        _ => "",
    };
    (family, style)
}
pub fn format_font_spec(family: &str, style: &str) -> String {
    let family = family.trim();
    match style {
        "light" => format!("{family}, Light"),
        "bold" => format!("{family}, Bold"),
        "italic" => format!("{family}, Italic"),
        "bold-italic" => format!("{family}, Bold, Italic"),
        _ => family.to_string(),
    }
}
pub fn installed_font_families() -> Vec<String> {
    use std::collections::BTreeSet;
    unsafe extern "system" fn callback(
        lf: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        data: isize,
    ) -> i32 {
        let lf = &*lf;
        let len = lf
            .lfFaceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(lf.lfFaceName.len());
        if len > 0 {
            let name = String::from_utf16_lossy(&lf.lfFaceName[..len]);
            if !name.starts_with('@') {
                (*(data as *mut BTreeSet<String>)).insert(name);
            }
        }
        1
    }
    let mut names = BTreeSet::<String>::new();
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if !dc.is_null() {
            let mut lf: LOGFONTW = std::mem::zeroed();
            lf.lfCharSet = DEFAULT_CHARSET as u8;
            EnumFontFamiliesExW(
                dc,
                &lf,
                Some(callback),
                (&mut names as *mut BTreeSet<String>) as isize,
                0,
            );
            ReleaseDC(std::ptr::null_mut(), dc);
        }
    }
    let mut list: Vec<String> = names.into_iter().collect();
    list.sort_by_key(|a| a.to_lowercase());
    list
}
unsafe fn create_font(name: &str, size: i32, quality: u8) -> HFONT {
    let (family, style) = parse_font_spec(name);
    let weight = match style {
        "bold" | "bold-italic" => 700,
        "light" => 300,
        _ => 400,
    };
    let italic = u32::from(matches!(style, "italic" | "bold-italic"));
    CreateFontW(
        -size,
        0,
        0,
        0,
        weight,
        italic,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        quality as u32,
        DEFAULT_PITCH as u32,
        wide(family).as_ptr(),
    )
}
/// Installed Windows script fonts to try, in order. Chinese, Japanese and Korean
/// share Han characters but draw many of them differently, so the font for the
/// app's language comes first and its readers see familiar glyph forms.
fn fallback_fonts(locale: &str) -> [&'static str; 6] {
    let mut fonts = [
        "Microsoft YaHei UI",
        "Microsoft JhengHei UI",
        "Yu Gothic UI",
        "Malgun Gothic",
        "Segoe UI",
        "Segoe UI Symbol",
    ];
    let preferred = locale
        .replace('_', "-")
        .parse::<unic_langid::LanguageIdentifier>()
        .ok()
        .and_then(|id| match id.language.as_str() {
            "ja" => Some(2),
            "ko" => Some(3),
            // Traditional Chinese by script, or by region when no script is given.
            "zh" if id.script.is_some_and(|s| s.as_str() == "Hant")
                || (id.script.is_none()
                    && id
                        .region
                        .is_some_and(|r| matches!(r.as_str(), "TW" | "HK" | "MO"))) =>
            {
                Some(1)
            }
            _ => None,
        });
    // Move the preferred font to the front, keeping the others in their order.
    if let Some(index) = preferred {
        fonts[..=index].rotate_right(1);
    }
    fonts
}
/// GDI does not consistently link fonts while rasterizing into a DIB. Keep the
/// requested face when it covers the text, otherwise try installed Windows
/// script fonts. Checking glyph coverage also rejects unavailable font faces
/// that the font mapper silently substituted. No settings are rewritten.
pub unsafe fn font(name: &str, size: i32, label: &str, quality: u8) -> HFONT {
    let requested = create_font(name, size, quality);
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    if dc.is_null() || requested.is_null() {
        if !dc.is_null() {
            DeleteDC(dc);
        }
        return requested;
    }
    // GetGlyphIndices operates on UTF-16 code units, not shaped supplementary
    // characters. Let Windows shape those rather than treating their surrogates
    // as missing glyphs. Combining marks are retained in the rendered label.
    let chars: Vec<_> = label
        .chars()
        .filter(|c| {
            !c.is_control()
                && *c as u32 <= 0xffff
                && !matches!(*c as u32, 0x200c..=0x200f | 0xfe00..=0xfe0f)
        })
        .map(|c| c as u16)
        .collect();
    let missing = |font: HFONT| {
        let previous = SelectObject(dc, font);
        let mut glyphs = vec![0; chars.len()];
        let result = GetGlyphIndicesW(
            dc,
            chars.as_ptr(),
            chars.len() as i32,
            glyphs.as_mut_ptr(),
            GGI_MARK_NONEXISTING_GLYPHS,
        );
        SelectObject(dc, previous);
        if result == GDI_ERROR as u32 {
            usize::MAX
        } else {
            glyphs.iter().filter(|g| **g == 0xffff).count()
        }
    };
    let mut best = requested;
    let mut missing_count = missing(best);
    if missing_count != 0 {
        let suffix = name.split_once(',').map_or("", |(_, style)| style);
        for fallback in fallback_fonts(crate::i18n::locale()) {
            let candidate = create_font(&format!("{fallback},{suffix}"), size, quality);
            if candidate.is_null() {
                continue;
            }
            let count = missing(candidate);
            if count < missing_count {
                DeleteObject(best);
                best = candidate;
                missing_count = count;
            } else {
                DeleteObject(candidate);
            }
            if missing_count == 0 {
                break;
            }
        }
    }
    DeleteDC(dc);
    best
}
pub unsafe fn text(dc: HDC, s: &str, rect: RECT, color: u32, font: HFONT, flags: u32) {
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, color);
    let old = SelectObject(dc, font);
    let mut rect = rect;
    let w = wide(s);
    DrawTextW(dc, w.as_ptr(), (w.len() - 1) as i32, &mut rect, flags);
    SelectObject(dc, old);
}
pub unsafe fn fill(dc: HDC, rect: &RECT, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(dc, rect, b);
    DeleteObject(b);
}
pub unsafe fn open_url(hwnd: HWND, url: &str) {
    windows_sys::Win32::UI::Shell::ShellExecuteW(
        hwnd,
        wide("open").as_ptr(),
        wide(url).as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

#[cfg(test)]
mod tests {
    use super::{fallback_fonts, format_font_spec, parse_font_spec};
    #[test]
    fn font_spec_parses_combined_styles_and_formats_cleanly() {
        assert_eq!(parse_font_spec("Segoe UI"), ("Segoe UI", ""));
        assert_eq!(parse_font_spec("Segoe UI, Light"), ("Segoe UI", "light"));
        assert_eq!(parse_font_spec("Segoe UI, Bold"), ("Segoe UI", "bold"));
        assert_eq!(parse_font_spec("Segoe UI, Italic"), ("Segoe UI", "italic"));
        assert_eq!(
            parse_font_spec("Segoe UI, Bold, Italic"),
            ("Segoe UI", "bold-italic")
        );
        assert_eq!(
            parse_font_spec("Segoe UI, Bold Italic"),
            ("Segoe UI", "bold-italic")
        );
        assert_eq!(format_font_spec("Segoe UI", ""), "Segoe UI");
        assert_eq!(format_font_spec("Segoe UI", "light"), "Segoe UI, Light");
        assert_eq!(
            format_font_spec("Segoe UI", "bold-italic"),
            "Segoe UI, Bold, Italic"
        );
    }
    #[test]
    fn fallback_fonts_prefer_the_app_language_script() {
        // Each language's font moves to the front; the rest keep their order.
        assert_eq!(
            fallback_fonts("ja")[..3],
            [
                "Yu Gothic UI",
                "Microsoft YaHei UI",
                "Microsoft JhengHei UI"
            ]
        );
        assert_eq!(fallback_fonts("ko")[0], "Malgun Gothic");
        assert_eq!(fallback_fonts("ko")[4], "Segoe UI");
        assert_eq!(
            fallback_fonts("zh-Hant")[..2],
            ["Microsoft JhengHei UI", "Microsoft YaHei UI"]
        );
        assert_eq!(fallback_fonts("zh_TW")[0], "Microsoft JhengHei UI");
        assert_eq!(fallback_fonts("zh-Hans-HK")[0], "Microsoft YaHei UI");
        // Other languages keep the default order, led by Simplified Chinese.
        for locale in ["en-US", "it", "zh-Hans", "not a locale"] {
            assert_eq!(fallback_fonts(locale)[0], "Microsoft YaHei UI", "{locale}");
        }
    }
}
