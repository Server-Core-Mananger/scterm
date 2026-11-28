# 规格：GUI 渲染后端（阶段 6）

> 目标：把「输出 VT 字节流交给 conhost」这条渲染链路，扩成「可替换的渲染后端」，
> 并新增一个自绘窗口的 GUI 后端，为后续向 Windows Terminal 靠拢（真图、字体、滚动、协议图）打地基。
> **conhost 后端长期保留**，SSH / 无桌面 / 重定向场景行为不变。

## 背景（已核实）

* 客户端每帧都把整屏合成到一个 `Vec<Cell>` 画布（标签栏 → 窗格 → 状态栏 → 覆盖层 → 背景渐变/图片），再交给 `Renderer::paint` 输出差异 VT（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L2940-L2981)）。
* `Renderer` 内部持有上一帧的 `prev: Vec<Cell>`，只输出变化单元格 + SGR/光标序列（[render/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/render/mod.rs#L132-L236)）。
* 输出去向只有一个：`StdOut::stdout().write(&bytes)`；标题另走 `SetConsoleTitleW`（[client.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ipc/client.rs#L392-L407)）。
* 输入来自控制台记录：`ReadConsoleInputW` 解码成 `Record::{Key, Resize, Mouse}`（[console.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/platform/console.rs#L221-L232)、[input/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/input/mod.rs#L41-L112)）。
* `KeyEvent` 已经是与宿主无关的结构（`vk/scan/ch/down/修饰键`），`encode_key` 负责把按键翻译成 VT 输入序列（[input/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/input/mod.rs#L142-L198)、[input/mod.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/input/mod.rs#L258)）。
* 屏幕状态是纯数据：`Cell { ch, attrs, link, combining }`、`Color::{Default, Indexed, Rgb}`、宽字符右半格用 `ATTR_WIDE_TAIL` 标记（[screen.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/emulation/screen.rs#L16-L50)）。
* 已有零依赖的图片解码：GDI+ 动态加载，`available()` / `load(path) -> Option<Image>`（RGBA8）（[gdiplus.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/platform/gdiplus.rs#L109-L190)）；当前只用于背景图，按单元格采样后混进画布（[app.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/ui/app.rs#L2956-L2974)）。
* `win32.rs` 目前只有 Quake 用到的少数 user32 声明（`RegisterHotKey`/`GetMessageW`/`ShowWindow`/`SetWindowPos` 等），**没有**窗口类注册、`GetDC`、DIB、字体、绘制相关声明（[win32.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/platform/win32.rs#L414-L436)）。
* Quake 直接操作 `GetConsoleWindow()`，即 conhost 的窗口（[quake.rs](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Terminal/src/platform/quake.rs#L180)）。
* 架构文档已把「GPU 渲染、亚像素字体、背景图/透明」划到 GUI 客户端（阶段 6）路径（[architecture.md](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/docs/architecture.md#L12)）。
* 依赖仍为 0 个，release 使用静态 CRT、`strip`、单文件 exe（[Cargo.toml](file:///f:/Windows%20Server%20core%20GUI%20tool/TUI_TOOL/Cargo.toml#L1-L14)）。

## 目标

1. **阶段 A**：抽出 `Frame` + `Backend` 抽象，conhost 后端行为、输出字节、测试结果完全不变。
2. **阶段 B**：新增 GUI 后端——自建窗口 + GDI 软件渲染，支持多标签/多窗格/选择/回看/鼠标/滚轮/标签栏/状态栏/设置面板等现有全部交互。
3. **阶段 B**：后端自动选择与降级：无桌面/输出被重定向时自动回到 conhost 后端；`--gui` / `--console` 可强制。
4. **阶段 C**：图片能力——`scterm img <路径>` 在任意终端用半块字符看图；GUI 模式下同一张图以真实像素绘制（缩放/平移）。
5. 全程零第三方依赖、手写 FFI、单文件 exe 不变；emulation / action / 协议层**零改动**。

## 非目标

* 不在本规格实现 Sixel / Kitty / iTerm 图形协议（子进程输出的内联图片，属阶段 D）。
* 不做 GPU（Direct2D/Direct3D）渲染、亚克力/Mica、圆角、真透明、连字、彩色 emoji。
* 不做 IME 候选窗与组合串（阶段 B 先保证 ASCII 与粘贴；中文输入列为已知限制，阶段 D 用 `WM_IME_*` 补）。
* 不改 IPC 协议、不改后台服务进程模型、不改自研 shell。
* 不做「把已有 conhost 标签页迁移到 GUI 窗口」这类跨后端热切换。

## 关键决策（已定，无需再确认）

| # | 决策 | 理由 |
|---|---|---|
| 1 | 双后端长期共存，conhost 后端是默认回退 | SSH / WinRM / 无桌面场景只能走字符流 |
| 2 | GUI 先用 GDI 软件渲染，不用 Direct2D | Server Core 精简环境最稳；120×30 单元格全帧填充成本可接受 |
| 3 | GUI 模式在窗口创建成功后才 `FreeConsole()` | 创建失败要能退回 conhost 并保留错误输出 |
| 4 | Quake 改为操作「宿主窗口句柄」 | GUI 模式下窗口是自己的 HWND，conhost 模式仍传 `GetConsoleWindow()` |
| 5 | 图片统一抽象为 `Frame.image` | GUI 画真实像素，conhost 自动降级为半块字符，功能语义一致 |
| 6 | 新增 `[gui] enabled = "auto" \| "on" \| "off"` | 不改变现有用户默认行为（`auto` 在无桌面时等同关闭） |
| 7 | 渲染线程职责不变：reader 线程更新状态，主线程绘制 | GUI 的 DC 只在创建窗口的线程使用 |

## 详细设计

### F1 Frame 与 Backend 抽象（阶段 A）

新增 `src/render/frame.rs`：

```rust
pub struct Frame {
    pub cells: Vec<Cell>,
    pub cols: usize,
    pub rows: usize,
    pub cursor: Option<(usize, usize)>,
    pub cursor_shape: u8,
    /// 主题/字体/尺寸变化后要求整屏重绘（对应 `Renderer::invalidate`）。
    pub full: bool,
    /// 标题栏文本（避免每帧都 SetWindowTextW / SetConsoleTitleW）。
    pub title: Option<String>,
    /// 图片层（阶段 C 启用；`None` 时纯字符）。
    pub image: Option<ImageLayer>,
}
```

1. `App::compose(&mut self) -> Frame`：把现有 `paint` 的主体（`tick` → 建画布 → 四个 draw → 背景混合 → 光标/形状）原样搬过来，去掉最后的 `renderer.paint`。
2. `App::paint(&mut self) -> Vec<u8>` 保留为 `compose` + `Renderer::paint(frame...)`，**签名与字节输出不变**，现有 245 项单测与 e2e 不回归。
3. `App` 去掉 `renderer` 字段，改为 `needs_full: bool`；`reload()` 等原来调 `renderer.invalidate()` 的地方改为置位，`compose` 时写进 `Frame.full` 并清零。
4. 新增 `src/render/backend.rs`：

```rust
pub trait Backend {
    /// 后端自身认为的终端尺寸（conhost：可见窗口；GUI：客户区换算的列行）。
    fn size(&self) -> (usize, usize);
    fn present(&mut self, frame: &Frame) -> Result<(), String>;
}
```

5. `ConsoleBackend { renderer: Renderer, out: StdOut }`：`present` = `renderer.paint(...)` + `StdOut::write` + 标题 `SetConsoleTitleW`；`Frame.full` 为真时先 `renderer.invalidate()`。
6. 客户端 `paint()` / `paint_throttled()` 改为 `backend.present(&frame)`；主循环结构、退出保存会话流程不变。

**验收标准**：阶段 A 合入后 `cargo test` 全绿、肉眼界面与改前逐字节一致（可用 `SCTERM_DEBUG_DUMP=1` 抓一帧 VT 比对）。

### F2 GUI 窗口与 GDI 文本渲染（阶段 B）

新增 `src/gui/`：`mod.rs`、`window.rs`、`gdi.rs`、`text.rs`、`input.rs`。

1. **窗口**：`RegisterClassExW` + `CreateWindowExW`（`WS_OVERLAPPEDWINDOW`），标题 `scterm`；`GetModuleHandleW` 取实例句柄；图标先用系统默认；`LoadCursorW(IDC_ARROW)`。
2. **DPI**：启动时 `SetProcessDPIAware()`，避免系统拉伸导致模糊。
3. **后备缓冲**：`CreateDIBSection`（32bpp BGRA），尺寸 = 客户区像素；所有绘制写内存位图，`WM_PAINT` 只做一次 `BitBlt` 到窗口 DC。
4. **单元格度量**：
   * 字体来自 `[gui] font_face/font_size` → 回退 `[render] font_face/font_size` → 回退 `Consolas` 12px。
   * `CreateFontW` + `GetTextMetricsW` 得 `tmHeight`；单元格宽用 `GetTextExtentPoint32W("M")` 的步进，CJK 用 2 倍宽（与 emulation 的宽字符模型一致）。
   * `cols = client_w / cell_w`、`rows = client_h / cell_h`，尺寸变化时 `App::on_resize`。
5. **绘制顺序**（每帧）：
   * 底色：纯色或 `Gradient::at` 逐行/逐列填色（复用现有 `Gradient`，不重复实现插值）。
   * 单元格背景：同色水平 run 合并后 `FillRect`，减少 GDI 调用。
   * 文字：同一属性 run 内切一次 `SetTextColor`，用 `ExtTextOutW` 一次性输出（组合符作为附加串拼在基字符后）。
   * 属性映射：粗体/斜体走 `CreateFontW` 变体；下划线/删除线用 `FillRect` 画线（位置可控）；反显交换 fg/bg；暗淡把 fg 与 bg 混合；隐藏输出空格；`ATTR_WIDE_TAIL` 跳过。
   * 光标：块/下划线/竖线，按 `cursor_shape` 画反色矩形；失焦时不画（对应 `?1004`）。
   * 选中高亮与滚动条已在 cell 属性里，无需额外处理。
6. **绘制时机**：reader 线程更新 `App` 后 `PostMessageW(hwnd, WM_APP_FRAME, 0, 0)`；主线程收到后 `compose` + `present`，仍用 16ms 节流。`WM_SIZE` 重算列行并触发一次全量重绘。
7. **字体/主题热更新**：`scterm reload` 后 `Frame.full` 为真 → 重建字体与后备缓冲。

**已知限制（阶段 B 接受）**：IME 组合串、彩色 emoji、连字、亚像素定位暂不支持；不可用的字体自动回退并在状态栏提示。

### F3 输入与消息循环（阶段 B）

1. GUI 主线程跑 `GetMessageW` 循环（替换 `WaitForMultipleObjects`），消息映射：
   * `WM_KEYDOWN/UP` + `WM_CHAR` → 组 `KeyEvent`（`vk`、`scan`、`ch`、`down`、修饰键用 `GetKeyState` 读取）→ `App::on_key`，产生的字节仍走现有 `tx` 送给后台服务。
   * `WM_MOUSEMOVE` / `WM_LBUTTONDOWN|UP` / `WM_RBUTTONDOWN|UP` / `WM_MBUTTONDOWN|UP` / `WM_LBUTTONDBLCLK` / `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` → 组 `MouseEvent`（像素坐标 ÷ 单元格尺寸，滚轮 `delta/120`）→ `App::on_mouse`。
   * `WM_SIZE` → `App::on_resize`；`WM_SETFOCUS/KILLFOCUS` → 焦点状态（`?1004`）。
   * `WM_CLOSE` → 置 `App.quit`，走原有退出保存会话流程。
   * `WM_SETCURSOR` → 文本光标（I 型）或默认箭头。
2. 组合键/功能键的 VT 编码完全复用 `encode_key` / `encode_win32_key`，不重写按键映射表。
3. 剪贴板、选择、回看、标签栏点击等全部走现有 `App` 逻辑，不改。
4. 控制台后端仍保留 `ReadConsoleInputW` 路径；两条路径共用 `App::on_key/on_mouse/on_resize`。

### F4 后端选择、降级与 Quake（阶段 B）

1. 配置新增：

```toml
[gui]
enabled = "auto"        # auto | on | off
# font_face = "Cascadia Mono"   # 可选：覆盖 render.font_face
# font_size = 16                # 可选：覆盖 render.font_size
```

2. 选择规则：
   * `--gui` → 强制 GUI；`--console` → 强制 conhost；两者互斥，同时出现报中文错误。
   * `auto`：`GetConsoleWindow()` 非空且 `GetFileType(stdout) == FILE_TYPE_CHAR` → GUI；否则 conhost（SSH/重定向/无控制台）。
   * GUI 初始化任一步失败（无 user32/gdi32、窗口创建失败、DIB 失败）→ `logging::warn` + 退回 conhost，并在状态栏提示「GUI 不可用，已回退控制台模式」。
3. `FreeConsole()` 时机：窗口与后备缓冲创建成功、首帧绘制完成后调用；之前创建的 GUI 窗口不受影响。调用后所有 stdout 写入改走日志，避免 `WriteFile` 到无效句柄。
4. Quake 改造：`quake::start` 增加窗口句柄参数；`toggle` 操作传入的 HWND。GUI 模式传自己的窗口句柄，conhost 模式仍传 `GetConsoleWindow()`；`--quake` 的隐藏/呼出逻辑与现在一致。
5. `client.rs` 拆成三段：`prepare()`（配置/会话/布局/连接服务/App 构建/reader-writer 线程）、`run_console(session)`、`run_gui(session)`；`main.rs` 只负责 CLI 解析与分派。

### F5 图片能力（阶段 C）

1. **统一抽象**：`Frame.image: Option<ImageLayer>`，`ImageLayer { pixels: Arc<gdiplus::Image>, x, y, scale, mode }`；`App` 持有当前打开的图片，不参与 cell 网格。
2. **`scterm img <路径>`**（任意终端可用）：
   * 复用 `gdiplus::load`；按目标宽度做面积平均缩放（`--width` 默认终端宽度、`--height` 可选）。
   * 每单元格输出一个 `▀`：上半像素 → 前景色，下半像素 → 背景色；真彩色用 `38;2/48;2`，`--256` 时量化到 256 色（复用 `render::quantize`），`--ascii` 时用亮度字符降级。
   * GDI+ 不可用时若文件是 BMP，走内置 24/32 位 BMP 解码兜底；其余格式给中文错误。
3. **GUI 内看图**：
   * action `view-image`（默认 `Ctrl+Shift+I`）打开路径输入（复用命令面板/设置页已有的输入框组件）→ 解码后 `Frame.image` 生效。
   * GUI 后端在单元格绘制之后按真实像素 blit（等比居中），滚轮缩放、按住空格/中键拖拽平移，`Esc` 关闭。
   * 图片开启时 panes 内容照常绘制，图片作为覆盖层压在最上层，关闭后恢复。
4. **conhost 降级**：`ConsoleBackend` 遇到 `Frame.image` 时用 F5.2 的半块渲染把图片写进画布（分辨率按字符格），保证同一功能在两个后端都能用。

### F6 阶段 D 路线（本规格只留接口，不实现）

* `WM_IME_*` / `ImmGetContext` 补中文输入与候选窗。
* Sixel / Kitty 图形协议解析（子进程输出），GUI 后端直接绘像素，conhost 后端降级或忽略。
* DirectWrite 文本排版（连字、亚像素）与 Direct2D/D3D 合成。
* 平滑滚动、标签栏拖出成窗口、多窗口。

## 影响文件

* 新增：`src/render/frame.rs`、`src/render/backend.rs`、`src/gui/{mod,window,gdi,text,input}.rs`、`src/image/mod.rs`（阶段 C）
* 修改：`src/ui/app.rs`（`compose`、去 `renderer` 字段、图片状态）、`src/ipc/client.rs`（`prepare`/`run_console`/`run_gui`）、`src/main.rs`（`--gui`/`--console`/`img` 子命令）、`src/config/mod.rs`（`[gui]`、图片相关默认值）、`src/platform/win32.rs`（窗口/GDI/字体/DIB/DPI/IME 声明）、`src/platform/quake.rs`（窗口句柄参数）、`src/platform/mod.rs`、`src/render/mod.rs`（`Frame` 接入）、`docs/architecture.md`（阶段 6 说明）
* 不改：`src/emulation/*`、`src/proto/*`、`src/ipc/{pipe,server}.rs`、`src/shell/*`；`src/action/*` 仅新增 `viewImage` 一个动作

## 验收

1. **阶段 A**：`cargo test --quiet -- --test-threads=1 --skip e2e::` 全绿；`cargo build --release` 无警告；界面与改前一致（同一场景抓帧比对）。
2. **阶段 B**：`scterm --gui` 打开窗口；标签页增删/切换、窗格分屏与拖拽调比例、选择复制、回看搜索、设置面板、`reload` 全部可用；窗口缩放后列行与后台 PTY 同步。
3. **阶段 B**：GUI 输入（字符、方向键、Ctrl/Alt 组合、F1–F12、Tab、退格、粘贴）在 `cmd`/`powershell`/`vim` 中行为与控制台模式一致。
4. **阶段 B**：SSH / `scterm > out.txt` / `--console` 三种场景自动走 conhost，不弹窗、不报错。
5. **阶段 B**：Quake 在两种后端都能隐藏/呼出并置顶。
6. **阶段 C**：`scterm img logo.png` 在控制台里能看到半块字符图；`--256` 在 256 色终端正常；`--gui` 下 `Ctrl+Shift+I` 打开同一张图可缩放平移。
7. **全程**：未新增第三方依赖；单文件 exe 体积无明显增长；release 无警告。

## 风险与回滚

| 风险 | 影响 | 对策 |
|---|---|---|
| Server Core 无 DWM，GDI 窗口行为差异 | 窗口可能无阴影/动画 | 只依赖基础 GDI，已在 conhost 窗口上验证同类渲染可用 |
| 精简镜像缺 gdi32/user32 能力 | GUI 无法创建 | 全链路失败即回退 conhost + 状态栏提示 |
| `FreeConsole()` 后日志丢失 | 排障困难 | 日志本来写文件；GUI 模式禁止再写 stdout |
| 字体缺失或非等宽 | 列宽错位 | 回退 Consolas → 系统默认等宽；宽度以实测步进为准 |
| GDI 全帧重绘 CPU 偏高 | 大窗口卡顿 | 16ms 节流 + 同色 run 合并；后续阶段 D 换 GPU |
| 改动 `App::paint` 波及既有测试 | 回归 | 保留 `paint()` 旧签名，新增 `compose()`；阶段 A 单独验证 |
