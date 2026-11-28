# Textm 2.0 下一批：LSP 深度能力（自动补全 / 签名帮助 / 快速修复 / 内联提示）

## 背景

项目已具备 LSP 基础能力（补全、悬停、定义、引用、重命名、格式化、工作区符号），本批继续向 VSCode 靠拢，
补齐四项交互能力。硬约束不变：Windows Server Core 可运行、单 exe、零第三方依赖、中文注释、
每步本机编译验证、release 零警告。

现状（已确认）：

- 协议层：[client.rs](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/src/lsp/client.rs)
  已有 `request` / `notify` / `wait_response` / `sync`，编辑结构 `LspEdit`（UTF-16 列）。
- 状态层：[mod.rs](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/src/lsp/mod.rs)
  的 `LspState` 按语言复用服务器进程，`can_serve` 只检查可执行文件是否存在。
- 命令层：[commands.rs](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/src/ui/commands.rs)
  的 `COMMANDS` + `execute` + `activate_list_item` + `handle_overlay_key`。
- 状态机：[app.rs](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/src/ui/app.rs)
  的 `Cmd` / `ListKind` / `Overlay` / `tick` / `handle_global_key` / `insert_char`。
- 渲染：[render.rs](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/src/ui/render.rs)
  的 `draw_text`（逐字符绘制）、`draw_overlays`、`draw_help`。
- 配置：[config.rs](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/src/config.rs) INI。

## 关键设计决策

1. **自动能力不启动服务器**：新增 `LspState::active_for(path)`（该语言已有运行中的 client）。
   输入触发的自动补全 / 签名帮助 / 内联提示只在 `active_for` 为真时生效；手动命令仍允许首次启动服务器。
   这样避免用户敲一个字母就同步启动 rust-analyzer 卡住界面。
2. **所有请求沿用现有同步等待**（带超时），自动触发加防抖（自动补全 260ms、内联提示 500ms）。
3. **签名面板非模态**：不占用 `Overlay`，用 `App.signature_help` + 锚点 `(path,line,col)` 绘制；
   光标移动后锚点不匹配自动隐藏，Esc 主动关闭，不拦截普通输入。
4. **内联提示内联插入**：在 `draw_text` 的字符循环中按列插入浅色文本并推进 x，行尾提示在循环后绘制。

## 修改清单

### 1. src/lsp/client.rs

- `Diagnostic` 增加 `end_line` / `end_col`（`handle_diagnostics` 解析 `range.end`），供 codeAction 上下文使用。
- `initialize` 的 `capabilities.textDocument` 增加：
  `signatureHelp`、`codeAction`（`codeActionLiteralSupport`，kind 集合 quickfix/refactor/source）、`inlayHint`。
- 新增结构与解析：
  - `SignatureItem { label, docs }`、`SignatureHelp { signatures, active, parameter }`；
    `signature_help(path,line,col,text)` → `textDocument/signatureHelp`，超时 3s。
  - `CodeAction { title, kind, edits }`；`code_actions(path,line,col,text,&[Diagnostic])` →
    `textDocument/codeAction`，上下文只带与当前行重叠的诊断；解析 `result[].edit`（复用 `parse_workspace_edit`），
    忽略只有 command、无 edit 的项；超时 6s。
  - `InlayHint { line, col, label }`；`inlay_hints(path,text)` → `textDocument/inlayHint`，
    range 覆盖全文；`label` 支持字符串和 `{value}` 数组；`paddingLeft`（默认 true）前加空格；
    UTF-16 列用现有 `utf16_col` 反向换算成字符列；超时 4s，最多 2000 条。
- 解析函数拆成纯函数（`parse_signature_help` / `parse_code_actions` / `parse_inlay_hints`），
  便于单元测试。
- 单元测试：签名帮助、代码操作、内联提示三个解析用例。

### 2. src/lsp/mod.rs

- 导出上述类型；`LspState` 新增 `active_for(path)`、`signature_help`、`code_actions`、`inlay_hints`
  包装方法（错误写入 `status`，与现有方法一致）。

### 3. src/config.rs

- 新增 `lsp_auto_complete`（默认 true）、`lsp_signature_help`（true）、`lsp_inlay_hints`（true），
  load/save 同步。

### 4. src/ui/app.rs

- `Cmd` 新增：`LspSignature`、`LspCodeAction`、`ToggleLspAutoComplete`、`ToggleLspSignature`、`ToggleLspInlayHints`。
- `ListKind` 新增 `LspCodeAction`。
- 新增 `pub struct SignatureState { signatures: Vec<(String,String)>, active, parameter, path, line, col }`。
- `App` 新增字段：
  - `pub signature_help: Option<SignatureState>`
  - `pub pending_code_actions: Vec<crate::lsp::client::CodeAction>`
  - `pub inlay_hints: std::collections::HashMap<PathBuf, Vec<crate::lsp::client::InlayHint>>`
  - `pending_complete: Option<Instant>`、`lsp_hints_key: Option<(PathBuf, u64)>`
- `insert_char`：插入后若为标识符字符（字母/数字/`_`/`$`）则记录 `pending_complete`；
  若为 `(` 或 `,` 且启用签名帮助则触发签名请求（仅单光标、无选区、`active_for`）。
- `after_edit`：清理已过期的自动补全待办之外，保持现有逻辑。
- `tick`：
  - 自动补全：`pending_complete` 超 260ms 且无浮层、焦点在编辑器、前缀 ≥ 2、`active_for` 时静默打开补全列表。
  - 内联提示：启用且 `active_for`、当前文件 (path, revision) 与 `lsp_hints_key` 不同、停止输入 ≥ 500ms 时拉取并缓存。
- `handle_global_key`：`Ctrl+Shift+Space` → `LspSignature`，`Ctrl+.` → `LspCodeAction`。
- Esc：若签名面板存在先关闭并吞掉按键。
- `MENUS`：代码菜单加「快速修复… Ctrl+.」「签名帮助 Ctrl+Shift+Space」；查看菜单加三个开关；帮助菜单同步。
- 退出/保存配置路径沿用现有逻辑（新字段自动随 `Config::save` 写入）。

### 5. src/ui/commands.rs

- `COMMANDS` 增加：「快速修复…」「签名帮助」「切换输入自动补全」「切换签名帮助」「切换内联提示」。
- `execute` 新增分支：
  - `LspCodeAction` → `lsp_code_actions()`（`can_serve` 检查 → 请求 → 列表）。
  - `LspSignature` → `lsp_signature_help(true)`。
  - 三个 Toggle：改配置 + 状态栏提示；关闭内联提示时清空缓存。
- `activate_list_item`：`ListKind::LspCodeAction` 按 `value` 索引取 `pending_code_actions`，调用
  `lsp_apply_edits` → `after_change` → 状态提示。
- 拆分 `lsp_open_completion` 为手动静默两种：`lsp_open_completion()`（现有报错逻辑）与
  `lsp_open_completion_auto()`（无结果不报错）。
- 新增 `lsp_signature_help(manual: bool)`：自动模式失败静默；成功写入 `signature_help` 并更新锚点。
- 新增 `lsp_code_actions()`：把 `(title, kind)` 映射成 `ListItem`，`value` 存索引。

### 6. src/ui/render.rs

- `draw_overlays` 中（列表之前）绘制签名面板 `draw_signature`：位置跟随光标行下方/上方，
  宽 ≤ 56，显示当前签名、文档首行、`签名 i/n · 参数 k`；锚点不匹配则不画。
- `draw_text`：取出当前行内联提示（按列过滤排序）；字符循环前按列插入提示文本并推进 `x`/`display`；
  行尾（`col == row.end`）提示在循环后画；颜色用 `theme.syntax.comment`。
- `draw_help`：LSP 两行替换为四项新能力说明（Ctrl+. 快速修复、Ctrl+Shift+Space 签名、输入自动补全、内联提示）。

### 7. 文档

- [使用说明.txt](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/使用说明.txt)：配置项与快捷键表补充。
- [技术文档.md](file:///F:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Textm/docs/技术文档.md)：LSP 章节补充四个请求与触发策略。

## 验证

在 `F:\Windows Server core GUI tool\TUI_TOOL\Textm` 下依次执行：

1. `cargo test --quiet`（新增 3 个解析测试，总数从 85 起增加）
2. `cargo build --release --quiet`（零警告）
3. `.\target\release\textm.exe --self-test`（19 项通过）

另外做一次无服务器场景确认：打开普通文本文件，输入字符不应报错、不应卡顿（所有自动能力被 `active_for` 拦截）。
