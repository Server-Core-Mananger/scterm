# 任务：GUI 渲染后端（阶段 6）

> 阶段 A 可独立合入并验证；B/C 依赖 A；D 只留接口。
> 每项完成后先跑局部测试，再跑全量回归。

## 阶段 A：抽象（行为零变化）

1. [x] `src/render/frame.rs`：新增 `Frame`（cells/cols/rows/cursor/cursor_shape/full/title/image）与 `FrameStyle`、`ImageLayer`。
   - 验证：`cargo test render::frame` 2 项通过。

2. [x] `src/ui/app.rs`：新增 `compose()`（搬现有 `paint` 主体）；`paint()` = `compose()` + `Renderer::paint`，签名与输出字节不变；去掉 `renderer` 字段，改用 `needs_full`；`take_title` → `window_title`（去重下放后端）。
   - 验证：全量单测 248 项通过（245 基线 + 3 新增）；`paint` 旧签名保留，标 `#[allow(dead_code)]` 仅供单测。

3. [x] `src/render/backend.rs`：`trait Backend { fn size; fn present }` + `ConsoleBackend`（包装 `Renderer` + `StdOut` + `SetConsoleTitleW`；`Frame.full` → `renderer.invalidate()`）。
   - 验证：`cargo build` 无警告；标题只在变化时设置。

4. [x] `src/ipc/client.rs`：`paint()`/`paint_throttled()` 改走 `backend.present(&frame)`；后端 `Arc<Mutex<ConsoleBackend>>`，先 App 后后端且不嵌套加锁；尺寸统一走 `Backend::size()`（删除 `RawConsole::size`）。
   - 验证：`cargo build --release` 无警告；单测无回归。

5. [x] `docs/architecture.md`：新增「22. 阶段 6 抽象层（渲染后端）」。
   - 验证：文档与代码命名一致（`Frame`/`FrameStyle`/`ImageLayer`/`Backend`/`ConsoleBackend`/`compose`）。

## 阶段 B：GUI 窗口与 GDI 渲染

6. [x] `src/platform/win32.rs`：补声明与常量——窗口类/创建/消息（`RegisterClassExW`、`CreateWindowExW`、`DefWindowProcW`、`PeekMessageW`、`TranslateMessage`、`DispatchMessageW`、`PostMessageW`、`DestroyWindow`、`GetModuleHandleW`、`LoadCursorW`、`SetProcessDPIAware`）、绘制（`GetDC`、`CreateCompatibleDC`、`CreateDIBSection`、`SelectObject`、`DeleteObject`、`BitBlt`、`FillRect`、`CreateSolidBrush`、`SetTextColor`、`SetBkMode`、`ExtTextOutW`、`GetTextExtentPoint32W`、`GetTextMetricsW`、`CreateFontW`）、几何（`GetClientRect`、`ClientToScreen`、`AdjustWindowRectEx`、`InvalidateRect`）、`WM_*`/`WM_APP` 常量、`MSG`/`RECT`/`LOGFONTW`/`TEXTMETRICW`/`BITMAPINFO` 结构。
   - 验证：`cargo build` / `cargo build --release` 均无警告；结构体布局按 Windows SDK 对齐（`WNDCLASSEXW.lpfnWndProc` 用 `Option<unsafe extern "system" fn(...)>`，`TEXTMETRICW` 为 11×LONG + 4×WCHAR + 5×BYTE）。

7. [x] `src/gui/window.rs`：窗口类注册、创建、消息循环骨架、`WM_CLOSE` → `App.quit`、`WM_SIZE` → `on_resize`、`WM_SETFOCUS/KILLFOCUS` 焦点状态。
   - 验证：`scterm --gui` 开窗（`MainWindowHandle` 非 0，标题 `scterm — …`）；`SetWindowPos` 缩放、`SW_MINIMIZE`/`SW_RESTORE` 后进程存活；向窗口 `PostMessage(WM_CLOSE)` 后客户端以退出码 0 退出并保存会话。

8. [x] `src/gui/gdi.rs` + `src/gui/text.rs`：DIB 后备缓冲、单元格度量（`CreateFontW`/`GetTextMetricsW`/`GetTextExtentPoint32W`）、按单元格绘制（底色 Run 合并、`ExtTextOutW` 文字、属性映射、宽字符、组合符、光标）、`WM_PAINT` 单次 `BitBlt`。
   - 验证：GUI 启动后截屏采样 8118 点得到 1595 种颜色、863 个高亮（文字）像素；`WM_PAINT` 仅 `BitBlt`，`WM_ERASEBKGND` 返回 1 防闪烁。

9. [x] `src/gui/input.rs`：`WM_KEY*`/`WM_CHAR`/`WM_*MOUSE*` → 现有 `KeyEvent`/`MouseEvent`；复用 `encode_key`；滚轮 `delta/120`。
   - 验证：`cargo build` 通过；`WM_CHAR` 不处理（字符只从 `WM_KEYDOWN` 的 `ToUnicodeEx` 取一次）；鼠标 lParam 按有符号 16 位解析、滚轮 `delta/120`。逐键人工对照见第 14 项限制。

10. [x] `src/gui/mod.rs` + `src/ipc/client.rs`：拆 `prepare()` / `run_console()` / `run_gui()`；reader 线程 `PostMessageW(WM_APP_FRAME)`；16ms 节流；`FreeConsole()` 在首帧成功后调用。
    - 验证：GUI 模式无 stdout 写入（`console_shutdown` 仅 conhost 路径调用）；启动日志记录「GUI 窗口已创建，控制台已释放」；reader 线程不接触 GDI。

11. [x] `src/config/mod.rs`：`[gui] enabled = "auto" | "on" | "off"`、`font_face`、`font_size` 解析与默认值；`DEFAULT_CONFIG` 注释段。
    - 验证：新增 `parses_gui_config` 单测（on/off/auto、字体、越界字号告警）；`scterm reload` 输出 `GUI：enabled=Auto，字体=…，字号=…`。

12. [x] 后端选择与降级：`--gui`/`--console`/`auto` 判定；GUI 初始化失败回退 conhost 并提示。
    - 验证：`--gui` 强制 GUI；`--console` 强制 conhost；`auto` 用 `GetConsoleWindow()` + `GetFileType(stdout)==FILE_TYPE_CHAR` 判定；窗口创建失败时 `run_console(session, 提示)` 且状态栏文案为「GUI 不可用，已回退控制台模式」。stdout 重定向路径未在真实 SSH 环境验证。

13. [x] `src/platform/quake.rs`：`start(hwnd)`/`toggle(hwnd)` 参数化；两种后端分别传自己的窗口句柄。
    - 验证：console 路径传 `quake::host_window()`（`GetConsoleWindow`），GUI 路径传 `Window::hwnd()`；编译与单测通过。两种后端的热键显隐未逐项人工验证。

14. [x] 阶段 B 回归：全量单测 + release 构建 + 手工冒烟（标签、窗格、选择复制、回看搜索、设置面板、reload、会话恢复）。
    - 验证：`cargo test --quiet -- --test-threads=1 --skip e2e::` 250 项通过；`cargo build` / `cargo build --release` 无警告；`--gui` 启动、渲染、标题同步、`WM_CLOSE` 正常退出已验证；标签/窗格/选择/搜索/设置/热键等交互项受非交互会话限制，未逐项人工验证。

## 阶段 C：图片

15. [x] `src/image/mod.rs`：面积平均缩放、半块字符生成（`▀` + 前景/背景色）、256 色量化（复用 `render::quantize`）、ASCII 亮度降级。
    - 验证：`image::tests` 4 项通过（缩放均值、半块上下配对、行数换算、ANSI 输出）。

16. [x] `src/main.rs`：新增 `img` 子命令（`--width`/`--height`/`--256`/`--ascii`）与 CLI 测试。
    - 验证：`scterm img <bmp> --width 20 --ascii` 输出 20 列字符画；`--256` 输出带 ESC 的 256 色；缺文件给中文错误并退出码 1；`parses_img_command` 覆盖合法/非法组合。

17. [x] BMP 兜底解码（GDI+ 不可用时）：24/32 位未压缩 BMP。
    - 验证：单测 `decodes_24bit_bmp` 覆盖自下而上行序、BGR→RGB 与 stride 对齐；实测阶段发现 `GetProcAddress` 误用 UTF-16（GDI+ 一直不可用），修复前 CLI 的 BMP 输出正是走这条兜底路径，修复后同一命令改走 GDI+，两条路都验证过。

18. [x] `Frame.image` + `App` 图片状态与 `viewImage` action（`Ctrl+Shift+I`）、路径输入、`Esc` 关闭。
    - 验证：`opens_image_and_esc_closes_it`（临时 BMP → `compose()` 带图片层 → Esc 关闭）；GUI 下的等比居中待手工确认。

19. [x] GUI 图片层绘制：真实像素 blit、滚轮缩放、中键拖动平移；conhost 后端降级为半块字符。
    - 验证：`Dib::blit_rgba` 像素级 alpha 混合 + 越界裁剪；`ConsoleBackend::draw_image` 半块字符缓存；GUI 缩放/平移与两种后端的观感待手工确认。

23. [x] 背景图优化（A–E）：GUI 真像素背景、`background_fit`（cover/contain/stretch/tile）、`background_dim` 压暗、设置面板两行 + 尺寸显示 + 空格输入路径 + `Ctrl+V` 粘贴、透明度/压暗不再触发重采样。
    - 修正：曾把「背景图片」行的 `Enter` 改成打开路径输入，导致该行无法用 `Enter` 保存设置；已恢复 `Enter` = 保存并关闭，路径编辑用空格或点右侧。
    - 验证：`sample_cells` 单测（面积平均 / contain 留边 / tile 重复）、`background_dim_darkens_image_before_blending`、配置解析单测；Release GUI 实测：无图 218 色 → cover 3059 色、contain 2383、tile 3664，dim 60 时亮度与色数下降。

## 阶段 D：输入法与后续路线

20. [x] IME（`WM_IME_STARTCOMPOSITION/COMPOSITION/ENDCOMPOSITION` + `ImmGetContext` / `ImmGetCompositionStringW` / `ImmSetCompositionWindow`）。
    - 验证：编译无警告；上屏走 `KeyEvent::simple(0, Some(ch), ..)` → `App::on_key` 的既有编码路径；候选窗按 `last_cursor × 单元格尺寸` 定位。真实中文输入需交互环境手工验收。

21. [x] Sixel/Kitty 图形协议接入点（`Frame.image` 复用）设计草案。
    - 验证：写入 `docs/architecture.md` 第 25 节；实现未开始（需 DCS/APC 解析与图像块锚定）。

22. [x] DirectWrite/Direct2D 渲染后端替换点（保持 `Backend` 不变）设计草案。
    - 验证：写入 `docs/architecture.md` 第 25 节；`TextRenderer` / `Dib` 为替换点，`Frame` 与 `App` 不动。

## 约束

- 不新增第三方依赖；不执行 `git commit`（用户明确要求时除外）。
- 中文界面与注释；`emulation`、`proto`、`shell` 不改；`action` 仅新增 `viewImage` 一个动作。
- 阶段 A 必须与改前界面逐字节一致，`App::paint` 旧签名保留。
