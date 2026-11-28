# 规格：每 profile 外观覆盖

## 背景（已核实）

* [config/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/config/mod.rs#L78-L87) 的 `Profile` 目前只有 `color_scheme` 与 `tab_color`；`[render]` 的 `font_face/font_size/gradient/gradient_top/gradient_bottom` 是全局值（L22-L39，解析在 L341-L412）。

* 设置面板 [settings.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/settings.rs#L28-L43) 共 14 行；`Snapshot`（L215-L231）只保存全局 render 与 profile 的 `color_scheme`。

* [app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L2328-L2343) 的 `background_gradient` 只读全局 `config.render`；字体在 L1770-L1844、L1942-L1945 直接按全局值调用 `apply_font`。

* 标签底色已按 profile 生效（`tab_color_for`，L1025-L1028），本次只补设置入口与写回。

* 配置写回走 `ConfigEdit` + `patch_config`（L147-L158、L799-L836）；`Section::Profile(name)` 已支持按 profile 段定位（L784-L793）。

* conhost 只能设置一个控制台字体（`SetCurrentConsoleFontEx`），无法按窗格分别设置字体。

## 目标

1. `[[profiles]]` 支持覆盖：`font_face`、`font_size`、`gradient`（含关闭）、`gradient_top`、`gradient_bottom`、`tab_color`。
2. 未设置的键一律回退全局 `[render]`（“全局回退”）。
3. 设置面板新增 5 行，作用于当前激活标签的 profile，并在保存时写回对应 `[[profiles]]`。
4. 修改立即生效：背景渐变、标签底色；字体按激活 profile 应用到整个控制台。
5. Esc 取消设置时，profile 覆盖与全局值一并回滚。

## 非目标

* 不做亚克力/Mica、真透明、圆角、标签拖出成新窗口、字体连字/可变字体、彩色 emoji、Sixel/kitty 图像。

* 不做按窗格/按标签独立字体（conhost 限制）。

* profile 不覆盖背景图片、鼠标上报、真彩色、回看行数、窗口尺寸。

* 不改 `color_scheme` 的现有行为。

## 详细设计

### F1 数据模型与解析（`src/config/mod.rs`）

1. 新增枚举（放在 `Profile` 之前）：

```rust
/// profile 对背景渐变的覆盖：未写 = 继承全局，off = 关闭，其余 = 指定方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GradientOverride {
    #[default]
    Inherit,
    Off,
    Dir(GradientDir),
}
```

1. `Profile` 追加字段（保持 `tab_color` 原位置，其余按序追加）：

```rust
pub font_face: Option<String>,
pub font_size: Option<u16>,
pub gradient: GradientOverride,
pub gradient_top: Option<Color>,
pub gradient_bottom: Option<Color>,
```

1. `apply_document` 的 profile 循环（L426-L458）解析新键，非法值遵循现有 `warnings` 风格：

| 键                 | 规则                                                                                                      | 失败处理                                                |
| ----------------- | ------------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| `font_face`       | `trim()` 非空 → `Some`                                                                                    | 空 → `None`（不警告）                                     |
| `font_size`       | 6–72 → `Some(v as u16)`                                                                                 | 警告 `profile「{name}」的 font_size={v} 超出 6–72，已忽略`     |
| `gradient`        | 缺失/`""`/`on`/`true` → `Inherit`；`off`/`none`/`false` → `Off`；`vertical`/`horizontal`/`diagonal` → `Dir` | 警告 `profile「{name}」的 gradient="{v}" 无法识别，改为继承全局`    |
| `gradient_top`    | `parse_color` → `Some`                                                                                  | 警告 `profile「{name}」的 gradient_top="{v}" 不是合法颜色，已忽略` |
| `gradient_bottom` | 同上                                                                                                      | 同上（键名换 `gradient_bottom`）                           |

1. 所有 `Profile { .. }` 构造点补新字段（`default_profiles` 三处 L191-L220、`normalize` 迁移 L513-L521、单元测试 L1252-L1259）：字体/字号/三段渐变色均为 `None`，`gradient: GradientOverride::Inherit`。

2. `DEFAULT_CONFIG`（L687-L707 的 `[[profiles]]`）在 pwsh 段追加**注释**示例键，不写实际值：
   `# font_face = "Cascadia Mono"`、`# font_size = 18`、`# gradient = "horizontal"`、`# gradient_top = "#1B2A45"`、`# gradient_bottom = "#05070D"`、`# tab_color = "#3B78FF"`。

### F2 生效逻辑（`src/ui/app.rs`）

1. 新增读取辅助：

```rust
fn current_profile_name(&self) -> String          // focused_pane().profile，否则 default_profile
fn current_profile(&self) -> Option<&Profile>
fn current_profile_mut(&mut self) -> Option<&mut Profile>  // 先克隆名字再查找，避免借用冲突
fn effective_font(&self) -> (Option<String>, Option<u16>)
```

`effective_font`：`font_face = profile.font_face.or(global.font_face)`；`font_size = profile.font_size.or(global.font_size)`（两项独立回退）。

1. `background_gradient` 改为：

```rust
fn background_gradient(&self, profile: Option<&Profile>, scheme: &ColorScheme) -> Option<Gradient>
```

* 方向：`profile.gradient` 为 `Inherit` → `config.render.gradient`；`Off` → 直接返回 `None`；`Dir(d)` → `Some(d)`。

* 颜色：`profile.gradient_top.or(config.render.gradient_top)`，底部同理；仍为 `None` 时按现有 `tint(base, ..)` 推导。

* 渲染调用点（L2293）改为传入当前聚焦窗格的 profile：`self.background_gradient(self.current_profile(), &scheme)`。

1. 字体应用：

   * 新增 `fn apply_active_profile_font(&mut self)`：取 `effective_font()`，用 `crate::platform::console::apply_font` 应用；成功/失败都写 `set_status`。成功时把结果缓存到新字段 `last_font: Option<(Option<String>, Option<u16>)>`，值未变化则跳过。

   * 调用时机：`activate_tab` 末尾、`new_tab_with_profile` 末尾、`close_tab_now` 末尾、`reload_config` 末尾（L2248），以及设置面板 `Row::FontFace`/`Row::FontSize`/`Row::ProfileFont`/`Row::ProfileFontSize` 修改之后。现有 `FontFace`/`FontSize` 分支内的直接 `apply_font` 改为调用该方法。

   * 不在每帧 `draw` 中调用，避免无谓 API 调用与测试环境副作用。

   * `App` 结构体与 `App::new` 初始化 `last_font: None`；启动行为保持不变（第一帧不主动改字体）。

2. 标签底色：沿用 `tab_color_for` 与 `draw_tab_bar`，无需改动；设置面板改 `profile.tab_color` 后自然重绘。

### F3 设置面板（`src/ui/settings.rs` + `app.rs`）

1. 新增行，插入在 `Row::FontSize` 之后（保持现有前 4 行索引不变）：

```text
Row::ProfileFont / ProfileFontSize / ProfileGradient / ProfileGradientPalette / ProfileTabColor
```

`ROWS` 变为 19 项，顺序：Scheme, DefaultProfile, Gradient, GradientPalette, TrueColor, FontFace, FontSize, ProfileFont, ProfileFontSize, ProfileGradient, ProfileGradientPalette, ProfileTabColor, Scrollback, Mouse, CopyOnSelect, ConfirmClose, ConfirmPaste, BackgroundImage, BackgroundOpacity。

`label()`：`当前 profile 字体` / `当前 profile 字号` / `当前 profile 渐变` / `当前 profile 配色` / `当前 profile 标签色`。
`hint()` 统一说明「作用于当前标签的 profile；继承时沿用全局设置」。

1. 新增常量与工具：

```rust
pub const PROFILE_GRADIENTS: [GradientOverride; 5] = [
    Inherit, Off, Dir(Vertical), Dir(Horizontal), Dir(Diagonal),
];
pub const TAB_COLORS: [(&str, Color); 12];   // 12 个可辨识的标签色预设
pub fn profile_gradient_index(GradientOverride) -> usize;
pub fn profile_gradient_name(GradientOverride) -> &'static str;   // 继承/关闭/竖向/横向/斜向
pub fn tab_color_index(Option<Color>) -> usize;                    // 0=继承，1..=12
pub fn tab_color_at(usize) -> Option<Color>;
pub fn tab_color_name(Option<Color>) -> &'static str;              // 继承 / 预设名 / #RRGGBB
pub fn profile_palette_index(&Profile) -> Option<usize>;           // None=自定义，Some(0)=继承，Some(1..)=预设
pub fn profile_palette_colors(usize) -> (Option<Color>, Option<Color>);
```

`profile_palette_index`：两端均 `None` → `Some(0)`；匹配 `PALETTES[1..]` → `Some(i+1)`；否则 `None`。
`profile_palette_colors(0)` → `(None, None)`；`i>=1` → `PALETTES[i]` 的两端色（即跳过 PALETTES\[0]「自动」）。
`TAB_COLORS` 使用常见 12 色（如 `#3B78FF`、`#C50F1F`、`#13A10E`、`#C19C00`、`#E74856`、`#881798`、`#0078D7`、`#00B294`、`#F7630C`、`#B4009E`、`#767676`、`#7A757E`），名称即十六进制字符串。

1. 面板滚动（19 行超过 80x25 下的可见高度）：

```rust
fn settings_visible_rows(height: usize) -> usize        // height.saturating_sub(5).max(1)
fn settings_first_visible(selected: usize, height: usize) -> usize
```

`draw_settings_panel`：`for` 循环改为从 `first` 开始、最多 `visible` 行，`ry = y + 2 + 绝对行号`（保持行号不变，只是跳过不可见部分）。
`settings_mouse`：先按当前 `selected` 算 `first`，鼠标视图行 `view = ev.y-(rect.y+2)`，绝对行 `index = first + view`；越界与底部提示行判断沿用现有条件。
`settings_move` 不变，选中项变化后绘制自动滚动。

1. 面板标题动态显示当前 profile：`format!(" 设置 · {} ", self.current_profile_name())`。

2. `setting_value` 新增 5 行：

   * ProfileFont：`profile.font_face` 匹配 `FONT_FACES` 显示名称，否则字体名；`None` → `继承`。

   * ProfileFontSize：`Some(n)` → `n`；`None` → `继承`。

   * ProfileGradient：`profile_gradient_name`。

   * ProfileGradientPalette：`Some(i)` → `PALETTES[i].0`（0 显示「继承」）；`None` → `自定义`。

   * ProfileTabColor：`tab_color_name`。

3. `adjust_setting` 新增 5 分支（都在有激活 profile 时生效，否则 `set_status("没有活动 profile")`）：

   * ProfileFont：选项 = `继承` + `FONT_FACES`（8 项）→ 写 `profile.font_face`。

   * ProfileFontSize：选项 = `继承` + `FONT_SIZES`（8 项）→ 写 `profile.font_size`。

   * ProfileGradient：`PROFILE_GRADIENTS` 循环 → 写 `profile.gradient`。

   * ProfileGradientPalette：`PROFILE_PALETTES`（继承 + 12 套）循环；当前为自定义时起点按 0 → 写 `profile.gradient_top/gradient_bottom`。

   * ProfileTabColor：`继承 + 12 色` 循环 → 写 `profile.tab_color`。

   * 字体/字号分支写完后调用 `apply_active_profile_font()`。

4. `Snapshot`：`profiles` 改为 `Vec<Profile>`（整段克隆）；`restore` 用 `config.profiles = self.profiles.clone()` 整段回滚（设置期间不修改 command/args/cwd 等字段，安全）。

### F4 写回配置（`src/config/mod.rs` + `app.rs`）

1. `ConfigEdit` 新增：

```rust
ProfileRender(String, &'static str, String),
RemoveProfileRender(String, &'static str),
```

`patch_config` 的 match 增加映射：`Section::Profile(name.clone())`，键为对应 `&'static str`；删除时值为 `None`。`Section::Profile` 的定位/插入逻辑复用现有实现，不新增段落类型。

1. `save_settings` 在现有 profile 循环内追加（每个 profile）：

   * `font_face`：`Some` → `ProfileRender("font_face", "\"{face}\"")`；`None` → `RemoveProfileRender`。

   * `font_size`：`Some` → `ProfileRender("font_size", n)`；`None` → 删除。

   * `gradient`：`Inherit` → 删除；`Off` → `"off"`；`Dir` → `"vertical"|"horizontal"|"diagonal"`。

   * `gradient_top`/`gradient_bottom`：`Some(Color::Rgb)` → `"#RRGGBB"`；否则删除。

   * `tab_color`：`Some(Color::Rgb)` → `"#RRGGBB"`；否则删除。

   * `color_scheme` 保持现有 `ProfileScheme`。

2. 不写入的内容：`Profile` 的 `command/args/cwd/name`，以及全局 `[render]` 的现有键（继续由现有逻辑写）。

### F5 测试

`src/config/mod.rs` tests：

* `parses_profile_render_overrides`：一个 profile 写 `font_face/font_size/gradient="off"/gradient_top/tab_color`，断言各字段；另一个 profile 不写 → `Inherit` + `None`。

* `profile_render_override_warnings`：`font_size=100`、`gradient="weird"`、`gradient_top="red"` → 三项警告且回退到 `None/Inherit/None`。

* `profile_render_overrides_roundtrip`：用 `save_edits` 写 `ProfileRender`/`RemoveProfileRender`，重新 `Config::load_from_str` 后断言值；原注释与 `[[color_schemes]]` 保留。

* 更新 `command_line_quotes_spaces` 的构造字段。

`src/ui/settings.rs` tests：

* `profile_rows_and_options`：`ROWS.len()==19`，5 个新行紧跟 `FontSize`；`PROFILE_GRADIENTS.len()==5`；`TAB_COLORS.len()==12`；`profile_palette_index` 对继承/预设/自定义分别返回 `Some(0)`/`Some(i)`/`None`。

`src/ui/app.rs` tests：

* `profile_gradient_overrides_and_inherits`：构造 `Profile`（`Dir(Horizontal)` + 两端色）与继承 profile，断言 `background_gradient` 的方向与颜色；`GradientOverride::Off` → `None`。

* `profile_font_falls_back_to_global`：profile 只覆盖 `font_face`、全局有 `font_size` → `effective_font` 返回 `(覆盖字体, 全局字号)`。

* `profile_settings_rows_update_active_profile`：打开设置，定位到 `ProfileGradient`/`ProfileTabColor`/`ProfileFont` 行，按 `→` 后断言对应 profile 字段变化；`ProfileFontSize` → 字号变化。

* `settings_panel_scrolls_to_selected`：打开设置后连续 `↓` 到最后一个 `Row`，断言 `settings_first_visible` > 0（面板高度不足以显示全部 19 行时）。

## 影响文件

* `src/config/mod.rs` — `GradientOverride`、`Profile` 字段、解析、`ConfigEdit`、`patch_config`、`DEFAULT_CONFIG`、单测。

* `src/ui/settings.rs` — 行枚举/常量/索引函数/`Snapshot`、单测。

* `src/ui/app.rs` — `last_font`、profile 读取与应用、`background_gradient`、设置面板滚动/值/交互、写回、单测。

* `docs/architecture.md` — 批 12 统一同步（本批不写文档）。

## 验收

1. `cargo test --quiet -- --test-threads=1 --skip e2e::` 全绿（203 基线 + 新增）。
2. `cargo build --release` 无警告。
3. 先结束运行中的 `scterm.exe`，再 `Start-Process target\release\scterm.exe` 启动成功。
4. 手工：

   * 设置面板滚到新增行，改字体/字号/渐变/配色/标签色立即生效；

   * 切到无覆盖的标签，背景、字体回到全局值（全局回退）；

   * 切到有覆盖的标签，字体按该 profile 应用；

   * Enter 保存后 `config.toml` 的 `[[profiles]]` 出现对应键，注释保留；

   * Esc 取消后全局与 profile 覆盖都回滚。
5. 启动、标签切换、拆分/关闭窗格、设置键盘与鼠标路径不回归。

## 待确认（已按默认决策实现）

* 字体覆盖按“激活标签的 profile”应用到整个控制台（conhost 单字体限制）；切换标签时字体可能跳变。

* profile 渐变配色只提供内置预设；手写自定义色在面板显示「自定义」，循环改值时回到「继承」起点。

* 设置面板新增滚动，不增加翻页快捷键；`↑↓` 选中即自动滚动。

* 默认配置只加注释示例，不改任何默认值。

