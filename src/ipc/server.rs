//! 后台守护进程：按用户 SID 隔离的命名管道服务，管理 ConPTY 窗格。

use std::ptr::null_mut;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::config::Config;
use crate::ipc::pipe::{self, PipeStream};
use crate::ipc::screen_sync::RemoteScreen;
use crate::ipc::sessions::{self, Session};
use crate::platform::{logging, version, win32};
use crate::proto::{self, caps, msg, FrameType};
use crate::term::conpty::{FrameSink, Pane};

pub fn run() -> Result<(), String> {
    // 单实例：已有服务在跑时本实例直接退出。
    let mutex_name = win32::wide("Local\\scterm-server-mutex");
    let mutex = unsafe { win32::CreateMutexW(null_mut(), 1, mutex_name.as_ptr()) };
    if mutex.is_null() {
        return Err(format!(
            "创建服务互斥量失败（错误码 {}）",
            win32::last_error()
        ));
    }
    if unsafe { win32::GetLastError() } == win32::ERROR_ALREADY_EXISTS {
        logging::info("已有后台服务在运行，本实例退出");
        unsafe {
            win32::CloseHandle(mutex);
        }
        return Ok(());
    }

    let build = version::build_number();
    let path = pipe::pipe_path()?;
    let sec = pipe::security_for_current_user()?;
    let config = Config::load();
    for warning in &config.warnings {
        logging::warn(warning);
    }
    logging::info(&format!(
        "后台服务启动：管道 {path}，系统 build {build}，默认 profile {}（{}）",
        config.default_profile,
        config.default_profile_ref().command
    ));
    if !version::mouse_report_supported(build) {
        logging::warn(&format!(
            "系统 build {build} 低于 {}，ConPTY 鼠标上报存在已知缺陷，已自动关闭鼠标功能",
            version::CONPTY_MOUSE_FIX_BUILD
        ));
    }

    loop {
        let stream = match pipe::create_instance(&path, &sec) {
            Ok(s) => s,
            Err(e) => {
                logging::error(&e);
                thread::sleep(Duration::from_millis(500));
                continue;
            }
        };

        if let Err(e) = stream.accept() {
            logging::warn(&e);
            continue;
        }

        thread::spawn(move || {
            // 会话线程隔离：单个客户端的异常不影响后台服务和其他会话。
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle_client(stream)
            }));
            if result.is_err() {
                logging::error("客户端会话线程异常退出（已隔离，服务继续运行）");
            }
        });
    }
}

fn resolve_profile(name: &str) -> (String, Option<String>, crate::config::OutputMode) {
    let config = Config::load();
    let profile = config
        .profile(name)
        .unwrap_or_else(|| config.default_profile_ref());
    let output = profile.output;
    // 外部 shell 集成只对交互式 shell 有意义；原始管道模式不做注入。
    let command = if output == crate::config::OutputMode::Pipe {
        profile.command_line()
    } else {
        match crate::integration::ensure(&crate::integration::dir()) {
            Ok(assets) => crate::integration::decorate(profile, &assets),
            Err(e) => {
                logging::warn(&format!("外部 shell 集成未生效：{e}"));
                profile.command_line()
            }
        }
    };
    (command, profile.expanded_cwd(), output)
}

fn send_error(sink: &FrameSink, code: u16, message: &str) {
    logging::warn(&format!("返回错误帧：{message}"));
    let payload = msg::ErrorMsg {
        code,
        message: message.to_string(),
    }
    .encode();
    sink(proto::encode(FrameType::Error, &payload));
}

fn handle_client(stream: Arc<PipeStream>) {
    logging::info("客户端已连接");

    // 写线程：与读线程分离。管道使用重叠 I/O，同一句柄可安全并发读写。
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let writer_stream = stream.clone();
    let writer = thread::spawn(move || {
        while let Ok(buf) = rx.recv() {
            if let Err(e) = writer_stream.write_all(&buf) {
                logging::warn(&format!("向客户端写入帧失败：{e}"));
                break;
            }
        }
    });

    let sink: FrameSink = Arc::new(move |frame: Vec<u8>| {
        let _ = tx.send(frame);
    });

    // 每个连接一个客户端 ID；会话在 Hello 时新建，或在 Attach 时接管已有会话。
    let client_id = next_client_id();
    let mut session: Option<Arc<Session>> = None;
    // 是否协商了差分推屏（由 Hello 的能力位决定）。
    let mut diff = false;

    loop {
        match stream.read_frame() {
            Ok(Some(frame)) => {
                if !handle_frame(frame, &mut session, client_id, &sink, &mut diff) {
                    break;
                }
            }
            Ok(None) => {
                logging::info("客户端断开连接");
                break;
            }
            Err(e) => {
                logging::warn(&format!("读取客户端数据失败：{e}"));
                break;
            }
        }
    }

    // detach：只把自己从会话摘掉，窗格继续跑（可被下一次 attach 接管）。
    if let Some(session) = &session {
        session.detach_client(client_id);
        logging::info(&format!(
            "会话 {} 断开一个客户端，剩余客户端 {}，窗格 {} 个继续运行",
            session.id,
            session.client_count(),
            session.pane_count()
        ));
        logging::info(&format!(
            "detach-session={} clients={} panes={}",
            session.id,
            session.client_count(),
            session.pane_count()
        ));
    }
    sessions::sweep();
    drop(sink);
    let _ = writer.join();
    logging::info("连接结束");
}

/// 连接级客户端 ID（与窗格键同一套计数器空间即可，互不冲突）。
fn next_client_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1 << 48);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn handle_frame(
    frame: proto::Frame,
    session: &mut Option<Arc<Session>>,
    client_id: u64,
    sink: &FrameSink,
    diff: &mut bool,
) -> bool {
    logging::debug(&format!(
        "收到帧 {:?}，{} 字节",
        frame.ty,
        frame.payload.len()
    ));
    match frame.ty {
        FrameType::Hello => match msg::Hello::decode(&frame.payload) {
            Ok(hello) => {
                let negotiated = hello.caps & caps::SERVER;
                *diff = negotiated & caps::SCREEN_DIFF != 0;
                let current = session.get_or_insert_with(Session::create);
                current.register_client(client_id, sink.clone());
                logging::info(&format!(
                    "握手：客户端 build {}，终端 {}x{}，协商能力 {}，会话 {}",
                    hello.build,
                    hello.cols,
                    hello.rows,
                    caps::describe(negotiated),
                    current.id
                ));
                let ack = msg::HelloAck {
                    proto_ver: proto::PROTO_VERSION as u16,
                    build: version::build_number(),
                    caps: negotiated,
                    session_id: current.id,
                };
                sink(proto::encode(FrameType::HelloAck, &ack.encode()));
            }
            Err(e) => {
                send_error(sink, msg::ERR_PROTOCOL, &format!("Hello 解析失败：{e}"));
                return false;
            }
        },
        FrameType::Attach => match msg::Attach::decode(&frame.payload) {
            Ok(req) => {
                let Some(target) = Session::get(req.session_id) else {
                    send_error(
                        sink,
                        msg::ERR_BAD_REQUEST,
                        &format!("会话 {} 不存在或已结束", req.session_id),
                    );
                    return true;
                };
                if let Some(old) = session.take() {
                    old.detach_client(client_id);
                }
                target.register_client(client_id, sink.clone());
                let attached = msg::Attached {
                    session_id: target.id,
                    pane_count: target.pane_count() as u32,
                };
                sink(proto::encode(FrameType::Attached, &attached.encode()));
                // 重放断线期间的输出：布局由客户端本地重建，这里只补字节流。
                target.replay_to(client_id);
                logging::info(&format!(
                    "客户端接入会话 {}：布局「{}」，窗格 {:?}",
                    target.id, req.layout, req.pane_ids
                ));
                logging::info(&format!(
                    "attach-session={} panes={:?}",
                    target.id, req.pane_ids
                ));
                *session = Some(target);
            }
            Err(e) => send_error(sink, msg::ERR_PROTOCOL, &format!("Attach 解析失败：{e}")),
        },
        FrameType::CreatePane => match msg::CreatePane::decode(&frame.payload) {
            Ok(req) => {
                let current = session.get_or_insert_with(Session::create).clone();
                if current.has_pane(req.pane_id) {
                    send_error(sink, msg::ERR_BAD_REQUEST, "窗格 ID 已存在");
                    return true;
                }
                let (mut command, profile_cwd, mut output) = resolve_profile(&req.profile);
                // `--run` / 脚本右键：直接执行给定命令行，不做 shell 集成注入。
                if !req.run.trim().is_empty() {
                    command = req.run.clone();
                    output = crate::config::OutputMode::Conpty;
                }
                // `-d/--starting-directory`（以及窗口命令里的 cwd）优先于 profile 的 cwd。
                let cwd = if req.cwd.trim().is_empty() {
                    profile_cwd
                } else {
                    Some(req.cwd.clone())
                };
                let key = current.new_pane_key();
                let base_sink = Session::pane_sink(key);
                // 差分模式下解析器可能产生回写字节（DSR 等），需要拿到窗格句柄。
                let pane_slot: Option<Arc<Mutex<Option<std::sync::Weak<Pane>>>>> = if *diff {
                    Some(Arc::new(Mutex::new(None)))
                } else {
                    None
                };
                let pane_sink: FrameSink = if *diff {
                    // 差分推屏：服务端解析输出，只把变动行发出去。
                    let scrollback = Config::load().scrollback;
                    let renderer = Arc::new(Mutex::new(RemoteScreen::new(
                        req.cols, req.rows, scrollback,
                    )));
                    current.register_screen(req.pane_id, renderer.clone());
                    let pane_id = req.pane_id;
                    let base = base_sink.clone();
                    let slot = pane_slot.clone().expect("差分模式必须有窗格槽");
                    Arc::new(move |frame: Vec<u8>| {
                        if frame.len() >= proto::HEADER_LEN {
                            if let Ok((FrameType::Output, len)) =
                                proto::decode_header(&frame[..proto::HEADER_LEN])
                            {
                                if frame.len() >= proto::HEADER_LEN + len {
                                    if let Ok(data) =
                                        msg::PaneData::decode(&frame[proto::HEADER_LEN..])
                                    {
                                        let (payload, responses) = {
                                            let mut guard = renderer.lock().unwrap_or_else(
                                                |poisoned| poisoned.into_inner(),
                                            );
                                            let payload = guard.feed(pane_id, &data.data);
                                            (payload, guard.take_responses())
                                        };
                                        if !responses.is_empty() {
                                            let pane = slot
                                                .lock()
                                                .ok()
                                                .and_then(|guard| guard.as_ref().cloned())
                                                .and_then(|weak| weak.upgrade());
                                            if let Some(pane) = pane {
                                                let _ = pane.write_input(&responses);
                                            }
                                        }
                                        base(proto::encode(FrameType::ScreenDiff, &payload));
                                        return;
                                    }
                                }
                            }
                        }
                        base(frame);
                    })
                } else {
                    base_sink
                };
                let spawned = if output == crate::config::OutputMode::Pipe {
                    Pane::spawn_pipe(req.pane_id, &command, cwd.as_deref(), pane_sink)
                } else {
                    Pane::spawn(
                        req.pane_id,
                        &command,
                        cwd.as_deref(),
                        req.cols,
                        req.rows,
                        pane_sink,
                    )
                };
                match spawned {
                    Ok(pane) => {
                        let pane = Arc::new(pane);
                        // 让差分模式下的解析器能把回写字节送到这个窗格。
                        if let Some(slot) = &pane_slot {
                            *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                Some(Arc::downgrade(&pane));
                        }
                        let created = msg::PaneCreated {
                            pane_id: req.pane_id,
                            pid: pane.pid,
                        };
                        sink(proto::encode(FrameType::PaneCreated, &created.encode()));
                        logging::info(&format!(
                            "窗格 {} 已创建：{}，pid={}，{}x{}，输出 {}，会话 {}，推屏 {}",
                            req.pane_id,
                            command,
                            pane.pid,
                            req.cols,
                            req.rows,
                            output.name(),
                            current.id,
                            if *diff { "差分" } else { "原始字节" }
                        ));
                        current.add_pane(req.pane_id, key, pane);
                    }
                    Err(e) => send_error(sink, msg::ERR_PANE_CREATE, &e),
                }
            }
            Err(e) => send_error(sink, msg::ERR_PROTOCOL, &format!("CreatePane 解析失败：{e}")),
        },
        FrameType::Input => match msg::PaneData::decode(&frame.payload) {
            Ok(data) => match session.as_ref().and_then(|s| s.pane(data.pane_id)) {
                Some(pane) => {
                    if let Err(e) = pane.write_input(&data.data) {
                        logging::warn(&format!("窗格 {} 写入失败：{e}", data.pane_id));
                    }
                }
                None => logging::warn(&format!("收到未知窗格 {} 的输入", data.pane_id)),
            },
            Err(e) => send_error(sink, msg::ERR_PROTOCOL, &format!("Input 解析失败：{e}")),
        },
        FrameType::Resize => match msg::Resize::decode(&frame.payload) {
            Ok(req) => {
                if let Some(pane) = session.as_ref().and_then(|s| s.pane(req.pane_id)) {
                    pane.resize(req.cols, req.rows);
                    logging::debug(&format!(
                        "窗格 {} 尺寸调整为 {}x{}",
                        req.pane_id, req.cols, req.rows
                    ));
                }
                // 差分模式：服务端屏幕同步换尺寸，并补发一份完整快照。
                if *diff {
                    if let Some(current) = session.as_ref() {
                        if let Some(renderer) = current.screen(req.pane_id) {
                            let payload = {
                                let mut guard = renderer
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                guard.resize(req.cols, req.rows);
                                guard.snapshot(req.pane_id)
                            };
                            current.broadcast(proto::encode(FrameType::ScreenDiff, &payload));
                        }
                    }
                }
            }
            Err(e) => send_error(sink, msg::ERR_PROTOCOL, &format!("Resize 解析失败：{e}")),
        },
        FrameType::ClosePane => {
            if let Ok(req) = msg::PaneId::decode(&frame.payload) {
                if let Some(current) = session.as_ref() {
                    if current.remove_pane(req.pane_id) {
                        logging::info(&format!("窗格 {} 已关闭", req.pane_id));
                    }
                }
            }
        }
        FrameType::MovePanes => match msg::MovePanes::decode(&frame.payload) {
            Ok(req) => {
                let Some(current) = session.as_ref() else {
                    send_error(sink, msg::ERR_BAD_REQUEST, "还没有会话");
                    return true;
                };
                match sessions::move_panes(current, &req.pane_ids) {
                    Some(target) => {
                        let created = msg::SessionCreated {
                            session_id: target.id,
                        };
                        sink(proto::encode(FrameType::SessionCreated, &created.encode()));
                        logging::info(&format!(
                            "把窗格 {:?} 搬到新会话 {}",
                            req.pane_ids, target.id
                        ));
                    }
                    None => send_error(sink, msg::ERR_BAD_REQUEST, "没有可搬移的窗格"),
                }
            }
            Err(e) => send_error(sink, msg::ERR_PROTOCOL, &format!("MovePanes 解析失败：{e}")),
        },
        FrameType::CloseSession => {
            if let Some(current) = session.as_ref() {
                let ids = current.pane_ids_snapshot();
                for id in &ids {
                    current.remove_pane(*id);
                }
                logging::info(&format!(
                    "客户端正常退出：会话 {} 的 {} 个窗格已关闭",
                    current.id,
                    ids.len()
                ));
            }
        }
        FrameType::Ping => {
            if let Ok(token) = msg::Token::decode(&frame.payload) {
                sink(proto::encode(FrameType::Pong, &token.encode()));
            }
        }
        other => logging::warn(&format!("服务端忽略未知帧 {other:?}")),
    }
    true
}
