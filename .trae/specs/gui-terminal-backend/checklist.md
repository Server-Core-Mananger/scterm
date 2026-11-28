# 检查单：GUI 渲染后端（阶段 6）

## 阶段 A：抽象

- [x] `Frame` 携带 cells/cols/rows/cursor/cursor_shape/full/title/style/image，字段与 `Renderer::paint` 参数一一对应。
- [x] `App::compose()` 与 `App::paint()` 并存，旧签名与 VT 输出字节不变。
- [x] `App` 不再持有 `Renderer`；`reload` / `sync_layout` / 配置重载等整屏重绘路径通过 `Frame.full` 传递。
- [x] `ConsoleBackend` 行为等价于改前的 `paint()`：调用顺序（`set_scheme` → `set_truecolor` → `paint`）与参数完全一致，标题改为变化时设置。
- [x] 全量单测（248 项：245 基线 + 3 新增）通过，release 无警告。
- [ ] 同一场景抓帧与改前逐字节一致（需手工：保留旧版本 exe 对比）。

## 阶段 B：GUI 渲染

- [x] `scterm --gui` 打开自绘窗口，标题、缩放、最小化、关闭正常。
- [ ] 标签页新建/切换/关闭、`+`/`×` 命中区域、右键/中键行为与 conhost 模式一致。
- [ ] 窗格分屏、拖拽分隔线调比例、焦点切换、关闭窗格正确。
- [ ] 文字：ASCII、中文、宽字符（2 格）、组合符、粗体/斜体/下划线/删除线/反显/暗淡显示正确。
- [ ] 光标形状（块/下划线/竖线）与闪烁、失焦隐藏正确。
- [ ] 鼠标：点击切换焦点、拖选、双击选词、滚轮回看、应用鼠标追踪时转发 SGR 事件。
- [ ] 键盘：字符、方向键、Home/End/PageUp/PageDown、F1–F12、Tab、退格、Ctrl/Alt/Shift 组合、`Ctrl+Shift+C/V` 正常。
- [ ] 窗口缩放后 `cols/rows` 变化传到后台 PTY，程序布局不错乱。
- [ ] `scterm reload` 后配色/字体/渐变立即生效（`Frame.full` 生效）。
- [ ] 会话恢复在 GUI 模式可用（标签、布局、比例、焦点、活动标签）。
- [ ] 设置面板、搜索、命令面板在 GUI 模式可用。
- [ ] 状态栏提示/回看行数/目录显示正常。

## 阶段 B：后端选择与 Quake

- [ ] `[gui] enabled = "off"` 与 `--console` 走 conhost，行为与改前一致。
- [ ] stdout 重定向 / 无控制台场景自动 conhost，不尝试开窗。
- [ ] GUI 初始化失败（缺 gdi32/user32、窗口创建失败）自动回退 conhost 并提示。
- [x] `FreeConsole()` 在首帧成功后调用，之后无 stdout 写入。
- [ ] Quake 在 GUI 模式隐藏/呼出自己窗口并置顶；conhost 模式仍作用于控制台窗口。
- [ ] 热键被占用时只告警，不阻断启动。

## 阶段 C：图片

- [x] `scterm img <png/bmp>` 输出半块字符图，比例正确（实测 BMP 20 列，5 行对应 40×20）。
- [x] `--width` / `--height` 生效，非法尺寸给中文错误。
- [x] `--256` 输出 256 色转义；`--ascii` 输出纯字符（单测 + 实测）。
- [x] GDI+ 不可用时 BMP 兜底可显示，其他格式给中文错误（修复前 GDI+ 因 `GetProcAddress` 传错编码一直不可用，BMP 实测走的正是兜底路径；修复后 PNG 走 GDI+ 成功）。
- [ ] GUI 下 `Ctrl+Shift+I` 打开图片：等比居中、滚轮缩放、拖拽平移、`Esc` 关闭（单测覆盖打开/关闭，交互待手工）。
- [ ] 同一张图在两种后端都能查看；关闭图片后界面完全恢复（待手工）。

## 阶段 D：输入法

- [x] `WM_IME_*` 消息接入；`ImmGetCompositionStringW` 取上屏结果并复用 `App::on_key` 编码。
- [x] 候选窗跟随终端光标（`ImmSetCompositionWindow` + `CFS_POINT`）。
- [ ] 真实中文输入（微软拼音组字、候选选择、上屏）在 GUI 窗口内验证（需交互环境手工）。
- [ ] 覆盖层（搜索/命令面板/重命名）内的输入法：字符可进入输入框，但候选窗位置按终端光标，可能不准（待手工）。
- [x] Sixel/Kitty 与 DirectWrite/Direct2D 的接入点写入 `docs/architecture.md` 第 25 节（实现未开始）。

## 全局

- [x] 未新增第三方依赖，`Cargo.toml` 依赖段仍为空。
- [x] `cargo build --release` 无警告。
- [x] `emulation`、`proto`、`shell` 无改动；`action` 只在阶段 C 新增 `viewImage` 一个动作。
- [x] `docs/architecture.md` 补阶段 6 说明（第 22–24 节），与代码命名一致。
