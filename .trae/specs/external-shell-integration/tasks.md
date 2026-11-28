# 任务：外部 shell 集成（pwsh / cmd）

## 实现任务

1. [x] 新增 `src/integration.rs`：`ShellKind`、`detect`、`dir`、`ensure`、`decorate`、`PS1_SCRIPT`、`CMD_SCRIPT`；`src/main.rs` 注册 `mod integration;`。
   - 验证：`cargo check` 通过。

2. [x] `src/config/mod.rs`：`Profile` 追加 `shell_integration: bool`（默认 `true`），解析 `shell_integration`，补齐 7 处字面量；`DEFAULT_CONFIG` 的 cmd/pwsh 段加注释示例。
   - 验证：`cargo test config::` 通过（现有 profile 解析测试不回归）。

3. [x] `src/ipc/server.rs`：`resolve_profile` 调用 `integration::ensure` + `decorate`，失败只记 `warn`。
   - 验证：`cargo check` 通过；启动日志无「外部 shell 集成未生效」告警，脚本目录已生成。

4. [x] `src/integration.rs` 单测：`detect_shell_kinds`、`powershell_injection`、`cmd_injection`、`assets_written_once`、`scripts_carry_sequences`（另加 `powershell_path_quotes_are_escaped`，共 6 项）。
   - 验证：6 项新测试通过。

5. [x] `src/e2e.rs`：新增 `powershell_integration_emits_osc`、`cmd_integration_sets_prompt`（真实 powershell.exe / cmd.exe）。
   - 验证：`cargo test integration_` 退出码 0（两项 e2e 通过）。

6. [x] 全量回归：`cargo test --quiet -- --test-threads=1 --skip e2e::`。
   - 验证：217 passed（211 基线 + 6 新增）。

7. [x] 构建与启动：结束 `scterm.exe` → `cargo build --release` → `Start-Process target\release\scterm.exe`。
   - 验证：构建 21.86s 无警告；客户端、服务端、窗格进程正常。

## 手工验收

- [ ] pwsh 标签 `cd C:\Windows` 后标签栏右侧路径跟随；`Ctrl+Shift+↑` 跳到上一条提示符。
- [ ] cmd 标签提示符外观不变，`Ctrl+Shift+↑` 可跳提示符；标签栏无目录（已知限制）。
- [ ] 配置里给 `pwsh` 写 `shell_integration = false`，重启后 `scterm reload` 显示的命令行不含 `-NoExit`。
- [ ] `%LOCALAPPDATA%\scterm\integration\` 生成 `scterm.ps1`、`scterm-cmd.cmd`。

## 约束

- 不新增第三方依赖；不执行 `git commit`。
- 中文界面与中文注释（生成的 .ps1/.cmd 内部注释用 ASCII，保证 PowerShell 5.1 无 BOM 时正常）。
- 不改 `@self` 自研 shell、不改协议、不改设置面板。
- `docs/architecture.md` 留到批 12 统一更新。

# 任务依赖

- 任务 3 依赖任务 1、2。
- 任务 4 依赖任务 1，可与任务 2 并行。
- 任务 5 依赖任务 1；任务 6、7 依赖全部。
