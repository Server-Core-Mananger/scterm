//! 客户端：原始输入 + 重叠 I/O 管道 + 标签页/窗格 UI。
//!
//! 启动流程拆成三段：`prepare`（配置/会话/服务连接/App 与读写线程）、
//! `run_console`（conhost 后端主循环）、`run_gui`（自绘窗口后端主循环）。
//! 两种后端共用同一个 `App` 与 `Frame`。

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{Config, GuiMode};
use crate::gui::window::Window;
use crate::input::{decode_record, Record};
use crate::ipc::pipe::{self, PipeStream};
use crate::platform::console::{RawConsole, StdOut};
use crate::platform::{logging, quake, version, win32};
use crate::proto::{self, caps, msg, FrameType};
use crate::render::backend::{Backend, ConsoleBackend};
use crate::ui::layout::LayoutNode;
use crate::ui::App;

/// 客户端启动选项（来自 `main` 的命令行解析）。
#[derive(Debug, Default, Clone)]
pub struct Options {
    /// `--layout` 的布局名或表达式。
    pub layout: Option<String>,
    /// `--quake`：启动后隐藏窗口，等待全局热键呼出。
    pub quake: bool,
    /// `Some(true)` = `--gui`，`Some(false)` = `--console`，`None` = 按配置自动选择。
    pub gui: Option<bool>,
    /// `--attach <会话 ID>`：接入后台正在跑的会话（断线重连 / 标签拖出）。
    pub attach: Option<u64>,
    /// `--attach-panes 1,2`：接入时布局叶子对应的已有窗格 ID。
    pub attach_panes: Vec<u32>,
    /// `--profile <名称>`：首个标签页使用指定 profile。
    pub profile: Option<String>,
    /// `-d/--starting-directory`：首个窗格的启动目录。
    pub cwd: Option<String>,
    /// `--run`：首个窗格直接执行的完整命令行（脚本右键）。
    pub run: Option<String>,
    /// `--pos x,y`：GUI 窗口初始位置。
    pub pos: Option<(i32, i32)>,
    /// `--size 列,行`：GUI 窗口初始字符尺寸。
    pub size: Option<(i32, i32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendChoice {
    Gui,
    Console,
}

pub fn run(options: Options) -> Result<(), String> {
    let config = Config::load();
    for warning in &config.warnings {
        logging::warn(warning);
    }
    // 布局在进入原始模式和拉起服务之前校验，坏参数不留下任何副作用。
    let layout = match options.layout.as_deref() {
        Some(value) => Some(resolve_layout(&config, value)?),
        None => None,
    };
    let restored = if layout.is_none() && config.behavior.restore_session {
        crate::session::load()
    } else {
        None
    };

    let choice = choose_backend(&config, options.gui);
    let session = prepare(
        config,
        layout,
        restored,
        options.quake,
        choice == BackendChoice::Gui,
        options.attach,
        options.attach_panes,
        options.profile,
        options.cwd,
        options.run,
        options.pos,
        options.size,
    )?;
    match choice {
        BackendChoice::Console => run_console(session, None),
        BackendChoice::Gui => match run_gui(session) {
            Ok(()) => Ok(()),
            Err(GuiFailure::Init { message, session }) => {
                logging::warn(&format!("GUI 初始化失败，已回退控制台模式：{message}"));
                run_console(session, Some("GUI 不可用，已回退控制台模式".to_string()))
            }
            Err(GuiFailure::Fatal(message)) => Err(message),
        },
    }
}

/// 后端选择：命令行优先，其次 `[gui] enabled`。
///
/// `auto` 只在「有可见控制台窗口且标准输出是字符设备」时用 GUI，
/// SSH / `scterm > out.txt` / 无桌面等场景保持 conhost。
fn choose_backend(config: &Config, forced: Option<bool>) -> BackendChoice {
    match forced {
        Some(true) => return BackendChoice::Gui,
        Some(false) => return BackendChoice::Console,
        None => {}
    }
    match config.gui.enabled {
        GuiMode::On => BackendChoice::Gui,
        GuiMode::Off => BackendChoice::Console,
        GuiMode::Auto => {
            let hwnd = unsafe { win32::GetConsoleWindow() };
            let stdout = unsafe { win32::GetStdHandle(win32::STD_OUTPUT_HANDLE) };
            let kind = unsafe { win32::GetFileType(stdout) };
            if !hwnd.is_null() && kind == win32::FILE_TYPE_CHAR {
                BackendChoice::Gui
            } else {
                BackendChoice::Console
            }
        }
    }
}

/// 呈现在即：reader 线程已投递一帧重绘请求，窗口线程处理前不再重复投递。
///
/// 输出洪峰时如果每帧都 `PostMessage`，消息队列会被重绘请求塞满，
/// 键盘/鼠标消息排在后面，窗口看起来就是「卡死」。
static FRAME_PENDING: AtomicBool = AtomicBool::new(false);

/// 窗口线程处理完一次重绘请求后调用，允许下一次投递。
pub fn frame_handled() {
    FRAME_PENDING.store(false, Ordering::Release);
}

/// 界面线程心跳：每次窗口定时器自增。看门狗发现长时间不跳说明主线程被卡住。
static UI_HEARTBEAT: AtomicU64 = AtomicU64::new(0);
static UI_WATCHDOG: AtomicBool = AtomicBool::new(false);

pub fn ui_heartbeat() {
    UI_HEARTBEAT.fetch_add(1, Ordering::Relaxed);
}

/// 启动界面看门狗：主线程 2 秒没有处理消息就写一条日志（只报一次）。
///
/// 这样「窗口无响应」再次发生时，日志里能留下时间点，配合单帧耗时日志定位。
fn start_ui_watchdog() {
    if UI_WATCHDOG.swap(true, Ordering::AcqRel) {
        return;
    }
    thread::spawn(|| {
        let mut last = UI_HEARTBEAT.load(Ordering::Relaxed);
        let mut reported = false;
        loop {
            thread::sleep(Duration::from_secs(2));
            let now = UI_HEARTBEAT.load(Ordering::Relaxed);
            if now == last {
                if !reported {
                    logging::warn("界面线程已 2 秒未处理消息（窗口可能无响应）");
                    reported = true;
                }
            } else {
                last = now;
                reported = false;
            }
        }
    });
}

/// reader 线程绝不碰 GDI；GUI 模式下只把窗口句柄原子地存起来并发消息。
struct Presenter {
    backend: Arc<Mutex<ConsoleBackend>>,
    gui: AtomicBool,
    hwnd: AtomicIsize,
}

impl Presenter {
    fn new(backend: Arc<Mutex<ConsoleBackend>>) -> Presenter {
        Presenter {
            backend,
            gui: AtomicBool::new(false),
            hwnd: AtomicIsize::new(0),
        }
    }

    fn use_console(&self) {
        self.gui.store(false, Ordering::Relaxed);
    }

    fn enable_gui(&self, hwnd: isize) {
        self.gui.store(true, Ordering::Relaxed);
        self.hwnd.store(hwnd, Ordering::Relaxed);
    }

    fn request(&self, app: &Arc<Mutex<App>>, last: &mut Option<Instant>) -> Result<(), String> {
        if self.gui.load(Ordering::Relaxed) {
            self.post();
            return Ok(());
        }
        paint_throttled(app, &self.backend, last)
    }

    fn request_now(&self, app: &Arc<Mutex<App>>) -> Result<(), String> {
        if self.gui.load(Ordering::Relaxed) {
            self.post();
            return Ok(());
        }
        paint(app, &self.backend)
    }

    fn post(&self) {
        let hwnd = self.hwnd.load(Ordering::Relaxed);
        if hwnd != 0 && !FRAME_PENDING.swap(true, Ordering::AcqRel) {
            unsafe {
                win32::PostMessageW(hwnd as win32::HANDLE, win32::WM_APP_FRAME, 0, 0);
            }
        }
    }
}

/// 启动阶段产出的共享状态；控制台与 GUI 主循环都从这里接手。
struct Session {
    app: Arc<Mutex<App>>,
    tx: mpsc::Sender<Vec<u8>>,
    writer: thread::JoinHandle<()>,
    exit_event: win32::HANDLE,
    stream: Arc<PipeStream>,
    console: Option<RawConsole>,
    presenter: Arc<Presenter>,
    quake_config: crate::config::QuakeConfig,
    quake_mode: bool,
}

impl Session {
    /// GUI 初始化失败时重新接管控制台（GUI 模式下 prepare 没有进入原始模式）。
    fn enter_console(&mut self) -> Result<(), String> {
        let console = RawConsole::enter()?;
        let (face, size) = {
            let app = lock(&self.app);
            (app.config.render.font_face.clone(), app.config.render.font_size)
        };
        if let Err(e) = crate::platform::console::apply_font(face.as_deref(), size) {
            logging::warn(&e);
        }
        crate::platform::console::fit_buffer_to_window();
        lock(&self.app).enable_profile_font();
        self.console = Some(console);
        Ok(())
    }

    /// 释放控制台（GUI 窗口已就绪时调用），之后不再写 stdout。
    fn release_console(&mut self) {
        if let Some(mut console) = self.console.take() {
            console.restore();
        }
    }
}

/// 配置、会话、后台服务连接、App 与写线程。
fn prepare(
    config: Config,
    layout: Option<LayoutNode>,
    restored: Option<crate::session::Session>,
    quake_mode: bool,
    gui: bool,
    attach: Option<u64>,
    attach_panes: Vec<u32>,
    profile: Option<String>,
    start_cwd: Option<String>,
    start_run: Option<String>,
    start_pos: Option<(i32, i32)>,
    start_size: Option<(i32, i32)>,
) -> Result<Session, String> {
    // GUI 模式不需要控制台输入；但保留控制台用于失败回退与环境探测。
    let console = if gui { None } else { Some(RawConsole::enter()?) };
    if console.is_some() {
        // 字体改动只影响当前控制台窗口，失败时沿用 conhost 的设置。
        if let Err(e) = crate::platform::console::apply_font(
            config.render.font_face.as_deref(),
            config.render.font_size,
        ) {
            logging::warn(&e);
        }
        // 全屏绘制要求缓冲区 == 窗口，否则 conhost 会滚动窗口、画面「堆到最下面」。
        crate::platform::console::fit_buffer_to_window();
    }

    let backend = Arc::new(Mutex::new(ConsoleBackend::new()));
    let (cols, rows) = {
        let presenter = lock_backend(&backend);
        presenter.size()
    };
    let (cols, rows) = (cols as u16, rows as u16);
    logging::info(&format!("客户端启动，终端尺寸 {cols}x{rows}"));

    let stream = ensure_server()?;

    // `--profile` 指到不存在的名字就回退默认，避免启动即失败。
    let first_profile = profile
        .filter(|name| config.profile(name).is_some())
        .unwrap_or_else(|| config.default_profile.clone());

    // ---- 握手 ----
    let hello = msg::Hello {
        proto_ver: proto::PROTO_VERSION as u16,
        build: version::build_number(),
        caps: client_caps(&config),
        cols,
        rows,
        profile: first_profile.clone(),
    };
    stream.write_frame(FrameType::Hello, &hello.encode())?;

    let mut session_id: u64;
    let screen_diff: bool;
    loop {
        match stream.read_frame_with(5000)? {
            None => return Err("后台服务在握手阶段关闭了连接".into()),
            Some(frame) => match frame.ty {
                FrameType::HelloAck => {
                    let ack = msg::HelloAck::decode(&frame.payload)?;
                    logging::info(&format!(
                        "握手完成：服务端 build {}，协商能力 {}，会话 {}",
                        ack.build,
                        caps::describe(ack.caps),
                        ack.session_id
                    ));
                    session_id = ack.session_id;
                    screen_diff = ack.caps & caps::SCREEN_DIFF != 0;
                    // 机器可读的一行，脚本/排错用（中文日志保留给人工看）。
                    logging::info(&format!("session-id={}", ack.session_id));
                    break;
                }
                FrameType::Error => {
                    let e = msg::ErrorMsg::decode(&frame.payload)?;
                    return Err(format!("后台服务拒绝连接：{}", e.message));
                }
                other => logging::warn(&format!("握手阶段忽略帧 {other:?}")),
            },
        }
    }

    // 接入已有会话：hello 之后立刻发 Attach，服务端随后重放断线期间的输出。
    if let Some(target) = attach {
        let request = msg::Attach {
            session_id: target,
            layout: String::new(),
            pane_ids: attach_panes.clone(),
        };
        stream.write_frame(FrameType::Attach, &request.encode())?;
        session_id = target;
        logging::info(&format!("请求接入会话 {target}，窗格 {:?}", attach_panes));
    }

    // ---- 应用与 IO ----
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let quake_config = config.quake.clone();
    let app = Arc::new(Mutex::new({
        let mut app = App::new_empty(config, cols as usize, rows as usize, tx.clone());
        app.starting_cwd = start_cwd;
        app.starting_run = start_run;
        app.start_pos = start_pos;
        app.start_size = start_size;
        if let Some(target) = attach {
            // 接入已有会话：按布局绑定已有窗格 ID，不新建进程。
            let node = layout
                .clone()
                .unwrap_or_else(|| LayoutNode::Pane(app.config.default_profile.clone()));
            if !app.attach_tab(&node, &attach_panes, target) {
                crate::platform::logging::warn("接入会话失败，改为新建标签页");
                app.session_id = target;
                app.new_tab();
            }
        } else if let Some(layout) = &layout {
            app.new_tab_with_layout(layout);
        } else if let Some(restored) = &restored {
            app.restore_session(restored);
        } else {
            // 普通启动：首个标签页使用 `--profile`（未指定则默认 profile）。
            app.new_tab_with_profile(&first_profile);
        }
        app.session_id = session_id;
        app.set_screen_diff(screen_diff);
        // 会话为空 / 文件损坏 / 全部标签页失效时回到单标签页。
        if app.tabs.is_empty() {
            app.new_tab();
        }
        // 启动模式（最大化/全屏/专注）与启动动作。
        app.apply_startup();
        // GUI 的字体由窗口后端管理，不再走 conhost 的 SetCurrentConsoleFontEx。
        if !gui {
            app.enable_profile_font();
        }
        app
    }));

    // conhost 的 Quake 作用于控制台窗口；GUI 在窗口创建后再注册。
    if !gui {
        let quake_enabled = quake_config.enabled || quake_mode;
        if quake_enabled {
            match quake::start(&quake_config.hotkey, quake_config.topmost, quake::host_window()) {
                Ok(()) => {
                    logging::info(&format!(
                        "Quake 热键已注册：{}（置顶={}）",
                        quake_config.hotkey, quake_config.topmost
                    ));
                    if quake_mode {
                        quake::hide_window(quake::host_window());
                    }
                }
                Err(e) => {
                    logging::warn(&e);
                    lock(&app).set_status(format!("Quake 热键不可用：{e}"));
                    // 注册失败时不隐藏启动，避免窗口找不回来。
                }
            }
        }
    }

    let writer_stream = stream.clone();
    let writer = thread::spawn(move || {
        while let Ok(buf) = rx.recv() {
            if let Err(e) = writer_stream.write_all(&buf) {
                logging::warn(&format!("向后台服务写入帧失败：{e}"));
                break;
            }
        }
    });

    let exit_event = unsafe { win32::CreateEventW(null_mut(), 1, 0, null_mut()) };
    if exit_event.is_null() {
        return Err(format!("创建退出事件失败（错误码 {}）", win32::last_error()));
    }

    Ok(Session {
        app,
        tx,
        writer,
        exit_event,
        stream,
        console,
        presenter: Arc::new(Presenter::new(backend)),
        quake_config,
        quake_mode,
    })
}

/// 启动 reader 线程：读后台输出 → 更新 App → 请求重绘。
fn spawn_reader(
    stream: Arc<PipeStream>,
    app: Arc<Mutex<App>>,
    tx: mpsc::Sender<Vec<u8>>,
    presenter: Arc<Presenter>,
    exit_event: usize,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut last_paint: Option<Instant> = None;
        loop {
            match stream.read_frame() {
                Ok(Some(frame)) => match frame.ty {
                    FrameType::Output => {
                        if let Ok(data) = msg::PaneData::decode(&frame.payload) {
                            let responses = {
                                let mut guard = lock(&app);
                                guard.on_pane_output(data.pane_id, &data.data)
                            };
                            if !responses.is_empty() {
                                let reply = msg::PaneData {
                                    pane_id: data.pane_id,
                                    data: responses,
                                };
                                if tx
                                    .send(proto::encode(FrameType::Input, &reply.encode()))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            if presenter.request(&app, &mut last_paint).is_err() {
                                break;
                            }
                        }
                    }
                    FrameType::ScreenDiff => {
                        if let Ok(diff) = msg::ScreenDiff::decode(&frame.payload) {
                            lock(&app).apply_screen_diff(diff);
                            if presenter.request(&app, &mut last_paint).is_err() {
                                break;
                            }
                        }
                    }
                    FrameType::PaneCreated => {
                        if let Ok(created) = msg::PaneCreated::decode(&frame.payload) {
                            lock(&app).on_pane_created(created.pane_id, created.pid);
                            let _ = presenter.request(&app, &mut last_paint);
                        }
                    }
                    FrameType::PaneExited => {
                        if let Ok(exited) = msg::PaneExited::decode(&frame.payload) {
                            lock(&app).on_pane_exited(exited.pane_id, exited.exit_code);
                            let _ = presenter.request_now(&app);
                        }
                    }
                    FrameType::SessionCreated => {
                        if let Ok(created) = msg::SessionCreated::decode(&frame.payload) {
                            lock(&app).on_session_created(created.session_id);
                            let _ = presenter.request_now(&app);
                        }
                    }
                    FrameType::Ping => {
                        if let Ok(token) = msg::Token::decode(&frame.payload) {
                            let _ = tx.send(proto::encode(FrameType::Pong, &token.encode()));
                        }
                    }
                    FrameType::Error => {
                        if let Ok(e) = msg::ErrorMsg::decode(&frame.payload) {
                            logging::error(&format!("服务端错误：{}", e.message));
                            lock(&app).set_status(format!("服务端错误：{}", e.message));
                            let _ = presenter.request_now(&app);
                        }
                    }
                    other => logging::debug(&format!("客户端忽略帧 {other:?}")),
                },
                Ok(None) => {
                    logging::info("后台服务关闭了连接");
                    // GUI 模式没有主输入循环去等 exit_event，统一用 quit 收尾。
                    lock(&app).quit = true;
                    unsafe {
                        win32::SetEvent(exit_event as win32::HANDLE);
                    }
                    break;
                }
                Err(e) => {
                    logging::warn(&format!("读取后台服务数据失败：{e}"));
                    lock(&app).quit = true;
                    unsafe {
                        win32::SetEvent(exit_event as win32::HANDLE);
                    }
                    break;
                }
            }
            // 输出洪峰时把 CPU 让给界面线程，避免抢锁导致输入卡顿。
            thread::yield_now();
        }
    })
}

fn run_console(mut session: Session, hint: Option<String>) -> Result<(), String> {
    if session.console.is_none() {
        session.enter_console()?;
    }
    session.presenter.use_console();
    if let Some(hint) = hint {
        lock(&session.app).set_status(hint);
    }

    let Session {
        app,
        tx,
        writer,
        exit_event,
        stream,
        console,
        presenter,
        ..
    } = session;
    let console = console.expect("控制台模式必须已进入原始模式");
    let backend = presenter.backend.clone();
    let reader = spawn_reader(
        stream.clone(),
        app.clone(),
        tx.clone(),
        presenter,
        exit_event as usize,
    );

    let _ = paint(&app, &backend);

    // ---- 主输入循环 ----
    let stdin_handle = console.stdin_handle() as usize;
    let normal_exit = loop {
        if lock(&app).quit {
            break true;
        }
        let handles = [stdin_handle as win32::HANDLE, exit_event];
        let r = unsafe { win32::WaitForMultipleObjects(2, handles.as_ptr(), 0, 250) };

        if r == win32::WAIT_OBJECT_0 + 1 {
            break true;
        }
        if r != win32::WAIT_OBJECT_0 && r != win32::WAIT_TIMEOUT {
            logging::warn(&format!("等待控制台输入失败（结果 {r}）"));
            break false;
        }

        if r == win32::WAIT_OBJECT_0 {
            let mut records = [win32::INPUT_RECORD::default(); 64];
            match console.read_records(&mut records) {
                Ok(count) => {
                    for rec in records.iter().take(count) {
                        match decode_record(rec) {
                            Some(Record::Key(ev)) => {
                                let bytes = lock(&app).on_key(&ev);
                                if !bytes.is_empty() {
                                    let data = msg::PaneData {
                                        pane_id: lock(&app).focused_pane_id(),
                                        data: bytes,
                                    };
                                    if tx
                                        .send(proto::encode(FrameType::Input, &data.encode()))
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                            Some(Record::Resize(buf_cols, buf_rows)) => {
                                // 注意：这个事件带的是「屏幕缓冲区」尺寸（conhost 常有
                                // 9001 行历史），不是可见窗口大小。整屏绘制必须按窗口来，
                                // 否则画布会变成 9001 行高、窗口被顶到最底部。
                                if logging::is_verbose() {
                                    logging::debug(&format!(
                                        "窗口尺寸事件：缓冲区 {buf_cols}x{buf_rows}，按可见窗口重算"
                                    ));
                                }
                                crate::platform::console::fit_buffer_to_window();
                                let (cols, rows) = {
                                    let presenter = lock_backend(&backend);
                                    presenter.size()
                                };
                                if cols > 0 && rows > 0 {
                                    lock(&app).on_resize(cols, rows);
                                }
                            }
                            Some(Record::Mouse(ev)) => {
                                if logging::is_verbose() {
                                    logging::debug(&format!(
                                        "鼠标：({}, {}) 按钮=0x{:04X} 滚轮={} 移动={}",
                                        ev.x, ev.y, ev.buttons, ev.wheel, ev.moved
                                    ));
                                }
                                if let Some((pane_id, bytes)) = lock(&app).on_mouse(&ev) {
                                    if !bytes.is_empty() {
                                        let data = msg::PaneData {
                                            pane_id,
                                            data: bytes,
                                        };
                                        if tx
                                            .send(proto::encode(FrameType::Input, &data.encode()))
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                }
                Err(e) => {
                    logging::warn(&format!("读取控制台输入失败（错误码 {e}）"));
                    break false;
                }
            }
        } else {
            // 超时：让状态提示自然过期
            lock(&app).tick();
        }

        if paint(&app, &backend).is_err() {
            break false;
        }
    };

    // 正常退出：显式关闭会话里的窗格（异常断开不发，保留给 attach 接管）。
    if normal_exit {
        request_close_all(&tx);
    }
    drop(tx);
    let _ = writer.join();
    if normal_exit {
        save_session(&app);
        let _ = reader.join();
    }
    let _ = console_shutdown();
    unsafe {
        win32::CloseHandle(exit_event);
    }
    drop(stream);
    logging::info("客户端退出");
    Ok(())
}

enum GuiFailure {
    /// 窗口/字体/后备缓冲创建失败；`session` 原样返回，可以回退 conhost。
    Init { message: String, session: Session },
    /// GUI 已经开始运行后发生的错误。
    Fatal(String),
}

fn run_gui(session: Session) -> Result<(), GuiFailure> {
    let mut session = session;
    let window = match Window::create(
        session.app.clone(),
        session.tx.clone(),
        !session.quake_mode,
    ) {
        Ok(window) => window,
        Err(message) => return Err(GuiFailure::Init { message, session }),
    };

    // 窗口与后备缓冲创建成功、首帧已画完：切换呈现目标并释放控制台。
    session.presenter.enable_gui(window.hwnd() as isize);
    start_ui_watchdog();
    session.release_console();
    unsafe {
        win32::FreeConsole();
    }
    logging::info("GUI 窗口已创建，控制台已释放");

    if session.quake_config.enabled || session.quake_mode {
        match quake::start(
            &session.quake_config.hotkey,
            session.quake_config.topmost,
            window.hwnd() as isize,
        ) {
            Ok(()) => {
                logging::info(&format!(
                    "Quake 热键已注册：{}（置顶={}）",
                    session.quake_config.hotkey, session.quake_config.topmost
                ));
            }
            Err(e) => {
                logging::warn(&e);
                lock(&session.app).set_status(format!("Quake 热键不可用：{e}"));
                // 注册失败时把隐藏的窗口显示出来，避免找不回来。
                if session.quake_mode {
                    unsafe {
                        win32::ShowWindow(window.hwnd(), win32::SW_SHOW);
                    }
                }
            }
        }
    }

    let _reader = spawn_reader(
        session.stream.clone(),
        session.app.clone(),
        session.tx.clone(),
        session.presenter.clone(),
        session.exit_event as usize,
    );

    let result = window.run();
    if result.is_ok() {
        save_session(&session.app);
        // 正常关窗：告诉服务端关掉这些窗格，避免留下孤儿进程。
        request_close_all(&session.tx);
        thread::sleep(Duration::from_millis(60));
    }
    drop(window);
    // reader 阻塞在管道读上，不 join；进程退出时由系统回收。
    unsafe {
        win32::CloseHandle(session.exit_event);
    }
    drop(session.stream);
    logging::info("客户端退出");
    result.map_err(GuiFailure::Fatal)
}

/// 通知服务端关闭当前会话的所有窗格（仅正常退出时调用）。
fn request_close_all(tx: &mpsc::Sender<Vec<u8>>) {
    let _ = tx.send(proto::encode(FrameType::CloseSession, &[]));
}

fn save_session(app: &Arc<Mutex<App>>) {
    let snapshot = {
        let guard = lock(app);
        if guard.config.behavior.restore_session {
            Some(crate::session::Session::capture(&guard))
        } else {
            None
        }
    };
    if let Some(session) = snapshot {
        if let Err(e) = session.save(&crate::session::path()) {
            logging::warn(&format!("保存会话失败：{e}"));
        }
    }
}

/// 把 `--layout` 的值解析成布局树：先按 `[layouts]` 名称查找，否则当表达式。
fn resolve_layout(config: &Config, value: &str) -> Result<LayoutNode, String> {
    let named = config.layouts.iter().find(|(name, _)| name == value);
    let spec = named
        .map(|(_, spec)| spec.as_str())
        .unwrap_or(value);
    let node = LayoutNode::parse(spec).map_err(|e| format!("布局「{value}」无效：{e}"))?;
    for profile in node.profiles() {
        if config.profile(profile).is_none() {
            if named.is_none() && node.profiles().len() == 1 && profile == value {
                return Err(format!(
                    "未找到布局「{value}」：没有同名布局，也没有同名 profile"
                ));
            }
            return Err(format!(
                "布局「{value}」引用了不存在的 profile「{profile}」"
            ));
        }
    }
    Ok(node)
}

fn lock(app: &Arc<Mutex<App>>) -> MutexGuard<'_, App> {
    match app.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn lock_backend(backend: &Arc<Mutex<ConsoleBackend>>) -> MutexGuard<'_, ConsoleBackend> {
    match backend.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 输出洪峰时限流重绘：最多每 16ms 画一次（主循环每 250ms 兜底刷新）。
fn paint_throttled(
    app: &Arc<Mutex<App>>,
    backend: &Arc<Mutex<ConsoleBackend>>,
    last: &mut Option<Instant>,
) -> Result<(), String> {
    let now = Instant::now();
    if let Some(previous) = *last {
        if now.duration_since(previous) < Duration::from_millis(16) {
            return Ok(());
        }
    }
    *last = Some(now);
    paint(app, backend)
}

/// 合成一帧并交给渲染后端。
///
/// 两把锁按「先 App 后后端」的顺序、且不嵌套（拿到 `Frame` 就释放 App 锁），
/// 因此 reader 线程与主循环可以各自绘制而不会死锁。
fn paint(app: &Arc<Mutex<App>>, backend: &Arc<Mutex<ConsoleBackend>>) -> Result<(), String> {
    let mut frame = {
        let mut guard = lock(app);
        guard.compose()
    };
    lock_backend(backend).present(&mut frame)
}

fn console_shutdown() -> Result<(), String> {
    StdOut::stdout().write(b"\x1b[0m\x1b[?25h\x1b[?7h")
}

fn client_caps(config: &Config) -> u32 {
    let build = version::build_number();
    let mut caps = caps::BRACKETED_PASTE;
    if config.render.truecolor != crate::config::TrueColorMode::Never {
        caps |= caps::TRUECOLOR;
    }
    if config.render.mouse && version::mouse_report_supported(build) {
        caps |= caps::MOUSE;
    } else if config.render.mouse {
        logging::warn(&format!(
            "系统 build {build} 低于 {}，ConPTY 鼠标上报存在缺陷，已关闭鼠标功能",
            version::CONPTY_MOUSE_FIX_BUILD
        ));
    }
    if config.behavior.screen_diff {
        caps |= caps::SCREEN_DIFF;
    }
    caps
}

/// 连接后台服务；不存在时自动拉起。
fn ensure_server() -> Result<Arc<PipeStream>, String> {
    let path = pipe::pipe_path()?;
    let mut spawned = false;
    let mut last_err = 0u32;

    // 首次拉起服务时可能要加载配置、探测 pwsh/wsl，杀软扫描也会拖慢，
    // 3 秒太紧张：给到约 12 秒，期间每 50ms 重试一次。
    for _ in 0..240 {
        match pipe::connect(&path) {
            Ok(s) => {
                logging::info("已连接到后台服务");
                return Ok(s);
            }
            Err(win32::ERROR_PIPE_BUSY) => {
                pipe::wait_server(&path, 2000);
            }
            Err(e) => {
                last_err = e;
                if !spawned {
                    spawn_server()?;
                    spawned = true;
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }

    Err(format!(
        "无法连接到后台服务（最后错误码 {last_err}），请查看日志目录 {}",
        logging::log_dir().display()
    ))
}

fn spawn_server() -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let exe = std::env::current_exe().map_err(|e| format!("无法获取自身可执行文件路径：{e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("server").arg("--detached");
    if logging::is_verbose() {
        cmd.arg("--verbose");
    }
    cmd.creation_flags(win32::DETACHED_PROCESS | win32::CREATE_NEW_PROCESS_GROUP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn()
        .map_err(|e| format!("自动拉起后台服务失败：{e}"))?;
    logging::info("已自动拉起后台服务");
    Ok(())
}
