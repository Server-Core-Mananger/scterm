//! 外部进程插件：插件是普通可执行程序，按**行 JSON** 双向通信。
//!
//! 服务端→插件（事件，stdin 每行一条）：
//! ```json
//! {"event":"bell","pane":1,"tab":"cmd"}
//! {"event":"exit","pane":1,"code":0,"tab":"cmd"}
//! {"event":"tab-new","tab":"cmd","profile":"cmd"}
//! {"event":"title","pane":1,"title":"C:\\"}
//! ```
//!
//! 插件→服务端（动作，stdout 每行一条）：
//! ```json
//! {"action":"send","text":"ls\r"}
//! {"action":"newTab","profile":"cmd"}
//! {"action":"closeTab"}
//! {"action":"run","id":"commandPalette"}
//! {"action":"notify","message":"构建完成"}
//! ```
//!
//! 设计取舍：插件跑在**客户端**进程里，直接使用 `App` 的事件与动作，
//! 不引入协议帧，也不需要把终端状态序列化给插件。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use crate::config::PluginConfig;
use crate::platform::logging;

/// 插件发回的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginAction {
    /// 往聚焦窗格写文本（不做按键翻译，原样发送）。
    Send(String),
    /// 新建标签页（profile 为空时用默认）。
    NewTab(String),
    CloseTab,
    /// 执行一个内置动作（`Action::from_id` 里注册的名字）。
    Run(String),
    /// 状态栏提示。
    Notify(String),
}

/// 一个正在运行的插件进程。
struct Plugin {
    name: String,
    events: Vec<String>,
    child: Child,
    stdin: Option<Sender<String>>,
}

impl Plugin {
    fn wants(&self, event: &str) -> bool {
        wants_event(&self.events, event)
    }
}

/// 插件订阅过滤：空列表表示订阅全部事件。
fn wants_event(events: &[String], event: &str) -> bool {
    events.is_empty() || events.iter().any(|name| name == event)
}

/// 插件集合；没有配置时是空壳，`emit` 什么也不做。
pub struct PluginHost {
    plugins: Vec<Plugin>,
    actions: Receiver<PluginAction>,
}

impl PluginHost {
    /// 按配置拉起插件；单个插件启动失败只记日志，不影响终端。
    pub fn new(configs: &[PluginConfig]) -> PluginHost {
        let (sender, actions) = std::sync::mpsc::channel();
        let mut plugins = Vec::new();
        for config in configs {
            match spawn_plugin(config, sender.clone()) {
                Ok(plugin) => {
                    logging::info(&format!(
                        "插件「{}」已启动：{}（订阅：{}）",
                        config.name,
                        config.command,
                        if config.events.is_empty() {
                            "全部".to_string()
                        } else {
                            config.events.join(",")
                        }
                    ));
                    plugins.push(plugin);
                }
                Err(e) => logging::warn(&format!("插件「{}」启动失败：{e}", config.name)),
            }
        }
        PluginHost {
            plugins,
            actions,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// 广播一个事件；`fields` 是扁平 JSON 片段（不含最外层花括号）。
    pub fn emit(&mut self, event: &str, fields: &[(&str, String)]) {
        if self.plugins.is_empty() {
            return;
        }
        let mut line = format!("{{\"event\":{}", json_string(event));
        for (key, value) in fields {
            line.push_str(&format!(",{}:{}", json_string(key), value));
        }
        line.push('}');
        for plugin in &mut self.plugins {
            if !plugin.wants(event) {
                continue;
            }
            let alive = plugin
                .stdin
                .as_ref()
                .map(|stdin| stdin.send(line.clone()).is_ok())
                .unwrap_or(false);
            if !alive {
                plugin.stdin = None;
            }
        }
    }

    /// 取插件回传的动作（每帧调用一次，非阻塞）。
    pub fn drain_actions(&mut self) -> Vec<PluginAction> {
        let mut out = Vec::new();
        while let Ok(action) = self.actions.try_recv() {
            out.push(action);
        }
        out
    }

    pub fn names(&self) -> Vec<String> {
        self.plugins.iter().map(|p| p.name.clone()).collect()
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        for plugin in &mut self.plugins {
            // 关掉 stdin，插件按行读到 EOF 后应自行退出。
            plugin.stdin = None;
            let _ = plugin.child.kill();
            let _ = plugin.child.wait();
        }
    }
}

fn spawn_plugin(config: &PluginConfig, actions: Sender<PluginAction>) -> Result<Plugin, String> {
    let mut child = Command::new("cmd.exe")
        .args(["/d", "/s", "/c", &config.command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动失败：{e}"))?;
    let stdin = child.stdin.take().ok_or("拿不到插件 stdin")?;
    let stdout = child.stdout.take().ok_or("拿不到插件 stdout")?;

    // 写线程：把事件行写进插件 stdin。
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    thread::spawn(move || {
        let mut stdin = stdin;
        while let Ok(line) = rx.recv() {
            if writeln!(stdin, "{line}").is_err() {
                break;
            }
            let _ = stdin.flush();
        }
    });

    // 读线程：解析插件 stdout 的动作行。
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let line = line.trim();
            if line.is_empty() || !line.starts_with('{') {
                continue;
            }
            match parse_action(line) {
                Some(action) => {
                    if actions.send(action).is_err() {
                        break;
                    }
                }
                None => logging::debug(&format!("插件输出无法识别：{line}")),
            }
        }
    });

    Ok(Plugin {
        name: config.name.clone(),
        events: config.events.clone(),
        child,
        stdin: Some(tx),
    })
}

/// 解析插件的动作行（扁平 JSON 对象，值只支持字符串/数字）。
fn parse_action(line: &str) -> Option<PluginAction> {
    let fields = parse_flat_object(line)?;
    let action = fields.get("action")?;
    match action.as_str() {
        "send" => Some(PluginAction::Send(fields.get("text")?.clone())),
        "newTab" => Some(PluginAction::NewTab(
            fields.get("profile").cloned().unwrap_or_default(),
        )),
        "closeTab" => Some(PluginAction::CloseTab),
        "run" => Some(PluginAction::Run(fields.get("id")?.clone())),
        "notify" => Some(PluginAction::Notify(
            fields.get("message").cloned().unwrap_or_default(),
        )),
        _ => None,
    }
}

/// 极简扁平 JSON 解析：`{"k":"v","n":1}` → map。够插件协议用，零依赖。
fn parse_flat_object(text: &str) -> Option<std::collections::HashMap<String, String>> {
    let mut out = std::collections::HashMap::new();
    let bytes: Vec<char> = text.trim().chars().collect();
    let mut index = 0usize;
    if bytes.get(index) != Some(&'{') {
        return None;
    }
    index += 1;
    loop {
        while bytes.get(index).map(|c| c.is_whitespace() || *c == ',').unwrap_or(false) {
            index += 1;
        }
        if bytes.get(index) == Some(&'}') || index >= bytes.len() {
            break;
        }
        let key = parse_json_string(&bytes, &mut index)?;
        while bytes.get(index).map(|c| c.is_whitespace()).unwrap_or(false) {
            index += 1;
        }
        if bytes.get(index) != Some(&':') {
            return None;
        }
        index += 1;
        while bytes.get(index).map(|c| c.is_whitespace()).unwrap_or(false) {
            index += 1;
        }
        let value = match bytes.get(index) {
            Some('"') => parse_json_string(&bytes, &mut index)?,
            _ => {
                let mut number = String::new();
                while let Some(ch) = bytes.get(index) {
                    if *ch == ',' || *ch == '}' || ch.is_whitespace() {
                        break;
                    }
                    number.push(*ch);
                    index += 1;
                }
                number
            }
        };
        out.insert(key, value);
    }
    Some(out)
}

fn parse_json_string(bytes: &[char], index: &mut usize) -> Option<String> {
    if bytes.get(*index) != Some(&'"') {
        return None;
    }
    *index += 1;
    let mut out = String::new();
    while let Some(ch) = bytes.get(*index) {
        *index += 1;
        match ch {
            '"' => return Some(out),
            '\\' => {
                let escaped = *bytes.get(*index)?;
                *index += 1;
                match escaped {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let mut code = String::new();
                        for _ in 0..4 {
                            code.push(*bytes.get(*index)?);
                            *index += 1;
                        }
                        if let Ok(value) = u32::from_str_radix(&code, 16) {
                            if let Some(ch) = char::from_u32(value) {
                                out.push(ch);
                            }
                        }
                    }
                    other => out.push(other),
                }
            }
            other => out.push(*other),
        }
    }
    None
}

pub fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", other as u32)),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_action_lines() {
        assert_eq!(
            parse_action(r#"{"action":"send","text":"ls\r"}"#),
            Some(PluginAction::Send("ls\r".to_string()))
        );
        assert_eq!(
            parse_action(r#"{"action":"newTab"}"#),
            Some(PluginAction::NewTab(String::new()))
        );
        assert_eq!(
            parse_action(r#"{"action":"run","id":"settings"}"#),
            Some(PluginAction::Run("settings".to_string()))
        );
        assert_eq!(parse_action("not json"), None);
        assert_eq!(parse_action(r#"{"action":"unknown"}"#), None);
    }

    #[test]
    fn json_string_escapes_quotes_and_newlines() {
        assert_eq!(json_string("a\"b\nc"), "\"a\\\"b\\nc\"");
        let chars: Vec<char> = json_string("路径\\x").chars().collect();
        let mut index = 0usize;
        assert_eq!(
            parse_json_string(&chars, &mut index),
            Some("路径\\x".to_string())
        );
    }

    #[test]
    fn event_filter_respects_subscription() {
        let events = vec!["bell".to_string()];
        assert!(wants_event(&events, "bell"));
        assert!(!wants_event(&events, "exit"));
        assert!(wants_event(&[], "anything"), "空列表订阅全部");
    }
}
