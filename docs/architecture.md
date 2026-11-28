# scterm 架构设计（阶段 0 基线）

> 目标：在 Windows Server Core（无 GUI）环境下，提供以 Windows Terminal 交互范式为蓝本的终端多路复用工具。
> 本文档固化分层边界、进程模型、IPC 协议、配置模型与能力降级策略；阶段 0 的实现必须严格落在本文件定义的接口内。

## 1. 目标与边界

**做**：ConPTY 驱动、UTF-8/VT 解析、字符网格渲染、标签/窗格、命令面板、动作系统、配置重载、本机多路复用。

**不做（明确非目标）**：
- 任何远程能力（SSH / WinRM / 远端 attach）；本机之外一律不涉及。
- 亚像素字体、背景 GIF——属 GUI 客户端路径，Server Core 核心路径不实现。
- 彩色 emoji 字形渲染：降级为双宽占位。
- 图形化设置界面：配置只通过 TOML + `scterm reload`。

## 2. 分层边界（对齐 Windows Terminal）

代码层面必须显式分离四层，禁止跨层直接调用：

| 层 | 职责 | 允许依赖 | 阶段 0 状态 |
|---|---|---|---|
| `Connection` | 与 PTY 后端交互：ConPTY 创建/读写/Resize/回收；未来扩展 WSL、串口 | `platform` | ConPTY 完整实现 |
| `Emulation` | VT 字节流 → 屏幕状态（ScreenBuffer、光标、备用屏、滚动区） | 无（纯逻辑，可单测） | 仅透传，不解析（阶段 1 实现） |
| `Rendering` | 屏幕状态 → 终端输出（最小差异 VT 序列）；鼠标/键盘输入 → 动作或字节 | `Emulation` | 仅原始字节透传 |
| `Action` | 动作注册表 + 键位分发；命令面板与自定义快捷键的唯一样式入口 | 全部 UI 层能力的抽象接口 | 枚举骨架 + 分发器 |
| `Platform` | Win32 能力探测、控制台模式、版本判定、日志 | 系统 | 完整实现 |

**硬性规则**：任何 UI 操作必须表达为 `Action`，快捷键只绑定到 `Action`，不允许快捷键直接改 UI 状态。阶段 0 先把 `Action` 枚举与分发器立起来，后续新增功能只需注册，不需要改键位逻辑。

## 3. 进程模型

```
 scterm.exe (client)                     scterm.exe server (daemon)
 ┌──────────────────────┐                ┌───────────────────────────────┐
 │ raw console input    │  named pipe    │ Session                        │
 │ rendering loop       │◄──────────────►│  ├─ Tab 0 [pane tree]          │
 │ action dispatcher    │  binary frames │  │    └─ Pane → ConPTY → cmd    │
 └──────────────────────┘                │  └─ Tab 1 ...                  │
                                         └───────────────────────────────┘
```

- **隔离单位**：用户 SID。管道名 `\\.\pipe\scterm-<sid>`，安全描述符仅授予该 SID 与本机 SYSTEM，拒绝其他用户连接。
- **单实例**：server 启动时抢占命名互斥量 `Local\scterm-server-<sid>`；已被占用则直接退出（由已有 server 服务）。
- **自动拉起**：client 首次 `CreateFile` 失败（`ERROR_FILE_NOT_FOUND`）→ 以 `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` 启动 `scterm.exe server --detached`（父进程退出不影响 server），随后以 50ms 间隔重试连接，上限 2s。
- **PTY 归属**：ConPTY 与其子进程句柄只存在于 server；client 断开不杀 PTY（支撑后续 attach/detach）。
- **回收顺序**（每个 Pane）：`ClosePseudoConsole` → 关闭管道 → `TerminateProcess` 兜底（若 3s 内未退出）→ 关闭进程/线程句柄。任何一步失败都记录 `error` 级日志，不得影响其他 Pane。

## 4. IPC 协议

### 4.1 帧格式（固定 12 字节头，小端）

```
offset 0  magic   4B  "SCTM"
offset 4  ver     1B  协议版本（当前 1）
offset 5  type    1B  帧类型
offset 6  flags   2B  预留，必须为 0
offset 8  length  4B  payload 长度（上限 1 MiB，超限即断连并记录）
offset 12 payload length 字节
```

payload 统一采用「定长结构体 + 可选变长尾部（UTF-8）」，字符串一律 `u32 len + bytes`，不依赖平台结构体布局。

### 4.2 帧类型

| type | 名称 | 方向 | payload |
|---|---|---|---|
| 0x01 | `Hello` | C→S | `proto_ver:u16, client_build:u32, caps:u32, cols:u16, rows:u16, profile:str` |
| 0x02 | `HelloAck` | S→C | `proto_ver:u16, server_build:u32, caps_negotiated:u32, session_id:u64` |
| 0x03 | `CreatePane` | C→S | `pane_id:u32, profile:str, cols:u16, rows:u16` |
| 0x04 | `PaneCreated` | S→C | `pane_id:u32, pid:u32` |
| 0x05 | `Input` | C→S | `pane_id:u32, bytes` |
| 0x06 | `Output` | S→C | `pane_id:u32, bytes`（阶段 4 起可被 `ScreenDiff` 替代） |
| 0x07 | `Resize` | C→S | `pane_id:u32, cols:u16, rows:u16` |
| 0x08 | `PaneExited` | S→C | `pane_id:u32, exit_code:i32` |
| 0x09 | `Ping` | 双向 | `token:u64` |
| 0x0A | `Pong` | 双向 | `token:u64` |
| 0x0B | `Error` | S→C | `code:u16, message:str` |
| 0x0C | `ClosePane` | C→S | `pane_id:u32` |
| 0x0D | `Attach` | C→S | `session_id:u64, layout:str, pane_ids:[u32]`（接入已有会话） |
| 0x0E | `Attached` | S→C | `session_id:u64, pane_count:u32` |
| 0x0F | `MovePanes` | C→S | `pane_ids:[u32]`（搬到新会话，标签拖出用） |
| 0x10 | `SessionCreated` | S→C | `session_id:u64` |
| 0x11 | `CloseSession` | C→S | 空（正常退出时关闭会话内所有窗格） |

> 预留（未实现）：`ScreenDiff`（服务端差异化推屏）与 `ActionRequest`（可编程控制平面）
> 从 0x20 起分配，避免与上面已实现的帧号冲突。

### 4.3 握手与降级

1. client 发 `Hello`，携带自身 build 与能力位；server 回 `HelloAck`，能力位取**交集**（双方都支持才为真）。
2. 协议版本取 `min(client, server)`；主版本不一致时 server 回 `Error{code=0x0001}` 并断连。
3. 阶段 0 仅协商以下能力位（其余保留）：

| bit | 能力 | 探测来源 |
|---|---|---|
| 0 | `TRUECOLOR` | 配置 `render.truecolor` + conhost 版本 |
| 1 | `MOUSE_REPORT` | build ≥ 18362 且 `render.mouse=true` |
| 2 | `BRACKETED_PASTE` | 恒为真（由本工具自身实现） |
| 3 | `OSC52` | 配置开启且未被探测失败标记 |
| 4 | `SIXEL` | 阶段 3 探测，阶段 0 恒假 |

## 5. 配置模型（TOML）

路径：`%APPDATA%\scterm\config.toml`。缺失时首次运行写出默认配置；解析失败不覆盖用户文件，回退内置默认值并打印中文错误。

```toml
default_profile = "scterm"
scrollback = 10000

[render]
mouse = true                  # 自动叠加上表 build 判定
truecolor = "auto"            # auto | always | never
font_face = "Consolas"        # 可选：控制台字体（需系统已安装，Server Core 可用字体有限）
font_size = 16                # 可选：字号像素高度（6–72）
gradient = "vertical"         # 背景渐变：off | vertical | horizontal | diagonal
# gradient_top = "#2b3440"    # 可选：自定义渐变两端颜色；不写则按配色背景自动推导
# gradient_bottom = "#05070a"

[behavior]
copy_on_select = false        # 选中文本松开鼠标即复制到剪贴板

# 自研 shell：command = "@self" 由配置加载时替换为 scterm.exe 的真实路径
[[profiles]]
name = "scterm"
command = "@self"
args = ["shell"]
cwd = "%USERPROFILE%"
color_scheme = "Campbell"

[[profiles]]
name = "pwsh"
command = "pwsh.exe"
args = ["-NoLogo"]
cwd = "%USERPROFILE%"
color_scheme = "Campbell"

[[profiles]]
name = "cmd"
command = "cmd.exe"
cwd = "C:\\"

[[color_schemes]]
name = "Campbell"
foreground = "#CCCCCC"
background = "#0C0C0C"
cursor = "#FFFFFF"
selection = "#264F78"
# 16 色 ANSI 调色板：ansi_0..ansi_15，顺序为 黑/红/绿/黄/蓝/紫/青/白 + 亮色 8 项
ansi_0 = "#0C0C0C"
ansi_1 = "#C50F1F"
ansi_2 = "#13A10E"
ansi_3 = "#C19C00"
ansi_4 = "#0037DA"
ansi_5 = "#881798"
ansi_6 = "#3A96DD"
ansi_7 = "#CCCCCC"
ansi_8 = "#767676"
ansi_9 = "#E74856"
ansi_10 = "#16C60C"
ansi_11 = "#F9F1A5"
ansi_12 = "#3B78FF"
ansi_13 = "#B4009E"
ansi_14 = "#61D6D6"
ansi_15 = "#F2F2F2"

[[actions]]
command = "splitPane"
keys = "alt+shift+d"          # 为空字符串表示仅命令面板可用
```

约束：
- `actions` 允许覆盖默认键位；同一 `keys` 冲突时后出现者生效并打印警告。
- profile 中引用的 `color_scheme` 不存在时回退到内置 Campbell 并警告。
- `ansi_*` 只写一部分时，未写或非法的项回退到 Campbell 对应颜色并警告；一项都不写则沿用宿主终端的 ANSI 配色；旧配置里与内置同名的方案会自动补齐内置调色板。
- 内置配色有 64 套（16 套 Windows Terminal 官方 + 48 套常用社区主题），无需写进配置文件；`scterm reload` 会列出全部名字。
- `cwd` 支持 `%VAR%` 展开，展开失败回退 `%USERPROFILE%`。
- `command = "@self"` 在 `Config::normalize()` 中替换为 `std::env::current_exe()`；服务端解析 profile 时即得到 `<scterm.exe> shell`。
- 出厂默认 profile 为 `powershell`（探测 `pwsh.exe`，缺失时回退 Windows PowerShell 5.1）；自研 shell（`scterm`）与 `cmd` 仍保留在 profile 列表里，可在设置面板切换。
- 旧版配置（只有 cmd / pwsh、`default_profile = "cmd"`）加载时自动补上 `scterm` profile，并把仍指向 cmd 的旧默认迁到 `powershell`，同时在 `scterm reload` 里以「提示」形式告知；用户显式写 `default_profile = "cmd"` 仍然生效。

## 6. 能力探测与降级矩阵

| 能力 | 探测/判定 | 降级策略 |
|---|---|---|
| ConPTY 可用性 | `CreatePseudoConsole` 返回失败 | 报错并退出，提示最低系统要求（Win10 1809 / Server 2019） |
| 鼠标上报 | build < 18362 视为缺陷版本 | 强制关闭 `?1000/1002/1006`，记录 WARN，命令面板中该动作置灰 |
| 真彩色 | 配置 + 探测 | 降级 256 色，再降 16 色 |
| 备用屏幕 `?1049` | 恒支持 | 无 |
| 宽字符/CJK | 内置宽度表 + East Asian Width | 未知宽度按 1 处理并记录一次 |
| emoji | 无彩色字形 | 双宽占位单元格 |
| Sixel 内嵌图像 | 已实现解码与 GUI 像素绘制 | ConPTY 会吃掉 DCS，需把 profile 设为 `output = "pipe"` |
| OSC 52 剪贴板 | 尝试设置 + 超时无回执 | 内部粘贴缓冲 |
| 背景图/透明/亚像素 | 平台不支持 | 文档标注「WT 桌面端专属」 |

日志：`%LOCALAPPDATA%\scterm\logs\scterm-YYYYMMDD.log`，UTF-8，滚动保留 7 天。`--verbose` 提升到 debug 级；默认 info。所有日志与用户可见错误信息使用中文。

## 7. 代码结构

```
src/
  main.rs            CLI：client / server / reload / actions / --verbose / --help
  proto/
    mod.rs           帧编解码（12B 头 + payload，长度上限校验）
    msg.rs           各帧 payload 结构体（小端编解码）
    caps.rs          能力位与协商
  ipc/
    pipe.rs          命名管道（SID 安全描述符 + 重叠 I/O 读写）
    server.rs        server 主循环：accept、连接线程 + 写线程、窗格表、profile 解析
    client.rs        连接、自动拉起、输入分发、输出渲染、尺寸同步
  term/
    conpty.rs        CreatePseudoConsole/Resize/Close、属性列表、启动目录、输出泵
  emulation/
    screen.rs        字符网格、Cell/Attrs/Color、光标、滚动区、备用屏幕、回看缓冲
    parser.rs        VT 状态机（CSI/OSC/ESC/DCS）+ UTF-8 解码 + DSR 回写
  render/
    mod.rs           差异渲染（最小 VT 序列）、SGR 生成、256 色降级
  ui/
    app.rs           应用状态：标签页、窗格树、面板/搜索、合成绘制、动作执行
    layout.rs        Rect / Node（Leaf|Split）/ 布局与邻接焦点
    palette.rs       命令面板模糊匹配
    search.rs        回看缓冲搜索与导航
  input/
    mod.rs           控制台输入记录 → Chord / VT 字节；键盘全键位翻译
  config/
    mod.rs           配置模型、默认值、校验、默认配置落盘
    toml.rs          零依赖 TOML 子集解析器
  platform/
    win32.rs         手写 Win32 FFI
    console.rs       原始输入 / VT 输出、输入记录、尺寸读取、模式恢复
    clipboard.rs     CF_UNICODETEXT 读写（Ctrl+Shift+V 与 OSC 52）
    version.rs       build 号与鼠标能力判定
    logging.rs       UTF-8 文件日志
  action/
    mod.rs           Action 枚举 + Chord + 可配置键位注册表
  shell/
    mod.rs           自研 shell 主循环、控制台模式切换、输出（含重定向）抽象
    lineedit.rs      行编辑：重绘、历史、Ctrl+C/Ctrl+L、Tab 补全调用
    parse.rs         变量展开、分词、引号/^ 转义、管道与重定向
    complete.rs      命令 / 别名 / PATH / 文件补全
    builtins.rs      cd dir cls echo set type del mkdir copy move where alias history run ver help exit
    exec.rs          别名展开、内置命令分发、外部程序、管道与重定向
    script.rs        .sct 脚本（每行一条命令，# 注释）
  e2e.rs             集成测试：ConPTY / 管道 / 渲染 / 真实客户端冒烟
```

阶段 3 在 `render/` 补鼠标与括号粘贴、OSC 8/52、Sixel 降级与配色方案细化；阶段 4 引入 `ScreenDiff` 帧与 IOCP 泵。

## 8. 阶段 1 实现说明

**VT 覆盖范围**（`emulation/parser.rs`）：

| 类别 | 已支持 |
|---|---|
| 光标 | CUU/CUD/CUF/CUB、CNL/CPL、CHA/VPA、CUP/HVP、CHT/CBT、DECSC/DECRC、`s`/`u` |
| 擦除 | ED 0/1/2/3、EL 0/1/2、ECH |
| 插入删除 | IL/DL、ICH/DCH、SU/SD |
| 模式 | DECCKM(1)、DECOM(6)、DECAWM(7)、DECTCEM(25)、47/1047/1048/1049、1000/1002/1003/1005/1006、2004 |
| 滚动 | DECSTBM 区域 + 区域内滚动；主屏触底滚动进入回看缓冲 |
| 颜色 | 16 色、256 色、真彩色（38/48;5;n、38/48;2;r;g;b）、全部常用 SGR 属性 |
| 字符串 | OSC 0/1/2 标题；DCS（Sixel 图形、DECRQSS、XTGETTCAP）；APC（Kitty 图形）；SOS/PM 忽略 |
| 查询 | DSR 6n 光标位置、DA/DA2（DA1 含 Sixel `4`）、DECRQM（`?Ps$p`，未知模式回报 0）、DECRQSS（`DCS $q`）、XTGETTCAP（`DCS +q`）——结果写入 `responses`，由客户端作为输入帧回写给子进程 |

**渲染**（`render/mod.rs`）：与上次绘制结果逐格比对，只对变化行输出 `CUP + SGR + 文本`；绘制期间关闭自动换行（`?7l`）避免右下角触发滚动，结束后恢复。宽字符只写首格（右半格标记 `ATTR_WIDE_TAIL` 跳过），组合符宽度 0 忽略。

**已知限制（进入阶段 2/3 前不会修复）**：
- 尺寸变化不做重排（reflow），只保留左上角内容——与 ConPTY 自身行为一致。
- 回看缓冲只收集不显示（滚动查看与搜索属阶段 2）。
- 鼠标、括号粘贴、OSC 8/52、Sixel 未启用（阶段 3）。
- 未实现 REP(`b`)、DECALN(`#8`)、DECSLRM 左右滚动区。


## 9. 阶段 2 实现说明

**配置**（`config/`）

- 位置：`%APPDATA%\scterm\config.toml`（可用环境变量 `SCTERM_CONFIG` 覆盖），首次运行自动写出默认配置。
- 自研 TOML 子集解析器（零第三方依赖）：注释、`[table]`、`[[array of tables]]`、字符串/整数/布尔/字符串数组。
- 解析失败**不覆盖**用户文件：回退内置默认值，把中文错误写进日志与状态栏。
- 客户端每秒比对文件 mtime，变化即重载（对齐 WT「改完即生效」）。`scterm reload` 校验并打印配置，`scterm actions` 列出所有动作与当前键位。

**全屏绘制的两个硬约束**

- 画布尺寸必须用**可见窗口**（`GetConsoleScreenBufferInfo().srWindow`）：`WINDOW_BUFFER_SIZE_RECORD.dwSize` 是缓冲区尺寸，conhost 默认 9001 行，直接采用会让画布变成 9001 行高、窗口被顶到最底部，看起来就是「所有内容堆在最后一行」。
- 启动与每次尺寸事件后调用 `SetConsoleScreenBufferSize(窗口宽高)` 把缓冲区钉成窗口大小（先 `SetConsoleWindowInfo` 归位），否则 conhost 会滚动窗口跟随光标，绝对坐标绘制会漂移。

```toml
default_profile = "cmd"
scrollback = 10000
[render]
mouse = true
truecolor = "auto"        # auto | always | never

[[profiles]]
name = "pwsh"
command = "pwsh.exe"
args = ["-NoLogo"]
cwd = "%USERPROFILE%"
color_scheme = "Campbell"

[[actions]]
command = "splitPaneHorizontal"
keys = "alt+shift+d"      # 留空 = 只出现在命令面板
```

**动作与键位**（`action/` + `input/`）

| 机制 | 说明 |
|---|---|
| Chord | `{ctrl, alt, shift, key}`，支持 `ctrl+shift+t`、`alt+shift+plus`、`ctrl+tab`、`f5` 等写法 |
| 覆盖规则 | 同一动作换键会移除旧绑定；同一键重复绑定后者生效并告警（与 WT 一致） |
| 输入路径 | `ReadConsoleInputW` → 先匹配 Chord → 命中则执行动作（不转发）；否则翻译成 VT 字节转发给窗格 |
| 翻译覆盖 | 方向键/Home/End/PgUp/PgDn/Ins/Del/F1–F12 的修饰键参数、Ctrl+字母控制码、Alt 前缀 ESC、DECCKM 应用光标键模式、Shift+Tab→`ESC[Z`、Backspace→`0x7f` |

默认键位：`Ctrl+B`（新建标签）、`Ctrl+Shift+W`（关闭标签）、`Ctrl+Tab`/`Ctrl+Shift+Tab`（切换）、`Ctrl+1`~`Ctrl+8`（直达标签，`Ctrl+9` 最后一个）、`Ctrl+Shift+R`（重命名标签）、`Alt+Shift+-/+`（左右/上下分屏）、`Alt+方向`（焦点）、`Ctrl+Shift+P`（命令面板）、`Ctrl+S`（设置）、`Ctrl+Shift+F`（搜索）、`Ctrl+Shift+↑/↓`（回看滚动）。

**标签页与窗格**（`ui/app.rs` + `ui/layout.rs`）

- 顶部标签栏固定在第 0 行：` 1:powershell ×  2:cmd ×   + `，当前标签反色；每个标签末尾有独立的 3 列关闭按钮（`×` 居中、整块可点），「+」是 3 列宽的绿色按钮并与标签空一格；中键点标签关闭，滚轮在标签栏切换标签。
- 底部状态栏固定在最下面一行：左侧只显示 profile 徽标（只读模式再追加红色「只读」徽标），右侧显示临时状态、回看偏移与当前目录（空间不足时优先截断目录/状态）。窗格内容区 = 第 1 行到倒数第 2 行。
- 每个标签持有独立窗格树：`Leaf(id)` / `Split{axis, ratio%, first, second}`；最小窗格 2×1，空间不足退化为只画第一个窗格。
- 分隔线占 1 列/1 行；与聚焦窗格相邻的分隔线用高亮色。
- `Alt+方向` 按几何中心距离找相邻窗格；关闭窗格时父节点折叠为兄弟节点；最后一个窗格关闭即关闭标签，最后一个标签关闭即退出。
- 每个窗格的 `Screen` 尺寸 = 它的矩形尺寸；布局变化时自动 `resize` 并通过 Resize 帧同步给 ConPTY。

**命令面板与搜索**

- 命令面板（`Ctrl+Shift+P`）：子序列模糊匹配「中文名 + 动作 id」，显示快捷键提示，未绑定动作也能执行；`↑↓` 选择、`Enter` 执行、`Esc` 关闭。
- 搜索（`Ctrl+Shift+F`）：在「回看缓冲 + 当前屏幕」中匹配，命中反色高亮、当前命中加粗，`Enter`/`Shift+Enter` 上下导航并自动滚动到命中行。
- 回看滚动：`Ctrl+Shift+↑/↓` 逐行滚动，`Esc` 退出搜索并回到最新输出。

**设置面板（`Ctrl+S`）**

- 行：配色方案（64 套内置 + 自定义）、默认 profile、背景渐变（关闭/竖向/横向/斜向）、渐变配色（自动/深蓝/紫黑/青灰/暖灰/深绿/酒红/棕金/蓝紫/石墨/冰蓝/粉紫/军绿，共 13 套）、真彩色、字体（默认/Consolas/Cascadia/Lucida Console/宋体…）、字号、回看行数、鼠标上报、选中即复制。
- 交互：`↑↓`/`Tab`/滚轮选择行，`←→` 或点行右半边/左半边循环取值，点行首选中；改动**立即生效**（字号/字体调 `SetCurrentConsoleFontEx`，鼠标调 `SetConsoleMode`）；`Enter` 写回配置文件，`Esc` 按打开时的快照回滚。
- 写回策略：`config::patch_config` 只替换对应键（缺失的键插到所属段落末尾、`自动` 时删除 `gradient_top/bottom`），注释、自定义 profile / 配色 / 快捷键原样保留；先写 `.tmp` 再替换，避免写坏文件。

**阶段 2 已知限制**：鼠标拖拽调整分屏比例未实现（随阶段 3 鼠标上报一起做）；分屏比例固定 50/50；标签栏不支持侧边布局与拖拽重排。

## 10. 阶段 0 验收清单

| # | 项 | 判定方式 |
|---|---|---|
| 1 | `cargo build --release` 产出单个 `scterm.exe`（静态 CRT，无外部依赖） | 依赖检查器无 VC 运行库依赖 |
| 2 | `scterm` 默认打开 cmd 并可交互执行命令 | 手工冒烟 |
| 3 | 中文/emoji 输出不乱码，CJK 宽度正确 | 手工冒烟（仅透传阶段验证不乱码） |
| 4 | 窗口缩放后子进程收到新尺寸 | 在 cmd 中执行 `mode` / PowerShell `$Host.UI.RawUI.WindowSize` |
| 5 | 子进程退出后打印退出码并恢复终端状态 | 执行 `exit 3` |
| 6 | 客户端首次启动可自动拉起 server，二次启动复用 | 进程列表 + 日志 |
| 7 | 非当前用户 SID 连接被拒绝 | 管道 ACL 检查 |
| 8 | `--verbose` 生成日志文件且 UTF-8 中文正常 | 查看日志 |
| 9 | build < 18362 时输出鼠标降级 WARN | 单元测试 `version::probe_mouse_support` |
| 10 | 断连（Ctrl+C 客户端）后 PTY 仍在，重连可继续 | 手工冒烟（attach 属阶段 4，此处仅验证不泄漏/不崩溃） |

**待真机验证**：Server Core 2019 / 2022 / 2025 与 Windows PE 的 ConPTY 可用性、鼠标缺陷阈值、Sixel/OSC 52 能力位——当前无测试机，本机（Win10 19044）通过后在文档回填结论。

## 11. 阶段 1 验收清单

| # | 项 | 判定方式 | 状态 |
|---|---|---|---|
| 1 | VT 解析与网格操作正确 | 单测（光标/擦除/插删/滚动区/SGR/宽字符/备用屏/DSR） | 通过 |
| 2 | 差异渲染只重绘变化区域 | 单测 `render::tests::only_changed_region_is_repainted` | 通过 |
| 3 | 真彩色 SGR 输出 | 单测 `truecolor_sgr_is_emitted` | 通过 |
| 4 | 真实 cmd 输出能被解析并渲染 | 集成测试 `emulation_renders_real_conpty_output` | 通过 |
| 5 | 真实客户端在伪控制台内正确绘制并转发按键 | `cargo test zz_client_console_smoke -- --ignored` | 通过 |
| 6 | 备用屏幕切回主屏内容不丢 | 单测 `alt_screen_switch_by_1049` / `alt_screen_restores_main_content` | 通过 |
| 7 | 窗口标题跟随 OSC 0/2 | 单测 `title_from_osc` + 手工观察控制台标题 | 单测通过，真机待看 |
| 8 | 缩放后子进程收到新尺寸、画面重绘 | 手工：cmd 中 `mode`、PowerShell `$Host.UI.RawUI.WindowSize` | 待真机手工 |
| 9 | 子进程退出打印退出码并恢复终端 | 手工：`exit 3` | 待真机手工 |
| 10 | 中文输入法可用 | 手工：在 cmd/PowerShell 中输入中文 | 待真机手工（依赖 conhost IME） |

## 12. 阶段 2 验收清单

| # | 项 | 判定方式 | 状态 |
|---|---|---|---|
| 1 | 配置解析（表/表数组/注释/转义）、默认配置生成、错误回退 | 单测 `config::tests::*` | 通过 |
| 2 | 键位解析与自定义绑定覆盖 | 单测 `action::tests::*`、`ui::app::tests::custom_binding_from_config_is_used` | 通过 |
| 3 | 标签新建/切换/关闭，每个标签独立窗格树 | 单测 `tab_navigation_wraps`、`closing_tab_keeps_other_tabs_alive` | 通过 |
| 4 | 分屏/嵌套/关闭折叠/焦点移动 | 单测 `split_creates_second_pane_and_moves_focus`、`closing_split_pane_restores_full_rect`、`layout::tests::*` | 通过 |
| 5 | 命令面板模糊搜索并执行未绑定动作 | 单测 `palette_opens_and_lists_actions` | 通过 |
| 6 | 搜索回看缓冲 + 命中导航 | 单测 `search::tests::*`、`search_finds_history_and_scrolls` | 通过 |
| 7 | 快捷键不转发、普通字符正常转发 | 单测 `shortcut_dispatches_action_instead_of_forwarding`、`input::tests::*` | 通过 |
| 8 | 标签栏与窗格内容合成绘制 | 单测 `paint_draws_tab_bar_and_pane_content` | 通过 |
| 9 | 真实客户端渲染 + 按键转发 | `cargo test zz_client_console_smoke -- --ignored` | 通过 |
| 10 | 修改 config.toml 后热重载 | 手工：改配色/profile 后观察画面与状态提示 | 待真机手工 |
| 11 | 鼠标拖拽调整分屏比例 | 未实现（阶段 3） | 未开始 |

## 13. 已实测确认的平台约束（阶段 0）

以下三条是阶段 0 在本机（Windows 10 19044）上实测踩出来的硬约束，代码里已固化，后续不得回退：

| 约束 | 现象 | 处置 |
|---|---|---|
| **命名管道必须用重叠 I/O**（`FILE_FLAG_OVERLAPPED`） | 同步句柄在同一句柄上跨线程并发读写会被 I/O 管理器串行化，读写互锁；且 `WaitForSingleObject` 对同步管道句柄总是返回就绪，无法用于「等待可读」 | 服务端/客户端读写各自独立线程，全部走 `OVERLAPPED` + `GetOverlappedResult`；超时读取用 `CancelIoEx` 收尾 |
| **创建伪控制台前必须脱离控制台并清空标准句柄** | 父进程若持有控制台，或标准句柄指向文件/NUL（分离启动时即如此），子进程会继承这些句柄而不挂到伪控制台：`CreateProcess` 返回成功，但 PTY 一个字节都读不到，子进程输出直接落到父进程的 stdout | `Pane::spawn` 内统一执行 `FreeConsole()` + `SetStdHandle(STD_INPUT/OUTPUT/ERROR, NULL)` |
| **`PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 的用法** | 常量值为 `0x00020016`（`ProcThreadAttributeValue(22, FALSE, TRUE, FALSE)`，与 Windows SDK 一致）；`UpdateProcThreadAttribute` 的 `lpValue` 必须**直接传 HPCON 本身**，传 `&HPCON` 会绑定错误的句柄 | 见 `platform/win32.rs` 与 `term/conpty.rs` 中的注释 |
| **ConPTY 输出管道必须用重叠 I/O** | 客户端进程退出后，本机 conhost **不会**关闭输出管道；同步 `ReadFile` 会永久阻塞，`PaneExited` 永远发不出去（cmd 时代同样存在） | `term/conpty.rs` 用 `CreateNamedPipeW(PIPE_ACCESS_INBOUND \| FILE_FLAG_OVERLAPPED)` 做读端，`WaitForMultipleObjects({管道事件, 进程})` 同时等数据与退出；进程退出后再等 300ms 排空，最后 `CancelIoEx` 收尾 |

日志与排错定位：`%LOCALAPPDATA%\scterm\logs`。

## 14. 风险与未决项

| 风险 | 影响 | 应对 |
|---|---|---|
| Windows PE 缺少 ConPTY 依赖（conhost 组件被精简） | 阶段 0 目标环境之一不可用 | 真机验证后决定是否提供「无 ConPTY 降级」或明确不支持 |
| 原始输入模式下 conhost 输入法（IME）失效 | 中文输入不可用 | 阶段 1 优先验证：保持 `ENABLE_PROCESSED_INPUT` 的 IME 路径，必要时改用 `ReadConsoleInputW` + IME 组合消息 |
| Server 2019 鼠标上报缺陷具体修复版本 | 阈值定错导致误开/误关 | 阈值集中在 `version.rs` 单点，真机回填 |
| 每窗格 2 线程（读/写）在大量窗格下线程数膨胀 | 资源占用 | 阶段 4 改为 IOCP/重叠 I/O 单线程泵 |
| 静态 CRT + 单文件与后续可选依赖冲突 | 分发形态退化 | 阶段 5 引入插件仅作为外部进程，不链接进主二进制 |

## 15. 阶段映射

| 阶段 | 本文档对应落点 |
|---|---|
| 0 | 第 3、4、6 节 + 第 7 节目录骨架 + 第 9 节验收 |
| 1 | `emulation/`、`render/`（单窗格 `ui/session.rs` 已在阶段 2 被 `ui/app.rs` 取代），协议不变（第 8、11 节） |
| 2 | `config/`、`action/`、`input/`、`ui/app.rs`、`ui/layout.rs`、`ui/palette.rs`、`ui/search.rs`（第 9、12 节） |
| 2.5 | 自研 shell：`shell/`、`config/` 的 `@self` profile（第 16、17 节） |
| 3 | 鼠标上报、滚轮回看、拖拽分屏、剪贴板粘贴、OSC 52、重叠 I/O 退出检测（第 18、19 节） |
| 4 | `ScreenDiff` 启用、心跳、稳定 pane_id、attach |
| 5 | `ActionRequest` 启用、后端抽象（WSL/串口） |
| 6 | 独立 GUI 客户端复用第 4 节协议，不进核心路径 |
| 7 | 兼容矩阵与自动化测试补齐 |

## 16. 自研 shell 实现说明

**运行形态**：`scterm shell` 是 scterm.exe 的子命令，由默认 profile 启动（`command = "@self"`、`args = ["shell"]`）。它本身运行在窗格的 ConPTY 里，是一个真正的控制台进程，因此在其中再启动 vim / python 等交互式程序也能正常接管键盘。

**控制台模式切换**（`shell/mod.rs`）

| 状态 | 标准输入模式 | 用途 |
|---|---|---|
| 原始（行编辑） | `ENABLE_EXTENDED_FLAGS \| ENABLE_WINDOW_INPUT` | `ReadConsoleInputW` 逐键读取，Ctrl+C 作为按键而不是信号 |
| 初始（子进程） | 启动时保存的原始模式 | 子进程获得行缓冲/回显/Ctrl+C 信号，可正常交互 |
| 标准输出 | 始终 `ENABLE_PROCESSED_OUTPUT \| ENABLE_VIRTUAL_TERMINAL_PROCESSING` | 行编辑与内置命令都依赖 VT 序列 |

- 启动子进程前切回初始模式，`WaitForSingleObject`/`wait` 结束后再切回原始模式，并 `FlushConsoleInputBuffer` 丢弃键入残留。
- 用 `SetConsoleCtrlHandler` 注册「返回 TRUE」的处理函数：Ctrl+C 只打断子进程，不会杀掉 shell 自身。
- 退出（`exit` / 关闭窗格）时 `Drop` 恢复进入前的两种控制台模式。

**行编辑**（`shell/lineedit.rs`）

- 每次按键都回到提示符所在行首：`CSI n A` + `\r` + `CSI J` 清块，再重画提示符与缓冲；多行（自动换行）与宽字符不会留残影，光标用 `CSI n G` 定位。
- 支持 ←/→、Home/End、Del、Backspace，Ctrl+A/E/U/K/W，↑/↓ 历史（含临时行保存），Ctrl+C 取消当前行，Ctrl+L 清屏，Tab 补全（多候选时按列打印后重画）。
- Ctrl+字母同时兼容两种到达形式：Ctrl 修饰位，或控制字符 0x01–0x1a（ConPTY 直接转发的形式）。

**语法**（`shell/parse.rs`）

| 特性 | 说明 |
|---|---|
| 变量 | `%NAME%`（cmd 风格）、`$NAME`、`${NAME}`；未定义为空串；展开发生在分词前，引号内同样展开 |
| 引号 | 双引号与单引号都只用于分组，引号本身不进入参数 |
| 转义 | `^x` 输出字面量 x（管道/重定向符号前需要） |
| 管道 | `a \| b \| c`，`std::process` 的 `Stdio::piped()` 串联 |
| 重定向 | `>`、`>>`、`<`、`2>`、`2>>`；内置命令支持 `>`/`>>`（输出写入 `Shell::out`） |

**内置命令**（`shell/builtins.rs`）

`cd`（无参回 `%USERPROFILE%`，支持 `~`、`..` 归一化，`chdir` 同义）、`dir`（修改时间/大小/名称 + 汇总，支持 `*.txt` 通配符）、`pwd`、`cls`、`echo`（`echo.` 空行，`echo off/on` 与 cmd 一样不输出）、`set`（查看/设置/删除变量，`set /a` 计算整数表达式）、`type`（支持通配符）、`del`/`erase`（支持通配符）、`mkdir`/`md`、`rmdir`/`rd`、`copy`（源支持通配符）、`move`（源支持通配符）、`ren`/`rename`（只改名，与 cmd 一致）、`pushd`/`popd`（目录栈，无参时与栈顶交换）、`where`、`title`（OSC 2 标题）、`prompt`（cmd 风格 `$P$G/$D/$T/$_/$$`）、`vol`（卷标/序列号/文件系统）、`date`/`time`（只读，支持 `/t`）、`chcp`（固定 UTF-8）、`pause`、`alias`、`history [-c]`、`run *.sct [参数...]`、`ver`、`help`、`exit [码]`。

**执行**（`shell/exec.rs`）

- 别名展开（最多 8 层）→ 单命令：内置命令直接执行，其余用 `std::process::Command` 启动；多命令走管道。
- 管道**首段可以是内置命令**：内置命令输出进内存缓冲，再由后台线程写进下游进程的 stdin（`dir | findstr txt`、`echo hi | findstr hi`）。
- 外部程序共享当前控制台与工作目录；环境变量改动（`set`）对子进程生效。
- 子进程退出码写入环境变量 `ERRORLEVEL`，可用 `%ERRORLEVEL%` 读取。
- `.bat` / `.cmd` 需要 cmd.exe，遇到时给出明确中文提示。

**脚本**（`shell/script.rs`）

- 先解析成语句树（`Command` / `Label` / `Goto` / `Call` / `Return` / `If` / `For`），再由解释器执行；空行、`#`、`::` 是注释，行首 `@` 忽略（脚本本来就不回显命令）。
- `if` 支持 `exist` / `errorlevel N` / `defined VAR` / 字符串 `==`（可加 `not`、`/i`）；执行体可以是单条命令或 `( ... )` 括号块（可跨行；`else` 与 `)` 同行或写在下一行都识别）。
- `for` 支持普通通配符集合、`/d`（只遍历目录）、`/l`（`(起,步长,止)` 闭区间，上限 100 万次）、`/r [根]`（递归遍历，跳过符号链接）；`for /f` 明确报「暂不支持」。
- 循环变量 `%%i` / `%i` 每轮执行前替换：大小写不敏感、只匹配完整词，不会误改 `%PATH%`。
- `goto 标签` 跳转（可跳出括号块）；`call :子程序 [参数]` 递归执行标签后的语句，进入时替换 `%1`…/`%*`，返回时恢复参数帧（最多 64 层）；`call 其它.sct` 复用同一套脚本引擎；`exit /b [码]` 在子程序内返回、在顶层结束，并把码写入 `ERRORLEVEL`。
- 每条普通命令执行前把 `ERRORLEVEL` 置 0、失败置 1；外部程序退出码由 `exec` 写入。参数替换发生在命令执行前，`%1` 与 `%VAR%` 互不干扰。
- `set /a` 整数表达式：`+ - * / % << >> & ^ | ~ !`、括号、逗号、`0x` 十六进制、前导 0 八进制；变量按环境变量取值（未定义为 0）。逗号按 cmd 语义分多段、逐段求值/赋值：**命令行里总是打印最后一段的值**（`set /a n=1` 输出 `1`，`set /a a=1,b=2` 输出 `2`），**脚本（`run`）里一律不打印**（与 cmd 批处理一致）；除数为零报错。运算使用 64 位整数（cmd 为 32 位，超出 32 位范围时结果可能不同）。

**已知限制**：管道中只有第一段可以是内置命令（后续段必须是外部程序）；内置命令不支持 `<` 输入重定向；Tab 补全不处理引号内路径；脚本不支持 `for /f` 与延迟变量展开（`!var!`），`goto` 只在当前子程序内解析标签（不能从子程序跳回主流程）；脚本不逐行回显命令（相当于始终 `@echo off`），`echo` 无参数输出空行（cmd 输出「ECHO 处于打开状态。」）。

## 17. 自研 shell 验收清单

| # | 项 | 判定方式 | 状态 |
|---|---|---|---|
| 1 | 变量展开（`%VAR%` / `$VAR` / `${VAR}`）与未定义变量为空 | 单测 `shell::parse::tests::expands_percent_and_dollar` | 通过 |
| 2 | 引号分组、管道与重定向解析、错误提示 | 单测 `shell::parse::tests::*` | 通过 |
| 3 | 光标换行位置计算与 Ctrl+W 删词 | 单测 `shell::lineedit::tests::*` | 通过 |
| 4 | 命令 / 别名 / 文件补全与公共前缀 | 单测 `shell::complete::tests::*` | 通过 |
| 5 | `set`/`alias` 参数解析、`dir` 排序、PATH 查找 | 单测 `shell::builtins::tests::*` | 通过 |
| 6 | 脚本注释过滤与行号 | 单测 `shell::script::tests::skips_comments_and_blanks` | 通过 |
| 7 | `scterm` profile 的 `@self` 展开为可执行文件路径（默认 profile 为 `powershell`） | 单测 `config::tests::self_command_is_expanded`、`config::tests::parses_config_document` | 通过 |
| 8 | 客户端/服务端协议与既有功能不回归 | `cargo test --quiet -- --test-threads=1 --skip e2e::`（153 项） | 通过 |
| 9 | 真实窗格中提示符、输入回显、内置命令与外部命令 | `cargo test zz_shell_smoke -- --ignored --test-threads=1`（release 构建后运行） | 通过 |
| 10 | 管道与重定向 | 同上（脚本内含 `cmd /c echo ... \| findstr ... > file` 与 `echo ... \| findstr ... > file`） | 通过 |
| 11 | Ctrl+C 取消当前行 / 打断子进程，子进程结束后 shell 存活 | 手工：`ping 127.0.0.1 -n 10` 后按 Ctrl+C，再按回车 | 待真机手工 |
| 12 | Tab 补全、↑↓ 历史、Ctrl+L 清屏 | 手工 | 待真机手工 |
| 13 | 通配符展开 | 单测 `wildcard_matching`、`glob_expands_in_directory` | 通过 |
| 14 | 脚本参数 `%1` / `%*` | 单测 `substitutes_positional_arguments` | 通过 |
| 15 | 内置命令作为管道首段 | e2e `zz_shell_smoke_via_release_binary` | 通过 |
| 16 | `if` 条件解析（`exist` / `defined` / `errorlevel` / `==`，含 `not`、`/i`） | 单测 `splits_condition_keywords`、`evaluates_conditions` | 通过 |
| 17 | `if / else` 单行与跨行括号块 | 单测 `parses_single_line_if_else`、`parses_multiline_if_else`；e2e `zz_script_smoke_via_release_binary` | 通过 |
| 18 | `for` 各形式（普通 / `/d` / `/l` / `/r`）解析 | 单测 `parses_for_forms`、`numeric_for_produces_inclusive_range` | 通过 |
| 19 | 循环变量替换不误伤 `%PATH%` | 单测 `loop_variable_replacement_handles_batch_syntax` | 通过 |
| 20 | `call :子程序` 参数拆分与 `%1` / `%*` 展开 | 单测 `splits_call_arguments`、`substitutes_positional_arguments`；e2e 脚本冒烟 | 通过 |
| 21 | `goto` 跳过命令 / `exit /b` 写退出码 | e2e 脚本冒烟（`goto :done` 跳过 `echo skipped`，`exit /b 7` 后 `%errorlevel%` 为 7） | 通过 |
| 22 | `set /a` 整数表达式（优先级、括号、位移、位运算、进制、变量、除零报错） | 单测 `arithmetic_expressions_follow_cmd_rules` | 通过 |

## 18. 阶段 3 实现说明

**退出检测（重叠 I/O）**（`term/conpty.rs`）

- 输出管道改为命名管道读端（`PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED`），写端交给 `CreatePseudoConsole`。
- 输出泵用 `ReadFile(..., &OVERLAPPED{hEvent})` + `WaitForMultipleObjects({事件, 进程})`：数据到达就读；进程退出后再等 300ms 排空，`CancelIoEx` 收尾，最后发 `PaneExited`（带退出码）。
- 效果：`exit 3` 会关闭窗格并显示退出码；回归测试 `pane_exit_code_is_reported`。

**鼠标**（`input/`、`ui/app.rs`、`platform/console.rs`）

- 原始输入模式追加 `ENABLE_MOUSE_INPUT`；`ENABLE_EXTENDED_FLAGS` 下不设 QuickEdit，避免鼠标被控制台选区抢走。
- 解码 `MOUSE_EVENT`：位置、按键位、滚轮增量、修饰键、移动标志。
- 滚轮：窗格内应用未开启鼠标追踪 → 滚动回看缓冲（每格 3 行，Shift 强制滚回看）；开启追踪 → 按 SGR（`?1006`）或 X10 编码转发给子进程，1000/1002/1003 分别支持按键 / 拖动 / 任意移动。
- 拖拽分隔线：命中 `Node::find_separator` 后按住左键移动，按鼠标位置换算比例（5%–95%），松开结束；`Node::set_ratio` 按路径更新。
- 标签栏：左键点标签切换、点末尾 `+` 新建、中键点标签关闭、滚轮切换标签；点击窗格切换焦点。
- `?1005`（UTF-8 坐标）不单独支持，统一按 SGR 优先。

**回看体验**

- 滚轮每格 3 行（按累计增量换算，触控板的小增量不丢）；`Shift+PageUp/PageDown` 翻页，`Ctrl+Alt+↑/↓` 逐行，`Ctrl+Shift+End` 回到最新。
- `Ctrl+Shift+↑/↓` 跳到上/下一条命令的提示符（依赖 OSC 133）。
- 标题栏右侧显示 `↑ 回看 N 行`；按键输入自动回到最新输出（`scroll_offset = 0`）。

**剪贴板与括号粘贴**（`platform/clipboard.rs`、`ui/app.rs`）

- `Ctrl+Shift+V` 读取剪贴板（`CF_UNICODETEXT`），换行统一成 CR；子进程开启 `?2004` 时用 `ESC[200~ … ESC[201~` 包裹。
- 剪贴板被占用时重试 5 次（20ms），失败静默降级。
- OSC 52：`ESC ] 52 ; c ; BASE64` 解码后写入剪贴板（上限 100KB）。
- OSC 8 超链接暂不实现：Server Core 下没有可点击的 GUI。

**文本选择与复制**（`ui/app.rs`）

- 鼠标左键拖动选择（未开启鼠标追踪时），双击选词，Shift+点击扩展，Esc 清除，键入自动清除。
- `Ctrl+Shift+C` 复制：裁剪行尾空白、行间用 CRLF；选区跨回看缓冲同样有效。
- 右键：有选区时复制并清除选区，无选区时粘贴（只读模式只复制、不粘贴）。
- 选区以「绝对行号（回看 + 屏幕）」记录，滚动后高亮位置保持正确。

**VT 补齐**

| 能力 | 说明 |
|---|---|
| REP `CSI Ps b` | 重复上一个可见字符 |
| DECALN `ESC # 8` | 整屏填 `E` 的对齐测试 |
| `?1004` | 焦点上报（记录屏幕状态） |
| `?2026` | 同步输出（记录状态；渲染本身按帧合并） |
| `CSI 5 n` / `CSI ? 6 n` | 设备状态正常 / 带私有标记的光标位置 |

**主题与字体**

- 内置配色：64 套（16 套 Windows Terminal 官方：Campbell、Campbell Powershell、Vintage、One Half Dark/Light、Solarized Dark/Light、Tango Dark/Light、Dimidium、Ottosson、CGA、IBM 5153、Dark+、VSCode Dark/Light Modern；48 套社区主题：Dracula、Catppuccin Mocha/Frappe/Macchiato、Tokyo Night、Nord、Gruvbox Dark/Hard、One Light、Kanagawa Wave/Dragon、Rose Pine 系列、Night Owl、Monokai Pro、Everforest、Everblush、Ayu Mirage、Aura、Cyberpunk、GitHub、Homebrew、Material、Ocean、Retro、Sakura、Synthwave Alpha、Ubuntu、Zenburn 等）。profile 的 `color_scheme` 直接选名字。
- 每套配色带 16 色 ANSI 调色板：渲染时 `Color::Indexed(0..16)` 映射成方案 RGB（真彩色关闭时再量化到 256 色）；`Indexed(16..256)` 用标准 xterm 色表，因此换主题会连 `ls` / `git` 等 16 色输出一起变色。
- `render.font_face` / `font_size` 通过 `SetCurrentConsoleFontEx` 作用于当前控制台窗口；字体不存在时记录 WARN 并沿用原字体。

**稳定性**

- release 改为 `panic = "unwind"`，服务端会话线程用 `catch_unwind` 隔离：单个客户端异常不会带走后台服务和其它窗格。
- 输出洪峰时重绘节流到 16ms 一帧（主循环 250ms 兜底），避免高吞吐输出把 CPU 打满。
- 输出泵、超时与退出路径都有明确清理（取消 I/O、关闭句柄），长时间运行不泄漏句柄。

## 19. 阶段 3 验收清单

| # | 项 | 判定方式 | 状态 |
|---|---|---|---|
| 1 | 客户端退出后产生 PaneExited 并携带退出码 | e2e `pane_exit_code_is_reported` | 通过 |
| 2 | 滚轮滚动回看（未开启鼠标追踪的窗格） | 单测 `wheel_scrolls_history_of_pane_under_cursor` | 通过 |
| 3 | 应用开启鼠标追踪后转发 SGR 鼠标事件 | 单测 `forwards_mouse_when_app_enables_tracking` | 通过 |
| 4 | 拖拽分隔线调整比例 | 单测 `dragging_separator_updates_ratio`、`layout::tests::separator_hit_test_and_ratio_update` | 通过 |
| 5 | OSC 52 写剪贴板 | 单测 `osc52_writes_clipboard` | 通过 |
| 6 | 粘贴（含括号粘贴） | 手工：复制多行文本后 `Ctrl+Shift+V` 到 shell / python | 待真机手工 |
| 7 | vim / python 内滚轮与鼠标点击 | 手工 | 待真机手工 |
| 8 | 回看提示与输入回到最新 | 单测 + 手工 | 单测通过，手工待验 |
| 9 | 鼠标拖选 + `Ctrl+Shift+C` 复制 | 单测 `selection_text_and_word_selection`、`selection_contains_range` | 通过 |
| 10 | REP / DECALN / DSR 扩展 | 单测 `repeat_last_char_and_alignment_test`、`dsr_status_and_private_cursor` | 通过 |
| 11 | 主题配色与字体配置 | 单测 `parses_font_options_and_themes`、`builtin_schemes_have_full_ansi_palettes`、`parses_ansi_palette_and_falls_back_to_campbell`、`palette_maps_ansi_indexes`、`without_palette_ansi_indexes_pass_through`、`indexed_256_color_uses_xterm_table` + 手工换 scheme | 单测通过，手工待验 |
| 12 | 单个会话异常不影响后台服务 | `panic = "unwind"` + `catch_unwind` 隔离 | 通过（代码审查） |
| 13 | 长时间运行（连续输出、反复开关标签） | 手工压测：`dir /s C:\Windows` 连续输出 5 分钟 | 待真机手工 |
| 14 | 真实客户端全链路探针（启动 / 中文 / Tab / 退格 / 历史 / 大输出 / 缩放 / 退出） | `cargo test zz_client_probe -- --ignored --test-threads=1`（release 构建后运行） | 通过 |
| 15 | 超长命令行换行/强制滚屏 | `cargo test zz_long_input_probe -- --ignored --test-threads=1` | 通过 |
| 16 | 跳到上/下一条命令（OSC 133） | 单测 `osc133_marks_prompt_rows`、`jumps_between_prompts` | 通过 |
| 17 | win32-input-mode（`?9001`）按下与抬起原样转发 | 单测 `key_records_keep_scan_repeat_and_release`、`win32_input_mode_encoding`、`win32_input_mode_forwards_press_and_release` | 通过 |
| 18 | 标签页状态标记（响铃、上一条命令退出码） | 单测 `tab_marks_exit_status_and_bell`、`tab_click_hit_test_uses_cell_width` | 通过 |
| 19 | 内置 shell 按词移动/删除 | 单测 `word_motion_and_deletion` | 通过 |
| 20 | 窗格右侧滚动条（悬停/回看时显示，可拖动） | 单测 `scrollbar_geometry_follows_offset`、`dragging_scrollbar_scrolls_history` | 通过 |
| 21 | 会话当前目录（OSC 7）显示在标签栏 | 单测 `osc7_reports_working_directory`；`zz_client_probe` 的 `cd C:\Windows` 步骤验证标签栏跟随 | 通过 |
| 22 | 跳到最早/最新一条命令（`Ctrl+Shift+Home` / `promptLast`） | 单测 `jump_to_first_and_last_prompt` | 通过 |
| 23 | 渐变背景（逐行 RGB，空白区也上色） | 单测 `gradient_fills_default_backgrounds_only`、`paint_emits_gradient_background`、`gradient_directions`；探针原始输出首屏有 30 行 `48;2;45..8` 渐变 | 通过 |
| 24 | 设置面板（TUI）与写回配置 | 单测 `settings_adjusts_and_reverts`、`settings_scrollback_applies_to_open_panes`、`settings_save_writes_only_related_keys`、`patch_config_*`、`save_edits_roundtrip_to_disk` | 通过 |
| 25 | 翻页/满屏后不再「堆在最后一行」 | ① `WINDOW_BUFFER_SIZE_EVENT` 带的是缓冲区尺寸（conhost 常为 9001 行），改为按可见窗口重算；② 启动与每次尺寸事件后把缓冲区钉成窗口大小；③ 行编辑输入高于一屏时改为「从屏幕顶部重画最后一屏」。验证：`zz_client_probe` 4.6（60 行输出铺满屏幕）、`zz_long_input_probe`（600 字符超过一屏） | 通过 |
| 26 | 设置面板扩展到 10 项（默认 profile / 字体 / 鼠标 / 选中即复制） | 单测 `settings_copy_on_select_toggle`、`settings_save_writes_only_related_keys`、`patch_config_adds_missing_behavior_section` | 通过 |
| 27 | cmd 同义内置命令（md/erase/ren/pushd/popd/vol/date/time/chcp/pause/title/prompt） | 单测 `cmd_aliases_are_builtin`、`prompt_template_codes`；`zz_shell_smoke_via_release_binary` 真机执行 ren/md/erase/rd/vol/chcp/date/pushd | 通过 |
| 28 | 脚本控制流（`if / else`、`for /l`、`call :标签`、`goto`、`exit /b`）在真实窗格端到端 | e2e `zz_script_smoke_via_release_binary`（本机通过；Server Core 上退出码 0，报告结尾「结果：通过」，`%errorlevel%` 为 7） | 通过 |
| 29 | 真实 Windows Server Core 全链路（shell 冒烟、脚本冒烟、客户端探针、超长输入探针、客户端控制台冒烟） | 测试机 `172.29.214.204`（Server 2025 Datacenter Evaluation，`InstallationType=Server Core`，WORKGROUP，4 GB 内存）：`zz_shell_smoke_via_release_binary` / `zz_script_smoke_via_release_binary` / `zz_client_probe` / `zz_long_input_probe` / `zz_client_console_smoke` 全部退出码 0，报告「结果：通过」 | 通过 |
| 30 | 启动时延（进程创建 → 首个提示符） | `zz_bench_probe`：本机 35 ms；Server Core 23 ms | 通过 |
| 31 | 常驻内存（工作集） | 本机：`scterm shell` 5.0 MB、后台 `server --detached` 5.2 MB / 4 线程；Server Core：shell 平均 6.1 MB（峰值 6.4 MB）、server 6.4 MB | 通过 |
| 32 | 10 万行输出吞吐（ConPTY 全链路，`cmd /c for /l ... do @echo`） | `zz_bench_probe`：本机 9.688 s（约 10322 行/秒，1200048 字节，100552 帧）；Server Core 20.500 s（约 4878 行/秒，1200070 字节，101823 帧） | 通过 |
| 33 | 与 cmd 逐项行为对照（`set /a`、`echo off/on`、`if defined/exist`、`for /l`、`call :子程序`、`exit /b`、`goto`） | 基准为本机 cmd 实测（`cmd /d /c` 与批处理各测一遍）；scterm 用真实窗格 e2e 同项验证。结果见下方「D. cmd 行为对照」 | 行为一致，差异见下表 |
| 34 | 渐变配色 13 套 / 设置面板鼠标 / 标签栏鼠标入口与底部状态栏 | 单测 `palette_presets_are_distinct_and_round_trip`、`settings_panel_mouse_selects_and_adjusts`、`tab_bar_plus_click_opens_tab`、`tab_bar_middle_click_closes_tab`、`tab_bar_wheel_switches_tabs`、`tab_bar_narrow_hides_plus`、`tab_bar_shortcuts_select_tabs`、`status_bar_shows_shortcut_hints_when_room` | 通过 |

### D. cmd 行为对照（cmd 为本机实测基准）

| 行为 | cmd 实测 | scterm 实测 | 结论 |
|---|---|---|---|
| `set /a n=1`（命令行） | 输出 `1` | 输出 `1` | 一致 |
| `set /a a=1,b=2` | 输出 `2`（a=1、b=2） | 输出 `2` | 一致 |
| `set /a 111,222` | 输出 `222` | 输出 `222`（Server Core 同样） | 一致 |
| `set /a n=1,n+4` | 输出 `5`，n 仍为 1 | 输出 `5`；脚本内 `pq=5 p=1` 佐证 | 一致 |
| 批处理 / `.sct` 脚本内 `set /a` | 不打印结果 | 不打印结果 | 一致 |
| `set /a 1+` | stderr「缺少操作数」，errorlevel 1073750989 | 中文错误提示，`ERRORLEVEL=1` | 语义一致，错误码与文案不同 |
| `set /a 1/0` | stderr「除数为零」，errorlevel 1073750993 | 中文错误「set /a 除数为零」，`ERRORLEVEL=1` | 语义一致，错误码不同 |
| `echo off` / `echo on` | 不输出 | 不输出 | 一致 |
| `echo` 无参数 | 输出「ECHO 处于打开状态。」 | 输出空行 | 差异（见 §16 已知限制） |
| `if defined n` / `if not exist 缺失文件` | 条件为真则执行 | 条件为真则执行 | 一致 |
| `for /l %%i in (1,1,3)` | `1`、`2`、`3`（闭区间） | `1`、`2`、`3` | 一致 |
| `call :sub alpha beta` | `sub=alpha-beta`，`%1`=`alpha`、`%2`=`beta` | `sub=alpha-beta`，`if "%1"=="alpha"` 成立 | 一致 |
| `goto :done` 跳过中间命令 | 跳过 | 跳过（报告中没有 `skipped`） | 一致 |
| `exit /b 7` 后 `%errorlevel%` | `7` | `7`（OSC 133 报 `]133;D;7`） | 一致 |


## 20. 与 ELYTerminal 的能力对照

参考 [ELY-Open-Source/ELYTerminal](https://github.com/ELY-Open-Source/ELYTerminal)（GPUI GUI 终端）后，按「Server Core 控制台宿主」的可行性做出的取舍：

| ELYTerminal 能力 | 本项目 | 说明 |
|---|---|---|
| 会话侧栏 / Git / Files 面板 | 不适用 | Server Core 无 GUI，终端跑在 conhost 里 |
| 背景模糊/透明度/Mica/背景图 | 不适用 | 控制台宿主不支持 alpha 与图像 |
| 渐变背景 | 已实现 | 控制台只能按单元格上色：按配色背景推导两端色，逐行/逐列插值成平滑渐变，可用 `[render] gradient` 调整或关闭；内置 13 套渐变配色预设 |
| kitty 图像协议、OSC 5522 剪贴板 | 不做 | 控制台无法显示图像 |
| 搜索回看、文本选择、复制粘贴 | 已实现 | `Ctrl+Shift+F` / 拖选 / `Ctrl+Shift+C`/`V` |
| 鼠标追踪、滚轮回看、Shift 强制回看 | 已实现 | 滚轮按累计增量换算 |
| 右侧滚动条（可拖动，程序占用鼠标时也能拖） | 已实现 | 悬停或回看时显示，平时隐藏以免永久占用最右一列 |
| 会话目录跟随（Files/Git 面板的数据源） | 部分 | 只保留 OSC 7 → 标签栏显示路径；不做侧栏面板 |
| 设置窗口（全部设置的图形化入口） | 已实现（TUI） | `Ctrl+S` 打开：配色方案 / 背景渐变 / 渐变配色（13 套）/ 真彩色 / 字体 / 字号 / 回看行数 / 鼠标上报 / 选中即复制；`←→`、鼠标点行与点右侧、滚轮均可改，`Enter` 写回 `config.toml`（只改相关键，注释与自定义内容保留）、`Esc` 取消 |
| 多套主题 | 已实现 | 内置 64 套配色（Windows Terminal 官方 + 社区主题），每套带 16 色 ANSI 调色板，可在配置或设置面板里直接选 |
| Shell 集成 OSC 133 + 跳到上/下一条命令 | 已实现 | 自研 shell 发送 A/B/C/D 标记；外部程序不发则退化为回到最新 |
| 会话状态标记（响铃 / 上一条命令成功或失败） | 已实现 | 标签页显示 `!`、`✓`、`✗码`，切到该标签即清除响铃 |
| 系统通知（后台完成/失败提醒） | 不做 | Server Core 无通知中心，用标签标记与状态栏替代 |
| 自然文本编辑（按词移动/删除） | 部分 | 内置 shell：`Ctrl+←/→` 按词移动，`Ctrl+Backspace/Delete` 按词删除；外部程序按各自习惯处理 |
| win32-input-mode（`?9001`） | 已实现 | 解码保留扫描码/重复次数/抬起事件，按 `CSI Vk;Sc;Uc;Kd;Cs;Rc _` 转发；依赖宿主 ConPTY 支持该序列（Win10 2004+），未请求时行为不变 |
| OSC 8 超链接 | 未实现 | conhost 的点击支持有限 |
| 每 profile 字体/渐变/标签色覆盖 | 已实现 | `[[profiles]]` 里的 `font_face` / `font_size` / `gradient` / `gradient_top` / `gradient_bottom` / `tab_color` 优先于全局 `[render]`；设置面板可按当前 profile 调整并写回 |
| 布局模板 / 会话恢复 / Quake 热键 | 已实现 | `scterm --layout <名称/表达式>` 打开多窗格；正常退出保存 `session.toml` 并自动恢复；`[quake]` 注册全局隐藏/呼出热键 |
| 键盘标记模式 / 矩形选择 | 已实现 | `Ctrl+Shift+M` 用方向键选择、`Enter` 复制；`Alt+左键` 拖动做矩形选择，复制保留列内空格 |
| 亚克力/Mica/真透明/圆角/标签拖出成新窗口/连字/彩色 emoji | 不做 | 控制台宿主（conhost）不具备这些能力，属 GUI 客户端路径 |
| Sixel 内嵌图片 | 已实现 | 解码、锚定与 GUI 像素绘制；ConPTY 不转发 DCS，图形态 profile 用 `output = "pipe"`（详见第 25 节） |

## 21. 阶段 4 验收清单（外观覆盖 / shell 集成 / 布局会话 / 选择模式）

| # | 项 | 判定方式 | 状态 |
|---|---|---|---|
| 1 | 每 profile 覆盖字体、渐变、标签色 | 单测 `profile_gradient_overrides_and_inherits`、`profile_font_falls_back_to_global`、`profile_settings_rows_update_active_profile`、`settings_panel_scrolls_to_selected` | 通过 |
| 2 | 外部 shell 集成脚本生成与命令行装饰 | 单测 `detect_shell_kinds`、`powershell_injection`、`cmd_injection`、`scripts_carry_sequences`、`assets_written_once`；e2e `powershell_integration_emits_osc`、`cmd_integration_sets_prompt` | 通过 |
| 3 | 布局表达式解析与写回（`h/v`、比例、引号名） | 单测 `layout_spec_parses_single_and_nested`、`layout_spec_ratio_and_quoted_names`、`layout_spec_rejects_bad_input`、`node_to_spec_roundtrips_tree`、`node_to_spec_escapes_special_names` | 通过 |
| 4 | `scterm --layout <名称/表达式>` 按模板开窗格 | 单测 `parses_client_options_and_legacy_commands`、`rejects_invalid_cli_combinations`；本机以临时配置 `dev = "h(cmd,scterm)"` 实测生成 cmd 与 scterm 两个窗格 | 通过（手工验） |
| 5 | 会话保存/恢复（标签、布局、比例、焦点、活动标签） | 单测 `roundtrip_preserves_tabs_and_layout`、`title_escapes_quotes_and_newlines`、`bad_session_is_ignored`、`restore_rebuilds_tabs_and_focus`、`restore_skips_bad_layout_and_unknown_profile` | 通过 |
| 6 | Quake 热键解析与注册 | 单测 `parses_common_hotkeys`、`rejects_bad_hotkeys`；本机 `--quake` 启动后窗口句柄为 0、日志显示热键已注册 | 单测通过，呼出/隐藏待真机手工 |
| 7 | 标记模式（方向键移动、Enter 复制、Esc 退出、自动滚动） | 单测 `mark_mode_moves_selection_and_exits`、`mark_mode_scrolls_to_keep_head_visible`、`mark_mode_enter_on_empty_selection_reports_nothing`、`mouse_click_exits_mark_mode` | 通过 |
| 8 | Alt 矩形选择（覆盖鼠标上报、保留列内空格） | 单测 `block_selection_copies_rect_and_keeps_spaces`、`block_selection_hit_test_is_rectangular`、`alt_drag_starts_block_selection_even_with_mouse_reporting` | 通过 |
| 9 | 全量回归与 release 构建 | `cargo test --quiet -- --test-threads=1 --skip e2e::`（244 通过）、`cargo build --release`（无警告） | 通过 |
| 10 | 明确排除项未引入 | 代码中无亚克力/Mica/透明/圆角/标签拖出/连字/彩 emoji/图像协议实现 | 通过（代码审查） |
| 11 | 真实 PowerShell profile（命令/参数/别名/对象管道/补全/历史/提示符与官方一致） | 托管本机 `pwsh.exe`（优先）或 Windows PowerShell 5.1：`scterm --layout pwsh` 实测启动 `powershell.exe -NoLogo -ExecutionPolicy Bypass -NoExit -Command ". '<集成脚本>'"`；出厂默认 profile 为 powershell，设置面板可切回自研 shell / cmd | 通过（手工验） |

### PowerShell 兼容说明（方案 A：托管真实 PowerShell）

* **兼容级别**：命令集、参数、别名、对象管道、属性/方法访问、错误提示、返回码、Tab 补全、历史、提示符样式全部由本机真实的 PowerShell 提供（`pwsh.exe` 或 Windows PowerShell 5.1），与官方行为一致；项目不自行复刻 PowerShell 语义。
* **profile 解析**：`normalize()` 探测顺序为 `pwsh.exe`（PATH 与 `%ProgramFiles%\PowerShell\7`）→ `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe` → PATH 中的 `powershell.exe`。新配置的 profile 名为 `powershell`；旧配置的 `pwsh` 保持原名，命令不可执行时自动回退到 Windows PowerShell 并在 `scterm reload` 中给出提示。
* **默认 profile**：出厂默认已改为 `powershell`，新建标签页/窗格直接进入真实 PowerShell。自研 shell（`scterm`，cmd 语义：`set /a`、`call :标签`、`goto`、`exit /b`、`%errorlevel%`）与 `cmd` 仍保留，在设置面板（`Ctrl+S`）的「默认 profile」行用 `←/→` 切换即可。
* **shell 集成**：沿用 OSC 7（当前目录）与 OSC 133（提示符标记）；`powershell.exe` 额外追加 `-ExecutionPolicy Bypass`，避免 Server Core 默认执行策略阻止集成脚本；`pwsh.exe` 不加该参数。
* **边界**：PSReadLine 的补全/历史/预测由 PowerShell 自身加载；本项目的设置面板、布局、会话恢复、Quake、mark mode、块选择等终端能力对 PowerShell 窗格同样生效。

## 22. 阶段 6 抽象层（渲染后端）

阶段 6 的目标是自绘窗口的 GUI 后端（向 Windows Terminal 靠拢：真图片、字体渲染、协议图），
但 conhost 后端长期保留，SSH / 重定向 / 无桌面场景行为不变。两者共用同一份画布抽象。

| 组件 | 位置 | 职责 |
|---|---|---|
| `Frame` | `render/frame.rs` | 一帧完整画布：`cells/cols/rows/cursor/cursor_shape/full/title/style/image`，行优先存储，与宿主无关 |
| `FrameStyle` | `render/frame.rs` | 默认前景/背景、16 色 ANSI 调色板、真彩色开关；conhost 交给 `Renderer`，GUI 用来解析 `Color::Default` 与 `Color::Indexed(0..16)` |
| `ImageLayer` | `render/frame.rs` | 覆盖在字符画布上的位图层（阶段 C 启用）；GUI 画真实像素，conhost 降级为半块字符 |
| `Backend` | `render/backend.rs` | `size()` + `present(&Frame)`；新增后端只需实现这两个方法 |
| `ConsoleBackend` | `render/backend.rs` | 包装 `Renderer` + `StdOut`：`Frame.full` → `Renderer::invalidate`，标题变化才 `SetConsoleTitleW` |
| `App::compose` | `ui/app.rs` | 状态 → `Frame`（`tick` → 标签栏 → 窗格 → 状态栏 → 覆盖层 → 背景 → 光标）；`App::paint()` 保留为“`compose` + 一次性 `Renderer`”，仅供单测与兼容 |

**约束**：`App` 不再持有 `Renderer`，整屏重绘请求通过 `needs_full` → `Frame.full` 传递；
客户端按「先 App 后后端、且两把锁不嵌套」的顺序绘制，reader 线程与主循环可并行呈现同一帧。
阶段 A 的验收标准是：输出字节与改前逐字节一致，全量单测无回归。

## 23. 阶段 6 实现说明（GUI 后端）

阶段 B 在阶段 A 的 `Frame` 抽象之上新增自绘窗口后端；conhost 路径保持原样，
`emulation` / `action` / `proto` / `shell` 零改动，依赖仍为 0 个。

| 组件 | 位置 | 职责 |
|---|---|---|
| `gui::window` | `src/gui/window.rs` | `RegisterClassExW` + `CreateWindowExW`、DPI 感知、消息循环；`WM_CLOSE` → `app.quit`、`WM_SIZE` → 重算列行并 `App::on_resize`、`WM_ERASEBKGND` 返回 1、`WM_PAINT` 只做一次 `BitBlt` |
| `gui::gdi` | `src/gui/gdi.rs` | 32bpp BGRA `CreateDIBSection` 后备缓冲；直接像素填充、半透明混合、画刷缓存、`BitBlt` 呈现 |
| `gui::text` | `src/gui/text.rs` | `CreateFontW` 常规/粗/斜/粗斜四套字体、`GetTextMetricsW` + `GetTextExtentPoint32W("M")` 度量；属性映射（粗体/斜体/下划线/删除线/反显/暗淡/隐藏/`ATTR_WIDE_TAIL` 跳过/组合符拼接）、`Color` 解析（Default/16 色 palette/xterm 256）、块/下划线/竖线光标 |
| `gui::input` | `src/gui/input.rs` | `WM_KEY*` 用 `ToUnicodeEx` + `GetKeyboardState`/`GetKeyboardLayout` 生成现有 `KeyEvent`；`WM_CHAR` 丢弃避免重复；鼠标/滚轮消息生成 `MouseEvent`（lParam 有符号坐标、`delta/120`） |
| 绘制顺序 | `gui::text::draw` | 底色 → 单元格背景（同色 run 合并 `FillRect`）→ 文字（属性 run 内只切一次颜色/字体）→ 光标 → `BitBlt` |
| 后端选择 | `ipc/client.rs` | `--gui` / `--console` 强制；否则 `[gui] enabled`（`auto|on|off`）。`auto` = `GetConsoleWindow()` 非空且 `GetFileType(stdout) == FILE_TYPE_CHAR` |
| 线程模型 | `ipc/client.rs` | reader 线程不碰 GDI：需要重绘时 `PostMessageW(hwnd, WM_APP + 1, 0, 0)`；主线程收到后 `compose()` + 绘制，16ms 节流 + 50ms 定时器兜底 |
| 释放控制台 | `ipc/client.rs` | 窗口与后备缓冲创建成功、首帧画完后才 `FreeConsole()`；GUI 模式跳过 `console_shutdown`，不再写 stdout |
| Quake | `platform/quake.rs` | `start(hotkey, topmost, hwnd)` / `hide_window(hwnd)`：GUI 传自己的 HWND，conhost 传 `GetConsoleWindow()` |
| 配置 / CLI | `config/mod.rs`、`main.rs` | `[gui] enabled/font_face/font_size`；字体优先级 `[gui]` → `[render]` → `Consolas 12px`；`--gui` 与 `--console` 互斥 |

**已知限制（阶段 B）**：IME 组合串与候选窗、彩色 emoji、连字、亚像素排版、光标/文字闪烁未实现
（阶段 D 用 `WM_IME_*` / DirectWrite 补）；GUI 初始化失败会回退 conhost 并在状态栏提示。

## 24. 阶段 6 图片能力（阶段 C）

conhost 没有图形协议（Sixel/Kitty 都不支持），所以图片走「半块字符」；GUI 后端则直接画真实像素。
两条路径共用同一份解码结果，避免同一张图被解码两次。

| 能力 | 实现 | 说明 |
|---|---|---|
| 解码 | `image::load` | GDI+（`platform::gdiplus`）优先，覆盖 PNG/JPG/GIF/BMP；失败回退内置 24/32 位未压缩 BMP 解码 |
| 缩放 | `image::resize_area` | 面积平均缩小（放大退化最近邻），一次解码后按目标尺寸重算 |
| 半块字符 | `image::half_blocks` | 一列字符 = 1×2 像素：`▀` 前景=上半像素、背景=下半像素 |
| `scterm img <文件>` | `main::print_image` | 任意终端可用；默认按终端宽度等比缩放并留一行，`--width`/`--height` 指定尺寸，`--256` 走 256 色，`--ascii` 只输出字符 |
| conhost 查看 | `ConsoleBackend::draw_image` | 按字符格等比居中画进画布（占满内容区），半块字符缓存避免每帧重算 |
| GUI 查看 | `GuiState::draw_image_layer` + `Dib::blit_rgba` | 真实像素、透明混合、越界裁剪；缩放结果按（位图地址, 缩放值, 尺寸）缓存 |
| 入口 | `Ctrl+Shift+I`（`viewImage`） | 输入路径后 `Enter` 打开；`+`/`-` 缩放、`0` 复位、方向键平移、滚轮缩放、中键拖动、`Esc` 或再按一次快捷键关闭 |

**边界**：图片只解码一次（`Arc<Rgba>` 挂在 `Frame.image` 上）；终端里没有真正的透明层，
半块字符路径把 alpha 合成到黑色，GUI 路径按 alpha 与已有像素混合。

**顺带修复**：阶段 C 实测时发现 `GetProcAddress` 一直按 UTF-16 传符号名（该 API 只接受 `LPCSTR`），
导致 GDI+ 从未真正加载、背景图片功能一直是静默失效的；改为 `CString` + 窄字符后，
PNG/JPG 等 GDI+ 解码与背景图片一起恢复。

**背景图优化**

| 项 | 实现 |
|---|---|
| GUI 真实像素 | 先逐像素画渐变，再按适配方式缩放背景图并按 `opacity`/`dim` 混合；`default_bg` 标记的单元格不再填色，图片从文字下方透出 |
| conhost 采样 | `image::sample_cells` 按单元格做**面积平均**（不再点采样），支持含留边的 `contain` |
| 适配方式 | `[render] background_fit = cover \| contain \| stretch \| tile`；`tile` 为「原图 1 像素 = 1 格/1 屏幕像素」平铺 |
| 可读性 | `[render] background_dim = 0–100`（默认 25）先把图片压暗再混合，保证文字对比度 |
| 设置面板 | 新增「图片适配方式」「图片压暗」两行；图片行显示 `文件名（宽×高）` 或 `（未找到）`；空格或点右侧输入完整路径，路径框支持 `Ctrl+V` 粘贴（`Enter` 始终是「保存并关闭」） |
| 性能 | 采样缓存只依赖「路径 / 网格尺寸 / 适配方式」，调不透明度或压暗不再重新采样；GUI 的缩放结果按（位图地址, 适配方式, 目标尺寸）缓存 |


## 25. 阶段 D：输入法与后续路线

**输入法（已实现）**

| 环节 | 实现 | 说明 |
|---|---|---|
| 组字开始 | `WM_IME_STARTCOMPOSITION` | `ImmGetContext` + `ImmSetCompositionWindow(CFS_POINT)`、`ImmSetCandidateWindow(CFS_EXCLUDE)` 把组字窗与候选窗都挪到输入法锚点 |
| 组字更新 | `WM_IME_COMPOSITION` | 先更新自绘组字串，再按组字条宽度定位候选窗（`rcArea` 是 IME 要避开的矩形） |
| 上屏 | `WM_IME_COMPOSITION & GCS_RESULTSTR` | `ImmGetCompositionStringW` 取 UTF-16 → `KeyEvent::simple(0, Some(ch), ..)` → `App::on_key` → 现有 UTF-8 编码 → 聚焦窗格 |
| 组字结束 | `WM_IME_ENDCOMPOSITION` | 清空自绘组字条 |

- 组字串自绘（卡片样式），候选窗交给系统 IME，终端只负责定位：`ImmSetCandidateWindow` 逐个设置
  索引 0..=3（输入法可能同时打开多个候选列表），避免只挪主列表导致其它列表乱跑。
- **输入法锚点**：`Frame::ime_anchor`。终端模式等于终端光标；覆盖层（搜索框、命令面板、重命名、
  背景图/图片路径）输入时由 `draw_overlay` 返回文本框光标，GUI 用同一锚点定位自绘组字条与系统候选窗，
  因此覆盖层里输入中文时候选窗不再跑到左上角。

**Sixel 图形（已实现，受 ConPTY 限制）**

| 环节 | 实现 | 说明 |
|---|---|---|
| 解析 | `parser.rs` 的 `DcsString` / `DcsEscape` | `ESC P ... ST` 攒进 4MB 缓冲，ST 时交给 `Screen::dcs`；`DCS $ q`（DECRQSS）等非图形类型忽略 |
| 解码 | `image::sixel::decode` | 调色板定义（RGB / HLS，分量 0–100 或 0–255）、`!` 重复、`"` 栅格属性、`$` 回车、`-` 换带；未绘制像素透明，P2=1 时用 0 号色铺底；上限 4096×4096 与 800 万像素 |
| 锚定 | `Screen::images` | 按绝对行锚定在光标处（光标不移动，同 xterm 默认）；随滚动、历史淘汰、`ED 2/3` 同步，最多保留 16 张 |
| 上屏 | `Frame::terminal_images` | `compose()` 换算成整帧单元格坐标并附窗格裁剪矩形；GUI 后端按 1 像素 = 1 屏幕像素走 `Dib::blit_rgba_clipped`，画在文字之上、图片查看器之下；conhost 后端降级半块字符 |

**ConPTY 的限制与 `output = "pipe"`（实测）**：ConPTY（Windows 10 19044）不转发 DCS——`ESC P` / `ESC \`
被 conhost 当作未知二字节转义吞掉，正文被当成普通文本打印到屏幕上。所以默认（ConPTY）窗格收不到 Sixel。
解决办法是给 profile 加 `output = "pipe"`：

| 项 | 实现 | 说明 |
|---|---|---|
| 启动 | `Pane::spawn_pipe` | `CreateProcessW` + `STARTF_USESTDHANDLES`：stdin/stdout/stderr 全部直连管道，`CREATE_NO_WINDOW` |
| 输出 | 与 ConPTY 共用 `pump_output` | 子进程字节原样进 Output 帧，Sixel/Kitty/任何 VT 都不过 conhost |
| 输入 | 与 ConPTY 共用 `write_input` | 客户端编码后的按键字节写进子进程 stdin |
| 尺寸 | `resize` 空实现 | 没有控制台尺寸，窗格大小由客户端自己负责 |
| 关闭 | `cancel` 事件 | 窗格关闭/客户端断开时置位，输出泵 `TerminateProcess` 收尾，避免孤儿进程 |
| 代价 | 无真实控制台 | `cmd`/PowerShell 变成重定向输入输出（无行编辑、无全屏 TUI、Ctrl+C 不是信号），适合看图工具与非交互程序 |

实测链路：`cmd /c type sixel.bin`（64×48、四条 12px 色带）→ 管道 → 客户端解码 → GUI 1:1 像素绘制，
PrintWindow 采样每种纯色各 768 像素（64×12），与源图完全一致。单测另覆盖
`image::sixel::tests`、`screen::tests::sixel_*`、`app::tests::sixel_output_reaches_frame_as_terminal_image`、
`gdi::tests::blit_rgba_clipped_keeps_pixels_inside_clip`，连接层冒烟为 `e2e::pipe_direct_output`。

注意：`output = "pipe"` 的 PowerShell 5.1 会按 ANSI 代码页读取**无 BOM 的 UTF-8 脚本**（中文注释可能吃掉下一行），
输出图形的脚本请写成纯 ASCII 或带 BOM。

**DirectWrite / Direct2D（文字部分已实现）**

- `gui::dwrite` 用 `LoadLibraryW` + `GetProcAddress` 动态取 `DWriteCreateFactory` / `D2D1CreateFactory`，
  手写 COM 调 `IDWriteFactory::CreateTextFormat`（四套字重）与 `ID2D1RenderTarget::DrawText`；
  缺 DLL 或创建失败返回 `None`，`TextRenderer` 自动退回 GDI（Server Core 精简镜像可用）。
- 渲染目标是 `ID2D1DCRenderTarget`，`BindDC` 绑到 `Dib` 的内存 DC；呈现路径仍是「内存位图 → 一次 `BitBlt`」。
- `D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT` 打开彩色字形：实测 Segoe UI Emoji 的 😀 输出
  `#FFC83D` 纯色像素 2550 个（24px 字号截图采样），CJK/符号走系统字体回退。
- **步进对齐**：等宽字体按 em 字号排版时步进是小数（Consolas 12px → 6.60px），整段绘制会逐字累积误差。
  创建时把字号放大到「步进正好等于整数单元格宽」（12 → 12.73px，单元格 7×15），
  既保留整段排版（连字/彩色 emoji），又保证与字符网格对齐；单测 `dwrite::tests::cell_metrics_are_plausible_and_integral` 覆盖。
- 虚表下标按本机 SDK（10.0.26100）`dwrite.h` / `d2d1.h` 逐个核对，注释里标注了接口名。
- 还没做：`DWM` 背景板上的亚克力/Mica 模糊（分层窗口仍走 GDI 呈现）。
- 全帧硬件合成见第 31 节（`ID2D1HwndRenderTarget`），不可用时自动回退本节路径。
- 仍保留 conhost 后端作为 SSH / 无桌面回退，不随 GUI 演进删除。

## 26. 交互细节补全（WT 对照第 1 组）

| 项 | 实现 |
|---|---|
| OSC 8 超链接 | 解析器写入 `Cell.link` → `Screen::link_url`；悬停单元格加下划线提示，`Ctrl+左键` 经 `ShellExecuteW` 用系统默认程序打开（核对时已存在，本轮只补文档） |
| 三击选行 | `App::click_streak_at` 在 500ms 内对同一格（±1）连击计数；三击选中整行，折行行按「满行且末格非空」向上/下合并；与双击选词、Shift 扩选、Alt 块选择互不冲突 |
| 窗口状态 | 退出时 `GetWindowPlacement` 取还原矩形，写入 `%APPDATA%\scterm\window.toml`（`x/y/width/height/maximized`）；下次启动按该矩形建窗并恢复最大化 |
| GUI 光标闪烁 | 50ms 定时器驱动、530ms 翻转相位；按键或光标移动立即亮起；失焦隐藏；`[render] cursor_blink`（默认 true）可关 |
| 卡片式输入法 | `WM_IME_SETCONTEXT` 去掉 `ISC_SHOWUICOMPOSITIONWINDOW`，组字串由 `TextRenderer::draw_composition` 在光标处自绘（深色卡片 + 蓝色下划线）；候选窗仍交给系统，`GCS_RESULTSTR` 上屏逻辑不变 |

## 27. WT 差距补齐（P0/P1 第一批）

| 能力 | 实现 | 说明 |
|---|---|---|
| 拖放文件 | `DragAcceptFiles` + `WM_DROPFILES` | 路径含空白自动加双引号，多个文件空格分隔；经 `send_text` 进入接收窗格（广播时发给全部） |
| 广播输入 | `Action::ToggleBroadcast`（`Ctrl+Shift+Alt+B`） | `Tab.broadcast` + `App::input_panes()`；状态栏显示「广播」 |
| 垂直标签栏 | `[gui] tab_position = "left"` | 22 列侧栏，一行一个标签，底部「+」；命中逻辑与横排共用 `tab_at_point` / `tab_close_at_point` |
| 平滑滚动 | `PaneState.scroll_visible` | `tick()` 逐帧逼近 `scroll_offset`（差距 >40 行直接对齐），GUI 动画期间继续出帧 |
| 整窗不透明度 | `[gui] opacity`（30–100） | 分层窗口 + `SetLayeredWindowAttributes`；配置热重载即时生效；无 DWM 时无害 |
| Kitty 图形协议 | `image::kitty` + APC 状态机 | `a=t/T/p/d`、`f=24/32/100`（PNG 走 GDI+ 内存解码）、分片 `m=1`、`c/r` 按单元格缩放 |
| iTerm2 内联图片 | `OSC 1337;File=...` | 与 Kitty 共用 `Frame::terminal_images` 链路 |
| 任务栏进度 | `platform::taskbar`（`ITaskbarList3`）+ `OSC 9;4` | 没有 Explorer 的 Server Core 上创建失败即自动禁用 |
| 标签标题 | `App::tab_display_name` | 手动重命名 > 窗格 OSC 标题 > profile 名 |
| 候选窗跟随输入框 | `Frame::ime_anchor` + `ImmSetCandidateWindow` | 覆盖层文本框（搜索/命令面板/重命名/路径）有自己的光标列，候选窗贴它出现 |
| DirectWrite 文字 | `gui::dwrite`（D2D DC 渲染目标 + DWrite） | 彩色 emoji、CJK 字体回退、粗/斜字重、整段排版（连字随字体）；不可用时回退 GDI |
| 多客户端 attach/detach | `ipc::sessions` + `Attach/Attached` | 客户端断开只摘自己，窗格继续跑；新客户端按会话 ID 接回，服务端重放每窗格最近 256 KiB 输出 |
| 标签拖出成新窗口 | `MovePanes` + `SessionCreated` | 把标签的窗格搬到新会话，再拉起 `--attach <id> --layout <spec> --attach-panes <ids>`；本地只丢状态不杀进程 |
| 多键序列 | `Registry::resolve_sequence` | 配置写 `keys = "ctrl+a,b"`；1.2 秒内没接上后续键就丢弃 |
| HTML 复制 | `clipboard::set_text_and_html` + `CF_HTML` | 选区按单元格颜色生成 `<span style="color:#...">`，同时写纯文本 |
| 背景板 Mica/亚克力 | `[gui] backdrop` + DWM + `UpdateLayeredWindow` | 默认底色按 `backdrop_alpha` 半透明、逐像素 alpha 呈现；Win11 用 DWM 系统背景，旧系统退回 `SetWindowCompositionAttribute`，无 DWM 安静降级 |
| 外部进程插件 | `[[plugins]]` + `plugin` 模块 | 事件行 JSON：`bell/exit/tab-new/title`；动作行 JSON：`send/newTab/closeTab/run/notify` |
| 无障碍 | `WM_GETTEXT/WM_GETTEXTLENGTH` + `NotifyWinEvent` | 读屏软件能取到聚焦窗格的可见文本；内容变化 1 秒节流通知 |
| 多语言 | `[gui] language = "zh"｜"en"` + `ui::i18n` | 设置面板行名、说明、标题与底部提示中英双语；调用点必须同时给出两种文案 |

实测：Kitty 16×16 RGBA 图片经管道模式进入 GUI，PrintWindow 采样得到 256 个纯绿像素；
竖排标签栏截图左侧为标签底色（#767676）、右侧为内容区背景；Sixel 64×48 四色带各 768 像素。

**会话接管实测（attach / detach）**

| 步骤 | 观察到的日志 |
|---|---|
| 窗口 1 启动 | `session-id=1`、`握手完成 … 会话 1` |
| 强杀窗口 1 | `detach-session=1 clients=0 panes=1`（窗格继续跑） |
| 窗口 2 `--attach 1 --attach-panes 1 --layout emit` | `attach-session=1 panes=[1]`，截图里能看到断线前与断线期间的 `attach-line-N` 全部重放出来 |
| 正常关窗（CloseMainWindow） | `detach-session=1 clients=0 panes=0`（`CloseSession` 把窗格关掉，不留孤儿进程） |

- 窗格键（服务端分配）与客户端的 `pane_id` 分离：两个窗口的 ID 撞车也不会串流。
- 标签拖出（`Ctrl+Shift+Alt+O`，或在标签栏按住左键拖到内容区）走 `MovePanes`，
  服务端把窗格连同重放缓冲搬进新会话，客户端再拉起 `--attach` 新窗口；本地 `forget_tab` 只丢状态不发 `ClosePane`。

**背景板 / 插件 / 无障碍实测**

| 项 | 结果 |
|---|---|
| `[gui] backdrop = "acrylic"` | 日志 `背景板：acrylic（旧版亚克力接口）`，窗口正常显示、无崩溃；底色按 `backdrop_alpha` 半透明（无 DWM 时只透明不模糊） |
| `[[plugins]]`（cmd 脚本插件） | 插件收到 `{"event":"title",...}` 并写进日志文件；回传 `{"action":"send","text":"echo plugin-hello\r"}` 后截图 OCR 出现 `plugin-hello` |
| 无障碍 | `SendMessageW(WM_GETTEXT)` 返回聚焦窗格可见文本（实测 75 个 UTF-16 单元，逐行是 `attach-line-N`） |
| `[gui] language = "en"` | 单测 `settings_panel_uses_configured_language` 断言设置面板出现 `Color scheme` / `Settings` |

**ScreenDiff（已实现，默认关闭）**

| 项 | 说明 |
|---|---|
| 开关 | `[behavior] screen_diff = true`；客户端在 Hello 里带 `SCREEN_DIFF` 能力位，服务端取交集 |
| 服务端 | 每个窗格跑一份 `Screen` + `Parser`（`ipc::screen_sync::RemoteScreen`），输出后只发变动行 |
| 帧格式 | `0x20 ScreenDiff`：光标/尺寸/`history_pushed`、新滚出的回看行、变动行（整行单元格）、标题/剪贴板/响铃/退出码/进度 |
| 客户端 | `App::apply_screen_diff` 直接覆盖本地 `Screen`，不再解析字节；回看缓冲按服务端滚出行补齐 |
| attach | 差分模式下重放改为「发一份完整快照」，比回放原始字节更省也更稳 |
| 回写 | 服务端的解析器产生 DSR 等响应时，通过窗格的 `Weak<Pane>` 写回子进程 |
| 验证 | `RemoteScreen` 单测（首帧整屏、后续只发变动行、滚动行不重复）+ `screen_diff_matches_local_parsing`（逐行对比本地解析结果）+ 端到端截图 OCR 与原始模式一致 |

**IOCP 输出泵（已实现）**

- `platform::iocp`：一个完成端口 + **一个**工作线程，所有窗格输出共用；
  `RegisterWaitForSingleObject` 监听子进程退出与「关闭窗格」事件，回调里 `CancelIoEx` 唤醒对应的挂起读。
- `term::conpty::pump_output` 不再每个窗格起线程：首读、完成回调、再投递下一次重叠读构成状态机；
  窗格数量增加时线程数保持不变。
- 取舍：退出/关闭时不再做 300ms 排空，改为立即收尾（少一次等待，极端情况下可能丢最后一小段输出）。
- 实测：`1 pane: threads=16` 与 `3 panes: threads=16`（窗格数翻三倍线程数不变，确认没有每窗格线程）；
  子进程正常退出时日志出现 `窗格 1 结束，退出码 0`；IOCP + ScreenDiff 组合截图与原始字节模式逐行一致
  （light pixels=10027，日志 `推屏模式：服务端差分（ScreenDiff）`、`推屏 差分`）。

## 28. 交互补齐（第二批：标签栏 / 字号 / 键盘选择 / 标记）

| 能力 | 实现 | 说明 |
|---|---|---|
| 标签标题压短 | `shorten_pane_title` | 去掉 `Administrator:` / `管理员:` 前缀；`C:\dir\exe`、`\\server\share`、`/usr/bin` 只保留末级名称（cmd / PowerShell 默认写完整路径） |
| 标签宽度上限 | `TAB_TEXT_MAX = 26` | 标题超出用 `…` 截断；`[gui] tab_width_mode = "compact"｜"equal"｜"title"` 控制收缩 / 等宽 / 固定窄宽 |
| 标签栏横向滚动 | `App.tab_scroll` + `TabBarLayout` | 标签溢出时右侧自动出现 `‹ [轨道+拇指] ›` 滑块；拖动、点箭头、Shift+滚轮、触控板横向滚轮都可平移；标签绘制与命中统一走裁剪后的矩形 |
| 标签栏「+ / ▾」 | `TabBarLayout.plus/dropdown` | 「+」固定在最右；其左侧 `▾` 点击弹出 profile 选择（Alt+点「+」同效） |
| 标签切换器 | `Overlay::TabSwitcher`（Ctrl+Alt+Tab） | 面板列出全部标签（标题同样按上述规则压短）；↑↓ / Tab 选择，Enter 切换，Esc 取消 |
| 字号缩放 | `App.font_delta` + `effective_font` | Ctrl+= / Ctrl+- 每次 ±1px（-6..+12），Ctrl+0 复位；Ctrl+滚轮同效；GUI 重建 `TextRenderer` 并重算行列，conhost 走 `apply_font`；会话内生效不写配置 |
| 键盘选择 | `keyboard_selection_key` | Shift+方向键 / Home / End 扩选，Ctrl+Shift+左右按词；选区头移出视口时同步滚动；Ctrl+Shift+上下/Home/End 仍留给提示符跳转 |
| 拖选自动滚动 | 选区拖动分支 | 鼠标拖出窗格上下边界时每次滚动一行，并让选区头贴住边界行；滚动立即生效（不等平滑动画） |
| 滚动条标记 | `App.marks` + `toggle_mark_screen` / `jump_mark` | Ctrl+Shift+Alt+M 标记或清除当前屏（绝对行号）；有标记时滚动条常显，轨道上画黄色 `▪`；Ctrl+Alt+. / Ctrl+Alt+, 跳上/下标记 |
| 复制标签页 | `Action::DuplicateTab`（Ctrl+Shift+D） | 按 `node_to_spec` 复制当前标签的布局与各窗格 profile，在新标签里重新启动 |
| 键盘移动标签 | `Action::MoveTabLeft/Right`（Ctrl+Shift+PgUp/PgDn） | 与鼠标拖动重排共用 `move_tab`，焦点跟随标签 |
| 粘贴修剪 | `[behavior] trim_paste`（默认 true） | 粘贴前去掉结尾换行（同 Windows Terminal `trimPaste`），避免多行粘贴后立刻执行 |
| 词分隔符 | `[behavior] word_delimiters` | 双击选词、标记模式 Ctrl+左右、Shift+Ctrl+左右共用；空白始终视为分隔符 |
| 普通 URL 识别 | `url_at_row` / `url_from_token` | 没有 OSC 8 链接时扫描整行，识别 `http(s)://` 与 `www.`；去掉包裹引号/括号与结尾标点，Ctrl+点击用系统浏览器打开 |
| 全屏 | `App.fullscreen` + `sync_fullscreen`（F11） | 在消息循环里检测状态并切换窗口样式（`SetWindowPos` 会同步派发 `WM_SIZE`，放在 `draw()` 里会重入 RefCell）；进入时 `WS_POPUP` 铺满主屏，退出恢复样式并最大化 |
| 新窗口 | `Action::NewWindow`（Ctrl+Shift+N） | 启动当前可执行文件，新进程各自建会话；失败写状态栏 |
| 关闭其他 / 右侧标签 | `close_other_tabs` / `close_tabs_to_right` | 批量关闭不再逐个确认；保留标签的窗格不动，其余发 `ClosePane` 并重排布局 |
| 查找大小写 | `SearchState.case_sensitive`（Alt+C） | `find_matches` 增加区分大小写分支；面板显示 `[Aa]` / ` Aa ` 标记 |

验证：`cargo test --quiet -- --test-threads=1 --skip e2e::` 329 项通过（本批新增 12 项：复制/移动标签、trimPaste、
普通 URL、词分隔符、关闭其他/右侧标签、F11 标志、查找大小写等）。

## 29. Windows Terminal 对标审计与本轮补齐

| 需求 | 实现位置 | 状态 |
|---|---|---|
| 多标签页管理 | `Tab` / `tab_segment` / 重命名、复制、移动、关闭其他/右侧、切换器 | 已有；本批补复制/移动/批量关闭 |
| 分屏面板布局 | `layout::Node`、`split_focused`、比例拖拽、交换、放大、布局表达式 | 已有 |
| 自定义配色 / 主题 | `config::schemes`（64 套内置）、`ColorScheme` 16 色 ANSI、profile 覆盖、渐变 | 已有 |
| 可配置快捷键 | `[[actions]]` + `Registry`（含多键序列与默认绑定） | 已有；默认键对齐 WT（`Ctrl+Shift+T` 新建、`Ctrl+,` 设置），保留 `Ctrl+B` / `Ctrl+S` 旧别名 |
| 标签页右键菜单 | `Overlay::TabMenu`：新建 / 复制 / 重命名 / 关闭 / 关闭其他 / 关闭右侧，支持键盘与鼠标 | 本批新增 |
| 程序化配色 | OSC 4（调色板，含 `?` 查询与 104 重置）、OSC 10/11/12（默认前景/背景/光标色），经 `FrameStyle` 应用到两个后端 | 本批新增 |
| 读屏 / 无障碍 | `platform::accessibility` 手写 MSAA `IAccessible`（`WM_GETOBJECT(OBJID_CLIENT)`）：角色 `ROLE_SYSTEM_TEXT`、名字=标题、值=可见文本、状态含可聚焦/已聚焦/只读；同时实现 `IDispatch` 以便 UIA 桥与自动化客户端读取 | 本批新增 |
| 透明背景 | `[gui] opacity`、`backdrop`（mica/acrylic）、背景图与渐变 | 已有 |
| 字体自定义 | `[render]/[gui] font_face`、`font_size`、profile 覆盖、Ctrl+= 缩放 | 已有；本批补缩放 |
| 搜索 | `ui::search` + Alt+C 大小写 | 已有；本批补大小写 |
| 复制粘贴增强 | `copy_on_select`、`trim_paste`、多行确认、括号粘贴、HTML 复制 | 已有；本批补 trimPaste |
| 多 Shell | `[[profiles]]` 任意命令；自动探测 PowerShell 7 / 5.1、**本批新增 WSL** | 本批补 WSL（`wsl.exe` 存在时自动加 profile，并注入 bash 集成） |
| 命令历史 | PowerShell / WSL 集成上报 `OSC 133;E;<id>;<base64>`，`Screen::record_command` 保存 300 条，`commandHistory` 面板（Ctrl+Shift+H）选择后回车执行 | 本批新增 |
| 设置面板入口 | `ui::settings` 新增「窗口不透明度」「背景板」「打开配置文件」三行 | 本批新增；配置文件入口便于编辑 `[[actions]]` 快捷键 |
| 状态持久化 | `session.ini`（标签/布局/焦点）、`window.toml`（窗口位置）、配置热重载 | 已有 |
| 兼容性/稳定性 | 339 项单测（跳过 e2e）、release 零警告、GUI 冒烟（F11/关闭）、集成脚本生成；MSAA 冒烟用 `AccessibleObjectFromWindow` 实测 `accName/accValue/accRole/accState` | 本批验证 |

已知边界：cmd 没有命令结束钩子，历史请用 `doskey /history`；WSL 集成依赖发行版内有 `bash`
（`decorate` 用 `wsl.exe -- bash --rcfile <脚本> -i`，用户自建 `--`/`-e` 时不注入）。
无障碍只做 MSAA provider（UIA 客户端经系统的 MSAA→UIA 桥接读取），未实现纯 UIA
`ITextProvider` 的逐字符/逐词范围查询。

## 30. P1：设置面板补全 / CLI / 主题 / 专注模式

| 能力 | 实现 | 说明 |
|---|---|---|
| 设置面板补全 | `ui::settings::ROWS` 由 24 行扩到 33 行：界面语言、标签栏位置、标签宽度、光标闪烁、trimPaste、专注模式、导出配色、打开主题目录、重新加载主题 | 动作行按 Enter 执行；Esc 回滚（含语言与标签栏位置） |
| WT 风格 CLI | `scterm new-tab [-p 名称]`、`scterm split-pane [-H｜-V] [-p 名称]`、`scterm focus-tab -t <序号>`（从 1 开始） | `ipc::control` 通过 `WM_COPYDATA` 把命令发给已运行的 GUI 窗口，同步等待结果；无窗口时 `new-tab`/`split-pane` 以相同参数新开窗口，`focus-tab` 报错 |
| 启动参数 | 新增 `-p/--profile`：首个标签页使用指定 profile | `--version` 不再占用 `-V`（`-V` 固定表示上下分屏） |
| 主题导入/导出 | `config::themes`：读取配置同级 `themes/*.json`（WT 风格 `name/foreground/background/cursorColor/selectionBackground` + `black…brightWhite`，也接受 `ansi_0..15`），同名覆盖内置配色；`Config::export_theme` 写回同格式文件 | 设置面板「配色方案」的循环列表立即包含导入的主题；导出的 `cursorColor` 会应用到 GUI 光标 |
| 专注模式 | `App::toggle_focus_mode`：`content_rect` 占满窗口，`draw_tab_bar`/`draw_status_bar` 直接跳过，标签栏命中区域归零 | 快捷键 `Ctrl+Shift+Alt+F`，命令面板「专注模式」也可触发；设置面板有独立入口 |
| 验证 | 356 项单测（跳过 e2e）、release 零警告；GUI 冒烟实测 `new-tab` / `split-pane -V` / `focus-tab` 三种 CLI 命令均返回 0，越界序号与不存在的 profile 返回 1 并写入日志 | `WM_COPYDATA` 冒烟日志见 `%LOCALAPPDATA%\scterm\logs` |

已知边界：CLI 控制命令只面向 GUI 后端（conhost 模式没有自绘窗口，`new-tab` 会新开一个 GUI 窗口）；
多窗口时 `FindWindowW` 命中的是第一个同类窗口，暂不支持 `-w <窗口>` 定向。
主题 JSON 只解析扁平字符串字段（WT 配色文件的形状），嵌套对象会被跳过。

## 31. P2：终端能力查询与 Direct2D 硬件合成

| 能力 | 实现 | 说明 |
|---|---|---|
| DECRQM | `Screen::decrqm` + `respond_mode`：私有模式按真实状态回报 `1/2`，未知模式回报 `0`；`4/12/20` 等标准模式回报「永久重置 / 已重置」 | `CSI ?25$p` → `CSI ?25;1$y`；`CSI ?9999$p` → `?9999;0$y` |
| DECRQSS | `DCS $ q <名称> ST`：`m` 当前 SGR（含 38/48 颜色）、`r` 滚动区、` q` 光标形状；未知项按 `0$r` 回报 | 回复 `DCS 1$r…ST`，单位测试覆盖三种设置 |
| XTGETTCAP | `DCS + q <十六进制名称>[;…] ST`：`TN=scterm`、`Co=256`、`RGB/Tc=8/8/8`、`Su=1`、`Sync=1` | 名称与值都按十六进制回报；未知名称回 `0+r<名称>` |
| DA1 | `CSI c` 回复新增 `4`（Sixel 图形） | `CSI ?1;2;4c` |
| D2D 全帧合成 | `gui::d2d::Renderer`：`ID2D1HwndRenderTarget` 上一次画完底色、渐变、背景图、单元格底色、文字、下划线/删除线、内嵌图片、组字卡片、图片查看器与光标 | `[gui] renderer = auto（默认）/ d2d / gdi`；创建失败、设备丢失或启用 Mica/亚克力时自动回退 GDI |
| 验证 | 356 项单测（跳过 e2e）、release 零警告；GUI 冒烟：D2D 路径日志「渲染后端：Direct2D 硬件合成」且窗口存活（截图采样 102 种颜色）；GDI 回退日志「GDI + DIB」且正常出图（104 种颜色） | 虚表下标逐项核对本机 SDK `d2d1.h`（`FillRectangle` 17、`DrawText` 27、`BeginDraw` 48、`Resize` 58） |

已知边界：分层窗口（整窗不透明度 <100 或背景板）与 `UpdateLayeredWindow` 互斥，此时自动走 GDI；
D2D 图片缓存只保留最近 8 张位图；Direct2D 不可用时行为与之前完全一致。

## 32. P3：美化与性能（参考 ELYTerminal 0.2.0，功能取 ELY + Windows Terminal 并集）

| 能力 | 实现 | 说明 |
|---|---|---|
| Kitty 图形补全 | `image::kitty` 新增 `a=f` 动画帧（`r` 帧号、`z` 帧时长）、`a=a` 播放/停止、`a=q` 能力查询（回 `ESC_G i=…;OK`）、按 `i` 精确删除、`a=p` 的 `x/y` 格偏移 | 动画按累计帧时长循环播放，GUI 定时器在播放期间持续出帧；无动画时行为与原实现一致 |
| 回看内存压缩 | `Screen::HistoryLine`：字符存 UTF-8、属性按 run 压缩、链接/组合符稀疏表；`history_row` 按需解压 | 120 列单属性行约 140B（原 `Vec<Cell>` 约 2.4KB），单测 `history_lines_are_compressed_and_round_trip` 断言 <20% |
| 背景美化 | `[render] background_blur`（0–20，前缀和盒式模糊，O(像素)）；设置面板新增「背景模糊」行 | 与现有不透明度/压暗/适配方式叠加，配置热重载立即生效 |
| 标签栏观感（WT 对齐） | 活动标签改为终端底色 + 亮色粗体；悬停提亮；关闭按钮只在活动/悬停标签显示；「+」改为强调色按钮；滑块/箭头统一强调色 | 不改变标签宽度与命中区域，避免布局抖动 |
| 状态栏 | 左侧新增 profile 彩色徽标，提示文字后移并按剩余宽度截断 | 右侧状态保持从左侧截断、结尾可见 |
| 标签栏动效 | 切换标签时 140ms 缓出动画把目标标签滚入视野（`tab_scroll_anim`，GUI 定时器驱动） | 与平滑滚动、图片动画共用 `flush()` 的出帧条件 |
| 验证 | 360 项单测（跳过 e2e）、release 零警告；GUI 冒烟（D2D + GDI 两条路径）窗口存活、截图非空 | — |

已知边界：Kitty 动画不处理无限循环外的 `a=a` 循环次数与组合帧（`s`/`v`/`x`/`y` 子图）；conhost 后端没有常驻定时器，
动画只在有输出/按键时推进；「毛玻璃」用的是 CPU 盒式模糊，不是 DWM 实时模糊。






## 33. 对齐补全：剪贴板读取、搜索、只读/置顶、CLI、Kitty 高级语义、profile 外观与选择

| 能力 | 实现 | 说明 |
|---|---|---|
| OSC 52/5522 剪贴板读取 | `Screen::clipboard_read` 记录读取请求（`52;c;?`、`5522;read`/JSON `read`），随 `ScreenDiff` 下发；`App` 弹 `Overlay::ClipboardAsk`，允许时把系统剪贴板 Base64 回写 `OSC 52`，拒绝回空内容 | 本地解析与差分推屏两条路径都覆盖；`send_pane_bytes` 直接把原始字节写回聚焦窗格 |
| 搜索增强 | `ui::search` 新增整词（Alt+W）与零依赖小型正则（Alt+R：字面量、`.`、`* + ? {m,n}`、`[...]`、`^ $`、`\|`、分组、`\d \w \s`）；命中列表显示在搜索条上方（最多 6 行，当前项高亮） | 非法正则不关闭面板，错误直接显示在搜索条；正则大小写敏感可组合 |
| 只读模式 / 窗口置顶 | `Action::ToggleReadOnly`（`Ctrl+Shift+Alt+R`）阻断键盘与鼠标上报、仍可滚动/选择/复制，状态栏显示红底「只读」徽标；`Action::ToggleAlwaysOnTop`（`Ctrl+Shift+Alt+A`）由 GUI 消息循环调用 `SetWindowPos(HWND_TOPMOST/NOTOPMOST)` | conhost 下置顶只记录状态 |
| 启动模式 / 启动动作 | `[behavior] startup_mode = default/maximized/fullscreen/focus`、`startup_actions = "newTab; splitPaneVertical"`；`App::apply_startup` 在首个标签页创建后执行，GUI 创建窗口时消费最大化标志 | 默认仍是普通窗口；设置面板新增「启动模式」行（左右键循环） |
| CLI 补全 | `-w/--window`（0 当前 / new 强制新窗口 / 标题精确匹配）、`-d/--starting-directory`（经 `CreatePane.cwd` 覆盖 profile cwd）、`move-pane`/`swap-pane -D left/right/up/down`、`--pos x,y`、`--size 列,行` | `--pos/--size` 优先于上次保存的窗口矩形；`--size` 按字符尺寸换算出客户区（再经 `AdjustWindowRectEx` 得到外框）；无窗口时 new-tab/split-pane 仍可按参数拉起新窗口 |
| Kitty 高级语义 | `U=1` 在覆盖格写 U+10EEEE 占位符；`p=` placement id 与 `z=` 叠放顺序（`images_in_z_order`）；`x/y/w/h` 源裁剪（静态立即裁剪、动画取值时裁剪）；`d=p` 删除单个 placement；`q>=1` 抑制查询响应；`X/Y` 作为格偏移 | 兼容旧帧：`CreatePane` 缺 cwd 字段时按空串处理 |
| 每 profile 外观 | profile 可覆盖 `background_image` / `background_image_opacity` / `background_dim` / `background_fit` / `background_blur`；`unfocused_scheme` 在窗口失去焦点时切换配色 | `Profile::effective_background` 统一解析继承关系；焦点变化由 `WM_SETFOCUS/WM_KILLFOCUS` 写入 `App::window_focused` |
| 窗口观感 | Windows 11 圆角（`DWMWA_WINDOW_CORNER_PREFERENCE=2`，旧系统静默跳过）；`Action::RenameWindow` 重命名标题栏并作为 `-w` 匹配目标；拖出标签继续走 tear-off 生成新窗口并 attach 同一会话 | 跨进程拖动标签受限于「一个窗口一个会话客户端」，当前以拖出新窗口承接 |
| 选择与导出 | `Action::SelectAll`（`Ctrl+Shift+A`）选中整个缓冲区；`Action::ToggleBlockSelection`（`Ctrl+Shift+Alt+S`）切换矩形选择模式；`Action::ExportBuffer` 把历史 + 屏幕写入「文档\scterm-buffer-<时间戳>.txt」 | 命令面板新增按标题搜索已有标签页的快捷项 |
| 无障碍 / Unicode | `?1007` 备用屏滚动写入回看；`char_width` 补齐 emoji 区段、ZWJ/VS16/BOM/肤色修饰符按 0 宽处理、BMP 常见 emoji 按 2 宽 | MSAA→UIA 桥继续提供文本值；完整的 UIA TextPattern Provider 需要系统级 COM 接口，暂未手写 |
| 性能 | 回看解压单行缓存（键 = 行号 + 累计推入数 + 当前长度，push/裁剪/重排自动失效） | 连续读取同一行（选区、搜索、渲染）不再重复解压 |
| 验证 | 383 项单测（跳过 e2e）、release 零警告；GUI 冒烟 `CLIENT=840x450`、进程存活 | — |

已知边界：默认终端注册需要实现系统级 console handoff COM 服务器，scterm 目前不写
`HKCU\Console\%%Startup`（避免破坏用户现有默认终端）；跨窗口拖动标签以「拖出成新窗口」承接；
profile 外观覆盖目前通过配置文件设置，设置面板只暴露全局项与启动模式。

## 34. 视觉质感对齐（Windows Terminal 风格）

| 项目 | 实现 | 说明 |
|---|---|---|
| 默认字体 | 未配置 `font_face` 时按 `Cascadia Mono → Cascadia Code → Consolas` 顺序检测（`win32::font_exists` 用 GDI 实际选中的字面判断），默认字号 16px | 结果用 `OnceLock` 缓存；日志会打印「字体后端：DirectWrite，单元格 WxH（字体 16px）」 |
| 行高与基线 | 单元格高 = 字体行高 × 1.2（WT 默认），字形在单元格内垂直居中；GDI 与 DirectWrite 两条路径一致 | 下划线/删除线厚度最少 2px；Direct2D 硬件路径同步使用 `line_h` |
| 内容留白 | `content_rect` 左右各留 1 列（16px 字体下约 9px，接近 WT 的 8–12px 内边距）；标签栏/状态栏保持通栏 | 焦点模式同样保留左右留白；鼠标命中随 rect 自动一致 |
| 深色 UI 层级 | 标签栏/状态栏统一 `#1F1F1F`，文字 `#CCCCCC`，悬停 `#2D2D2D`，活动标签 `#0C0C0C` + 白色粗体，强调色 `#0078D4`，只读徽标 `#C42B1C` | 替换原先的 ANSI `Indexed(8)` 亮灰，消除「字符界面」廉价感 |
| 选区 | 选中格背景改为 `#264F78`（WT/VSCode 风格蓝），不再使用反色 | 块选择/全选使用同一套着色 |
| 滚动条 | 轨道 `#3A3A3A`、拇指 `#6A6A6A`，仍用单元格绘制 | 与深色 UI 层级一致 |
| 光标 | 块光标完全不透明、下划线/竖线最少 2px；窗口失焦时不绘制光标（与 WT 一致） | 光标闪烁仍由 `[render] cursor_blink` 控制 |
| 自绘标题栏 | `WM_NCCALCSIZE` 让客户区覆盖整窗；`WM_NCHITTEST` 自行处理 6px 边缘缩放、标签栏空白拖拽/双击最大化、右侧三枚窗口按钮（最小化/最大化/关闭） | 标签栏右侧预留 6 列（3 按钮 × 2 列），`+`/溢出滑块自动左移；最大化时客户区内缩边框，避免内容贴屏幕边缘 |
| 标题栏按钮 | `─` / `□` / `✕` 字符绘制，悬停高亮，关闭按钮悬停红底；命中返回 `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE` 交由系统处理 | `WM_NCMOUSEMOVE` 同步悬停单元格，保证按钮高亮 |
| 验证 | 383 项单测（跳过 e2e）、release 零警告；GUI 冒烟：`--size 70,20` → 客户区 630×420（9×21 单元格，Cascadia Mono 16px），`CLIENT == WINDOW`（无系统标题栏），左上角命中 `HTTOPLEFT(13)`、标签栏空白命中 `HTCAPTION(2)`，截图采样标签栏 `#1F1F1F` | 窗口按钮区域命中实测：右侧 `HTCLOSE` |

已知边界：标题栏高度为 1 行字符（约 21px，WT 为 32px），标签栏已改为单行像素级自绘（见第 35 节）；
Direct2D 路径的窗口按钮已改为矢量线条，GDI 回退路径仍是字符图形；任务栏缩略图与 Snap 布局依赖系统 `WS_OVERLAPPEDWINDOW` 样式保持可用。

## 35. 单行像素级标签栏（圆角卡片 + 圆角按钮）

| 项目 | 实现 | 说明 |
|---|---|---|
| 单行标签栏 | `TAB_BAR_ROWS = 1`：`content_rect` 从第 1 行开始，标签命中/关闭按钮/悬停/拖动都按 1 行判定 | GDI 回退路径画字符版单行，Direct2D 路径完全像素自绘 |
| 像素级标签栏图层 | `Frame.tab_bar: Option<TabBarLayer>`：App 只给出列区间、标题、活动/悬停、profile 色、`+`/下拉/滑块/三个窗口按钮的位置、滑块比例与「+」悬停 | 与字符画布解耦；conhost/GDI 忽略该图层，行为不变 |
| 圆角卡片 | D2D `FillRoundedRectangle`（虚表 19）：卡片圆角 4px、上下各 2px 内边距；活动卡片 `#0C0C0C` + 顶部 1px `#3A3A3A` 高光 + 底部 2px 圆角强调条，悬停 `#2D2D2D`；标签栏底部 1px `#2A2A2A` 分隔线 | 实测：活动卡片 x=154..322、y=2..18，四角为标签栏底色，证明圆角生效；强调条位于 y=17..18 |
| 圆角按钮 | 「+」圆角 4px、`#0078D4`（悬停 `#1F8CEB`），图标是 1.6px 矢量十字；关闭按钮 9–13px 圆角 3px（悬停 `#3A3A3A`）、`×` 由两条 1.2px 斜线组成；窗口三键悬停圆角 4px（关闭红 `#C42B1C`） | 图标全部改用 `DrawLine`（虚表 15）矢量绘制：横线 / 7×7 描边方框 / 斜十字，不再依赖字形 |
| 标签文字 | 小字号 TextFormat（正文的 72%，最少 10px，常规/粗体），段落垂直居中；活动标签白色粗体 | 文字宽度按剩余空间截断（扣除关闭按钮 16px） |
| 滑块 | 3px 圆角轨道 + 3px 圆角拇指，位置/长度由 App 计算的比例决定 | 与标签文字同一行，垂直居中 |
| 窗口按钮高亮 | `TabBarLayer.caption_hover` + `WM_NCMOUSEMOVE` 更新悬停单元格 | 鼠标在非客户区移动也能触发按钮圆角背景 |
| 验证 | 388 项单测（跳过 e2e）、release 零警告；GUI 冒烟（856×489）：标签栏占 y=0..20、分隔线 y=20、内容区从 y=21 开始，「+」按钮 x=776..798 / y=2..16（圆角处采样 `#0A5D9C` 抗锯齿），关闭 `×` 采样 `#DDDDDD`（7×7 居中），窗口三键图标 y=7..13 | 进程存活、窗口无系统标题栏 |

已知边界：GDI 回退路径仍是字符版（无圆角）；标签栏固定 1 行字符高（约 21px，Windows Terminal 约 32px），未做可配置行高；1.2px 斜线图标在整数像素坐标下有轻微抗锯齿。

## 36. 覆盖层统一视觉 / 光标与选区细节 / 标签栏打磨

| 项目 | 实现 | 说明 |
|---|---|---|
| 覆盖层配色 | 新增 `OVERLAY_*` 令牌：面板 `#202020`、描边 `#3A3A3A`、输入行 `#292929`、正文 `#E8E8E8`、暗文字 `#9D9D9D`、选中行 `#264F78`、强调 `#0078D4`、错误 `#F47171` | 取代原来的 ANSI 蓝边框/黑底；命令面板、搜索、设置、右键菜单、确认框、输入条统一使用 |
| 圆角面板 | `draw_box` 改用 `╭ ╮ ╰ ╯`（Cascadia Mono / Consolas 均含 U+256D–U+2570，GDI 实测有字形） | 面板内部铺面板底色，标题行不再是一条刺眼的亮色框线 |
| 选中行指示 | 新增 `put_overlay_row`：选中行整行铺 `#264F78` + 左侧 1 列 `▎` 强调条 + 白色粗体；设置页同样使用 | 命令面板 / profile 选择 / 标签切换器 / 命令历史 / 右键菜单 / 搜索命中列表共用 |
| 输入框高光 | 命令面板查询行、重命名/路径输入条铺 `#292929` 并加 `›` 强调前缀；搜索条常驻底部、开关开启时用强调色 | 与列表区形成层级；光标列与实际文本列保持一致 |
| 背景遮罩 | `Frame.overlay: Option<OverlayLayer>`（面板矩形 + 强度）；D2D 在内容/图片之后、输入法之前，用 4 块半透明黑绕开面板绘制遮罩 | 强度 = `[render] overlay_dim`（默认 55）× 120ms 淡入进度；`App::overlay_animating()` 让窗口定时器持续出帧 |
| 光标细节 | 窗口失焦时方块光标画成空心框（`Frame.cursor_hollow`，D2D 与 GDI 双路径）；光标闪烁沿用 `[render] cursor_blink` | 竖线/下划线形状不受影响，与 Windows Terminal 失焦观感一致 |
| 选区配色 | 鼠标选区改用配色方案的 `selection`（无则 `#264F78`），不再是写死常量 | `ColorScheme.selection` 从“未使用”变为生效 |
| 标签栏打磨 | 新增 `[gui] tab_max_width`（6–60，默认 26）；拖动中的标签在 D2D 路径加 1px 强调色圆角描边（`DrawRoundedRectangle`，虚表 18） | 标签宽度模式（compact/equal/title）仍沿用；`TabBarItem.dragging` 由 `tab_dragging` 状态驱动 |
| 验证 | 388 项单测（跳过 e2e）、release 零警告；GUI 冒烟（856×489，Ctrl+Shift+P）：面板 x=159..685 / y=51..345，四角圆弧过渡到 `#202020`；查询行 `#292929` + `›` 强调色；选中行 `#264F78` 且 x=161 处强调条；背景 `#252525 → #111111`、`#0F0F0F → #070707`（55% 遮罩） | 遮罩只作用于面板外，面板亮度保持不变 |

已知边界：遮罩与淡入仅在 D2D 路径实现，GDI 回退路径保持原样；面板仍是字符网格，圆角半径等于一个字符格；选区/滚动条仍以整格为单位（无像素级圆角）。

## 37. 默认终端集成与关于页

| 项目 | 实现 | 说明 |
|---|---|---|
| 默认终端检测 | `platform/integration.rs` 只读 `HKCU\Console\%%Startup` 的 `DelegationConsole` / `DelegationTerminal`，识别「由 Windows 决定 / Windows 控制台主机 / Windows Terminal 各通道 / 自定义」 | 设置页「默认终端」行右侧实时显示，动作打开覆盖层 |
| 完整接管为何不做 | Windows 的默认终端 handoff 需要 conhost 内部导出 `ConsoleEstablishHandoff` 与 ConDrv 服务端；本机 conhost.exe 不导出该符号，单 exe 零依赖无法实现 | 文档与覆盖层里都明确标注，不写 Delegation 注册表，避免新开控制台异常 |
| 右键菜单集成 | 写入 `HKCU\Software\Classes\Directory\shell\scterm`、`Directory\Background`、`Drive`：默认值「在 scterm 中打开」+ `Icon` + `command = "<exe>" -d "%1/%V"` | 资源管理器里对文件夹 / 目录空白处 / 磁盘右键即可用 scterm 打开 |
| 开始菜单集成 | `IShellLinkW` + `IPersistFile::Save` 写 `%APPDATA%\Microsoft\Windows\Start Menu\Programs\scterm.lnk`，并注册 `App Paths\scterm.exe` | 手写 COM 虚表（SetPath 20 / SetArguments 11 / SetWorkingDirectory 9 / SetIconLocation 17 / Save 6） |
| 集成开关 | 覆盖层 `Enter` 应用、`R` 移除（`RegDeleteTreeW` + 删除快捷方式 + `SHChangeNotify`），显示「已集成 / 未集成」 | 所有写入都在 HKCU，不需要管理员权限 |
| 关于页 | 设置行「关于 scterm」+ 命令面板动作 `about`；覆盖层展示版本、作者 mmm、官网、QQ 群 1131093424、配置路径、日志目录、OS/架构 | 官网默认内置 `https://orangeartc0915.github.io/Server-core-manager/projects/`，可被 `[gui] homepage` 覆盖（留空则显示未配置）；`Enter` 用默认浏览器打开官网，`Esc` 关闭 |
| 验证 | 395 项单测（跳过 e2e）、release 零警告；手动运行 `apply_and_remove_roundtrip`（`--ignored`）验证注册表与快捷方式可写入、可清理 | 设置行总数 35 → 37，快照与保存逻辑不受影响（两个新行都是动作行） |

已知边界：右键菜单文案为中文且不随 `[gui] language` 切换；开始菜单只创建快捷方式，不会自动固定到任务栏/开始菜单磁贴；自定义 CLSID 的默认终端只显示原始 GUID。

## 38. 质感打磨第二轮（窗口边框 / 滚动条 / 标签微交互 / 排版）

| 项目 | 实现 | 说明 |
|---|---|---|
| 窗口聚焦边框 | `apply_border_color`：`DWMWA_BORDER_COLOR(34)`，聚焦 `#0078D4`、失焦 `#2A2A2A`；创建窗口、`WM_SETFOCUS`、`WM_KILLFOCUS` 时更新 | Windows 11 22H2+ 生效，旧系统静默跳过；标题栏仍是自绘 |
| 滚动条 | 字符版改为右半格 `▐` 拇指 + `▕` 细轨道；悬停/拖动时轨道与拇指各提亮一档 | 1 列宽也能显示成贴右边缘的细滚动条，不再是一整格 `█` |
| 选区 | 选区色按 55% 混入单元格底色（`color_rgb` + `blend_rgb`），支持 16 色/真彩色背景 | 半透明观感；无法解析的颜色回退 `#264F78` 纯色 |
| 标签栏 | 活动卡片向上提 1px、向下贴到内容区，底部两角改直角并跳过该段分隔线；悬停底色 110ms 线性淡入（`TabBarItem.hover_mix`，依赖 `tab_hover_animating` 持续出帧） | 活动标签与终端内容连成一体；悬停不再瞬间跳色 |
| 状态栏 | 右侧信息（广播 / 临时状态 / 回看偏移 / 当前目录）用「·」分隔 | 比双空格更清晰，窄屏截断逻辑不变 |
| 设置页排版 | profile 覆盖行的标签用暗色，动作行的值用强调色 | 不改行序与滚动逻辑，只用颜色分层 |
| 验证 | 397 项单测（跳过 e2e）、release 零警告；GUI 截图：标签悬停 `#1F1F1F → #2D2D2D`，活动标签强调条位于 y=19，分隔线在活动卡片外仍为 `#2A2A2A` | 平滑滚动/淡入结束后窗口停止重绘，不常驻动画 |

已知边界：选区圆角仍受字符网格限制；窗口边框依赖 DWM，Server Core 无 DWM 时不显示；标签悬停只做淡入，移出时立即恢复。

## 39. 像素级滚动条 / 命令面板搜索 / 字体与光标配置

| 项目 | 实现 | 说明 |
|---|---|---|
| 像素滚动条 | `Frame.scrollbars: Vec<ScrollbarLayer>`；`App::set_pixel_ui` 由 GUI 在 D2D 成功创建时置位；D2D 画 3px 圆角轨道 + 圆角拇指（悬停/拖动提亮），GDI/回退仍画字符版 `▐/▕` | 像素层缺少历史时不显示；拇指最小 12px，始终限制在轨道内 |
| 面板阴影 | `draw_overlay_scrim` 在面板外沿画 3 层逐渐变淡的圆角描边（偏移 1/3/5px） | 代替高斯模糊；与遮罩一起在 D2D 路径生效 |
| 命令面板排序 | `palette::filter_with_recent`：最近执行的 8 个动作（`App::recent_actions`）在空查询时置顶；查询结果也带小权重加成 | 忽略「命令面板 / 搜索 / 退出」自身；profile 与标签快捷项仍排在动作之后 |
| 命令面板搜索 | 动作名、动作 ID、绑定快捷键一起参与模糊匹配（例如 `ctrl+shift+p` 能搜到命令面板） | 现有子序列打分（连续/首字母加分）不变 |
| 命令面板排版 | 快捷键不再拼在行尾，改为右侧对齐单独绘制（选中行用浅蓝，普通行用暗色），正文按剩余宽度截断 | 面板宽度 60 → 64 列，给快捷键留出空间 |
| 行高配置 | `[render] line_height`（100–180，默认 120）；`TextRenderer`/`Dwrite`/D2D `Renderer` 全链路使用同一百分比 | 设置页「行高」行左右键循环 100/110/120/130/140/150/160/180，改后重建字体与渲染器并重新计算网格 |
| 光标闪烁间隔 | `[render] cursor_blink_ms`（200–2000，默认 530）；窗口定时器按该间隔翻转相位 | 设置页预设 300/530/800/1200/2000ms |
| 验证 | 401 项单测（400 通过 + 1 项注册表测试忽略）、release 零警告；GUI 截屏（Ctrl+Shift+P）：面板右侧快捷键区域有文字像素，面板与遮罩正常 | 行高/间隔都进入设置快照，Esc 可整体回滚 |

已知边界：GDI 回退没有像素滚动条与面板阴影；行高按百分比取整，极小字号下可能只有 1px 差异；命令面板「最近使用」只在会话内保存。

## 40. 图形菜单入口（设置 / 关于 / 默认终端）

| 项目 | 实现 | 说明 |
|---|---|---|
| 标签栏「⋯」按钮 | `TabBarLayout.menu`（3 列）放在「+」/下拉箭头左侧；D2D 画三个圆点、悬停铺 `#2D2D2D` 圆角底，GDI 回退画 `⋯` 字符 | 空间不足（`anchor < 13` 列）时自动隐藏；命中优先于「+」与标签 |
| 状态栏 profile 徽标 | 点击徽标（`status_chip_width` 命中）打开同一个菜单 | 不改变右侧状态信息的布局 |
| 图形菜单 | `Overlay::MainMenu`：命令面板 / 设置 / 搜索回看 / 标签页切换器 / 默认终端 / 关于 scterm | `↑↓` 选择、`Enter` 执行、`Esc` 关闭；锚定在「⋯」按钮下方，窄屏自动钳制 |
| 动效与遮罩 | 复用覆盖层：120ms 淡入遮罩 + 面板阴影 | 与命令面板/设置保持同一套视觉 |
| 验证 | 403 项单测通过（1 项注册表测试忽略）、release 零警告；新增用例覆盖「⋯」点击、菜单 Enter 打开设置、状态栏徽标点击 | 菜单项直接复用现有 `Action`，不引入新的执行路径 |

已知边界：菜单不包含「打开配置文件」等非 Action 项（可从设置页进入）；窄窗口下按钮隐藏，仍可用命令面板/快捷键。
