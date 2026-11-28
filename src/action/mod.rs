//! 动作系统：所有 UI 操作都表达为 `Action`，快捷键只负责把键盘组合映射到动作。

use crate::config::ActionBinding;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    /// 左右分割（新窗格在右侧）
    Horizontal,
    /// 上下分割（新窗格在下方）
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    NewTab,
    /// 新建标签页时先选择 profile（Ctrl+Shift+B / Alt+点「+」）。
    NewTabWithProfile,
    CloseTab,
    NextTab,
    PrevTab,
    /// 切换到第 N 个标签页（0 起）。
    SelectTab(usize),
    LastTab,
    RenameTab,
    /// 重命名窗口（标题栏；也会用于 CLI `-w <标题>` 的目标匹配）。
    RenameWindow,
    /// 复制当前标签页（同布局、同 profile）。
    DuplicateTab,
    /// 用键盘左右移动标签页。
    MoveTabLeft,
    MoveTabRight,
    /// 关闭除当前标签外的全部标签页。
    CloseOtherTabs,
    /// 关闭当前标签右侧的全部标签页。
    CloseTabsToRight,
    /// 命令历史面板（由 shell 集成上报）。
    CommandHistory,
    /// 全屏 / 还原（GUI）。
    ToggleFullscreen,
    /// 专注模式：隐藏标签栏与状态栏（Windows Terminal 的 focus mode）。
    ToggleFocusMode,
    /// 新开一个 scterm 窗口。
    NewWindow,
    SplitPane(SplitAxis),
    ClosePane,
    FocusPane(Direction),
    /// 放大/还原聚焦窗格（独占内容区）。
    TogglePaneZoom,
    /// 广播输入：键盘输入同时发给当前标签的所有窗格。
    ToggleBroadcast,
    /// 只读模式：阻止键盘/鼠标输入进入程序，仍可滚动、选择与复制。
    ToggleReadOnly,
    /// 窗口置顶（GUI；conhost 下只记录状态）。
    ToggleAlwaysOnTop,
    /// 与指定方向的相邻窗格交换位置，焦点跟随窗格。
    SwapPane(Direction),
    /// 把聚焦窗格移到新标签页。
    MovePaneToNewTab,
    /// 把当前标签搬到新窗口（同一进程继续跑，新窗口 attach 到新会话）。
    TearOffTab,
    /// 按方向调整紧邻的分隔线（每次 5%）。
    ResizePane(Direction),
    CommandPalette,
    Settings,
    Search,
    /// 键盘标记模式（Ctrl+Shift+M）。
    MarkMode,
    /// 全选当前窗格的缓冲区（回看 + 屏幕）。
    SelectAll,
    /// 切换矩形（块）选择模式：之后拖动按矩形选区。
    ToggleBlockSelection,
    /// 把当前窗格缓冲区导出为文本文件。
    ExportBuffer,
    /// 查看图片（阶段 C）：GUI 画真实像素，conhost 降级为半块字符。
    ViewImage,
    ScrollUp,
    ScrollDown,
    ScrollPageUp,
    ScrollPageDown,
    ScrollBottom,
    PromptUp,
    PromptDown,
    PromptFirst,
    PromptLast,
    Copy,
    Paste,
    /// 字号缩放（会话内生效）。
    IncreaseFontSize,
    DecreaseFontSize,
    ResetFontSize,
    /// 标签切换器（Ctrl+Tab 面板）。
    TabSwitcher,
    /// 滚动条标记：标记/清除当前屏、跳到上/下一个标记。
    MarkScreen,
    NextMark,
    PrevMark,
    ReloadConfig,
    /// 关于 scterm：版本、官网与配置路径。
    About,
    /// 默认终端集成：检测系统设置并提供右键菜单/开始菜单入口。
    DefaultTerminal,
    Quit,
}

impl Action {
    pub fn id(&self) -> &'static str {
        match self {
            Action::NewTab => "newTab",
            Action::NewTabWithProfile => "newTabWithProfile",
            Action::CloseTab => "closeTab",
            Action::NextTab => "nextTab",
            Action::PrevTab => "prevTab",
            Action::SelectTab(index) => match index {
                0 => "selectTab1",
                1 => "selectTab2",
                2 => "selectTab3",
                3 => "selectTab4",
                4 => "selectTab5",
                5 => "selectTab6",
                6 => "selectTab7",
                _ => "selectTab8",
            },
            Action::LastTab => "lastTab",
            Action::RenameTab => "renameTab",
            Action::RenameWindow => "renameWindow",
            Action::DuplicateTab => "duplicateTab",
            Action::MoveTabLeft => "moveTabLeft",
            Action::MoveTabRight => "moveTabRight",
            Action::CloseOtherTabs => "closeOtherTabs",
            Action::CloseTabsToRight => "closeTabsToRight",
            Action::CommandHistory => "commandHistory",
            Action::ToggleFullscreen => "toggleFullscreen",
            Action::ToggleFocusMode => "toggleFocusMode",
            Action::NewWindow => "newWindow",
            Action::SplitPane(SplitAxis::Horizontal) => "splitPaneHorizontal",
            Action::SplitPane(SplitAxis::Vertical) => "splitPaneVertical",
            Action::ClosePane => "closePane",
            Action::FocusPane(Direction::Left) => "focusPaneLeft",
            Action::FocusPane(Direction::Right) => "focusPaneRight",
            Action::FocusPane(Direction::Up) => "focusPaneUp",
            Action::FocusPane(Direction::Down) => "focusPaneDown",
            Action::TogglePaneZoom => "togglePaneZoom",
            Action::ToggleBroadcast => "toggleBroadcast",
            Action::ToggleReadOnly => "toggleReadOnly",
            Action::ToggleAlwaysOnTop => "toggleAlwaysOnTop",
            Action::SwapPane(Direction::Left) => "swapPaneLeft",
            Action::SwapPane(Direction::Right) => "swapPaneRight",
            Action::SwapPane(Direction::Up) => "swapPaneUp",
            Action::SwapPane(Direction::Down) => "swapPaneDown",
            Action::MovePaneToNewTab => "movePaneToNewTab",
            Action::TearOffTab => "tearOffTab",
            Action::ResizePane(Direction::Left) => "resizePaneLeft",
            Action::ResizePane(Direction::Right) => "resizePaneRight",
            Action::ResizePane(Direction::Up) => "resizePaneUp",
            Action::ResizePane(Direction::Down) => "resizePaneDown",
            Action::CommandPalette => "commandPalette",
            Action::Settings => "settings",
            Action::Search => "search",
            Action::ScrollUp => "scrollUp",
            Action::ScrollDown => "scrollDown",
            Action::ScrollPageUp => "scrollPageUp",
            Action::ScrollPageDown => "scrollPageDown",
            Action::ScrollBottom => "scrollBottom",
            Action::PromptUp => "promptUp",
            Action::PromptDown => "promptDown",
            Action::PromptFirst => "promptFirst",
            Action::PromptLast => "promptLast",
            Action::Copy => "copy",
            Action::Paste => "paste",
            Action::IncreaseFontSize => "increaseFontSize",
            Action::DecreaseFontSize => "decreaseFontSize",
            Action::ResetFontSize => "resetFontSize",
            Action::TabSwitcher => "tabSwitcher",
            Action::MarkScreen => "markScreen",
            Action::NextMark => "nextMark",
            Action::PrevMark => "previousMark",
            Action::ReloadConfig => "reloadConfig",
            Action::MarkMode => "markMode",
            Action::SelectAll => "selectAll",
            Action::ToggleBlockSelection => "toggleBlockSelection",
            Action::ExportBuffer => "exportBuffer",
            Action::ViewImage => "viewImage",
            Action::About => "about",
            Action::DefaultTerminal => "defaultTerminal",
            Action::Quit => "quit",
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Action::NewTab => "新建标签页",
            Action::NewTabWithProfile => "新建标签页（选择 profile）",
            Action::CloseTab => "关闭标签页",
            Action::NextTab => "下一个标签页",
            Action::PrevTab => "上一个标签页",
            Action::SelectTab(0) => "切换到标签页 1",
            Action::SelectTab(1) => "切换到标签页 2",
            Action::SelectTab(2) => "切换到标签页 3",
            Action::SelectTab(3) => "切换到标签页 4",
            Action::SelectTab(4) => "切换到标签页 5",
            Action::SelectTab(5) => "切换到标签页 6",
            Action::SelectTab(6) => "切换到标签页 7",
            Action::SelectTab(_) => "切换到标签页 8",
            Action::LastTab => "切换到最后一个标签页",
            Action::RenameTab => "重命名标签页",
            Action::RenameWindow => "重命名窗口",
            Action::DuplicateTab => "复制标签页",
            Action::MoveTabLeft => "标签页左移",
            Action::MoveTabRight => "标签页右移",
            Action::CloseOtherTabs => "关闭其他标签页",
            Action::CloseTabsToRight => "关闭右侧标签页",
            Action::CommandHistory => "命令历史",
            Action::ToggleFullscreen => "全屏 / 还原",
            Action::ToggleFocusMode => "专注模式（隐藏标签栏与状态栏）",
            Action::NewWindow => "新窗口",
            Action::SplitPane(SplitAxis::Horizontal) => "左右分屏",
            Action::SplitPane(SplitAxis::Vertical) => "上下分屏",
            Action::ClosePane => "关闭窗格",
            Action::FocusPane(Direction::Left) => "焦点移到左窗格",
            Action::FocusPane(Direction::Right) => "焦点移到右窗格",
            Action::FocusPane(Direction::Up) => "焦点移到上窗格",
            Action::FocusPane(Direction::Down) => "焦点移到下窗格",
            Action::TogglePaneZoom => "放大/还原聚焦窗格",
            Action::ToggleBroadcast => "广播输入到所有窗格",
            Action::ToggleReadOnly => "只读模式（阻止输入）",
            Action::ToggleAlwaysOnTop => "窗口置顶",
            Action::SwapPane(Direction::Left) => "与左侧窗格交换",
            Action::SwapPane(Direction::Right) => "与右侧窗格交换",
            Action::SwapPane(Direction::Up) => "与上方窗格交换",
            Action::SwapPane(Direction::Down) => "与下方窗格交换",
            Action::MovePaneToNewTab => "把窗格移到新标签页",
            Action::TearOffTab => "把标签拖出成新窗口",
            Action::ResizePane(Direction::Left) => "向左调整分隔线",
            Action::ResizePane(Direction::Right) => "向右调整分隔线",
            Action::ResizePane(Direction::Up) => "向上调整分隔线",
            Action::ResizePane(Direction::Down) => "向下调整分隔线",
            Action::CommandPalette => "命令面板",
            Action::Settings => "设置",
            Action::Search => "搜索回看缓冲",
            Action::MarkMode => "标记模式",
            Action::SelectAll => "全选缓冲区",
            Action::ToggleBlockSelection => "矩形（块）选择模式",
            Action::ExportBuffer => "导出缓冲区到文本文件",
            Action::ViewImage => "查看图片",
            Action::ScrollUp => "向上滚动一行",
            Action::ScrollDown => "向下滚动一行",
            Action::ScrollPageUp => "向上翻一页",
            Action::ScrollPageDown => "向下翻一页",
            Action::ScrollBottom => "回到最新输出",
            Action::PromptUp => "跳到上一条命令",
            Action::PromptDown => "跳到下一条命令",
            Action::PromptFirst => "跳到最早一条命令",
            Action::PromptLast => "跳到最新一条命令",
            Action::Copy => "复制选区",
            Action::Paste => "粘贴剪贴板",
            Action::IncreaseFontSize => "放大字号",
            Action::DecreaseFontSize => "缩小字号",
            Action::ResetFontSize => "恢复默认字号",
            Action::TabSwitcher => "标签页切换器",
            Action::MarkScreen => "标记 / 清除当前屏",
            Action::NextMark => "跳到下一个标记",
            Action::PrevMark => "跳到上一个标记",
            Action::ReloadConfig => "重载配置",
            Action::About => "关于 scterm",
            Action::DefaultTerminal => "默认终端集成",
            Action::Quit => "退出 scterm",
        }
    }

    pub fn from_id(id: &str) -> Option<Action> {
        let action = match id {
            "newTab" => Action::NewTab,
            "newTabWithProfile" => Action::NewTabWithProfile,
            "closeTab" => Action::CloseTab,
            "nextTab" => Action::NextTab,
            "prevTab" => Action::PrevTab,
            "selectTab1" => Action::SelectTab(0),
            "selectTab2" => Action::SelectTab(1),
            "selectTab3" => Action::SelectTab(2),
            "selectTab4" => Action::SelectTab(3),
            "selectTab5" => Action::SelectTab(4),
            "selectTab6" => Action::SelectTab(5),
            "selectTab7" => Action::SelectTab(6),
            "selectTab8" => Action::SelectTab(7),
            "lastTab" => Action::LastTab,
            "renameTab" => Action::RenameTab,
            "renameWindow" => Action::RenameWindow,
            "duplicateTab" => Action::DuplicateTab,
            "moveTabLeft" => Action::MoveTabLeft,
            "moveTabRight" => Action::MoveTabRight,
            "closeOtherTabs" => Action::CloseOtherTabs,
            "closeTabsToRight" => Action::CloseTabsToRight,
            "commandHistory" => Action::CommandHistory,
            "toggleFullscreen" => Action::ToggleFullscreen,
            "toggleFocusMode" => Action::ToggleFocusMode,
            "newWindow" => Action::NewWindow,
            "splitPaneHorizontal" => Action::SplitPane(SplitAxis::Horizontal),
            "splitPaneVertical" => Action::SplitPane(SplitAxis::Vertical),
            "closePane" => Action::ClosePane,
            "focusPaneLeft" => Action::FocusPane(Direction::Left),
            "focusPaneRight" => Action::FocusPane(Direction::Right),
            "focusPaneUp" => Action::FocusPane(Direction::Up),
            "focusPaneDown" => Action::FocusPane(Direction::Down),
            "togglePaneZoom" => Action::TogglePaneZoom,
            "toggleBroadcast" => Action::ToggleBroadcast,
            "toggleReadOnly" => Action::ToggleReadOnly,
            "toggleAlwaysOnTop" => Action::ToggleAlwaysOnTop,
            "swapPaneLeft" => Action::SwapPane(Direction::Left),
            "swapPaneRight" => Action::SwapPane(Direction::Right),
            "swapPaneUp" => Action::SwapPane(Direction::Up),
            "swapPaneDown" => Action::SwapPane(Direction::Down),
            "movePaneToNewTab" => Action::MovePaneToNewTab,
            "tearOffTab" => Action::TearOffTab,
            "resizePaneLeft" => Action::ResizePane(Direction::Left),
            "resizePaneRight" => Action::ResizePane(Direction::Right),
            "resizePaneUp" => Action::ResizePane(Direction::Up),
            "resizePaneDown" => Action::ResizePane(Direction::Down),
            "commandPalette" => Action::CommandPalette,
            "settings" => Action::Settings,
            "search" => Action::Search,
            "markMode" => Action::MarkMode,
            "selectAll" => Action::SelectAll,
            "toggleBlockSelection" => Action::ToggleBlockSelection,
            "exportBuffer" => Action::ExportBuffer,
            "viewImage" => Action::ViewImage,
            "scrollUp" => Action::ScrollUp,
            "scrollDown" => Action::ScrollDown,
            "scrollPageUp" => Action::ScrollPageUp,
            "scrollPageDown" => Action::ScrollPageDown,
            "scrollBottom" => Action::ScrollBottom,
            "promptUp" => Action::PromptUp,
            "promptDown" => Action::PromptDown,
            "promptFirst" => Action::PromptFirst,
            "promptLast" => Action::PromptLast,
            "copy" => Action::Copy,
            "paste" => Action::Paste,
            "increaseFontSize" => Action::IncreaseFontSize,
            "decreaseFontSize" => Action::DecreaseFontSize,
            "resetFontSize" => Action::ResetFontSize,
            "tabSwitcher" => Action::TabSwitcher,
            "markScreen" => Action::MarkScreen,
            "nextMark" => Action::NextMark,
            "previousMark" => Action::PrevMark,
            "reloadConfig" => Action::ReloadConfig,
            "about" => Action::About,
            "defaultTerminal" => Action::DefaultTerminal,
            "quit" => Action::Quit,
            _ => return None,
        };
        Some(action)
    }

    /// 命令面板中展示的全部动作。
    pub fn all() -> Vec<Action> {
        vec![
            Action::NewTab,
            Action::NewTabWithProfile,
            Action::CloseTab,
            Action::NextTab,
            Action::PrevTab,
            Action::SelectTab(0),
            Action::SelectTab(1),
            Action::SelectTab(2),
            Action::SelectTab(3),
            Action::SelectTab(4),
            Action::SelectTab(5),
            Action::SelectTab(6),
            Action::SelectTab(7),
            Action::LastTab,
            Action::RenameTab,
            Action::RenameWindow,
            Action::DuplicateTab,
            Action::MoveTabLeft,
            Action::MoveTabRight,
            Action::CloseOtherTabs,
            Action::CloseTabsToRight,
            Action::CommandHistory,
            Action::ToggleFullscreen,
            Action::ToggleFocusMode,
            Action::NewWindow,
            Action::SplitPane(SplitAxis::Horizontal),
            Action::SplitPane(SplitAxis::Vertical),
            Action::ClosePane,
            Action::FocusPane(Direction::Left),
            Action::FocusPane(Direction::Right),
            Action::FocusPane(Direction::Up),
            Action::FocusPane(Direction::Down),
            Action::TogglePaneZoom,
            Action::ToggleBroadcast,
            Action::ToggleReadOnly,
            Action::ToggleAlwaysOnTop,
            Action::SwapPane(Direction::Left),
            Action::SwapPane(Direction::Right),
            Action::SwapPane(Direction::Up),
            Action::SwapPane(Direction::Down),
            Action::MovePaneToNewTab,
            Action::TearOffTab,
            Action::ResizePane(Direction::Left),
            Action::ResizePane(Direction::Right),
            Action::ResizePane(Direction::Up),
            Action::ResizePane(Direction::Down),
            Action::CommandPalette,
            Action::Settings,
            Action::Search,
            Action::MarkMode,
            Action::SelectAll,
            Action::ToggleBlockSelection,
            Action::ExportBuffer,
            Action::ViewImage,
            Action::ScrollUp,
            Action::ScrollDown,
            Action::ScrollPageUp,
            Action::ScrollPageDown,
            Action::ScrollBottom,
            Action::PromptUp,
            Action::PromptDown,
            Action::PromptFirst,
            Action::PromptLast,
            Action::Copy,
            Action::Paste,
            Action::IncreaseFontSize,
            Action::DecreaseFontSize,
            Action::ResetFontSize,
            Action::TabSwitcher,
            Action::MarkScreen,
            Action::NextMark,
            Action::PrevMark,
            Action::ReloadConfig,
            Action::About,
            Action::DefaultTerminal,
            Action::Quit,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Tab,
    Enter,
    Escape,
    Backspace,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Chord {
    /// 解析 `ctrl+shift+t`、`alt+shift+plus`、`ctrl+tab` 这类写法。
    pub fn parse(text: &str) -> Option<Chord> {
        let parts: Vec<&str> = text.split('+').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return None;
        }
        // `alt+shift+plus` 里的 plus 是键名；单字符 `+` 无法通过 split 表达
        let (mods, key_text) = parts.split_at(parts.len() - 1);
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        for m in mods {
            match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                _ => return None,
            }
        }
        let key = parse_key_name(key_text[0].trim())?;
        Some(Chord {
            ctrl,
            alt,
            shift,
            key,
        })
    }

    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        parts.push(key_label(self.key));
        parts.join("+")
    }
}

pub fn parse_key_name(text: &str) -> Option<Key> {
    let lower = text.to_ascii_lowercase();
    let key = match lower.as_str() {
        "tab" => Key::Tab,
        "enter" | "return" => Key::Enter,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        "space" => Key::Space,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "prior" => Key::PageUp,
        "pagedown" | "next" => Key::PageDown,
        "insert" => Key::Insert,
        "delete" | "del" => Key::Delete,
        "plus" => Key::Char('+'),
        "minus" => Key::Char('-'),
        _ => {
            if let Some(rest) = lower.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u8>() {
                    if (1..=24).contains(&n) {
                        return Some(Key::F(n));
                    }
                }
            }
            let mut chars = text.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Key::Char(ch.to_ascii_lowercase())
        }
    };
    Some(key)
}

fn key_label(key: Key) -> String {
    match key {
        Key::Char(c) => c.to_string(),
        Key::Tab => "Tab".into(),
        Key::Enter => "Enter".into(),
        Key::Escape => "Esc".into(),
        Key::Backspace => "Backspace".into(),
        Key::Space => "Space".into(),
        Key::Up => "↑".into(),
        Key::Down => "↓".into(),
        Key::Left => "←".into(),
        Key::Right => "→".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "PgUp".into(),
        Key::PageDown => "PgDn".into(),
        Key::Insert => "Ins".into(),
        Key::Delete => "Del".into(),
        Key::F(n) => format!("F{n}"),
    }
}

pub struct Registry {
    bindings: Vec<(Chord, Action)>,
    /// 多键序列：按顺序按下这一串键才触发（配置写法 `ctrl+a,b`）。
    sequences: Vec<(Vec<Chord>, Action)>,
}

/// 多键序列的匹配结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceMatch {
    /// 完全不匹配。
    None,
    /// 是某个序列的前缀，继续等后续按键。
    Prefix,
    /// 完整匹配。
    Action(Action),
}

impl Registry {
    /// 默认键位：对齐 Windows Terminal（`Ctrl+Shift+T` 新建、`Ctrl+,` 设置），
    /// 并保留 `Ctrl+B` / `Ctrl+S` 作为兼容别名。
    pub fn defaults() -> Registry {
        let defaults: &[(&str, Action)] = &[
            ("ctrl+shift+t", Action::NewTab),
            ("ctrl+b", Action::NewTab),
            ("ctrl+shift+b", Action::NewTabWithProfile),
            ("ctrl+shift+w", Action::CloseTab),
            ("ctrl+tab", Action::NextTab),
            ("ctrl+shift+tab", Action::PrevTab),
            ("ctrl+1", Action::SelectTab(0)),
            ("ctrl+2", Action::SelectTab(1)),
            ("ctrl+3", Action::SelectTab(2)),
            ("ctrl+4", Action::SelectTab(3)),
            ("ctrl+5", Action::SelectTab(4)),
            ("ctrl+6", Action::SelectTab(5)),
            ("ctrl+7", Action::SelectTab(6)),
            ("ctrl+8", Action::SelectTab(7)),
            ("ctrl+9", Action::LastTab),
            ("ctrl+shift+r", Action::RenameTab),
            ("ctrl+shift+d", Action::DuplicateTab),
            ("ctrl+shift+pageup", Action::MoveTabLeft),
            ("ctrl+shift+pagedown", Action::MoveTabRight),
            ("ctrl+shift+h", Action::CommandHistory),
            ("ctrl+shift+n", Action::NewWindow),
            ("ctrl+shift+alt+f", Action::ToggleFocusMode),
            ("f11", Action::ToggleFullscreen),
            (
                "alt+shift+-",
                Action::SplitPane(SplitAxis::Horizontal),
            ),
            (
                "alt+shift+plus",
                Action::SplitPane(SplitAxis::Vertical),
            ),
            ("ctrl+shift+p", Action::CommandPalette),
            ("ctrl+,", Action::Settings),
            ("ctrl+s", Action::Settings),
            ("ctrl+shift+f", Action::Search),
            ("ctrl+shift+m", Action::MarkMode),
            ("ctrl+shift+a", Action::SelectAll),
            ("ctrl+shift+alt+s", Action::ToggleBlockSelection),
            ("ctrl+shift+i", Action::ViewImage),
            ("alt+arrowleft", Action::FocusPane(Direction::Left)),
            ("alt+arrowright", Action::FocusPane(Direction::Right)),
            ("alt+arrowup", Action::FocusPane(Direction::Up)),
            ("alt+arrowdown", Action::FocusPane(Direction::Down)),
            ("ctrl+shift+z", Action::TogglePaneZoom),
            ("ctrl+shift+alt+b", Action::ToggleBroadcast),
            ("ctrl+shift+alt+r", Action::ToggleReadOnly),
            ("ctrl+shift+alt+a", Action::ToggleAlwaysOnTop),
            ("ctrl+shift+alt+left", Action::SwapPane(Direction::Left)),
            ("ctrl+shift+alt+right", Action::SwapPane(Direction::Right)),
            ("ctrl+shift+alt+up", Action::SwapPane(Direction::Up)),
            ("ctrl+shift+alt+down", Action::SwapPane(Direction::Down)),
            ("ctrl+shift+alt+t", Action::MovePaneToNewTab),
            ("ctrl+shift+alt+o", Action::TearOffTab),
            ("alt+shift+left", Action::ResizePane(Direction::Left)),
            ("alt+shift+right", Action::ResizePane(Direction::Right)),
            ("alt+shift+up", Action::ResizePane(Direction::Up)),
            ("alt+shift+down", Action::ResizePane(Direction::Down)),
            ("ctrl+shift+up", Action::PromptUp),
            ("ctrl+shift+down", Action::PromptDown),
            ("ctrl+shift+home", Action::PromptFirst),
            ("ctrl+alt+up", Action::ScrollUp),
            ("ctrl+alt+down", Action::ScrollDown),
            ("shift+pageup", Action::ScrollPageUp),
            ("shift+pagedown", Action::ScrollPageDown),
            ("ctrl+shift+end", Action::ScrollBottom),
            ("ctrl+shift+c", Action::Copy),
            ("ctrl+shift+v", Action::Paste),
            ("ctrl+=", Action::IncreaseFontSize),
            ("ctrl+-", Action::DecreaseFontSize),
            ("ctrl+0", Action::ResetFontSize),
            ("ctrl+alt+tab", Action::TabSwitcher),
            ("ctrl+shift+alt+m", Action::MarkScreen),
            ("ctrl+alt+.", Action::NextMark),
            ("ctrl+alt+,", Action::PrevMark),
        ];
        let bindings = defaults
            .iter()
            .filter_map(|(keys, action)| Chord::parse(keys).map(|c| (c, *action)))
            .collect();
        Registry {
            bindings,
            sequences: Vec::new(),
        }
    }

    /// 用配置里的 `[[actions]]` 覆盖/追加绑定。
    pub fn from_config(custom: &[ActionBinding]) -> (Registry, Vec<String>) {
        let mut registry = Registry::defaults();
        let mut warnings = Vec::new();
        for binding in custom {
            let Some(action) = Action::from_id(&binding.command) else {
                warnings.push(format!(
                    "actions 中未知的 command「{}」，已忽略",
                    binding.command
                ));
                continue;
            };
            if binding.keys.trim().is_empty() {
                continue;
            }
            // `ctrl+a,b`：逗号分隔的多键序列（chord 串）。
            let parts: Vec<&str> = binding
                .keys
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() > 1 {
                let mut keys = Vec::with_capacity(parts.len());
                let mut bad = None;
                for part in &parts {
                    match Chord::parse(part) {
                        Some(chord) => keys.push(chord),
                        None => {
                            bad = Some(*part);
                            break;
                        }
                    }
                }
                if let Some(part) = bad {
                    warnings.push(format!(
                        "actions 中无法解析的按键「{part}」（来自「{}」）",
                        binding.keys
                    ));
                    continue;
                }
                // 同一个动作换键位时清掉旧的单键/序列绑定。
                registry.bindings.retain(|(_, a)| *a != action);
                registry.sequences.retain(|(_, a)| *a != action);
                registry.sequences.push((keys, action));
                continue;
            }
            let Some(chord) = Chord::parse(&binding.keys) else {
                warnings.push(format!(
                    "actions 中无法解析的按键「{}」",
                    binding.keys
                ));
                continue;
            };
            if let Some((_, existing)) = registry.bindings.iter().find(|(c, _)| *c == chord) {
                if *existing == action {
                    // 与默认键位完全一致：不告警、不重复绑定
                    continue;
                }
                warnings.push(format!("快捷键 {} 重复绑定，后者生效", binding.keys));
            }
            // 与 Windows Terminal 一致：给同一个动作换键位时，旧绑定一并移除
            registry
                .bindings
                .retain(|(c, a)| *c != chord && *a != action);
            registry.bindings.push((chord, action));
        }
        (registry, warnings)
    }

    pub fn resolve(&self, chord: &Chord) -> Option<Action> {
        self.bindings
            .iter()
            .find(|(c, _)| c == chord)
            .map(|(_, a)| *a)
    }

    /// 按已按下的键序列匹配：完整命中 / 仍是前缀 / 不匹配。
    pub fn resolve_sequence(&self, keys: &[Chord]) -> SequenceMatch {
        if keys.is_empty() {
            return SequenceMatch::None;
        }
        if let Some((_, action)) = self
            .sequences
            .iter()
            .find(|(sequence, _)| sequence.as_slice() == keys)
        {
            return SequenceMatch::Action(*action);
        }
        if self
            .sequences
            .iter()
            .any(|(sequence, _)| sequence.len() > keys.len() && sequence[..keys.len()] == *keys)
        {
            return SequenceMatch::Prefix;
        }
        SequenceMatch::None
    }

    pub fn keys_for(&self, action: Action) -> Option<String> {
        if let Some((sequence, _)) = self.sequences.iter().find(|(_, a)| *a == action) {
            return Some(
                sequence
                    .iter()
                    .map(|chord| chord.label())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        self.bindings
            .iter()
            .find(|(_, a)| *a == action)
            .map(|(c, _)| c.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_binding_matches_prefix_then_action() {
        let binding = ActionBinding {
            command: "newTab".to_string(),
            keys: "ctrl+a,b".to_string(),
        };
        let (registry, warnings) = Registry::from_config(&[binding]);
        assert!(warnings.is_empty(), "不应有警告：{warnings:?}");
        let first = Chord::parse("ctrl+a").unwrap();
        let second = Chord::parse("b").unwrap();
        assert_eq!(
            registry.resolve_sequence(&[first]),
            SequenceMatch::Prefix,
            "第一个键应等后续键"
        );
        assert_eq!(
            registry.resolve_sequence(&[first, second]),
            SequenceMatch::Action(Action::NewTab)
        );
        assert_eq!(
            registry.resolve_sequence(&[second]),
            SequenceMatch::None,
            "单独按 b 不应触发"
        );
        assert_eq!(registry.keys_for(Action::NewTab), Some("Ctrl+a, b".to_string()));
    }

    #[test]
    fn chord_parsing() {
        let chord = Chord::parse("ctrl+shift+t").unwrap();
        assert!(chord.ctrl && chord.shift && !chord.alt);
        assert_eq!(chord.key, Key::Char('t'));

        let chord = Chord::parse("alt+shift+plus").unwrap();
        assert_eq!(chord.key, Key::Char('+'));

        let chord = Chord::parse("ctrl+shift+tab").unwrap();
        assert_eq!(chord.key, Key::Tab);

        assert!(Chord::parse("hyper+x").is_none());
    }

    #[test]
    fn default_bindings_new_tab_and_settings() {
        let registry = Registry::defaults();
        let new_tab = Chord::parse("ctrl+b").unwrap();
        assert_eq!(registry.resolve(&new_tab), Some(Action::NewTab));
        // Windows Terminal 默认键位，旧键保留为别名。
        let wt_new_tab = Chord::parse("ctrl+shift+t").unwrap();
        assert_eq!(registry.resolve(&wt_new_tab), Some(Action::NewTab));
        let wt_settings = Chord::parse("ctrl+,").unwrap();
        assert_eq!(registry.resolve(&wt_settings), Some(Action::Settings));
        let settings = Chord::parse("ctrl+s").unwrap();
        assert_eq!(registry.resolve(&settings), Some(Action::Settings));
        let first_tab = Chord::parse("ctrl+1").unwrap();
        assert_eq!(registry.resolve(&first_tab), Some(Action::SelectTab(0)));
        let last_tab = Chord::parse("ctrl+9").unwrap();
        assert_eq!(registry.resolve(&last_tab), Some(Action::LastTab));
        let rename = Chord::parse("ctrl+shift+r").unwrap();
        assert_eq!(registry.resolve(&rename), Some(Action::RenameTab));
        let split = Chord::parse("alt+shift+-").unwrap();
        assert_eq!(
            registry.resolve(&split),
            Some(Action::SplitPane(SplitAxis::Horizontal))
        );
        assert_eq!(
            registry.keys_for(Action::CommandPalette).as_deref(),
            Some("Ctrl+Shift+p")
        );
    }

    #[test]
    fn config_overrides_binding() {
        let (registry, warnings) = Registry::from_config(&[ActionBinding {
            command: "splitPaneHorizontal".into(),
            keys: "alt+shift+d".into(),
        }]);
        assert!(warnings.is_empty(), "{warnings:?}");
        let chord = Chord::parse("alt+shift+d").unwrap();
        assert_eq!(
            registry.resolve(&chord),
            Some(Action::SplitPane(SplitAxis::Horizontal))
        );
        // 旧键位已被移除
        let old = Chord::parse("alt+shift+-").unwrap();
        assert_eq!(registry.resolve(&old), None);
    }

    #[test]
    fn identical_override_is_silent() {
        let (registry, warnings) = Registry::from_config(&[ActionBinding {
            command: "splitPaneHorizontal".into(),
            keys: "alt+shift+-".into(),
        }]);
        assert!(warnings.is_empty(), "与默认一致不应告警：{warnings:?}");
        let chord = Chord::parse("alt+shift+-").unwrap();
        assert_eq!(
            registry.resolve(&chord),
            Some(Action::SplitPane(SplitAxis::Horizontal))
        );
    }

    #[test]
    fn unknown_action_command_warns() {
        let (_, warnings) = Registry::from_config(&[ActionBinding {
            command: "noSuchAction".into(),
            keys: "ctrl+x".into(),
        }]);
        assert_eq!(warnings.len(), 1);
    }
}
