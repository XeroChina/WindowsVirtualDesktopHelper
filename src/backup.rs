use crate::platform::{
    self,
    desktop::{self, DesktopManager},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

const BACKUP_FILE_NAME: &str = "desktops-backup.json";
const BACKUP_VERSION: u32 = 1;
const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEntry {
    pub name: String,
    pub wallpaper: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopBackup {
    pub version: u32,
    pub current: usize,
    pub desktops: Vec<DesktopEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreSummary {
    pub total: usize,
    pub created: usize,
    pub removed: usize,
    pub wallpaper_applied: usize,
    pub wallpaper_skipped: usize,
    pub active: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Backup(Option<PathBuf>),
    Restore {
        path: Option<PathBuf>,
        prune: bool,
    },
}

pub fn default_path() -> Result<PathBuf, String> {
    Ok(platform::data_dir()?.join(BACKUP_FILE_NAME))
}

pub fn default_path_exists() -> bool {
    platform::data_dir_path().is_some_and(|dir| dir.join(BACKUP_FILE_NAME).is_file())
}

pub fn capture(manager: &DesktopManager) -> Result<DesktopBackup, String> {
    let (entries, current) = manager.raw_desktops()?;
    if entries.is_empty() {
        return Err(crate::i18n::text("desktop-backup-empty").into());
    }
    let desktops = entries
        .into_iter()
        .map(|(name, wallpaper)| DesktopEntry { name, wallpaper })
        .collect();
    Ok(DesktopBackup {
        version: BACKUP_VERSION,
        current,
        desktops,
    })
}

pub fn backup_to(manager: &DesktopManager, path: &Path) -> Result<DesktopBackup, String> {
    let backup = capture(manager)?;
    save_to_file(path, &backup)?;
    Ok(backup)
}

pub fn save_to_file(path: &Path, backup: &DesktopBackup) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = to_json(backup);
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, json.as_bytes()).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(path);
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(path, json.as_bytes()).map_err(|e| e.to_string())
}

pub fn load_from_file(path: &Path) -> Result<DesktopBackup, String> {
    if !path.is_file() {
        return Err(crate::i18n::format(
            "desktop-backup-not-found",
            &[("path", path.to_string_lossy().into_owned().into())],
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    from_json(&text)
}

pub fn restore(
    manager: &DesktopManager,
    backup: &DesktopBackup,
    prune: bool,
) -> Result<RestoreSummary, String> {
    validate_backup(backup)?;
    let target_len = backup.desktops.len();
    let (existing, _) = manager.raw_desktops()?;
    let mut count = existing.len();
    let mut created = 0;
    let mut removed = 0;
    while count < target_len {
        manager.create_desktop()?;
        count += 1;
        created += 1;
    }
    if prune {
        while count > target_len && count > 1 {
            manager.remove_desktop(count - 1)?;
            count -= 1;
            removed += 1;
        }
    }
    let mut wallpaper_applied = 0;
    let mut wallpaper_skipped = 0;
    for (i, entry) in backup.desktops.iter().enumerate() {
        if manager.can_rename() {
            manager.set_desktop_name_or_default(i, &entry.name)?;
        }
        if let Some(wp) = entry.wallpaper.as_deref().filter(|s| !s.is_empty()) {
            if manager.can_set_wallpaper() && Path::new(wp).exists() {
                match manager.set_desktop_wallpaper(i, wp) {
                    Ok(()) => wallpaper_applied += 1,
                    Err(e) => {
                        platform::log(&format!("Skipped wallpaper for desktop {}: {e}", i + 1));
                        wallpaper_skipped += 1;
                    }
                }
            } else {
                platform::log(&format!(
                    "Skipped wallpaper for desktop {} (missing or unsupported): {wp}",
                    i + 1
                ));
                wallpaper_skipped += 1;
            }
        }
    }
    let active = backup.current.min(target_len - 1);
    manager.switch(active)?;
    Ok(RestoreSummary {
        total: target_len,
        created,
        removed,
        wallpaper_applied,
        wallpaper_skipped,
        active,
    })
}

fn validate_backup(backup: &DesktopBackup) -> Result<(), String> {
    if backup.version != BACKUP_VERSION {
        return Err(crate::i18n::format(
            "desktop-backup-invalid",
            &[("error", format!("version {}", backup.version).into())],
        ));
    }
    if backup.desktops.is_empty() {
        return Err(crate::i18n::text("desktop-backup-empty").into());
    }
    for entry in &backup.desktops {
        if !entry.name.trim().is_empty() {
            desktop::normalize_desktop_name(&entry.name)?;
        }
    }
    Ok(())
}

pub fn parse_cli_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Option<CliCommand>, String> {
    let mut mode_backup: Option<Option<PathBuf>> = None;
    let mut mode_restore: Option<Option<PathBuf>> = None;
    let mut prune = false;
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "--backup-desktops" {
            let path = iter
                .peek()
                .filter(|next| !next.starts_with('-'))
                .map(|_| PathBuf::from(iter.next().unwrap()));
            mode_backup = Some(path);
        } else if let Some(val) = arg.strip_prefix("--backup-desktops=") {
            let trimmed = val.trim();
            mode_backup = Some((!trimmed.is_empty()).then(|| PathBuf::from(trimmed)));
        } else if arg == "--restore-desktops" {
            let path = iter
                .peek()
                .filter(|next| !next.starts_with('-'))
                .map(|_| PathBuf::from(iter.next().unwrap()));
            mode_restore = Some(path);
        } else if let Some(val) = arg.strip_prefix("--restore-desktops=") {
            let trimmed = val.trim();
            mode_restore = Some((!trimmed.is_empty()).then(|| PathBuf::from(trimmed)));
        } else if arg == "--prune" {
            prune = true;
        }
    }
    match (mode_backup, mode_restore) {
        (Some(_), Some(_)) => {
            Err("Cannot combine --backup-desktops and --restore-desktops".to_string())
        }
        (Some(path), None) => Ok(Some(CliCommand::Backup(path))),
        (None, Some(path)) => Ok(Some(CliCommand::Restore { path, prune })),
        (None, None) => Ok(None),
    }
}

pub fn attach_parent_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn run_cli(cmd: CliCommand) -> Result<(), String> {
    attach_parent_console();
    if let Ok(settings) = crate::settings::Settings::load() {
        crate::i18n::configure(settings.get("general.language"));
    }
    unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if hr < 0 {
            return Err(format!("CoInitializeEx HRESULT 0x{:08X}", hr as u32));
        }
    }
    let _guard = ComGuard;
    let manager = DesktopManager::connect()?;
    match cmd {
        CliCommand::Backup(opt_path) => {
            let path = match opt_path {
                Some(p) => p,
                None => default_path()?,
            };
            let backup = backup_to(&manager, &path)?;
            let msg = format!(
                "Backed up {} desktops to {}",
                backup.desktops.len(),
                path.display()
            );
            platform::log(&msg);
            println!("{msg}");
        }
        CliCommand::Restore { path, prune } => {
            let path = match path {
                Some(p) => p,
                None => default_path()?,
            };
            let backup = load_from_file(&path)?;
            let summary = restore(&manager, &backup, prune)?;
            let msg = format!(
                "Restored {} desktops from {} \
                 (created={}, removed={}, active={}, wp_ok={}, wp_skip={})",
                summary.total,
                path.display(),
                summary.created,
                summary.removed,
                summary.active + 1,
                summary.wallpaper_applied,
                summary.wallpaper_skipped
            );
            platform::log(&msg);
            println!("{msg}");
        }
    }
    Ok(())
}

// --- Zero-dependency RFC 8259 JSON serializer & parser ---

fn escape_json(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn to_json(backup: &DesktopBackup) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"version\": {},\n", backup.version));
    out.push_str(&format!("  \"current\": {},\n", backup.current));
    out.push_str("  \"desktops\": [\n");
    for (i, entry) in backup.desktops.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str("      \"name\": ");
        escape_json(&entry.name, &mut out);
        if let Some(wp) = entry.wallpaper.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(",\n      \"wallpaper\": ");
            escape_json(wp, &mut out);
        }
        out.push_str("\n    }");
        if i + 1 < backup.desktops.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}\n");
    out
}

#[derive(Debug)]
enum Json {
    Null,
    Bool(bool),
    Number(u64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            src: stripped.as_bytes(),
            pos: 0,
        }
    }
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }
    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }
    fn expect(&mut self, expected: u8) -> Result<(), String> {
        self.skip_ws();
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(format!(
                "expected '{}' at byte {}",
                expected as char, self.pos
            )),
        }
    }
    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(Json::String),
            Some(b't') => self.parse_lit(b"true", Json::Bool(true)),
            Some(b'f') => self.parse_lit(b"false", Json::Bool(false)),
            Some(b'n') => self.parse_lit(b"null", Json::Null),
            Some(b'0'..=b'9') | Some(b'-') => self.parse_number(),
            Some(b) => Err(format!("unexpected '{}' at byte {}", b as char, self.pos)),
            None => Err("unexpected end of JSON".to_string()),
        }
    }
    fn parse_lit(&mut self, lit: &[u8], val: Json) -> Result<Json, String> {
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }
    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|e| e.to_string())?;
        raw.parse::<u64>()
            .map(Json::Number)
            .map_err(|_| format!("invalid integer '{raw}' at byte {start}"))
    }
    fn parse_hex4(&mut self) -> Result<u16, String> {
        let end = self.pos + 4;
        if end > self.src.len() {
            return Err("truncated unicode escape".to_string());
        }
        let raw = std::str::from_utf8(&self.src[self.pos..end]).map_err(|e| e.to_string())?;
        self.pos = end;
        u16::from_str_radix(raw, 16).map_err(|_| format!("invalid unicode escape '\\u{raw}'"))
    }
    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = self
                    .peek()
                    .ok_or_else(|| "truncated escape sequence".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if !self.src[self.pos..].starts_with(b"\\u") {
                                return Err("missing low surrogate".to_string());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate".to_string());
                            }
                            let cp = 0x10000
                                + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid unicode scalar".to_string())?;
                            out.push(ch);
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or_else(|| "invalid unicode scalar".to_string())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("invalid escape '\\{}'", esc as char)),
                }
            } else if b < 0x20 {
                return Err(format!("control byte in string at {}", self.pos));
            } else {
                let tail = std::str::from_utf8(&self.src[self.pos..]).map_err(|e| e.to_string())?;
                let ch = tail.chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated string".to_string())
    }
    fn parse_array(&mut self) -> Result<Json, String> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }
    fn parse_object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            let key = self.parse_string()?;
            self.expect(b':')?;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

pub fn from_json(input: &str) -> Result<DesktopBackup, String> {
    let parse_err = |err: String| {
        crate::i18n::format("desktop-backup-invalid", &[("error", err.into())])
    };
    let mut parser = Parser::new(input);
    let root = parser.parse_value().map_err(parse_err)?;
    parser.skip_ws();
    if parser.pos != parser.src.len() {
        return Err(parse_err("trailing characters".to_string()));
    }
    let Json::Object(map) = root else {
        return Err(parse_err("root must be an object".to_string()));
    };
    let version = match map.get("version") {
        Some(Json::Number(n)) => *n as u32,
        _ => return Err(parse_err("missing version".to_string())),
    };
    let current = match map.get("current") {
        Some(Json::Number(n)) => *n as usize,
        None => 0,
        _ => return Err(parse_err("invalid current index".to_string())),
    };
    let arr = match map.get("desktops") {
        Some(Json::Array(items)) => items,
        _ => return Err(parse_err("missing desktops array".to_string())),
    };
    let mut desktops = Vec::with_capacity(arr.len());
    for item in arr {
        let Json::Object(obj) = item else {
            return Err(parse_err("desktop entry must be an object".to_string()));
        };
        let name = match obj.get("name") {
            Some(Json::String(s)) => s.clone(),
            None | Some(Json::Null) => String::new(),
            _ => return Err(parse_err("invalid desktop name".to_string())),
        };
        let wallpaper = match obj.get("wallpaper") {
            Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Json::String(_)) | Some(Json::Null) | None => None,
            _ => return Err(parse_err("invalid wallpaper path".to_string())),
        };
        desktops.push(DesktopEntry { name, wallpaper });
    }
    let backup = DesktopBackup {
        version,
        current,
        desktops,
    };
    validate_backup(&backup)?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip_handles_cjk_quotes_paths_and_surrogates() {
        let original = DesktopBackup {
            version: 1,
            current: 1,
            desktops: vec![
                DesktopEntry {
                    name: "编程 \"Rust\"".into(),
                    wallpaper: Some(r"C:\Users\Sam\Pics\壁纸.png".into()),
                },
                DesktopEntry {
                    name: "".into(),
                    wallpaper: None,
                },
                DesktopEntry {
                    name: "Media 🎬".into(),
                    wallpaper: Some("D:\\bg\\a\\b.jpg".into()),
                },
            ],
        };
        let encoded = to_json(&original);
        let decoded = from_json(&encoded).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn json_parser_accepts_bom_surrogate_pairs_and_unknown_fields() {
        let raw = concat!(
            "\u{feff}{\n",
            "  \"version\": 1,\n",
            "  \"current\": 0,\n",
            "  \"futureFlag\": true,\n",
            "  \"desktops\": [{\"name\": \"Hi \\uD83D\\uDE00\", \"extra\": null}]\n",
            "}"
        );
        let parsed = from_json(raw).unwrap();
        assert_eq!(parsed.desktops.len(), 1);
        assert_eq!(parsed.desktops[0].name, "Hi 😀");
        assert_eq!(parsed.desktops[0].wallpaper, None);
    }

    #[test]
    fn json_parser_rejects_invalid_backups() {
        assert!(from_json("{\"version\":2,\"desktops\":[{\"name\":\"A\"}]}").is_err());
        assert!(from_json("{\"version\":1,\"desktops\":[]}").is_err());
        assert!(from_json("{\"version\":1,\"desktops\":[{\"name\":\"a\\nb\"}]}").is_err());
        assert!(from_json("{bad").is_err());
        assert!(from_json("{\"version\":1,\"desktops\":[{\"name\":\"A\"}]} trailing").is_err());
    }

    #[test]
    fn cli_args_parse_backup_restore_and_prune() {
        let none = parse_cli_args(["--settings-ui".into()]).unwrap();
        assert_eq!(none, None);

        let b1 = parse_cli_args(["--backup-desktops".into()]).unwrap();
        assert_eq!(b1, Some(CliCommand::Backup(None)));

        let b2 = parse_cli_args(["--backup-desktops=D:\\out.json".into()]).unwrap();
        assert_eq!(
            b2,
            Some(CliCommand::Backup(Some(PathBuf::from("D:\\out.json"))))
        );

        let r1 = parse_cli_args([
            "--restore-desktops".into(),
            "D:\\in.json".into(),
            "--prune".into(),
        ])
        .unwrap();
        assert_eq!(
            r1,
            Some(CliCommand::Restore {
                path: Some(PathBuf::from("D:\\in.json")),
                prune: true,
            })
        );

        assert!(parse_cli_args([
            "--backup-desktops".into(),
            "--restore-desktops".into(),
        ])
        .is_err());
    }
}
