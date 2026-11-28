# 任务：布局 CLI / 会话恢复 / Quake 热键

## 实现任务

1. [x] `src/ui/layout.rs`：新增 `LayoutNode`（`Pane`/`Split`）、`parse`、`profiles`、`Node::to_spec`；补 6 项单测（单叶、引号/空格名、嵌套、比例、往返、错误输入）。
   - 验证：`cargo test ui::layout::tests` 通过（16 项）。

2. [x] `src/config/mod.rs`：`BehaviorConfig.restore_session`、`QuakeConfig`、`Config.layouts`、`Config::session_path`、`DEFAULT_CONFIG` 新段；补解析测试。
   - 验证：布局/Quake/会话路径测试通过。

3. [x] `src/ui/app.rs`：`App::new_empty`、`new_tab_with_layout`、`restore_session`；`new` 保持「空 App + new_tab」行为。
   - 验证：233 项单测无回归；会话测试覆盖布局/焦点/坏布局回退。

4. [x] 新增 `src/session.rs`：`Session`/`SessionTab`、`capture`、`save`、`load`、转义与临时文件替换；补往返/坏文件/标题转义测试。
   - 验证：`session::tests` 5 项通过。

5. [x] `src/platform/win32.rs` + `src/platform/quake.rs`：补 user32 声明、`Hotkey::parse`、`start`、`hide_console`；补热键解析单测。
   - 验证：`quake::tests` 2 项通过。

6. [x] `src/ipc/client.rs`：`Options`、布局解析（启动前校验 profile）、会话恢复、退出保存、Quake 接线。
   - 验证：`cargo build` 无警告；debug 客户端可启动。

7. [x] `src/main.rs`：`parse_cli`、`--layout`、`--quake`、usage/reload 输出、模块注册；补 CLI 解析测试。
   - 验证：`--help`、`reload`、坏布局/未知 profile 均符合预期（中文错误、退出码 1）。

8. [x] 全量回归：`cargo test --quiet -- --test-threads=1 --skip e2e::`。
   - 验证：233 通过，13 项 e2e 按既有约定跳过。

9. [x] 构建与启动：结束 `scterm.exe` 客户端 → `cargo build --release` → 启动并验证热键/布局/会话。
   - 验证：release 构建无警告；客户端 9220、服务端 19308、窗格 6256 正常。
   - 验证：临时配置 `[layouts] dev = "h(cmd,scterm)"` 下 `--layout dev` 实际创建了 cmd 11148 与 scterm 7420 两个窗格。
   - 验证：`--quake` 客户端 13768 启动后 `MainWindowHandle = 0`（窗口隐藏），日志显示「Quake 热键已注册：win+`」。

## 手工验收（留给用户）

- [ ] `scterm --layout "h(pwsh,v(cmd,pwsh))"` 一标签三窗格，比例与表达式一致。
- [ ] 配置 `[layouts] dev = "h30(pwsh,cmd)"` 后 `scterm --layout dev` 生效。
- [ ] 退出再启动恢复标签页数量、布局比例、焦点、活动标签；`restore_session = false` 时恢复为单标签。
- [ ] `[quake] enabled = true` 后 `win+\`` 隐藏/显示窗口；`scterm --quake` 启动即隐藏。
- [ ] 热键被其他程序占用时客户端照常启动，仅日志/状态提示。

## 约束

- 不新增第三方依赖；不执行 `git commit`。
- 中文界面与注释；零协议改动；不改自研 shell。
- 不改设置面板；`docs/architecture.md` 留到批 12。
