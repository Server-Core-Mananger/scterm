//! 完成端口（IOCP）：所有窗格输出共用一个端口 + 一个工作线程。
//!
//! 每个窗格注册一个 `Pump` 状态：工作线程收到读完成就把数据交给回调，再投递下一次重叠读。
//! 子进程退出 / 「关闭窗格」事件用 `RegisterWaitForSingleObject` 交给系统线程池，
//! 回调里 `CancelIoEx` 唤醒挂起的读，因此**不需要**每个窗格各起一个线程。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use super::win32::{self, HANDLE};

/// 读到数据时的回调；返回 false 表示不要再继续读。
pub type OnData = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;
/// 窗格收尾回调（参数：退出码）。
pub type OnExit = Arc<dyn Fn(i32) + Send + Sync>;

struct Pump {
    output: HANDLE,
    process: HANDLE,
    cancel: HANDLE,
    on_data: OnData,
    on_exit: OnExit,
    buffer: Vec<u8>,
    overlapped: Box<win32::OVERLAPPED>,
    finished: bool,
    wait_process: HANDLE,
    wait_cancel: HANDLE,
}

// 句柄只在工作线程/系统线程池回调里使用，靠互斥量串行化。
unsafe impl Send for Pump {}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn pumps() -> &'static Mutex<HashMap<u64, Arc<Mutex<Pump>>>> {
    static PUMPS: OnceLock<Mutex<HashMap<u64, Arc<Mutex<Pump>>>>> = OnceLock::new();
    PUMPS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn port() -> usize {
    // 用 usize 保存句柄：HANDLE 是裸指针，不能直接放进 static。
    static PORT: OnceLock<usize> = OnceLock::new();
    *PORT.get_or_init(|| unsafe {
        let handle = win32::CreateIoCompletionPort(win32::INVALID_HANDLE_VALUE, null_mut(), 0, 1);
        if handle.is_null() {
            crate::platform::logging::error("创建完成端口失败");
            return 0;
        }
        let raw = handle as usize;
        std::thread::spawn(move || worker(raw as HANDLE));
        raw
    })
}

fn worker(port: HANDLE) {
    loop {
        let mut transferred = 0u32;
        let mut key = 0usize;
        let mut overlapped: *mut win32::OVERLAPPED = null_mut();
        let ok = unsafe {
            win32::GetQueuedCompletionStatus(
                port,
                &mut transferred,
                &mut key,
                &mut overlapped,
                win32::INFINITE,
            )
        };
        if overlapped.is_null() {
            continue;
        }
        let key = key as u64;
        let pump = lock(pumps()).get(&key).cloned();
        let Some(pump) = pump else { continue };
        if ok == 0 || transferred == 0 {
            finish(key, &pump);
        } else {
            handle_data(key, &pump, transferred);
        }
    }
}

fn handle_data(key: u64, pump: &Arc<Mutex<Pump>>, bytes: u32) {
    let mut guard = lock(pump);
    if guard.finished {
        return;
    }
    let len = (bytes as usize).min(guard.buffer.len());
    let callback = guard.on_data.clone();
    let keep_going = callback(&guard.buffer[..len]);
    if !keep_going {
        drop(guard);
        finish(key, pump);
        return;
    }
    let end_of_stream = post_read(&mut guard);
    drop(guard);
    if end_of_stream {
        finish(key, pump);
    }
}

/// 投递下一次重叠读；同步完成（数据已在缓冲区）时就地处理。
///
/// 返回 true 表示读端已结束（同步 EOF / 读失败），调用方需要释放锁后再收尾
/// ——`finish` 会再次锁同一个 `Pump`，持有锁调用会死锁。
fn post_read(pump: &mut Pump) -> bool {
    loop {
        if pump.finished {
            return false;
        }
        let mut read = 0u32;
        let ok = unsafe {
            win32::ReadFile(
                pump.output,
                pump.buffer.as_mut_ptr() as *mut c_void,
                pump.buffer.len() as u32,
                &mut read,
                &mut *pump.overlapped as *mut win32::OVERLAPPED as *mut c_void,
            )
        };
        if ok != 0 {
            if read == 0 {
                pump.finished = true;
                return true;
            }
            let callback = pump.on_data.clone();
            if !callback(&pump.buffer[..read as usize]) {
                pump.finished = true;
                return true;
            }
            continue;
        }
        if win32::last_error() == win32::ERROR_IO_PENDING {
            return false;
        }
        pump.finished = true;
        return true;
    }
}

/// 收尾：取消退出通知，取退出码并回调。
///
/// 读端结束不等于进程结束（例如 `start` 起来的常驻程序会先关掉 stdout），
/// 所以这里只做一次非阻塞探测：进程还在跑就交给独立线程等，绝不阻塞
/// 唯一的 IOCP 工作线程，也不强杀仍在运行的程序。
fn finish(key: u64, pump: &Arc<Mutex<Pump>>) {
    let (process, on_exit, wait_process, wait_cancel, output, cancel) = {
        let mut guard = lock(pump);
        if guard.finished && guard.wait_process.is_null() && guard.wait_cancel.is_null() {
            // 已经收过尾。
            return;
        }
        guard.finished = true;
        (
            guard.process,
            guard.on_exit.clone(),
            guard.wait_process,
            guard.wait_cancel,
            guard.output,
            guard.cancel,
        )
    };
    let _ = cancel;
    // 先从表里摘掉，保证只收尾一次。
    let removed = lock(pumps()).remove(&key).is_some();
    if !removed && !wait_process.is_null() {
        // 被别人抢先收尾了。
        return;
    }
    unsafe {
        if !wait_process.is_null() {
            win32::UnregisterWaitEx(wait_process, win32::INVALID_HANDLE_VALUE);
        }
        if !wait_cancel.is_null() {
            win32::UnregisterWaitEx(wait_cancel, win32::INVALID_HANDLE_VALUE);
        }
    }
    // `cancel` 事件归 Pane 所有（Pane::drop 里置位并关闭），这里不碰。
    let exited = unsafe { win32::WaitForSingleObject(process, 200) != win32::WAIT_TIMEOUT };
    if exited {
        unsafe {
            let mut code = 0u32;
            win32::GetExitCodeProcess(process, &mut code);
            on_exit(code as i32);
            win32::CloseHandle(output);
            win32::CloseHandle(process);
        }
    } else {
        // 句柄是裸指针，不能跨线程 move：转成 usize 再在子线程里还原。
        let process_raw = process as isize;
        let output_raw = output as isize;
        std::thread::spawn(move || unsafe {
            let process = process_raw as HANDLE;
            let output = output_raw as HANDLE;
            win32::WaitForSingleObject(process, win32::INFINITE);
            let mut code = 0u32;
            win32::GetExitCodeProcess(process, &mut code);
            on_exit(code as i32);
            win32::CloseHandle(output);
            win32::CloseHandle(process);
        });
    }
    let mut guard = lock(pump);
    guard.wait_process = null_mut();
    guard.wait_cancel = null_mut();
}

/// 子进程退出 / 关闭事件回调：唤醒挂起的读，让工作线程收尾。
unsafe extern "system" fn notify_exit(context: *mut c_void, _timer: u8) {
    let key = context as usize as u64;
    let pump = lock(pumps()).get(&key).cloned();
    let Some(pump) = pump else { return };
    let (output, process, has_cancel) = {
        let guard = lock(&pump);
        (guard.output, guard.process, !guard.cancel.is_null())
    };
    if has_cancel {
        // 「关闭窗格」事件：先结束子进程，读会随之收尾。
        unsafe {
            win32::TerminateProcess(process, 0);
        }
    }
    unsafe {
        win32::CancelIoEx(output, null_mut());
    }
}

/// 注册一个窗格输出泵；读就绪后调用 `on_data`，结束时调用 `on_exit`。
pub fn register(
    key: u64,
    output: HANDLE,
    process: HANDLE,
    cancel: HANDLE,
    on_data: OnData,
    on_exit: OnExit,
) {
    let port = port();
    if port == 0 {
        return;
    }
    unsafe {
        win32::CreateIoCompletionPort(output, port as HANDLE, key as usize, 0);
    }
    let mut pump = Pump {
        output,
        process,
        cancel,
        on_data,
        on_exit,
        buffer: vec![0u8; 8192],
        overlapped: Box::new(win32::OVERLAPPED::default()),
        finished: false,
        wait_process: null_mut(),
        wait_cancel: null_mut(),
    };
    unsafe {
        let mut wait: HANDLE = null_mut();
        if win32::RegisterWaitForSingleObject(
            &mut wait,
            process,
            notify_exit,
            key as usize as *mut c_void,
            win32::INFINITE,
            win32::WT_EXECUTEONLYONCE,
        ) != 0
        {
            pump.wait_process = wait;
        }
        if !cancel.is_null() {
            let mut wait: HANDLE = null_mut();
            if win32::RegisterWaitForSingleObject(
                &mut wait,
                cancel,
                notify_exit,
                key as usize as *mut c_void,
                win32::INFINITE,
                win32::WT_EXECUTEONLYONCE,
            ) != 0
            {
                pump.wait_cancel = wait;
            }
        }
    }
    let pump = Arc::new(Mutex::new(pump));
    lock(pumps()).insert(key, pump.clone());
    let mut guard = lock(&pump);
    let end_of_stream = post_read(&mut guard);
    drop(guard);
    if end_of_stream {
        // 进程可能早已退出：注册时读到同步 EOF 也要走收尾，否则 on_exit 永不触发。
        finish(key, &pump);
    }
}

/// 当前仍在运行的泵数量（诊断/测试用）。
#[allow(dead_code)]
pub fn active_pumps() -> usize {
    lock(pumps()).len()
}
