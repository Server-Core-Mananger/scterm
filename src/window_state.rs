//! GUI 窗口位置与尺寸的持久化（`%APPDATA%\scterm\window.toml`）。
//!
//! 只记录「正常状态」的矩形：最大化时用 `GetWindowPlacement` 取还原后的位置。
//! 启动时**不会**自动恢复最大化——默认总是普通窗口，全屏请按 F11。

use std::path::PathBuf;

use crate::config::toml;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

fn default_path() -> PathBuf {
    crate::config::Config::path().with_file_name("window.toml")
}

/// 解析窗口状态；缺字段用默认值，尺寸过小视为无效。
pub fn parse(text: &str) -> Option<WindowState> {
    let doc = toml::parse(text).ok()?;
    let width = doc.root.get_int("width").unwrap_or(0) as i32;
    let height = doc.root.get_int("height").unwrap_or(0) as i32;
    if width < 200 || height < 100 {
        return None;
    }
    Some(WindowState {
        x: doc.root.get_int("x").unwrap_or(0) as i32,
        y: doc.root.get_int("y").unwrap_or(0) as i32,
        width,
        height,
        maximized: doc.root.get_bool("maximized").unwrap_or(false),
    })
}

pub fn to_text(state: &WindowState) -> String {
    format!(
        "# scterm GUI 窗口状态（自动生成，可删除）\nx = {}\ny = {}\nwidth = {}\nheight = {}\nmaximized = {}\n",
        state.x, state.y, state.width, state.height, state.maximized
    )
}

pub fn load() -> Option<WindowState> {
    let text = std::fs::read_to_string(default_path()).ok()?;
    parse(&text)
}

pub fn save(state: &WindowState) -> Result<(), String> {
    let path = default_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, to_text(state))
        .map_err(|e| format!("写入 {} 失败：{e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换 {} 失败：{e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_window_state() {
        let state = WindowState {
            x: 40,
            y: 60,
            width: 1200,
            height: 800,
            maximized: true,
        };
        let text = to_text(&state);
        assert_eq!(parse(&text), Some(state));
    }

    #[test]
    fn rejects_invalid_size() {
        assert!(parse("x = 0\ny = 0\nwidth = 10\nheight = 10\n").is_none());
        assert!(parse("not toml at all {{{").is_none());
        // 缺少尺寸时用默认（0×0）→ 无效
        assert!(parse("x = 5\n").is_none());
    }
}
