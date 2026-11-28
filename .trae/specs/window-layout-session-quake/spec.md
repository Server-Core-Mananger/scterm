# 规格：布局 CLI / 会话恢复 / Quake 热键

## 背景（已核实）

* 客户端只有 `server`、`shell`、`reload`、`actions` 四个子命令，其余参数一律当作未知命令；没有 `--layout` 或 `--quake` 入口（[main.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/main.rs#L36-L70)）。
* 窗格树已经支持任意嵌套与比例：`Node::Leaf` / `Node::Split { axis, ratio, ... }`，`split_at`、`compute` 可直接复用（[layout.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/layout.rs#L42-L76)、[layout.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/layout.rs#L331-L337)）。
* `App::new` 固定先建一个默认标签页（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L152-L194)），`new_tab_with_profile` 只建单窗格标签页（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L202-L222)）。
* 客户端在正常退出前没有保存任何会话状态；`App::quit` 由主循环观察到后直接清理（[client.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ipc/client.rs#L177-L283)）。
* `win32.rs` 已声明 `GetConsoleWindow`，但未声明 `RegisterHotKey`、`ShowWindow`、`GetMessageW` 等 user32 API（[win32.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/platform/win32.rs#L240-L378)）。
* 配置解析器只支持表、表数组、字符串/整数/布尔/字符串数组，不支持内联表与点号键（[toml.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/config/toml.rs#L1-L6)）。

## 目标

1. `scterm --layout <名称或表达式>`：启动客户端时按布局模板建标签页，支持左右/上下嵌套、比例、任意 profile。
2. 配置 `[layouts]` 提供命名布局；`scterm reload` 列出全部布局。
3. 会话恢复：正常退出时保存标签页标题、窗格树、比例、焦点与活动标签；下次启动按 `behavior.restore_session` 恢复（默认 `true`）。
4. Quake：`[quake]` 配置全局呼出热键；`scterm --quake` 启动后隐藏窗口，按热键显示/隐藏并置顶。
5. 零第三方依赖、Server Core 可用、中文界面与注释；不改协议、不改自研 shell。

## 非目标

* 不做亚克力/Mica、真透明、圆角、标签拖出成新窗口、连字/可变字体、彩色 emoji、Sixel/kitty 图像（用户明确排除）。
* 不做 Windows Terminal 的 JSON 布局文件、`--window` 窗口分屏、`--profile`/`--startingDirectory` 等其他 CLI 参数。
* 不恢复子进程内运行状态（只恢复 profile 与窗格布局，窗格重新启动）。
* 不新增设置面板行（布局/恢复/Quake 只走配置与 CLI）。
* 不做把布局应用到已运行实例（每次 `--layout` 都是新客户端进程）。

## 详细设计

### F1 布局表达式（`src/ui/layout.rs`）

新增纯数据解析器，复用现有 `Axis`：

```rust
pub enum LayoutNode {
    Pane(String),
    Split { axis: Axis, ratio: u16, first: Box<LayoutNode>, second: Box<LayoutNode> },
}
```

语法（大小写不敏感、忽略空白）：

```
node   := "h" [digits] "(" node "," node ")"
        | "v" [digits] "(" node "," node ")"
        | leaf
leaf   := 双引号字符串（支持 \" \\ 转义） | 裸名字（到 , ) 空白为止）
```

* `h` = 左右分（分隔线竖着，新窗格在右），`v` = 上下分（新窗格在下）。
* 可选百分比是**第一个子节点**的占比，范围 5–95；省略为 50。写成 `h30(pwsh,cmd)`、`h(pwsh,v(cmd,pwsh))`。
* 裸名字禁止 `(,)` 与引号；会话写出时如遇特殊字符自动加双引号并转义 `\` `"`。
* `LayoutNode::parse(&str) -> Result<LayoutNode, String>`、`LayoutNode::profiles() -> Vec<&str>`。
* `Node::to_spec(&HashMap<u32, String>) -> String`：叶按 profile 名、Split 按 `h/v` 与比例输出；与 `parse` 互逆。
* 单测覆盖：单叶、带空格/引号名字、嵌套、比例、错误输入（空串、缺括号、未知轴、比例越界）。

### F2 配置（`src/config/mod.rs`）

1. `BehaviorConfig` 追加 `restore_session: bool`，默认 `true`；解析 `restore_session`。
2. 新增 `QuakeConfig { enabled: bool, hotkey: String, topmost: bool }`，默认 `false / "win+\`" / true`；解析 `[quake]`。
3. `Config` 追加 `layouts: Vec<(String, String)>`，解析 `[layouts]` 表的每个字符串键；重复名保留第一个并告警。
4. `Config::session_path()`：`Config::path()` 同目录 `session.toml`（受 `SCTERM_CONFIG` 影响，便于测试）。
5. `DEFAULT_CONFIG` 增加 `restore_session = true`、`[layouts]` 示例（注释）、`[quake]` 段与注释。
6. 解析测试：新字段默认值、显式值、布局重复名告警。

### F3 布局启动（`src/ui/app.rs` + `src/ipc/client.rs` + `src/main.rs`）

1. `App::new_empty(config, cols, rows, tx)` 不建标签页；`App::new` = `new_empty` + `new_tab()`，现有测试与调用不变。
2. `App::new_tab_with_layout(&LayoutNode)`：递归分配窗格 id、构建 `Node`、设为活动标签；标题取第一个叶子的 profile，焦点取第一个叶子。未知 profile 回退 `default_profile`。
3. 客户端新增 `pub struct Options { layout: Option<String>, quake: bool }`，`run(options)`。
4. 布局解析在拉起后台服务之前完成：
   * 先按名字查 `[layouts]`，查不到则把参数本身当表达式；
   * 解析失败或引用了不存在的 profile → 直接返回中文错误，不启动服务。
5. 启动顺序：`App::new_empty` → 有 `--layout` 用布局建标签页；否则按会话恢复；仍未建出标签页则 `new_tab()` → `enable_profile_font`。
6. `main.rs` 拆出 `parse_cli(args) -> Result<Cli, String>`：
   * 保留 `server/shell/reload/actions/--verbose/--detached/--help/--version`；
   * 新增 `--layout <值>`、`--layout=<值>`、`--quake`；
   * `--layout`/`--quake` 与子命令同时出现、缺少值、未知命令/选项 → 中文错误 + 非零退出；
   * 测试 `parse_cli` 的新旧组合。

### F4 会话恢复（新增 `src/session.rs`）

```rust
pub struct SessionTab { pub title: String, pub custom_title: bool, pub focus: usize, pub layout: String }
pub struct Session { pub active: usize, pub tabs: Vec<SessionTab> }
pub fn path() -> PathBuf;                 // Config::session_path()
pub fn load() -> Option<Session>;         // 文件不存在/损坏 → None + 日志
impl Session {
    pub fn capture(app: &App) -> Session; // 活动标签 + 每个标签的 title/custom/focus/layout
    pub fn save(&self, path: &Path) -> Result<(), String>; // 先写 .tmp 再 rename
}
```

文件格式（本项目 TOML 子集可解析，标题做转义）：

```toml
active = 2

[[tabs]]
title = "pwsh"
custom_title = false
focus = 1
layout = "h30(pwsh,v(cmd,pwsh))"
```

1. `capture`：`Node::to_spec` 从 `PaneState.profile` 生成布局；只保存树的形状与 profile，不保存输出。
2. `App::restore_session(&Session)`：逐标签解析 layout、建窗格；`focus` 按叶子顺序下标定位（越界取 0）；标题/自定义标题照原样；活动标签取 `active`（越界取 0）；未知 profile 回退默认。恢复后设置状态提示「已恢复 N 个标签页」。
3. 客户端正常退出时：`behavior.restore_session` 为真则 `Session::capture` 并写 `session.toml`；失败只 `logging::warn`，不影响退出。
4. `--layout` 优先于会话恢复（显式参数不读取会话）。
5. 单测：capture → save → load 往返、标题含引号/换行、损坏文件返回 None、恢复后标签数量/焦点/比例一致。

### F5 Quake（新增 `src/platform/quake.rs`）

1. 纯解析（可单测）：

```rust
pub struct Hotkey { pub mods: u32, pub vk: u32, pub label: String }
pub fn parse(text: &str) -> Result<Hotkey, String>
```

* 支持 `win`/`ctrl`/`alt`/`shift`，至少一个修饰键；大小写不敏感；
* 键名：`a-z`、`0-9`、`f1-f24`、`space`、`tab`、`enter`、`` ` ``/`backtick`、`minus`、`plus`、`comma`、`period`；
* `win` → `MOD_WIN`，`ctrl` → `MOD_CONTROL`，另加 `MOD_NOREPEAT`。

2. `pub fn start(text: &str) -> Result<(), String>`：
   * 专用线程先 `RegisterHotKey(NULL, 1, mods|MOD_NOREPEAT, vk)`，用 channel 同步返回是否成功；
   * 成功后 `GetMessageW` 循环监听 `WM_HOTKEY`；
   * 每次热键调用 `toggle_console(topmost)`：窗口可见 → `ShowWindow(SW_HIDE)`；不可见 → `ShowWindow(SW_RESTORE/SW_SHOW)` + `SetForegroundWindow` + `BringWindowToTop`，`topmost` 为真时 `SetWindowPos(HWND_TOPMOST, SWP_NOMOVE|SWP_NOSIZE|SWP_SHOWWINDOW)`。
   * 注册失败返回中文错误，调用方只告警，不阻断客户端。
3. `pub fn hide_console()`：`--quake` 且热键注册成功后调用；`pub fn show_console()` 供测试/热键复用。
4. 客户端：`config.quake.enabled || options.quake` 时调用 `quake::start`；`options.quake` 且注册成功 → 隐藏窗口。热键注册失败时保持窗口可见并显示状态提示。
5. `win32.rs` 补声明：`RegisterHotKey`、`GetMessageW`、`IsWindowVisible`、`ShowWindow`、`IsIconic`、`SetForegroundWindow`、`BringWindowToTop`、`SetWindowPos`，以及 `MSG`/`POINT`、`MOD_*`、`SW_*`、`WM_HOTKEY`、`HWND_TOPMOST`、`SWP_*` 常量。
6. 单测只测 `parse`（不注册真实热键）：`win+\``、`ctrl+alt+space`、`alt+f12`、大小写、无修饰键报错、未知键报错。

## 影响文件

* `src/ui/layout.rs`（`LayoutNode` + `Node::to_spec` + 测试）
* `src/ui/app.rs`（`new_empty`、`new_tab_with_layout`、`restore_session`）
* `src/session.rs`（新增）、`src/main.rs`（`mod session; mod platform::quake`、CLI）
* `src/config/mod.rs`（`restore_session`、`QuakeConfig`、`layouts`、`session_path`、默认配置、测试）
* `src/ipc/client.rs`（`Options`、布局/会话/Quake 接线、退出保存）
* `src/platform/quake.rs`（新增）、`src/platform/win32.rs`、`src/platform/mod.rs`
* `docs/architecture.md` 留到批 12 统一更新。

## 验收

1. `cargo test --quiet -- --test-threads=1 --skip e2e::` 全绿（217 基线 + 新增）。
2. `cargo build --release` 无警告。
3. `scterm --layout "h(pwsh,v(cmd,pwsh))"` 启动后一个标签页内 3 个窗格；`scterm --layout <配置名>` 同样生效；未知 profile/坏表达式给出中文错误且不启动。
4. 正常退出后 `%APPDATA%\scterm\session.toml` 生成；再次启动恢复标签页数量、比例、焦点、活动标签；`restore_session = false` 时不保存/不恢复。
5. `[quake] enabled = true` 时 `win+\`` 可隐藏/显示窗口；`scterm --quake` 启动即隐藏，按热键呼出并置顶；热键被占用时只告警。
6. `scterm reload` 列出布局数量/名称与 Quake 配置；`scterm --help` 含新参数。

## 已按默认决策实现（无需再确认）

* 会话恢复默认开启，配置可关；只在正常退出保存一次。
* 布局表达式用 `h/v` 嵌套语法，比例省略为 50。
* Quake 默认热键 `win+\``，默认不启用；`--quake` 只影响本次启动。
