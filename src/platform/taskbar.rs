//! 任务栏进度（`ITaskbarList3`）：对应 Windows Terminal 的 `OSC 9;4` 进度显示。
//!
//! 手写 COM：`CoCreateInstance` 拿 `ITaskbarList3`，按虚表下标调用
//! `HrInit` / `SetProgressState` / `SetProgressValue`。没有 Explorer 的
//! Server Core 上创建失败，功能自动禁用。

use std::ffi::c_void;
use std::ptr::null_mut;

use super::win32::HANDLE;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// {56FDF344-FD6D-11d0-958A-006097C9A090}
const CLSID_TASKBAR_LIST: Guid = Guid {
    data1: 0x56FD_F344,
    data2: 0xFD6D,
    data3: 0x11D0,
    data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
};

/// {EA1AFB91-9E28-4B86-90E9-9E9F8A5EEA84}
const IID_TASKBAR_LIST3: Guid = Guid {
    data1: 0xEA1A_FB91,
    data2: 0x9E28,
    data3: 0x4B86,
    data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEA, 0x84],
};

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_INPROC_SERVER: u32 = 0x1;

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    fn CoCreateInstance(
        clsid: *const Guid,
        outer: *mut c_void,
        clsctx: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
}

/// 虚表第 `index` 项。
unsafe fn method(ptr: *mut c_void, index: usize) -> *const c_void {
    let vtable = *(ptr as *const *const *const c_void);
    *vtable.add(index)
}

/// 任务栏进度控制器。
pub struct Taskbar {
    ptr: *mut c_void,
    /// 上次应用的状态，避免每帧都调 COM。
    last: Option<(u8, u8)>,
}

impl Taskbar {
    /// 在窗口线程创建；没有 Explorer 时返回 `None`。
    pub fn new() -> Option<Taskbar> {
        unsafe {
            // 已初始化过会返回 S_FALSE / RPC_E_CHANGED_MODE，都不影响后续调用。
            CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
            let mut ptr: *mut c_void = null_mut();
            let hr = CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_TASKBAR_LIST3,
                &mut ptr,
            );
            if hr < 0 || ptr.is_null() {
                return None;
            }
            // HrInit（虚表第 3 项）。
            let init: unsafe extern "system" fn(*mut c_void) -> i32 =
                std::mem::transmute(method(ptr, 3));
            if init(ptr) < 0 {
                release(ptr);
                return None;
            }
            Some(Taskbar { ptr, last: None })
        }
    }

    /// `progress`：`(状态, 百分比)`，状态 1 正常 / 2 错误 / 3 不确定 / 4 暂停；`None` 清除。
    pub fn apply(&mut self, hwnd: HANDLE, progress: Option<(u8, u8)>) {
        if self.ptr.is_null() || self.last == progress {
            return;
        }
        self.last = progress;
        unsafe {
            let set_state: unsafe extern "system" fn(*mut c_void, HANDLE, i32) -> i32 =
                std::mem::transmute(method(self.ptr, 10));
            match progress {
                None => {
                    set_state(self.ptr, hwnd, 0);
                }
                Some((state, percent)) => {
                    // TBPF_INDETERMINATE=1 / NORMAL=2 / ERROR=4 / PAUSED=8
                    let flag = match state {
                        3 => 1,
                        2 => 4,
                        4 => 8,
                        _ => 2,
                    };
                    set_state(self.ptr, hwnd, flag);
                    if flag == 2 {
                        let set_value: unsafe extern "system" fn(
                            *mut c_void,
                            HANDLE,
                            u64,
                            u64,
                        ) -> i32 = std::mem::transmute(method(self.ptr, 9));
                        set_value(self.ptr, hwnd, percent.min(100) as u64, 100);
                    }
                }
            }
        }
    }
}

impl Drop for Taskbar {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { release(self.ptr) };
        }
    }
}

unsafe fn release(ptr: *mut c_void) {
    let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(method(ptr, 2));
    release_fn(ptr);
}


