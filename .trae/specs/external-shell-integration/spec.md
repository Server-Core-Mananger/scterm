# 规格：外部 shell 集成（pwsh / cmd）

## 背景（已核实）

* 终端侧已完整支持 Shell 集成序列：OSC 7（当前目录，[parser.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/emulation/parser.rs#L502-L507)）、OSC 133（A 提示符标记 / D 退出码，[parser.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/emulation/parser.rs#L490-L501)）。标签栏路径、跳到上/下一条命令、标签退出码标记都依赖这些序列。

* 目前只有自研 shell 会发送它们（[lineedit.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/shell/lineedit.rs#L36-L48)、[mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/shell/mod.rs#L379-L386)）；`cmd.exe`、`pwsh.exe` 等外部程序不发，功能退化为「回到最新」且不显示目录/退出码。

* 窗格命令由 server 的 `resolve_profile` 生成：`(profile.command_line(), profile.expanded_cwd())`（[server.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ipc/server.rs#L80-L86)、[server.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ipc/server.rs#L184-L192)），是注入集成脚本的唯一入口。

* `Config::normalize` 会把 `@self` 替换成 scterm.exe 的真实路径（[mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/config/mod.rs#L632-L641)），因此识别外部 shell 必须按可执行文件名判断，`scterm.exe` 不参与注入。

* 日志目录已用 `%LOCALAPPDATA%\scterm`（[logging.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/platform/logging.rs#L57-L62)），集成脚本沿用同一根目录，Server Core 下同样可用。

## 目标

1. PowerShell（`pwsh.exe` / `powershell.exe`）窗格自动获得：OSC 7 当前目录、OSC 133;A 提示符标记、OSC 133;D 退出码。
2. `cmd.exe` 窗格自动获得 OSC 133;A/B 提示符标记（cmd 无法在提示符里转换成 OSC 7 的文件 URL，故不提供目录与退出码，写入规格的非目标）。
3. 包装用户原有提示符而不是替换：PowerShell 先保存原 `prompt` 函数再包裹，外观保持不变。
4. profile 可关闭：新增 `shell_integration = true|false`（默认 `true`），仅对识别出的 pwsh/powershell/cmd 生效。
5. 脚本按需生成到 `%LOCALAPPDATA%\scterm\integration\`，内容变化才重写；写入失败只记日志，窗格照常启动。

## 非目标

* 不做 cmd 的 OSC 7 目录上报与 OSC 133;D 退出码（cmd 的 PROMPT 无法做路径转换、也没有命令结束钩子；需要 clink 才能完整，引入外部依赖，不做）。
* 不做 OSC 133;C（命令开始）；自研 shell 之外不拦截 PSReadLine / cmd 的输入提交。
* 不给 bash / wsl 生成脚本（不属于本工具默认 profile 范围）。
* 不改 `@self` 自研 shell 的现有集成。
* 不改设置面板（本批只加配置键，不新增行）。

## 详细设计

### F1 集成模块（新增 `src/integration.rs`）

```rust
pub enum ShellKind { PowerShell, Cmd }
pub fn detect(command: &str) -> Option<ShellKind>
pub struct Assets { pub ps1: PathBuf, pub cmd: PathBuf }
pub fn dir() -> PathBuf                       // %LOCALAPPDATA%\scterm\integration（回退临时目录）
pub fn ensure(dir: &Path) -> Result<Assets, String>
pub fn decorate(profile: &Profile, assets: &Assets) -> String
pub const PS1_SCRIPT: &str
pub const CMD_SCRIPT: &str
```

1. `detect`：去掉首尾引号，按 `\` 与 `/` 取末段，小写后匹配 `pwsh.exe` / `powershell.exe` → `PowerShell`，`cmd.exe` → `Cmd`；其余（含 `scterm.exe`）→ `None`。

2. `ensure`：目录不存在则 `create_dir_all`；`scterm.ps1`、`scterm-cmd.cmd` 内容与常量不同（或不存在）才写入；返回两个路径。

3. `decorate` 的跳过条件（返回原始命令行）：

   * `profile.shell_integration == false`；
   * `detect` 为 `None`；
   * PowerShell：args 里已有 `-Command/-c/-File/-f/-EncodedCommand/-e/-ec`（大小写不敏感，按独立参数比较）；
   * cmd：args 里已有 `/c` 或 `/k`（大小写不敏感）。

4. 注入形式：

   * PowerShell：`<原命令行> -NoExit -Command ". '<脚本路径>'"`；脚本路径中单引号写成两个（`''`）。
   * cmd：`<原命令行> /K "<脚本路径>"`。

5. `PS1_SCRIPT` 关键逻辑（脚本内注释用 ASCII，确保 Windows PowerShell 5.1 无 BOM 时也不乱码）：

   * 用 `$global:__scterm_integration_loaded` 防止重复加载；
   * 保存 `$function:prompt` 到 `$global:__scterm_original_prompt`；
   * 新 `prompt` 输出 `ESC]133;D;<code>BEL`、`ESC]7;file://<COMPUTERNAME>/<ProviderPath 反斜杠转斜杠、% 转义>BEL`、`ESC]133;A BEL`，再拼接原提示符文本；
   * 退出码取 `$global:LASTEXITCODE`（空按 0）；
   * 返回的字符串只含 A/D/7 标记，不输出 `133;B`（本终端不依赖 B，且避免 PSReadLine 把转义序列计入提示符宽度）；
   * 提示符为非文件系统提供程序（`ProviderPath` 为空）时退回 `(Get-Location).ToString()`。

6. `CMD_SCRIPT`：

```cmd
@echo off
prompt $E]133;A$E\$P$G$E]133;B$E\$S
```

### F2 数据模型（`src/config/mod.rs`）

1. `Profile` 追加 `pub shell_integration: bool`，默认 `true`；7 处 `Profile` 字面量（`default_profiles` 3 处、`normalize` 迁移、解析构造、2 处测试）补字段。
2. profile 解析：`p.get_bool("shell_integration").unwrap_or(true)`。
3. `DEFAULT_CONFIG` 的 cmd、pwsh 段追加注释示例 `# shell_integration = true`（附一句说明：注入提示符集成脚本，OSC 7/133）。

### F3 服务端注入（`src/ipc/server.rs`）

1. `resolve_profile` 内：先取 `(command_line, cwd)`，再尝试 `integration::ensure(&integration::dir())`；成功则 `command_line = integration::decorate(&profile, &assets)`，失败写 `logging::warn` 并用原始命令行。
2. 保持 `placeholder`：`@self` 自研 shell 不注入（`detect` 天然返回 `None`）。
3. 不改协议与客户端：CreatePane 请求/响应格式不变。

### F4 测试

`src/integration.rs` 单测：

* `detect_shell_kinds`：裸名、全路径、大小写、带引号、`scterm.exe`、未知程序。
* `powershell_injection`：普通 profile 注入 `-NoExit -Command`，路径含单引号时正确转义；args 已有 `-Command` 时跳过；`shell_integration = false` 时跳过。
* `cmd_injection`：注入 `/K`；已有 `/c` 时跳过。
* `assets_written_once`：写入临时目录后文件存在且内容等于常量；再调用不重复写坏（内容不变）。
* `scripts_carry_sequences`：两个脚本常量都包含 `]133;A`，PowerShell 脚本还包含 `]7;file://` 与 `__scterm_original_prompt`。

`src/e2e.rs`（正常测试用 `--skip e2e::` 跳过，冒烟时运行）：

* `powershell_integration_emits_osc`：`powershell.exe -NoProfile -Command ". '<生成脚本>'; prompt; exit"` 经 ConPTY 运行，输出含 `]133;A` 与 `]7;file://`。
* `cmd_integration_sets_prompt`：`cmd.exe /d /c "call "<生成脚本>" & set PROMPT"` 输出含 `]133;A`。

## 影响文件

* `src/integration.rs`（新增）、`src/main.rs`（`mod integration;`）。
* `src/config/mod.rs` — `Profile.shell_integration`、解析、默认配置注释、测试字面量。
* `src/ipc/server.rs` — `resolve_profile` 注入。
* `src/e2e.rs` — 两个真实 shell 冒烟。
* `docs/architecture.md` — 批 12 统一同步（本批不写文档）。

## 验收

1. `cargo test --quiet -- --test-threads=1 --skip e2e::` 全绿（211 基线 + 新增）。
2. `cargo build --release` 无警告。
3. `scterm.exe reload` 仍通过；启动客户端后 `pwsh` 标签栏右侧出现当前目录，`cd` 后跟随；`Ctrl+Shift+↑` 可在 pwsh 提示符间跳转。
4. cmd 标签的提示符保持 `C:\Users\...>` 外观，且 `Ctrl+Shift+↑` 能跳到上一条提示符。
5. 关闭 `shell_integration` 的 profile 启动后命令行为原样（不含 `-NoExit` / `/K`）。

## 待确认（按默认决策实现）

* 默认对识别出的 pwsh/powershell/cmd 全部开启；用户可用 `shell_integration = false` 关闭。
* cmd 只做提示符标记，不做目录/退出码；PowerShell 不做 133;C 与 133;B。
* 脚本放在 `%LOCALAPPDATA%\scterm\integration\`，不写入用户 PowerShell $PROFILE，不改注册表。
