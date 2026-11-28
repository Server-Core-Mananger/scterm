# 任务：渐变配色扩充 / 设置面板鼠标 / 标签栏增强

## 实现任务

1. [ ] `src/ui/settings.rs`：`PALETTES` 扩到 13 套（新增 深绿/酒红/棕金/蓝紫/石墨/冰蓝/粉紫/军绿），更新 `Row::GradientPalette` 的 hint。
   - 验证：`cargo check`；新单测 `palette_presets_are_distinct_and_round_trip` 通过。

2. [ ] `src/ui/app.rs`：抽出 `App::settings_panel_rect(cols, rows) -> Rect`，`draw_settings_panel` 改用它（几何完全不变）。
   - 验证：原 `settings_adjusts_and_reverts` 仍通过。

3. [ ] `src/ui/app.rs`：`on_mouse` overlay 分支接入 `on_settings_mouse`；实现点行选中、值区 `-1/+1`、滚轮换行；更新面板底部提示。
   - 验证：新单测 `settings_panel_mouse_selects_and_adjusts` 通过。

4. [ ] `src/ui/app.rs`：新增 `close_tab_at(index)`，`close_tab` 委托；抽出 `tab_bar_right` 与 `tab_bar_plus_x`；`draw_tab_bar` 画「+」；`on_mouse` 第 0 行处理 `+` 点击、中键关闭、滚轮切换。
   - 验证：新单测 `tab_bar_plus_click_opens_tab`、`tab_bar_middle_click_closes_tab`、`tab_bar_wheel_switches_tabs`、`tab_bar_narrow_hides_plus` 通过；原 tab 相关单测通过。

5. [ ] 全量回归：`cargo test --quiet -- --test-threads=1 --skip e2e::`，要求全部通过且无 ignored 新增。

6. [ ] `docs/architecture.md` 同步：
   - §标签页（约 L311）：补「末尾 `+` 新建、中键关闭、滚轮切换」；
   - §设置面板（L325-L326）：渐变配色列表追加 8 套并写「共 13 套」；交互补鼠标点击/滚轮；
   - §鼠标（L513）：补标签栏 `+`、中键、滚轮；
   - §验收表（L584 附近）：追加新单测名。

7. [ ] `cargo build --release`，确认 exe 可生成；若被运行中的 `scterm.exe` 占用，先说明再处理。

## 手工验收

- [ ] `Ctrl+,` 打开设置：鼠标点任一行高亮跟随；点左右侧值区数值循环；滚轮上下换行；Esc 仍能回滚。
- [ ] 标签栏：末尾 `+` 可点新建；中键点标签可关闭（最后一个关闭后退出）；滚轮在标签栏切换、在窗格内仍回看。
- [ ] 窄屏（如 60 列）标签栏拥挤时 `+` 隐藏且不误触。

## 约束

- 不新增文档文件（除 `.trae/specs/` 与 `docs/architecture.md` 更新）。
- 不执行 `git commit`。
- 中文界面与中文注释，风格与现有代码一致。
