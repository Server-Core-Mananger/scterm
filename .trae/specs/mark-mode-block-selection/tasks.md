# 任务：Mark Mode 与 Alt 块选择

1. [x] `src/action/mod.rs`：新增 `Action::MarkMode`，id/名称/from_id/all/默认绑定 `ctrl+shift+m`。
   - 验证：`scterm actions` 输出 `markMode  Ctrl+Shift+m  标记模式`。

2. [x] `src/ui/app.rs`：`Selection.block` 字段与所有构造点；块命中 `selection_contains`；块复制 `selection_text`。
   - 验证：`block_selection_copies_rect_and_keeps_spaces`、`block_selection_hit_test_is_rectangular` 通过。

3. [x] `src/ui/app.rs`：`mark_mode` 字段、`toggle_mark_mode`、`on_key` 拦截、方向/Home/End/Page/Ctrl+方向、自动滚动。
   - 验证：`mark_mode_moves_selection_and_exits`、`mark_mode_scrolls_to_keep_head_visible`、`mark_mode_enter_on_empty_selection_reports_nothing` 通过。

4. [x] `src/ui/app.rs`：Alt+左键创建块选区；鼠标上报时 Alt 覆盖；鼠标点击/滚轮退出 Mark Mode。
   - 验证：`alt_drag_starts_block_selection_even_with_mouse_reporting`、`mouse_click_exits_mark_mode` 通过。

5. [x] 全量回归：`cargo test --quiet -- --test-threads=1 --skip e2e::`。
   - 验证：240 通过，13 项 e2e 按既有约定跳过。

6. [x] release 构建与启动：`cargo build --release`，重启客户端。
   - 验证：构建无警告；客户端 15396（窗口标题正常）、服务端 3536、窗格 11820 均在运行。

## 手工验收（留给用户）

- [ ] Ctrl+Shift+M 后方向键选择、Enter 复制、Esc 退出。
- [ ] 选区头上移出视口时自动滚动，下移同理。
- [ ] Alt+拖动矩形选择，复制保留列内空格。
- [ ] 子进程鼠标上报时 Alt+拖动仍能块选择。
