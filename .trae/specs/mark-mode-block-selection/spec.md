# 规格：Mark Mode 与 Alt 块选择

## 背景（已核实）

* 文本选区只有鼠标拖动与双击选词；`Selection` 只有 anchor/head/dragging，没有块模式（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L122-L145)）。
* `selection_text` 按行首尾连接，行内 `trim_end`；`selection_contains` 只做线性范围（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L860-L950)）。
* 鼠标按下带 Alt 时没有特殊处理；子进程开启鼠标上报时所有鼠标事件直接转发（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L770-L860)）。
* 动作表没有 MarkMode，默认绑定表在 `action::Registry::from_config` 中（[action/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/action/mod.rs#L1-L60)、[action/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/action/mod.rs#L423-L475)）。
* 绘制侧已按绝对行号判断 `selection_contains`，块选择只需扩展该函数（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L2905-L2995)）。

## 目标

1. `Ctrl+Shift+M` 进入 Mark Mode：不使用鼠标，用方向键/Home/End/PageUp/PageDown 移动选区头，Enter 复制并退出，Esc 取消。
2. Mark Mode 从聚焦窗格光标处开始选择，移动时自动滚动使选区头可见。
3. Alt+左键拖动创建矩形（块）选区；Alt 拖动可覆盖子进程的鼠标上报。
4. 块选区按矩形范围复制文本，保留列内的空格；普通选区行为不变。
5. 新增动作 `markMode`（中文名“标记模式”），可在设置/命令面板/动作绑定中使用。

## 非目标

* 不做 Shift+方向键的独立扩展逻辑（Mark Mode 内方向键始终扩展；Shift 不改变行为）。
* 不做 Alt+双击选词、词级块选择、多选区、鼠标拖出窗口。
* 不改变搜索、标签、窗格、协议。

## 详细设计

### F1 数据模型

`Selection` 追加 `block: bool`：

* 鼠标普通拖动 / 双击选词 / 搜索：`block = false`；
* Alt+左键开始的新选区：`block = true`；
* Shift+点击扩展沿用已有选区的 `block`；
* 拖动过程中不改 `block`；
* Mark Mode：`block = false`。

### F2 Mark Mode

App 追加 `mark_mode: bool`。

1. `Action::MarkMode` / `Ctrl+Shift+M` 调用 `toggle_mark_mode()`：
   * 进入：聚焦窗格 `scroll_offset = 0`，以光标 `(cursor_x, cursor_y)` 生成零长度选区，anchor = head；
   * 退出：清空选区、`mark_mode = false`；
   * 状态栏提示「标记模式：方向键移动，Enter 复制，Esc 退出」。
2. `on_key` 在覆盖层处理之后、Esc 清选区之前拦截 `mark_mode`：
   * `Esc`：退出并清选区；
   * `Enter`：anchor == head 时只退出并提示「没有选中文本」，否则调用 `copy_selection()` 并退出；
   * `Ctrl+Shift+C`：复制并退出；
   * `Ctrl+Shift+M`：退出；
   * 方向键：每次移动 head 一格；`Ctrl+←/→` 按单词移动；
   * `Home/End`：行首/行尾；`Ctrl+Home/End`：缓冲首/尾；
   * `PageUp/PageDown`：按窗格可视高度移动；
   * 其他按键：退出 Mark Mode，再按正常动作/输入处理（可打印字符会转发给子进程）。
3. `mark_move` 夹紧 x/y 到 `[0, width)` / `[0, history+rows)`，并调用 `mark_ensure_visible`：
   * 选区头上移出视口 → 滚到顶部显示；
   * 下移出视口 → 滚到底部显示；
   * `scroll_offset` 不超过 `history_len`。
4. 鼠标点击/拖动/滚轮发生时退出 Mark Mode（纯移动不退出）。
5. 切换标签、关闭窗格等动作经“其他按键”路径退出后照常执行。

### F3 Alt 块选择

1. 鼠标按下时 `alt` 为真且左键：跳过子进程鼠标上报，创建 `block = true` 的选区；拖动更新 head。
2. 已有选区时 Shift+左键扩展，保留 `block`。
3. `selection_contains(selection, row, col)`：
   * 线性：保持现有范围判断；
   * 块：`row` 在 `[y1,y2]` 且 `col` 在 `[x1,x2]`（x 取 anchor/head 的最小/最大）。
4. `selection_text` 遇到 `block`：
   * 行范围 `y1..=y2`，列范围 `x1..=x2`；
   * 每行取该列区间内的所有单元格字符（宽字符尾格按空格）；
   * **不 trim**，保留矩形内的空格，行间用 `\r\n`；
   * 与普通选区的 `trim_end` 行为互不影响。
5. 绘制高亮使用同一个 `selection_contains`，无需改绘制代码。

### F4 动作表

* `Action::MarkMode`：id `markMode`、名称「标记模式」；
* `Action::all` 包含它；
* 默认绑定 `ctrl+shift+m`；
* `execute` 分支调用 `toggle_mark_mode()`；
* 命令面板/设置/`scterm actions` 自动列出。

## 影响文件

* `src/action/mod.rs`（枚举、id/name/from_id/all、默认绑定）
* `src/ui/app.rs`（`block`、`mark_mode`、键盘处理、滚动、块复制/命中、测试）
* `docs/architecture.md` 留到批 12。

## 验收

1. `cargo test --quiet -- --test-threads=1 --skip e2e::` 全绿（233 基线 + 新增）。
2. `cargo build --release` 无警告。
3. Ctrl+Shift+M 后方向键/Home/End/PageUp/PageDown 能移动选区，滚出视口时自动跟随；Enter 复制、Esc 取消。
4. Alt+左键拖动出现矩形高亮；复制结果保留矩形列内空格；普通拖动/双击行为不变。
5. `scterm actions` 出现 `markMode  ctrl+shift+m  标记模式`。
6. 子进程开启鼠标上报时 Alt+拖动仍进入块选择，普通拖动仍转发鼠标。

## 默认决策

* Mark Mode 不区分 Shift；进入即开始扩展选区。
* 块选区复制保留列内空格（Windows Terminal 矩形选择语义）。
* 退出 Mark Mode 的普通按键不吞掉，交给原有动作/输入处理。
