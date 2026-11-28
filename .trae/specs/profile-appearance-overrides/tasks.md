# 任务：每 profile 外观覆盖

## 实现任务

1. [x] `src/config/mod.rs`：新增 `GradientOverride`；`Profile` 追加 `font_face/font_size/gradient/gradient_top/gradient_bottom`；补齐 `default_profiles`、`normalize` 迁移、测试中的 `Profile` 字面量。
   - 验证：`cargo check` 通过。

2. [x] `src/config/mod.rs`：`apply_document` 的 profile 循环解析 5 个新键（字体、字号 6–72、渐变 off/inherit/三方向、两端颜色），非法值按 spec 写 `warnings`；`DEFAULT_CONFIG` 的 pwsh 段加注释示例键。
   - 验证：新增 `parses_profile_render_overrides`、`profile_render_override_warnings` 通过。

3. [x] `src/config/mod.rs`：`ConfigEdit` 增加 `ProfileRender`/`RemoveProfileRender`，`patch_config` 复用 `Section::Profile` 定位；单测 `profile_render_overrides_roundtrip` 通过。
   - 验证：写回后重新解析能读回，原注释与 `[[color_schemes]]` 保留。

4. [x] `src/ui/settings.rs`：`Row` 增加 5 项并插在 `FontSize` 后（`ROWS` 变 19 项）；补 `label/hint`；新增 `PROFILE_GRADIENTS`、`TAB_COLORS`、`profile_gradient_*`、`tab_color_*`、`profile_palette_*` 工具；`Snapshot.profiles` 改为 `Vec<Profile>` 整段回滚。
   - 验证：新增 `profile_rows_and_options` 通过；现有设置单测通过。

5. [x] `src/ui/app.rs`：新增 `last_font`、`current_profile_name/current_profile/current_profile_mut/effective_font/apply_active_profile_font`；`background_gradient` 接受 `Option<&Profile>` 并实现继承/关闭/方向与颜色回退；渲染调用点传入当前 profile。
   - 验证：新增 `profile_gradient_overrides_and_inherits`、`profile_font_falls_back_to_global` 通过。

6. [x] `src/ui/app.rs`：设置面板新增 5 行的取值显示与 `adjust_setting` 分支；面板标题显示当前 profile；字体/字号修改后调用 `apply_active_profile_font`。
   - 验证：新增 `profile_settings_rows_update_active_profile` 通过；现有 `settings_panel_mouse_selects_and_adjusts`、`settings_copy_on_select_toggle` 通过。

7. [x] `src/ui/app.rs`：设置面板滚动——新增 `settings_visible_rows`/`settings_first_visible`，`draw_settings_panel` 按首行裁剪，`settings_mouse` 换算绝对行。
   - 验证：新增 `settings_panel_scrolls_to_selected` 通过；`↑↓/滚轮/点行` 仍工作。

8. [x] `src/ui/app.rs`：`save_settings` 为每个 profile 追加 6 类键的写入/删除；`activate_tab`、`new_tab_with_profile`、`close_tab_now`、`reload_config` 末尾调用 `apply_active_profile_font`。
   - 验证：设置保存测试（含 profile 键）通过；配置热重载后字体按新 profile 生效。

9. [x] 全量回归：`cargo test --quiet -- --test-threads=1 --skip e2e::`，要求 203 基线 + 新增全部通过。

10. [x] 构建与启动：先结束 `scterm.exe`，再 `cargo build --release`，最后 `Start-Process target\release\scterm.exe`。
   - 结果：release 构建 26.98s 无警告；客户端/服务端/窗格三个进程正常，日志无字体或渲染告警。

## 手工验收

- [ ] `Ctrl+,` 打开设置，滚到「当前 profile 字体 / 字号 / 渐变 / 配色 / 标签色」；`←→` 修改立即生效。
- [ ] 切到无覆盖的标签：背景渐变与字体回到全局值。
- [ ] 切到有覆盖的标签：背景渐变、标签底色按覆盖值，字体按该 profile 应用。
- [ ] Enter 保存后 `config.toml` 的对应 `[[profiles]]` 出现 `font_face/font_size/gradient/gradient_top/gradient_bottom/tab_color`，原注释未被删除。
- [ ] Esc 取消后全局与所有 profile 覆盖回滚。
- [ ] 80×25 窗口下设置面板可滚动到最后一行（背景图片/不透明度仍可达）。

## 约束

- 不新增第三方依赖；不执行 `git commit`。
- 中文界面与中文注释，风格与现有代码一致。
- 不修改 `.trae/specs/tabs-settings-palettes` 既有规格。
- `docs/architecture.md` 留到批 12 统一更新。
