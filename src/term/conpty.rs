//! ConPTY 封装：创建伪控制台、启动子进程、双向数据泵。

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

use crate::platform::win32::{self, HANDLE, HPCON};
use crate::proto::{self, msg, FrameType};

/// 帧输出回调：由一个后台泵线程调用，必须可跨线程且非阻塞。
pub type FrameSink = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// 一个 ConPTY 窗格。持有伪控制台与输入写端；
/// 输出读端与子进程句柄由读取线程持有。
pub struct Pane {
    #[allow(dead_code)] // 供后续阶段（窗格树、事件流）使用
    pub id: u32,
    pub pid: u32,
    /// 伪控制台；原始管道模式为 null。
    hpc: HPCON,
    /// 输入写端（ConPTY 或子进程 stdin）。
    input: HANDLE,
    /// 原始管道模式的「关闭窗格」事件；输出泵据此结束子进程（null 表示 ConPTY）。
    cancel: HANDLE,
}

unsafe impl Send for Pane {}
unsafe impl Sync for Pane {}

impl Pane {
    /// 创建伪控制台并启动子进程，输出通过 `sink` 以帧形式转发。
    pub fn spawn(
        id: u32,
        command_line: &str,
        cwd: Option<&str>,
        cols: u16,
        rows: u16,
        sink: FrameSink,
    ) -> Result<Pane, String> {
        prepare_process_for_pseudo_console();
        unsafe {
            let mut in_read: HANDLE = null_mut();
            let mut in_write: HANDLE = null_mut();
            if win32::CreatePipe(&mut in_read, &mut in_write, null_mut(), 0) == 0 {
                return Err(format!(
                    "创建 PTY 输入管道失败（错误码 {}）",
                    win32::last_error()
                ));
            }

            let mut out_write: HANDLE = null_mut();
            let out_read = match create_overlapped_pipe(&mut out_write) {
                Ok(handle) => handle,
                Err(e) => {
                    win32::CloseHandle(in_read);
                    win32::CloseHandle(in_write);
                    return Err(e);
                }
            };

            let size = win32::COORD {
                X: cols as i16,
                Y: rows as i16,
            };
            let mut hpc: HPCON = null_mut();
            let hr = win32::CreatePseudoConsole(size, in_read, out_write, 0, &mut hpc);

            // 伪控制台建立后，本地不再需要这两个句柄。
            win32::CloseHandle(in_read);
            win32::CloseHandle(out_write);

            if hr < 0 {
                win32::CloseHandle(in_write);
                win32::CloseHandle(out_read);
                return Err(format!(
                    "CreatePseudoConsole 失败（HRESULT 0x{:08X}）：当前系统可能不支持 ConPTY",
                    hr as u32
                ));
            }

            match Self::start_process(id, command_line, cwd, hpc, in_write, out_read, sink) {
                Ok(pane) => Ok(pane),
                Err(e) => {
                    win32::ClosePseudoConsole(hpc);
                    win32::CloseHandle(in_write);
                    win32::CloseHandle(out_read);
                    Err(e)
                }
            }
        }
    }

    /// 原始管道模式：子进程的 stdin/stdout/stderr 直连客户端，不经过 ConPTY。
    ///
    /// 用于必须原样透传 VT 的场景（Sixel/Kitty 图形协议）；代价是这个窗格没有
    /// 真实控制台，`cmd` / PowerShell 会变成重定向输入输出的批处理行为。
    pub fn spawn_pipe(
        id: u32,
        command_line: &str,
        cwd: Option<&str>,
        sink: FrameSink,
    ) -> Result<Pane, String> {
        unsafe {
            let inheritable = win32::SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<win32::SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: null_mut(),
                bInheritHandle: 1,
            };
            let mut in_read: HANDLE = null_mut();
            let mut in_write: HANDLE = null_mut();
            if win32::CreatePipe(&mut in_read, &mut in_write, &inheritable, 0) == 0 {
                return Err(format!(
                    "创建输入管道失败（错误码 {}）",
                    win32::last_error()
                ));
            }
            // 客户端这一端不继承，否则子进程永远等不到 stdin 的 EOF。
            win32::SetHandleInformation(in_write, win32::HANDLE_FLAG_INHERIT, 0);

            let mut out_write: HANDLE = null_mut();
            let out_read = match create_overlapped_pipe_inheritable(&mut out_write) {
                Ok(handle) => handle,
                Err(e) => {
                    win32::CloseHandle(in_read);
                    win32::CloseHandle(in_write);
                    return Err(e);
                }
            };

            let mut si: win32::STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<win32::STARTUPINFOW>() as u32;
            si.dwFlags = win32::STARTF_USESTDHANDLES;
            si.hStdInput = in_read;
            si.hStdOutput = out_write;
            si.hStdError = out_write;

            let mut cmd: Vec<u16> = command_line
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let cwd_wide = cwd.map(win32::wide);
            let cwd_ptr = cwd_wide
                .as_ref()
                .map(|w| w.as_ptr())
                .unwrap_or(std::ptr::null());
            let mut pi: win32::PROCESS_INFORMATION = std::mem::zeroed();
            let created = win32::CreateProcessW(
                null_mut(),
                cmd.as_mut_ptr(),
                null_mut(),
                null_mut(),
                1,
                win32::CREATE_NO_WINDOW,
                null_mut(),
                cwd_ptr,
                &si,
                &mut pi,
            );
            win32::CloseHandle(in_read);
            win32::CloseHandle(out_write);
            if created == 0 {
                let err = win32::last_error();
                win32::CloseHandle(in_write);
                win32::CloseHandle(out_read);
                return Err(format!("启动子进程失败（错误码 {err}）：{command_line}"));
            }
            win32::CloseHandle(pi.hThread);

            let cancel = win32::CreateEventW(null_mut(), 1, 0, null_mut());
            let pid = pi.dwProcessId;
            // 输出交给完成端口（单线程处理所有窗格），不再每个窗格起一个线程。
            pump_output(id, out_read, pi.hProcess, cancel, sink.clone());

            Ok(Pane {
                id,
                pid,
                hpc: null_mut(),
                input: in_write,
                cancel,
            })
        }
    }

    unsafe fn start_process(
        id: u32,
        command_line: &str,
        cwd: Option<&str>,
        hpc: HPCON,
        input: HANDLE,
        output: HANDLE,
        sink: FrameSink,
    ) -> Result<Pane, String> {
        let mut attr_size: usize = 0;
        win32::InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attr_size);
        if attr_size == 0 {
            return Err(format!(
                "初始化线程属性列表失败（错误码 {}）",
                win32::last_error()
            ));
        }

        // u64 缓冲区保证指针对齐。
        let mut attr_buf = vec![0u64; (attr_size + 7) / 8];
        let attr = attr_buf.as_mut_ptr() as *mut c_void;
        if win32::InitializeProcThreadAttributeList(attr, 1, 0, &mut attr_size) == 0 {
            return Err(format!(
                "初始化线程属性列表失败（错误码 {}）",
                win32::last_error()
            ));
        }

        // 注意：lpValue 直接传 HPCON 本身（官方 EchoCon 示例的写法），
        // 传 &HPCON 会让内核拿到错误的句柄值，子进程将无法挂到伪控制台。
        let updated = win32::UpdateProcThreadAttribute(
            attr,
            0,
            win32::PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            hpc,
            std::mem::size_of::<HPCON>(),
            null_mut(),
            null_mut(),
        );
        if updated == 0 {
            let err = win32::last_error();
            win32::DeleteProcThreadAttributeList(attr);
            return Err(format!("绑定伪控制台属性失败（错误码 {err}）"));
        }

        let mut si: win32::STARTUPINFOEXW = std::mem::zeroed();
        si.StartupInfo.cb = std::mem::size_of::<win32::STARTUPINFOEXW>() as u32;
        si.lpAttributeList = attr;

        let mut cmd: Vec<u16> = command_line.encode_utf16().chain(std::iter::once(0)).collect();
        let cwd_wide = cwd.map(win32::wide);
        let cwd_ptr = cwd_wide
            .as_ref()
            .map(|w| w.as_ptr())
            .unwrap_or(std::ptr::null());
        let mut pi: win32::PROCESS_INFORMATION = std::mem::zeroed();
        let created = win32::CreateProcessW(
            null_mut(),
            cmd.as_mut_ptr(),
            null_mut(),
            null_mut(),
            0,
            win32::EXTENDED_STARTUPINFO_PRESENT,
            null_mut(),
            cwd_ptr,
            &si.StartupInfo,
            &mut pi,
        );
        win32::DeleteProcThreadAttributeList(attr);

        if created == 0 {
            return Err(format!(
                "启动子进程失败（错误码 {}）：{command_line}",
                win32::last_error()
            ));
        }
        win32::CloseHandle(pi.hThread);

        let pid = pi.dwProcessId;
        // 管道模式同样交给完成端口；`cancel` 由 Pane::drop 置位。
        let cancel = win32::CreateEventW(null_mut(), 1, 0, null_mut());
        pump_output(id, output, pi.hProcess, cancel, sink.clone());

        Ok(Pane {
            id,
            pid,
            hpc,
            input,
            cancel,
        })
    }

    pub fn write_input(&self, data: &[u8]) -> Result<(), String> {
        let mut rest = data;
        while !rest.is_empty() {
            let mut written = 0u32;
            let ok = unsafe {
                win32::WriteFile(
                    self.input,
                    rest.as_ptr() as *const c_void,
                    rest.len() as u32,
                    &mut written,
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(format!("写入 PTY 失败（错误码 {}）", win32::last_error()));
            }
            if written == 0 {
                return Err("写入 PTY 返回 0 字节".into());
            }
            rest = &rest[written as usize..];
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if self.hpc.is_null() {
            // 原始管道模式没有控制台尺寸，窗格大小由客户端自己负责。
            return;
        }
        let size = win32::COORD {
            X: cols.max(1) as i16,
            Y: rows.max(1) as i16,
        };
        unsafe {
            win32::ResizePseudoConsole(self.hpc, size);
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        unsafe {
            if !self.hpc.is_null() {
                win32::ClosePseudoConsole(self.hpc);
            }
            if !self.cancel.is_null() {
                // 通知输出泵结束子进程（ConPTY 模式由关闭伪控制台完成）。
                win32::SetEvent(self.cancel);
                win32::CloseHandle(self.cancel);
            }
            win32::CloseHandle(self.input);
        }
    }
}

/// 让当前进程满足创建伪控制台的前提条件。
///
/// 两个条件缺一不可，否则子进程会继承父进程的控制台/句柄而不挂到伪控制台
/// （表现为 CreateProcess 成功但读不到任何输出）：
/// 1. 父进程不能持有控制台 —— `FreeConsole`；
/// 2. 父进程的标准句柄必须为空 —— 分离启动时 stdio 会绑定到 NUL 设备，
///    子进程会继承这些句柄，需要用 `SetStdHandle(NULL)` 清空。
fn prepare_process_for_pseudo_console() {
    unsafe {
        win32::FreeConsole();
        win32::SetStdHandle(win32::STD_INPUT_HANDLE, null_mut());
        win32::SetStdHandle(win32::STD_OUTPUT_HANDLE, null_mut());
        win32::SetStdHandle(win32::STD_ERROR_HANDLE, null_mut());
    }
}

/// 创建输出管道：读端是重叠 I/O 的命名管道，写端交给伪控制台或子进程。
///
/// 用重叠 I/O 的原因是：客户端进程退出后，本机 ConPTY 并不会关闭输出管道，
/// 同步 `ReadFile` 会永远阻塞。重叠读可以把「管道有数据」和「进程已退出」
/// 放进同一个 `WaitForMultipleObjects`，从而可靠地结束输出泵并发 PaneExited。
fn create_overlapped_pipe(write_out: &mut HANDLE) -> Result<HANDLE, String> {
    create_overlapped_pipe_with(write_out, false)
}

/// 写端可被子进程继承的重叠管道（原始管道模式用）。
fn create_overlapped_pipe_inheritable(write_out: &mut HANDLE) -> Result<HANDLE, String> {
    create_overlapped_pipe_with(write_out, true)
}

fn create_overlapped_pipe_with(write_out: &mut HANDLE, inheritable: bool) -> Result<HANDLE, String> {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("\\\\.\\pipe\\scterm-pipe-{}-{seq}", std::process::id());
    let name_w = win32::wide(&name);
    unsafe {
        let read = win32::CreateNamedPipeW(
            name_w.as_ptr(),
            win32::PIPE_ACCESS_INBOUND | win32::FILE_FLAG_OVERLAPPED,
            win32::PIPE_TYPE_BYTE | win32::PIPE_READMODE_BYTE | win32::PIPE_WAIT,
            1,
            0,
            64 * 1024,
            0,
            null_mut(),
        );
        if read.is_null() || read == win32::INVALID_HANDLE_VALUE {
            return Err(format!(
                "创建输出管道失败（错误码 {}）",
                win32::last_error()
            ));
        }
        let sa = win32::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<win32::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: if inheritable { 1 } else { 0 },
        };
        let sa_ptr: *const win32::SECURITY_ATTRIBUTES = if inheritable {
            &sa
        } else {
            std::ptr::null()
        };
        let write = win32::CreateFileW(
            name_w.as_ptr(),
            win32::GENERIC_WRITE,
            0,
            sa_ptr,
            win32::OPEN_EXISTING,
            0,
            null_mut(),
        );
        if write.is_null() || write == win32::INVALID_HANDLE_VALUE {
            let err = win32::last_error();
            win32::CloseHandle(read);
            return Err(format!("连接输出管道失败（错误码 {err}）"));
        }
        *write_out = write;
        Ok(read)
    }
}

fn emit_output(id: u32, sink: &FrameSink, data: &[u8]) {
    let payload = msg::PaneData {
        pane_id: id,
        data: data.to_vec(),
    }
    .encode();
    sink(proto::encode(FrameType::Output, &payload));
}

/// 把 PTY / 管道输出转发为 Output 帧，退出时补发 PaneExited。
///
/// 实际读取交给 `platform::iocp` 的完成端口：所有窗格共用一个工作线程，
/// 子进程退出 / 关闭事件由系统线程池回调唤醒，不再每个窗格起一个线程。
fn pump_output(
    id: u32,
    output: HANDLE,
    process: HANDLE,
    cancel: HANDLE,
    sink: FrameSink,
) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);

    let data_sink = sink.clone();
    let on_data: crate::platform::iocp::OnData = Arc::new(move |bytes: &[u8]| {
        emit_output(id, &data_sink, bytes);
        true
    });
    let on_exit: crate::platform::iocp::OnExit = Arc::new(move |code: i32| {
        crate::platform::logging::info(&format!("窗格 {id} 结束，退出码 {code}"));
        let payload = msg::PaneExited {
            pane_id: id,
            exit_code: code,
        }
        .encode();
        sink(proto::encode(FrameType::PaneExited, &payload));
    });
    crate::platform::iocp::register(key, output, process, cancel, on_data, on_exit);
}
