//! CLI 窗口命令：`scterm new-tab` 等通过 `WM_COPYDATA` 发给已运行的 GUI 窗口。
//!
//! 协议是纯文本（UTF-8，字段以 `\t` 分隔），便于日志排查：
//!
//! ```text
//! new-tab   [\t profile=<名称>] [\t cwd=<目录>] [\t run=<命令行>]
//! split-h   [\t profile=<名称>] [\t cwd=<目录>]
//! split-v   [\t profile=<名称>] [\t cwd=<目录>]
//! focus-tab \t <序号（从 1 开始）>
//! swap-pane \t <left|right|up|down>
//! ```
//!
//! 没有正在运行的窗口时 `send` 返回 `Ok(false)`，由调用方决定是否新开窗口。

use std::ffi::c_void;
use std::ptr::null;

use crate::action::{Direction, SplitAxis};
use crate::platform::win32;

/// `COPYDATASTRUCT.dwData` 的自定义标识（"SCTR"）。
pub const COPYDATA_MAGIC: usize = 0x5343_5452;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowCommand {
    NewTab {
        profile: Option<String>,
        /// `-d/--starting-directory`：新窗格的启动目录。
        cwd: Option<String>,
        /// `--run`：新窗格直接执行的完整命令行（脚本右键）。
        run: Option<String>,
    },
    SplitPane {
        axis: SplitAxis,
        profile: Option<String>,
        cwd: Option<String>,
    },
    FocusTab {
        index: usize,
    },
    /// 把聚焦窗格与指定方向的相邻窗格交换（CLI 的 `move-pane` / `swap-pane`）。
    SwapPane {
        direction: Direction,
    },
}

impl WindowCommand {
    pub fn encode(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match self {
            WindowCommand::NewTab { profile, cwd, run } => {
                parts.push("new-tab".to_string());
                if let Some(profile) = profile {
                    parts.push(format!("profile={profile}"));
                }
                if let Some(cwd) = cwd {
                    parts.push(format!("cwd={cwd}"));
                }
                if let Some(run) = run {
                    // 控制协议以制表符分隔字段，命令行里的制表符换成空格。
                    parts.push(format!("run={}", run.replace('\t', " ")));
                }
            }
            WindowCommand::SplitPane { axis, profile, cwd } => {
                parts.push(
                    match axis {
                        SplitAxis::Horizontal => "split-h",
                        SplitAxis::Vertical => "split-v",
                    }
                    .to_string(),
                );
                if let Some(profile) = profile {
                    parts.push(format!("profile={profile}"));
                }
                if let Some(cwd) = cwd {
                    parts.push(format!("cwd={cwd}"));
                }
            }
            WindowCommand::FocusTab { index } => {
                parts.push("focus-tab".to_string());
                parts.push(index.to_string());
            }
            WindowCommand::SwapPane { direction } => {
                parts.push("swap-pane".to_string());
                parts.push(direction_name(*direction).to_string());
            }
        }
        parts.join("\t")
    }

    pub fn parse(text: &str) -> Result<WindowCommand, String> {
        let mut fields = text.trim().split('\t');
        let head = fields.next().unwrap_or("").trim();
        let mut profile: Option<String> = None;
        let mut cwd: Option<String> = None;
        let mut run: Option<String> = None;
        let mut index: Option<usize> = None;
        let mut direction: Option<Direction> = None;
        for field in fields {
            let field = field.trim();
            if field.is_empty() {
                continue;
            }
            if let Some(value) = field.strip_prefix("profile=") {
                let value = value.trim();
                if !value.is_empty() {
                    profile = Some(value.to_string());
                }
            } else if let Some(value) = field.strip_prefix("cwd=") {
                let value = value.trim();
                if !value.is_empty() {
                    cwd = Some(value.to_string());
                }
            } else if let Some(value) = field.strip_prefix("run=") {
                let value = value.trim();
                if !value.is_empty() {
                    run = Some(value.to_string());
                }
            } else if let Some(value) = parse_direction(field) {
                direction = Some(value);
            } else if let Ok(value) = field.parse::<usize>() {
                index = Some(value);
            } else {
                return Err(format!("无法识别的参数「{field}」"));
            }
        }
        match head {
            "new-tab" => Ok(WindowCommand::NewTab { profile, cwd, run }),
            "split-h" => Ok(WindowCommand::SplitPane {
                axis: SplitAxis::Horizontal,
                profile,
                cwd,
            }),
            "split-v" => Ok(WindowCommand::SplitPane {
                axis: SplitAxis::Vertical,
                profile,
                cwd,
            }),
            "focus-tab" => {
                let index = index.ok_or_else(|| "focus-tab 需要标签序号".to_string())?;
                if index == 0 {
                    return Err("标签序号从 1 开始".to_string());
                }
                Ok(WindowCommand::FocusTab { index })
            }
            "swap-pane" => Ok(WindowCommand::SwapPane {
                direction: direction
                    .ok_or_else(|| "swap-pane 需要方向（left/right/up/down）".to_string())?,
            }),
            "" => Err("命令为空".to_string()),
            other => Err(format!("未知命令「{other}」")),
        }
    }
}

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

fn parse_direction(text: &str) -> Option<Direction> {
    match text.to_ascii_lowercase().as_str() {
        "left" | "l" => Some(Direction::Left),
        "right" | "r" => Some(Direction::Right),
        "up" | "u" => Some(Direction::Up),
        "down" | "d" => Some(Direction::Down),
        _ => None,
    }
}

/// `-w` 的目标：`0` / 空 = 当前窗口；`new` = 强制新窗口；其它值按窗口标题精确匹配。
pub fn send_to(target: &str, command: &WindowCommand) -> Result<bool, String> {
    let class = win32::wide(crate::gui::window::CLASS_NAME);
    let target = target.trim();
    let hwnd = if target.is_empty() || target == "0" {
        unsafe { win32::FindWindowW(class.as_ptr(), null()) }
    } else if target.eq_ignore_ascii_case("new") {
        return Ok(false);
    } else {
        let title = win32::wide(target);
        unsafe { win32::FindWindowW(class.as_ptr(), title.as_ptr()) }
    };
    if hwnd.is_null() {
        return Ok(false);
    }
    let mut bytes = command.encode().into_bytes();
    let data = win32::COPYDATASTRUCT {
        dwData: COPYDATA_MAGIC,
        cbData: bytes.len() as u32,
        lpData: bytes.as_mut_ptr() as *mut c_void,
    };
    // 带超时地同步等待窗口过程处理完：目标窗口卡死时不能把 CLI 一起挂住。
    // 返回 0 表示超时或窗口拒绝/处理失败。
    let mut outcome = 0usize;
    let timed_out = unsafe {
        win32::SendMessageTimeoutW(
            hwnd,
            win32::WM_COPYDATA,
            0,
            &data as *const win32::COPYDATASTRUCT as isize,
            win32::SMTO_ABORTIFHUNG,
            2000,
            &mut outcome as *mut usize,
        )
    } == 0;
    if timed_out {
        return Err("目标窗口无响应（等待 2 秒超时）".to_string());
    }
    if outcome == 0 {
        Err("窗口未接受该命令".to_string())
    } else {
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_commands() {
        for command in [
            WindowCommand::NewTab {
                profile: None,
                cwd: None,
                run: None,
            },
            WindowCommand::NewTab {
                profile: Some("cmd".to_string()),
                cwd: Some("C:\\Windows".to_string()),
                run: None,
            },
            WindowCommand::NewTab {
                profile: Some("powershell".to_string()),
                cwd: Some("D:\\repo".to_string()),
                run: Some(
                    "powershell -NoExit -ExecutionPolicy Bypass -File \"D:\\repo\\a.ps1\""
                        .to_string(),
                ),
            },
            WindowCommand::SplitPane {
                axis: SplitAxis::Horizontal,
                profile: Some("powershell".to_string()),
                cwd: None,
            },
            WindowCommand::SplitPane {
                axis: SplitAxis::Vertical,
                profile: None,
                cwd: Some("D:\\work".to_string()),
            },
            WindowCommand::FocusTab { index: 3 },
            WindowCommand::SwapPane {
                direction: Direction::Left,
            },
            WindowCommand::SwapPane {
                direction: Direction::Down,
            },
        ] {
            let text = command.encode();
            assert_eq!(WindowCommand::parse(&text).unwrap(), command, "{text}");
        }
    }

    #[test]
    fn rejects_bad_commands() {
        assert!(WindowCommand::parse("").is_err());
        assert!(WindowCommand::parse("rename-tab").is_err());
        assert!(WindowCommand::parse("focus-tab").is_err());
        assert!(WindowCommand::parse("focus-tab\t0").is_err());
        assert!(WindowCommand::parse("new-tab\tsomething").is_err());
        assert!(WindowCommand::parse("focus-tab\t2\tjunk").is_err());
        assert!(WindowCommand::parse("swap-pane").is_err());
        assert!(WindowCommand::parse("swap-pane\tsideways").is_err());
    }
}
