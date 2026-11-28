//! WT 风格 JSON 配色的导入/导出（`themes` 目录）。
//!
//! Windows Terminal 的配色文件是扁平 JSON：`name` / `foreground` / `background` /
//! `cursorColor` / `selectionBackground` 加 16 个颜色键（`black`…`brightWhite`）。
//! 这里带一个最小的 JSON 字符串字段解析器，避免引入第三方依赖。
//!
//! 导入：启动/热重载时读 `themes/*.json`，同名配色覆盖内置值；
//! 导出：把当前配色写成同格式文件，放到同一目录，方便分享与版本管理。

use std::path::{Path, PathBuf};

use super::{parse_color, ColorScheme, Config};
use crate::emulation::screen::Color;

/// WT 的 16 色键名（顺序与 ANSI 0..15 对应）。
const THEME_KEYS: [(&str, usize); 16] = [
    ("black", 0),
    ("red", 1),
    ("green", 2),
    ("yellow", 3),
    ("blue", 4),
    ("purple", 5),
    ("cyan", 6),
    ("white", 7),
    ("brightBlack", 8),
    ("brightRed", 9),
    ("brightGreen", 10),
    ("brightYellow", 11),
    ("brightBlue", 12),
    ("brightPurple", 13),
    ("brightCyan", 14),
    ("brightWhite", 15),
];

/// 读取 themes 目录里的全部 JSON 配色并合并进配置。
pub(super) fn load_from_dir(dir: &Path, config: &mut Config) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
        })
        .collect();
    paths.sort();
    for path in paths {
        match std::fs::read_to_string(&path) {
            Ok(text) => match parse(&text) {
                Ok(scheme) => merge(config, scheme),
                Err(e) => config
                    .warnings
                    .push(format!("主题 {} 解析失败：{e}", path.display())),
            },
            Err(e) => config
                .warnings
                .push(format!("主题 {} 读取失败：{e}", path.display())),
        }
    }
}

fn merge(config: &mut Config, scheme: ColorScheme) {
    if let Some(existing) = config
        .color_schemes
        .iter_mut()
        .find(|existing| existing.name == scheme.name)
    {
        *existing = scheme;
    } else {
        config.color_schemes.push(scheme);
    }
}

/// 导出配色到 themes 目录，返回写入的文件路径。
pub fn export(scheme: &ColorScheme) -> Result<PathBuf, String> {
    export_to(&Config::themes_dir(), scheme)
}

fn export_to(dir: &Path, scheme: &ColorScheme) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("创建主题目录 {} 失败：{e}", dir.display()))?;
    let stem = sanitize_file_name(scheme.name.trim());
    let path = dir.join(format!("{stem}.json"));
    std::fs::write(&path, to_json(scheme))
        .map_err(|e| format!("写入主题 {} 失败：{e}", path.display()))?;
    Ok(path)
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => ch,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "Untitled".to_string()
    } else {
        cleaned
    }
}

/// 解析 WT 风格 JSON 配色。
pub(super) fn parse(text: &str) -> Result<ColorScheme, String> {
    let fields = json_fields(text)?;
    let name = fields
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("name"))
        .map(|(_, value)| value.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        return Err("缺少非空的 name 字段".to_string());
    }
    let mut scheme = ColorScheme {
        name,
        ..Default::default()
    };
    for (key, value) in &fields {
        let Some(color) = parse_color(value) else {
            continue;
        };
        let lower = key.to_ascii_lowercase();
        match lower.as_str() {
            "foreground" => scheme.foreground = Some(color),
            "background" => scheme.background = Some(color),
            "cursorcolor" | "cursor" => scheme.cursor = Some(color),
            "selectionbackground" | "selection" => scheme.selection = Some(color),
            _ => {
                if let Some(index) = ansi_index(&lower) {
                    let table = scheme
                        .ansi
                        .get_or_insert_with(super::schemes::fallback_ansi);
                    table[index] = color;
                }
            }
        }
    }
    Ok(scheme)
}

fn ansi_index(key: &str) -> Option<usize> {
    if let Some(rest) = key.strip_prefix("ansi_") {
        return rest.parse::<usize>().ok().filter(|index| *index < 16);
    }
    THEME_KEYS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, index)| *index)
}

/// 配色 → WT 风格 JSON（键名与 Windows Terminal 一致）。
fn to_json(scheme: &ColorScheme) -> String {
    let ansi = scheme
        .ansi
        .unwrap_or_else(super::schemes::fallback_ansi);
    let mut lines: Vec<String> = vec![format!("  \"name\": {}", quote(&scheme.name))];
    let mut push_color = |key: &str, color: Option<Color>| {
        if let Some(color) = color {
            lines.push(format!("  \"{key}\": \"{}\"", hex(color)));
        }
    };
    push_color("foreground", scheme.foreground);
    push_color("background", scheme.background);
    push_color("cursorColor", scheme.cursor);
    push_color("selectionBackground", scheme.selection);
    for (key, index) in THEME_KEYS {
        lines.push(format!("  \"{key}\": \"{}\"", hex(ansi[index])));
    }
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

fn hex(color: Color) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02X}{g:02X}{b:02X}"),
        Color::Indexed(index) => {
            let table = super::schemes::fallback_ansi();
            hex(table[index as usize % 16])
        }
        Color::Default => "#000000".to_string(),
    }
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// 读取扁平的 `{ "键": "字符串值", ... }`；非字符串值会被跳过。
fn json_fields(text: &str) -> Result<Vec<(String, String)>, String> {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    skip_ws(bytes, &mut index);
    expect(bytes, &mut index, b'{')?;
    let mut fields = Vec::new();
    loop {
        skip_ws(bytes, &mut index);
        match bytes.get(index) {
            Some(b'}') => break,
            Some(b',') => {
                index += 1;
                continue;
            }
            Some(b'"') => {}
            Some(_) => return Err(format!("位置 {index} 处应为字符串键")),
            None => return Err("JSON 意外结束".to_string()),
        }
        let key = parse_string(bytes, &mut index)?;
        skip_ws(bytes, &mut index);
        expect(bytes, &mut index, b':')?;
        skip_ws(bytes, &mut index);
        if bytes.get(index) == Some(&b'"') {
            let value = parse_string(bytes, &mut index)?;
            fields.push((key, value));
        } else {
            skip_value(bytes, &mut index);
        }
    }
    Ok(fields)
}

fn skip_ws(bytes: &[u8], index: &mut usize) {
    while matches!(bytes.get(*index), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        *index += 1;
    }
}

fn expect(bytes: &[u8], index: &mut usize, want: u8) -> Result<(), String> {
    if bytes.get(*index) == Some(&want) {
        *index += 1;
        Ok(())
    } else {
        Err(format!("位置 {index} 处应为「{}」", want as char))
    }
}

fn parse_string(bytes: &[u8], index: &mut usize) -> Result<String, String> {
    expect(bytes, index, b'"')?;
    let mut out: Vec<u8> = Vec::new();
    loop {
        let Some(&byte) = bytes.get(*index) else {
            return Err("字符串未闭合".to_string());
        };
        *index += 1;
        match byte {
            b'"' => break,
            b'\\' => {
                let Some(&escape) = bytes.get(*index) else {
                    return Err("转义序列未闭合".to_string());
                };
                *index += 1;
                match escape {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        let hex = bytes
                            .get(*index..*index + 4)
                            .ok_or_else(|| "\\u 转义不完整".to_string())?;
                        let text = std::str::from_utf8(hex)
                            .map_err(|_| "\\u 转义不是十六进制".to_string())?;
                        let code = u32::from_str_radix(text, 16)
                            .map_err(|_| "\\u 转义不是十六进制".to_string())?;
                        *index += 4;
                        let ch = char::from_u32(code).unwrap_or('\u{fffd}');
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    String::from_utf8(out).map_err(|_| "字符串不是合法 UTF-8".to_string())
}

/// 跳过非字符串值（数字/布尔/null/嵌套结构），停在逗号或外层 `}` 之前。
fn skip_value(bytes: &[u8], index: &mut usize) {
    let mut depth = 0usize;
    while let Some(&byte) = bytes.get(*index) {
        match byte {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    return;
                }
                depth -= 1;
            }
            b',' if depth == 0 => return,
            _ => {}
        }
        *index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb(r, g, b)
    }

    #[test]
    fn parses_wt_style_json() {
        let text = r##"{
  "name": "My Theme",
  "foreground": "#CCCCCC",
  "background": "#0C0C0C",
  "cursorColor": "#FFFFFF",
  "selectionBackground": "#264F78",
  "black": "#0C0C0C",
  "red": "#C50F1F",
  "brightBlack": "#767676",
  "brightWhite": "#F2F2F2"
}"##;
        let scheme = parse(text).unwrap();
        assert_eq!(scheme.name, "My Theme");
        assert_eq!(scheme.foreground, Some(rgb(0xCC, 0xCC, 0xCC)));
        assert_eq!(scheme.background, Some(rgb(0x0C, 0x0C, 0x0C)));
        assert_eq!(scheme.cursor, Some(rgb(0xFF, 0xFF, 0xFF)));
        assert_eq!(scheme.selection, Some(rgb(0x26, 0x4F, 0x78)));
        let ansi = scheme.ansi.expect("有颜色就应生成调色板");
        assert_eq!(ansi[1], rgb(0xC5, 0x0F, 0x1F));
        assert_eq!(ansi[8], rgb(0x76, 0x76, 0x76));
        assert_eq!(ansi[15], rgb(0xF2, 0xF2, 0xF2));
    }

    #[test]
    fn rejects_non_object_and_missing_name() {
        assert!(parse("[]").is_err());
        assert!(parse("{\"foreground\":\"#FFFFFF\"}").is_err());
        assert!(parse("{\"name\":\"\"}").is_err());
    }

    #[test]
    fn export_round_trips() {
        let source = parse(
            r##"{"name":"Round Trip","foreground":"#101010","background":"#202020",
                "red":"#FF0000","brightBlue":"#0000FF"}"##,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("scterm-theme-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = export_to(&dir, &source).unwrap();
        assert_eq!(path.file_name().unwrap(), "Round Trip.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed.name, "Round Trip");
        assert_eq!(parsed.foreground, source.foreground);
        assert_eq!(parsed.background, source.background);
        let ansi = parsed.ansi.expect("导出总带 16 色");
        assert_eq!(ansi[1], rgb(0xFF, 0, 0));
        assert_eq!(ansi[12], rgb(0, 0, 0xFF));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_loading_merges_and_overrides() {
        let dir = std::env::temp_dir().join(format!(
            "scterm-theme-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("override.json"),
            r##"{"name":"Campbell","background":"#010203"}"##,
        )
        .unwrap();
        std::fs::write(
            dir.join("extra.json"),
            r##"{"name":"Extra","foreground":"#AABBCC","red":"#112233"}"##,
        )
        .unwrap();
        std::fs::write(dir.join("broken.json"), "{ not json").unwrap();

        let mut config = Config::default();
        let before = config.color_schemes.len();
        load_from_dir(&dir, &mut config);
        assert_eq!(config.color_schemes.len(), before + 1, "同名覆盖、新名字追加");
        assert_eq!(
            config.scheme("Campbell").unwrap().background,
            Some(rgb(0x01, 0x02, 0x03))
        );
        assert_eq!(
            config.scheme("Extra").unwrap().foreground,
            Some(rgb(0xAA, 0xBB, 0xCC))
        );
        assert!(config
            .warnings
            .iter()
            .any(|warning| warning.contains("broken.json")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn escapes_and_unicode_names() {
        let scheme = parse(r##"{"name":"暗色 \"主题\"","red":"#010203"}"##).unwrap();
        assert_eq!(scheme.name, "暗色 \"主题\"");
        assert_eq!(scheme.ansi.expect("有颜色")[1], rgb(1, 2, 3));
    }

    #[test]
    fn file_name_is_sanitized() {
        assert_eq!(sanitize_file_name("a/b:c"), "a_b_c");
        assert_eq!(sanitize_file_name("  "), "Untitled");
    }
}
