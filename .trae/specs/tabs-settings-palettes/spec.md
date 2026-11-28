# 规格：渐变配色扩充 / 设置面板鼠标操作 / 标签栏增强

## 背景（已核实）

- 渐变配色预设目前只有 5 套：[settings.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/settings.rs#L71-L77) 的 `PALETTES`（自动/深蓝/紫黑/青灰/暖灰）。
- 设置面板只在 [app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L1158-L1175) 支持键盘；`on_mouse` 在 `overlay.is_some()` 时直接返回，鼠标完全不可用。
- 多标签页已经存在（新建/关闭/切换、标签栏点击、`Ctrl+Shift+T` 等）。本次不重做，只补用户可直接发现的鼠标入口。

## 目标

1. 渐变配色从 5 套扩到 13 套（新增 8 套），保持「自动」在首位。
2. 设置面板支持鼠标：点行选中、点右侧值区改值、滚轮换行。
3. 标签栏增加可点击的「+」新建标签、中键关闭标签、滚轮切换标签。

## 非目标

- 不做标签拖拽重排、侧边标签栏、多窗口、会话恢复。
- 不改现有快捷键与配置格式（`[render] gradient_top/gradient_bottom` 沿用）。
- 不改命令面板、搜索、重命名等其它 overlay 的鼠标行为。

## 详细设计

### F1 渐变配色预设（`src/ui/settings.rs`）

`PALETTES` 类型长度改为 13，追加以下 8 套（顺序即 `←→` 与写入配置的循环顺序）：

| # | 名称 | 顶部色 | 底部色 |
|---|------|--------|--------|
| 1 | 自动 | None | None |
| 2 | 深蓝 | 1B2A45 | 05070D |
| 3 | 紫黑 | 241A3A | 07050D |
| 4 | 青灰 | 14302F | 05090A |
| 5 | 暖灰 | 2A2622 | 0A0908 |
| 6 | 深绿 | 102C1C | 040A06 |
| 7 | 酒红 | 36141C | 0C0406 |
| 8 | 棕金 | 332712 | 0B0804 |
| 9 | 蓝紫 | 221C4A | 060510 |
| 10 | 石墨 | 2B2E33 | 08090B |
| 11 | 冰蓝 | 122B3D | 04080E |
| 12 | 粉紫 | 351A33 | 0B050A |
| 13 | 军绿 | 242A14 | 080904 |

- `Row::GradientPalette::hint()` 改为「「自动」按配色背景推导两端颜色，共 13 套预设」。
- 不改 `palette_index` / `palette_colors` / `adjust_setting(Row::GradientPalette, ...)` 逻辑。
- 新增单测：预设数量 ≥ 12、名称唯一、每个具体配色的 `(top,bottom)` 唯一，并且逐项设置到 `Config` 后 `palette_index` 能回读同一下标。

### F2 设置面板鼠标（`src/ui/app.rs`）

1. 抽出几何计算，绘制与命中共用：

```rust
fn settings_panel_rect(cols: usize, rows: usize) -> Rect
```

  与 `draw_settings_panel` 现有公式完全一致：`width = 60.min(cols-2).max(28)`，`height = (ROWS.len()+5).min(rows-2).max(6)`，`x=(cols-width)/2`，`y=2.min(rows-height)`。`draw_settings_panel` 改为调用它。

2. `on_mouse` 的 overlay 分支改为：`Overlay::Settings(_)` → 调 `on_settings_mouse(ev)` 后返回 `None`；其它 overlay 仍全部吞掉。

3. 新增 `fn on_settings_mouse(&mut self, ev: &MouseEvent)`：

| 事件 | 行为 |
|------|------|
| 坐标在面板外 | 忽略 |
| `ev.wheel != 0` | `wheel > 0` → `settings_move(-1)`；否则 `settings_move(1)` |
| 左键按下且 `!ev.moved`，落在第 `i` 行（`i = ev.y-(rect.y+2)`，且满足绘制循环同样的 `rect.y+2+i+3 < rect.bottom()`） | `state.selected = i` |
| 同上且 `ev.x >= rect.x+rect.w-22`（值区） | 先选中该行，再 `adjust_setting(ROWS[i], delta)`：`ev.x >= rect.x+rect.w-8` 为 `+1`，否则 `-1` |
| 其它（标题、脚注、分隔空白） | 仅选中不成立，忽略 |

4. 面板底部操作提示追加鼠标说明：`↑↓ 选择   ←→ 修改   点行/点右侧改值   滚轮换行   Enter 保存   Esc 取消`（按面板宽度截断）。

5. 新增单测 `settings_panel_mouse_selects_and_adjusts`：
   - 打开设置后按 `App::settings_panel_rect(80,24)` 计算坐标；
   - 点第 4 行（渐变配色）行首 → `selected == 3`；
   - 点该行最右侧两列 → `palette_index` 由 0 变 1，且 `gradient` 自动变 `Vertical`；
   - 滚轮向上 → `selected` 回到 2；点面板外 → 状态不变。

### F3 标签栏增强（`src/ui/app.rs`）

1. 新增 `pub fn close_tab_at(&mut self, index: usize)`：越界直接返回；移除该标签、关闭其全部窗格（`close_pane_state`）、`index < active` 时 `active -= 1`、空标签则 `quit = true`、最后按 `tabs.len()-1` 收敛 `active` 并 `sync_layout`。现有 `close_tab()` 改为 `self.close_tab_at(self.active)`，行为保持（`close_pane_state` 已负责清选区）。

2. 抽出 `fn tab_bar_right(&self, cols: usize) -> String`（现有 status / 回看 / 目录拼接逻辑原样搬入），`draw_tab_bar` 复用；`fn tab_bar_plus_x(&self, cols: usize) -> Option<usize>` 返回「所有标签宽度之和」，并要求 `x+2 <= cols && x+2 <= cols - 右侧文字宽度`（空间不足不画、不可点）。

3. `draw_tab_bar` 在 `tab_bar_plus_x` 有值时画绿色加粗 `+`（`fg=Indexed(10)`, `bg=Indexed(8)`）。

4. `on_mouse` 在 `ev.y == 0` 时（在 overlay 判断之后）：
   - `ev.wheel != 0`：向上 `prev_tab()`，向下 `next_tab()`；
   - 中键（`FROM_LEFT_2ND_BUTTON_PRESSED`）且 `!moved`：命中 `tab_at(x)` 则 `close_tab_at(index)`；
   - 左键且 `!moved`：命中 `tab_bar_plus_x` 指向的 `+` 列 → `new_tab()`；否则命中 `tab_at(x)` → `activate_tab(index)`；
   - 其余仍返回 `None`。

5. 新增单测：
   - `tab_bar_plus_click_opens_tab`：`tab_bar_plus_x` 有值，点击该列后 `tabs.len()` +1、新标签为 active；
   - `tab_bar_middle_click_closes_tab`：两个标签时中键点第 1 个标签 → 剩 1 个且不退出、焦点与 active 正确；
   - `tab_bar_wheel_switches_tabs`：两个标签、active=1，滚轮向上 → active=0，滚轮向下 → active=1；
   - 窄屏（`cols=20`）时 `tab_bar_plus_x` 返回 `None`，点击对应列不会新建。

## 影响文件

- `src/ui/settings.rs` — PALETTES、hint、单测
- `src/ui/app.rs` — 设置面板几何/鼠标、标签栏绘制与鼠标、`close_tab_at`、单测
- `docs/architecture.md` — 同步描述（见 tasks.md 第 6 项）

## 验收

1. `cargo test --quiet -- --test-threads=1 --skip e2e::` 全绿（含原有 159 项与新增项）。
2. `cargo build --release` 成功。
3. 手工：`Ctrl+,` 打开设置后鼠标点行、点左右侧改值、滚轮换行均生效；标签栏末尾出现 `+`，点击新建标签，中键点标签关闭，滚轮在标签栏切换。
4. 原键盘路径（↑↓/←→/Tab/Enter/Esc）与快捷键不受影响。

## 待确认

- 中键在标签栏解释为「关闭标签」（而非粘贴）；窗格区域中键行为不变。
- 滚轮在标签栏解释为「切换标签」，在窗格区域仍为回看/转发。
- 只在右侧状态文字不占位时显示「+」，避免误点。
