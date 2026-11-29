//! 手写 Win32 FFI 声明（阶段 0 零依赖方案）。
//! 只声明 scterm 实际使用的 API，结构体布局与 Windows SDK 保持一致。

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;

pub type BOOL = i32;
pub type DWORD = u32;
pub type WORD = u16;
pub type UINT = u32;
pub type HANDLE = *mut c_void;
pub type HPCON = *mut c_void;
pub type HRESULT = i32;
pub type NTSTATUS = i32;
pub type HLOCAL = *mut c_void;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;

// ---------- 结构体 ----------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct COORD {
    pub X: i16,
    pub Y: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SMALL_RECT {
    pub Left: i16,
    pub Top: i16,
    pub Right: i16,
    pub Bottom: i16,
}

#[repr(C)]
pub struct SECURITY_ATTRIBUTES {
    pub nLength: u32,
    pub lpSecurityDescriptor: *mut c_void,
    pub bInheritHandle: BOOL,
}

#[repr(C)]
#[derive(Default)]
pub struct STARTUPINFOW {
    pub cb: u32,
    pub lpReserved: *mut u16,
    pub lpDesktop: *mut u16,
    pub lpTitle: *mut u16,
    pub dwX: u32,
    pub dwY: u32,
    pub dwXSize: u32,
    pub dwYSize: u32,
    pub dwXCountChars: u32,
    pub dwYCountChars: u32,
    pub dwFillAttribute: u32,
    pub dwFlags: u32,
    pub wShowWindow: u16,
    pub cbReserved2: u16,
    pub lpReserved2: *mut u8,
    pub hStdInput: HANDLE,
    pub hStdOutput: HANDLE,
    pub hStdError: HANDLE,
}

#[repr(C)]
#[derive(Default)]
pub struct STARTUPINFOEXW {
    pub StartupInfo: STARTUPINFOW,
    pub lpAttributeList: *mut c_void,
}

#[repr(C)]
#[derive(Default)]
pub struct PROCESS_INFORMATION {
    pub hProcess: HANDLE,
    pub hThread: HANDLE,
    pub dwProcessId: u32,
    pub dwThreadId: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CONSOLE_SCREEN_BUFFER_INFO {
    pub dwSize: COORD,
    pub dwCursorPosition: COORD,
    pub wAttributes: WORD,
    pub srWindow: SMALL_RECT,
    pub dwMaximumWindowSize: COORD,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SYSTEMTIME {
    pub wYear: WORD,
    pub wMonth: WORD,
    pub wDayOfWeek: WORD,
    pub wDay: WORD,
    pub wHour: WORD,
    pub wMinute: WORD,
    pub wSecond: WORD,
    pub wMilliseconds: WORD,
}

/// 控制台字体信息（CONSOLE_FONT_INFOEX）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CONSOLE_FONT_INFOEX {
    pub cbSize: u32,
    pub nFont: u32,
    pub dwFontSize: COORD,
    pub FontFamily: u32,
    pub FontWeight: u32,
    pub FaceName: [u16; 32],
}

impl Default for CONSOLE_FONT_INFOEX {
    fn default() -> Self {
        CONSOLE_FONT_INFOEX {
            cbSize: std::mem::size_of::<CONSOLE_FONT_INFOEX>() as u32,
            nFont: 0,
            dwFontSize: COORD { X: 0, Y: 0 },
            FontFamily: 0,
            FontWeight: 400,
            FaceName: [0; 32],
        }
    }
}

/// 屏幕坐标点（POINT）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

/// 分层窗口混合函数（BLENDFUNCTION）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BLENDFUNCTION {
    pub BlendOp: u8,
    pub BlendFlags: u8,
    pub SourceConstantAlpha: u8,
    pub AlphaFormat: u8,
}

/// 窗口消息（MSG）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MSG {
    pub hwnd: HANDLE,
    pub message: UINT,
    pub wParam: usize,
    pub lParam: isize,
    pub time: DWORD,
    pub pt: POINT,
    pub lPrivate: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RTL_OSVERSIONINFOW {
    pub dwOSVersionInfoSize: u32,
    pub dwMajorVersion: u32,
    pub dwMinorVersion: u32,
    pub dwBuildNumber: u32,
    pub dwPlatformId: u32,
    pub szCSDVersion: [u16; 128],
}

#[repr(C)]
#[derive(Default)]
pub struct OVERLAPPED {
    pub Internal: usize,
    pub InternalHigh: usize,
    pub Offset: u32,
    pub OffsetHigh: u32,
    pub hEvent: HANDLE,
}

/// 控制台输入记录。`data` 是 16 字节的联合体，按事件类型解释：
/// - KEY_EVENT：`[bKeyDown, repeat|vk, scan|char, control_state]`
/// - WINDOW_BUFFER_SIZE_EVENT：`[coord]`
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct INPUT_RECORD {
    pub event_type: u16,
    pub _padding: u16,
    pub data: [u32; 4],
}

pub const KEY_EVENT: u16 = 0x0001;
pub const MOUSE_EVENT: u16 = 0x0002;
pub const WINDOW_BUFFER_SIZE_EVENT: u16 = 0x0004;

pub const RIGHT_ALT_PRESSED: u32 = 0x0001;
pub const LEFT_ALT_PRESSED: u32 = 0x0002;
pub const RIGHT_CTRL_PRESSED: u32 = 0x0004;
pub const LEFT_CTRL_PRESSED: u32 = 0x0008;
pub const SHIFT_PRESSED: u32 = 0x0010;

// ---------- 常量 ----------

pub const STD_INPUT_HANDLE: DWORD = -10i32 as DWORD;
pub const STD_OUTPUT_HANDLE: DWORD = -11i32 as DWORD;
pub const STD_ERROR_HANDLE: DWORD = -12i32 as DWORD;

pub const ENABLE_PROCESSED_INPUT: DWORD = 0x0001;
pub const ENABLE_LINE_INPUT: DWORD = 0x0002;
pub const ENABLE_ECHO_INPUT: DWORD = 0x0004;
pub const ENABLE_WINDOW_INPUT: DWORD = 0x0008;
pub const ENABLE_MOUSE_INPUT: DWORD = 0x0010;
pub const ENABLE_INSERT_MODE: DWORD = 0x0020;
pub const ENABLE_QUICK_EDIT_MODE: DWORD = 0x0040;
pub const ENABLE_EXTENDED_FLAGS: DWORD = 0x0080;
pub const ENABLE_VIRTUAL_TERMINAL_INPUT: DWORD = 0x0200;

pub const ENABLE_PROCESSED_OUTPUT: DWORD = 0x0001;
pub const ENABLE_WRAP_AT_EOL_OUTPUT: DWORD = 0x0002;
pub const ENABLE_VIRTUAL_TERMINAL_PROCESSING: DWORD = 0x0004;
pub const DISABLE_NEWLINE_AUTO_RETURN: DWORD = 0x0008;

pub const PIPE_ACCESS_DUPLEX: DWORD = 0x0000_0003;
pub const PIPE_ACCESS_INBOUND: DWORD = 0x0000_0001;
pub const PIPE_TYPE_BYTE: DWORD = 0x0000_0000;
pub const PIPE_READMODE_BYTE: DWORD = 0x0000_0000;
pub const PIPE_WAIT: DWORD = 0x0000_0000;
pub const PIPE_REJECT_REMOTE_CLIENTS: DWORD = 0x0000_0008;
pub const PIPE_UNLIMITED_INSTANCES: DWORD = 255;

pub const GENERIC_READ: DWORD = 0x8000_0000;
pub const GENERIC_WRITE: DWORD = 0x4000_0000;
pub const OPEN_EXISTING: DWORD = 3;
pub const FILE_FLAG_OVERLAPPED: DWORD = 0x4000_0000;

pub const EXTENDED_STARTUPINFO_PRESENT: DWORD = 0x0008_0000;
pub const CREATE_UNICODE_ENVIRONMENT: DWORD = 0x0000_0400;
pub const DETACHED_PROCESS: DWORD = 0x0000_0008;
pub const CREATE_NEW_PROCESS_GROUP: DWORD = 0x0000_0200;
pub const CREATE_NO_WINDOW: DWORD = 0x0800_0000;

/// `STARTUPINFO.dwFlags`：使用 `hStdInput/hStdOutput/hStdError`。
pub const STARTF_USESTDHANDLES: DWORD = 0x0000_0100;
/// `SetHandleInformation`：句柄可被继承。
pub const HANDLE_FLAG_INHERIT: DWORD = 0x0000_0001;

/// PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE
/// = ProcThreadAttributeValue(ProcThreadAttributePseudoConsole(22), FALSE, TRUE, FALSE)
/// = 22 | PROC_THREAD_ATTRIBUTE_INPUT(0x00020000)
pub const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;

pub const TOKEN_QUERY: DWORD = 0x0008;
pub const TOKEN_USER_CLASS: u32 = 1;
pub const SDDL_REVISION_1: DWORD = 1;

/// 剪贴板格式：UTF-16 文本。
pub const CF_UNICODETEXT: UINT = 13;
pub const GMEM_MOVEABLE: UINT = 0x0002;

pub const WAIT_OBJECT_0: DWORD = 0;
pub const WAIT_TIMEOUT: DWORD = 258;
pub const INFINITE: DWORD = 0xFFFF_FFFF;
/// `RegisterWaitForSingleObject` 的标志：只回调一次。
pub const WT_EXECUTEONLYONCE: DWORD = 0x0000_0008;

pub const ERROR_FILE_NOT_FOUND: DWORD = 2;
pub const ERROR_HANDLE_EOF: DWORD = 38;
pub const ERROR_BROKEN_PIPE: DWORD = 109;
pub const ERROR_ALREADY_EXISTS: DWORD = 183;
pub const ERROR_PIPE_BUSY: DWORD = 231;
pub const ERROR_OPERATION_ABORTED: DWORD = 995;
pub const ERROR_IO_PENDING: DWORD = 997;
pub const ERROR_PIPE_CONNECTED: DWORD = 535;
pub const ERROR_PIPE_NOT_CONNECTED: DWORD = 233;

// ---------- kernel32 ----------

#[link(name = "kernel32")]
extern "system" {
    pub fn GetLastError() -> DWORD;
    pub fn CloseHandle(h: HANDLE) -> BOOL;
    pub fn CreatePipe(read: *mut HANDLE, write: *mut HANDLE, sa: *const SECURITY_ATTRIBUTES, size: DWORD) -> BOOL;
    pub fn SetHandleInformation(h: HANDLE, mask: DWORD, flags: DWORD) -> BOOL;
    pub fn ReadFile(h: HANDLE, buf: *mut c_void, n: DWORD, read: *mut DWORD, ov: *mut c_void) -> BOOL;
    pub fn ReadConsoleInputW(
        h: HANDLE,
        records: *mut INPUT_RECORD,
        len: DWORD,
        read: *mut DWORD,
    ) -> BOOL;
    pub fn WriteFile(h: HANDLE, buf: *const c_void, n: DWORD, written: *mut DWORD, ov: *mut c_void) -> BOOL;
    pub fn GetStdHandle(kind: DWORD) -> HANDLE;
    pub fn SetStdHandle(kind: DWORD, h: HANDLE) -> BOOL;
    pub fn FreeConsole() -> BOOL;
    pub fn GetConsoleWindow() -> HANDLE;
    pub fn GetConsoleMode(h: HANDLE, mode: *mut DWORD) -> BOOL;
    pub fn SetConsoleMode(h: HANDLE, mode: DWORD) -> BOOL;
    pub fn GetConsoleScreenBufferInfo(h: HANDLE, info: *mut CONSOLE_SCREEN_BUFFER_INFO) -> BOOL;
    pub fn SetConsoleScreenBufferSize(h: HANDLE, size: COORD) -> BOOL;
    pub fn SetConsoleWindowInfo(h: HANDLE, absolute: BOOL, window: *const SMALL_RECT) -> BOOL;
    pub fn SetConsoleCP(cp: UINT) -> BOOL;
    pub fn SetConsoleOutputCP(cp: UINT) -> BOOL;
    pub fn SetConsoleTitleW(title: *const u16) -> BOOL;
    pub fn GetLocalTime(st: *mut SYSTEMTIME);
    pub fn GetVolumeInformationW(
        root: *const u16,
        volume_name: *mut u16,
        volume_len: DWORD,
        serial: *mut DWORD,
        max_component: *mut DWORD,
        flags: *mut DWORD,
        fs_name: *mut u16,
        fs_len: DWORD,
    ) -> BOOL;
    pub fn CreateEventW(sa: *const SECURITY_ATTRIBUTES, manual: BOOL, initial: BOOL, name: *const u16) -> HANDLE;
    pub fn SetEvent(h: HANDLE) -> BOOL;
    pub fn WaitForMultipleObjects(count: DWORD, handles: *const HANDLE, wait_all: BOOL, ms: DWORD) -> DWORD;
    pub fn WaitForSingleObject(h: HANDLE, ms: DWORD) -> DWORD;
    pub fn GetExitCodeProcess(h: HANDLE, code: *mut DWORD) -> BOOL;
    pub fn TerminateProcess(h: HANDLE, code: UINT) -> BOOL;
    pub fn CreateProcessW(
        app: *const u16,
        cmd: *mut u16,
        pa: *const SECURITY_ATTRIBUTES,
        ta: *const SECURITY_ATTRIBUTES,
        inherit: BOOL,
        flags: DWORD,
        env: *mut c_void,
        cwd: *const u16,
        si: *const STARTUPINFOW,
        pi: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    pub fn InitializeProcThreadAttributeList(list: *mut c_void, count: DWORD, flags: DWORD, size: *mut usize) -> BOOL;
    pub fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: DWORD,
        attr: usize,
        value: *mut c_void,
        size: usize,
        prev: *mut c_void,
        ret: *mut usize,
    ) -> BOOL;
    pub fn DeleteProcThreadAttributeList(list: *mut c_void);
    pub fn CreatePseudoConsole(size: COORD, input: HANDLE, output: HANDLE, flags: DWORD, pc: *mut HPCON) -> HRESULT;
    pub fn ResizePseudoConsole(pc: HPCON, size: COORD) -> HRESULT;
    pub fn ClosePseudoConsole(pc: HPCON);
    pub fn CreateNamedPipeW(
        name: *const u16,
        open_mode: DWORD,
        pipe_mode: DWORD,
        max_instances: DWORD,
        out_size: DWORD,
        in_size: DWORD,
        timeout: DWORD,
        sa: *const SECURITY_ATTRIBUTES,
    ) -> HANDLE;
    pub fn ConnectNamedPipe(h: HANDLE, ov: *mut c_void) -> BOOL;
    pub fn DisconnectNamedPipe(h: HANDLE) -> BOOL;
    pub fn WaitNamedPipeW(name: *const u16, timeout: DWORD) -> BOOL;
    pub fn CreateFileW(
        name: *const u16,
        access: DWORD,
        share: DWORD,
        sa: *const SECURITY_ATTRIBUTES,
        disposition: DWORD,
        flags: DWORD,
        template: HANDLE,
    ) -> HANDLE;
    pub fn CreateMutexW(sa: *const SECURITY_ATTRIBUTES, owner: BOOL, name: *const u16) -> HANDLE;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn LocalFree(h: HLOCAL) -> HLOCAL;
    pub fn GetTickCount64() -> u64;
    pub fn GetOverlappedResult(
        h: HANDLE,
        ov: *const OVERLAPPED,
        transferred: *mut DWORD,
        wait: BOOL,
    ) -> BOOL;
    pub fn CancelIoEx(h: HANDLE, ov: *const OVERLAPPED) -> BOOL;
    /// 完成端口：所有窗格输出共用一个端口 + 一个工作线程。
    pub fn CreateIoCompletionPort(
        file: HANDLE,
        existing: HANDLE,
        key: usize,
        threads: u32,
    ) -> HANDLE;
    pub fn GetQueuedCompletionStatus(
        port: HANDLE,
        transferred: *mut u32,
        key: *mut usize,
        overlapped: *mut *mut OVERLAPPED,
        timeout: DWORD,
    ) -> BOOL;
    /// 线程池等待：子进程退出 / 关闭事件回调，不需要每个窗格各起一个线程。
    pub fn RegisterWaitForSingleObject(
        wait: *mut HANDLE,
        handle: HANDLE,
        callback: unsafe extern "system" fn(*mut c_void, u8),
        context: *mut c_void,
        timeout: DWORD,
        flags: DWORD,
    ) -> BOOL;
    pub fn UnregisterWaitEx(wait: HANDLE, event: HANDLE) -> BOOL;
    pub fn ResetEvent(h: HANDLE) -> BOOL;
    /// 注册/移除控制台控制事件处理函数；Shell 用它忽略自身收到的 Ctrl+C。
    pub fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(DWORD) -> BOOL>,
        add: BOOL,
    ) -> BOOL;
    /// FILETIME（100 纳秒，自 1601）转本地系统时间，供 `dir` 显示修改时间。
    pub fn FileTimeToLocalFileTime(ft: *const u64, local: *mut u64) -> BOOL;
    pub fn FileTimeToSystemTime(ft: *const u64, st: *mut SYSTEMTIME) -> BOOL;
    pub fn GlobalAlloc(flags: UINT, bytes: usize) -> HANDLE;
    pub fn GlobalLock(mem: HANDLE) -> *mut c_void;
    pub fn GlobalUnlock(mem: HANDLE) -> BOOL;
    pub fn GlobalFree(mem: HANDLE) -> HANDLE;
    /// 读取 / 设置控制台窗口字体（受 conhost 可用字体限制）。
    pub fn GetCurrentConsoleFontEx(
        h: HANDLE,
        maximum: BOOL,
        info: *mut CONSOLE_FONT_INFOEX,
    ) -> BOOL;
    pub fn SetCurrentConsoleFontEx(
        h: HANDLE,
        maximum: BOOL,
        info: *const CONSOLE_FONT_INFOEX,
    ) -> BOOL;
}

// ---------- user32（剪贴板与窗口热键） ----------

pub const WM_HOTKEY: UINT = 0x0312;
pub const MOD_ALT: UINT = 0x0001;
pub const MOD_CONTROL: UINT = 0x0002;
pub const MOD_SHIFT: UINT = 0x0004;
pub const MOD_WIN: UINT = 0x0008;
pub const MOD_NOREPEAT: UINT = 0x4000;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_MAXIMIZE: i32 = 3;
pub const SW_RESTORE: i32 = 9;
pub const HWND_TOPMOST: HANDLE = -1isize as HANDLE;
pub const HWND_NOTOPMOST: HANDLE = -2isize as HANDLE;
pub const SWP_NOSIZE: UINT = 0x0001;
pub const SWP_NOMOVE: UINT = 0x0002;
pub const SWP_NOACTIVATE: UINT = 0x0010;
pub const SWP_SHOWWINDOW: UINT = 0x0040;

#[link(name = "user32")]
extern "system" {
    pub fn OpenClipboard(owner: HANDLE) -> BOOL;
    pub fn CloseClipboard() -> BOOL;
    pub fn EmptyClipboard() -> BOOL;
    pub fn GetClipboardData(format: UINT) -> HANDLE;
    pub fn SetClipboardData(format: UINT, mem: HANDLE) -> HANDLE;
    /// 注册自定义剪贴板格式（如 `HTML Format`），返回格式 ID。
    pub fn RegisterClipboardFormatW(name: *const u16) -> UINT;
    /// 通知读屏软件：窗口内容变了。
    pub fn NotifyWinEvent(event: DWORD, hwnd: HANDLE, object: i32, child: i32);
    /// 注册全局热键；`hWnd` 为空时消息发到注册热键的线程队列。
    pub fn RegisterHotKey(hwnd: HANDLE, id: i32, modifiers: UINT, vk: UINT) -> BOOL;
    pub fn UnregisterHotKey(hwnd: HANDLE, id: i32) -> BOOL;
    pub fn GetMessageW(msg: *mut MSG, hwnd: HANDLE, min: UINT, max: UINT) -> BOOL;
    pub fn IsWindowVisible(hwnd: HANDLE) -> BOOL;
    pub fn IsIconic(hwnd: HANDLE) -> BOOL;
    pub fn ShowWindow(hwnd: HANDLE, cmd: i32) -> BOOL;
    pub fn SetForegroundWindow(hwnd: HANDLE) -> BOOL;
    pub fn BringWindowToTop(hwnd: HANDLE) -> BOOL;
    pub fn SetWindowPos(
        hwnd: HANDLE,
        after: HANDLE,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: UINT,
    ) -> BOOL;
}

// ---------- advapi32 ----------

#[link(name = "advapi32")]
extern "system" {
    pub fn OpenProcessToken(process: HANDLE, access: DWORD, token: *mut HANDLE) -> BOOL;
    pub fn GetTokenInformation(
        token: HANDLE,
        class: u32,
        info: *mut c_void,
        len: DWORD,
        ret_len: *mut DWORD,
    ) -> BOOL;
    pub fn ConvertSidToStringSidW(sid: *mut c_void, out: *mut *mut u16) -> BOOL;
    pub fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        rev: DWORD,
        out: *mut *mut c_void,
        size: *mut DWORD,
    ) -> BOOL;
    // 注册表：右键菜单 / 开始菜单 / 默认终端检测（`platform::integration`）。
    pub fn RegOpenKeyExW(
        key: HANDLE,
        sub: *const u16,
        options: DWORD,
        sam: DWORD,
        out: *mut HANDLE,
    ) -> i32;
    pub fn RegCreateKeyExW(
        key: HANDLE,
        sub: *const u16,
        reserved: DWORD,
        class: *const u16,
        options: DWORD,
        sam: DWORD,
        security: *const c_void,
        out: *mut HANDLE,
        disposition: *mut DWORD,
    ) -> i32;
    pub fn RegSetValueExW(
        key: HANDLE,
        name: *const u16,
        reserved: DWORD,
        ty: DWORD,
        data: *const u8,
        len: DWORD,
    ) -> i32;
    pub fn RegQueryValueExW(
        key: HANDLE,
        name: *const u16,
        reserved: *mut DWORD,
        ty: *mut DWORD,
        data: *mut u8,
        len: *mut DWORD,
    ) -> i32;
    pub fn RegDeleteTreeW(key: HANDLE, sub: *const u16) -> i32;
    pub fn RegDeleteValueW(key: HANDLE, name: *const u16) -> i32;
    pub fn RegCloseKey(key: HANDLE) -> i32;
}

/// 注册表根键（`HKEY_CURRENT_USER` 的伪句柄）。
pub const HKEY_CURRENT_USER: HANDLE = 0x8000_0001u32 as usize as HANDLE;
pub const KEY_READ: DWORD = 0x0002_0019;
pub const KEY_WRITE: DWORD = 0x0002_0006;
pub const REG_SZ: DWORD = 1;
/// 可展开字符串（PATH 等环境变量通常用这个类型）。
pub const REG_EXPAND_SZ: DWORD = 2;
/// `SHCNE_ASSOCCHANGED`
pub const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
/// `SHCNF_IDLIST`
pub const SHCNF_IDLIST: u32 = 0;

// ---------- ole32（开始菜单快捷方式用 IShellLink） ----------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
    pub fn CoCreateInstance(
        clsid: *const Guid,
        outer: *mut c_void,
        context: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
    pub fn CoUninitialize();
}

pub const COINIT_APARTMENTTHREADED: u32 = 0x2;
pub const CLSCTX_LOCAL_SERVER: u32 = 0x4;
pub const CLSCTX_INPROC_SERVER: u32 = 0x1;

// ---------- ntdll ----------

#[link(name = "ntdll")]
extern "system" {
    pub fn RtlGetVersion(info: *mut RTL_OSVERSIONINFOW) -> NTSTATUS;
}

#[link(name = "shell32")]
extern "system" {
    pub fn ShellExecuteW(
        hwnd: HANDLE,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> HANDLE;
    /// 允许窗口接收拖放文件（之后会收到 `WM_DROPFILES`）。
    pub fn DragAcceptFiles(hwnd: HANDLE, accept: BOOL);
    /// 取拖放的文件：`index == 0xFFFFFFFF` 返回数量，否则写路径到 `file`。
    pub fn DragQueryFileW(drop: HANDLE, index: UINT, file: *mut u16, size: UINT) -> UINT;
    pub fn DragFinish(drop: HANDLE);
    /// 通知资源管理器：文件关联 / 右键菜单已变化。
    pub fn SHChangeNotify(event: i32, flags: u32, item1: *const c_void, item2: *const c_void);
}

#[link(name = "kernel32")]
extern "system" {
    /// 动态加载 DLL（背景图片用的 gdiplus.dll 就是运行时按需加载的）。
    pub fn LoadLibraryW(name: *const u16) -> HANDLE;
    pub fn GetProcAddress(module: HANDLE, name: *const u8) -> *mut c_void;
    pub fn FreeLibrary(module: HANDLE) -> BOOL;
}

// ---------- 窗口 / GDI / 字体（GUI 后端） ----------

pub type HINSTANCE = HANDLE;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;

/// 矩形（RECT）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// 尺寸（SIZE）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SIZE {
    pub cx: i32,
    pub cy: i32,
}

/// `WM_COPYDATA` 的载荷描述（COPYDATASTRUCT）。
#[repr(C)]
pub struct COPYDATASTRUCT {
    /// 调用方自定义的标识（本程序用 `SCTR`）。
    pub dwData: usize,
    pub cbData: u32,
    pub lpData: *mut c_void,
}

/// 绘制上下文（PAINTSTRUCT）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PAINTSTRUCT {
    pub hdc: HANDLE,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}

impl Default for PAINTSTRUCT {
    fn default() -> Self {
        PAINTSTRUCT {
            hdc: std::ptr::null_mut(),
            fErase: 0,
            rcPaint: RECT::default(),
            fRestore: 0,
            fIncUpdate: 0,
            rgbReserved: [0; 32],
        }
    }
}

/// 窗口类（WNDCLASSEXW）。
#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: UINT,
    pub style: UINT,
    pub lpfnWndProc: Option<unsafe extern "system" fn(HANDLE, UINT, WPARAM, LPARAM) -> LRESULT>,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HINSTANCE,
    pub hIcon: HANDLE,
    pub hCursor: HANDLE,
    pub hbrBackground: HANDLE,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HANDLE,
}

impl Default for WNDCLASSEXW {
    fn default() -> Self {
        WNDCLASSEXW {
            cbSize: 0,
            style: 0,
            lpfnWndProc: None,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: std::ptr::null_mut(),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: std::ptr::null(),
            hIconSm: std::ptr::null_mut(),
        }
    }
}

/// 字体描述（LOGFONTW）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LOGFONTW {
    pub lfHeight: i32,
    pub lfWidth: i32,
    pub lfEscapement: i32,
    pub lfOrientation: i32,
    pub lfWeight: i32,
    pub lfItalic: u8,
    pub lfUnderline: u8,
    pub lfStrikeOut: u8,
    pub lfCharSet: u8,
    pub lfOutPrecision: u8,
    pub lfClipPrecision: u8,
    pub lfQuality: u8,
    pub lfPitchAndFamily: u8,
    pub lfFaceName: [u16; 32],
}

/// 字体度量（TEXTMETRICW，布局与 Windows SDK 一致）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TEXTMETRICW {
    pub tmHeight: i32,
    pub tmAscent: i32,
    pub tmDescent: i32,
    pub tmInternalLeading: i32,
    pub tmExternalLeading: i32,
    pub tmAveCharWidth: i32,
    pub tmMaxCharWidth: i32,
    pub tmWeight: i32,
    pub tmOverhang: i32,
    pub tmDigitizedAspectX: i32,
    pub tmDigitizedAspectY: i32,
    pub tmFirstChar: u16,
    pub tmLastChar: u16,
    pub tmDefaultChar: u16,
    pub tmBreakChar: u16,
    pub tmItalic: u8,
    pub tmUnderlined: u8,
    pub tmStruckOut: u8,
    pub tmPitchAndFamily: u8,
    pub tmCharSet: u8,
}

/// 位图信息头（BITMAPINFOHEADER）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

/// 调色板项（RGBQUAD）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RGBQUAD {
    pub rgbBlue: u8,
    pub rgbGreen: u8,
    pub rgbRed: u8,
    pub rgbReserved: u8,
}

/// 位图信息（BITMAPINFO）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [RGBQUAD; 1],
}

impl Default for BITMAPINFO {
    fn default() -> Self {
        BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER::default(),
            bmiColors: [RGBQUAD::default(); 1],
        }
    }
}

// 窗口消息
pub const WM_CLOSE: UINT = 0x0010;
pub const WM_DESTROY: UINT = 0x0002;
pub const WM_PAINT: UINT = 0x000F;
pub const WM_SIZE: UINT = 0x0005;
/// 自绘标题栏：客户区覆盖整个窗口，并自行处理边缘缩放与标题栏命中。
pub const WM_NCCALCSIZE: UINT = 0x0083;
pub const WM_NCHITTEST: UINT = 0x0084;
pub const WM_NCMOUSEMOVE: UINT = 0x00A0;
/// 非客户区左键按下/抬起/双击：自绘标题栏按钮（最小化/最大化/关闭）靠它触发。
pub const WM_NCLBUTTONDOWN: UINT = 0x00A1;
pub const WM_NCLBUTTONUP: UINT = 0x00A2;
pub const WM_NCLBUTTONDBLCLK: UINT = 0x00A3;
pub const WM_KEYDOWN: UINT = 0x0100;
pub const WM_KEYUP: UINT = 0x0101;
pub const WM_CHAR: UINT = 0x0102;
pub const WM_SYSKEYDOWN: UINT = 0x0104;
pub const WM_SYSKEYUP: UINT = 0x0105;
pub const WM_MOUSEMOVE: UINT = 0x0200;
pub const WM_LBUTTONDOWN: UINT = 0x0201;
pub const WM_LBUTTONUP: UINT = 0x0202;
pub const WM_LBUTTONDBLCLK: UINT = 0x0203;
pub const WM_RBUTTONDOWN: UINT = 0x0204;
pub const WM_RBUTTONUP: UINT = 0x0205;
pub const WM_MBUTTONDOWN: UINT = 0x0207;
pub const WM_MBUTTONUP: UINT = 0x0208;
pub const WM_MOUSEWHEEL: UINT = 0x020A;
pub const WM_MOUSEHWHEEL: UINT = 0x020E;
/// 拖放文件（配合 `DragAcceptFiles`）。
pub const WM_DROPFILES: UINT = 0x0233;
pub const WM_SETFOCUS: UINT = 0x0007;
pub const WM_KILLFOCUS: UINT = 0x0008;
/// 无障碍：读屏软件通过 `WM_GETTEXT` 取窗口文本。
pub const WM_GETTEXT: UINT = 0x000D;
pub const WM_GETTEXTLENGTH: UINT = 0x000E;
pub const WM_GETOBJECT: UINT = 0x003D;
/// 跨进程传一小段只读数据（CLI → 已运行窗口的控制命令）。
pub const WM_COPYDATA: UINT = 0x004A;
pub const WM_ERASEBKGND: UINT = 0x0014;
pub const WM_SETCURSOR: UINT = 0x0020;
pub const WM_TIMER: UINT = 0x0113;
// 输入法消息
pub const WM_IME_STARTCOMPOSITION: UINT = 0x010D;
pub const WM_IME_ENDCOMPOSITION: UINT = 0x010E;
pub const WM_IME_COMPOSITION: UINT = 0x010F;
pub const WM_IME_SETCONTEXT: UINT = 0x0281;
pub const WM_IME_CHAR: UINT = 0x0286;
/// `ImmGetCompositionStringW` 的索引：组字串 / 已上屏结果。
pub const GCS_COMPSTR: DWORD = 0x0008;
pub const GCS_RESULTSTR: DWORD = 0x0800;
/// `COMPOSITIONFORM.dwStyle`：按客户区坐标定位候选窗。
pub const CFS_POINT: DWORD = 0x0002;
/// `CANDIDATEFORM.dwStyle`：`rcArea` 是输入法应当避开的区域（候选窗贴到光标下方）。
pub const CFS_EXCLUDE: DWORD = 0x0080;
/// `WM_IME_SETCONTEXT.lParam`：系统默认的组字窗（我们自己画，需要去掉这一位）。
pub const ISC_SHOWUICOMPOSITIONWINDOW: isize = 0x8000_0000u32 as isize;
/// 自定义消息起点；`WM_APP + 1` 表示「后台有新输出，请重绘」。
pub const WM_APP: UINT = 0x8000;
pub const WM_APP_FRAME: UINT = WM_APP + 1;

pub const WS_OVERLAPPEDWINDOW: DWORD = 0x00CF_0000;
/// 全屏时使用的无边框窗口样式。
pub const WS_POPUP: DWORD = 0x8000_0000;
pub const WS_VISIBLE: DWORD = 0x1000_0000;
/// `Get/SetWindowLongPtrW` 的窗口样式索引。
pub const GWL_STYLE: i32 = -16;
/// `SetWindowPos` 的「样式已改，重算非客户区」标志。
pub const SWP_FRAMECHANGED: UINT = 0x0020;
/// `GetSystemMetrics` 的主屏尺寸索引。
pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;
/// `Get/SetWindowLongPtrW` 的扩展样式索引。
pub const GWL_EXSTYLE: i32 = -20;
pub const WS_EX_LAYERED: isize = 0x0008_0000;
pub const LWA_ALPHA: DWORD = 0x0000_0002;
/// `UpdateLayeredWindow` 的标志与混合常量。
pub const ULW_ALPHA: u32 = 0x0000_0002;
pub const AC_SRC_OVER: u8 = 0x00;
pub const AC_SRC_ALPHA: u8 = 0x01;
pub const CS_VREDRAW: UINT = 0x0001;
pub const CS_HREDRAW: UINT = 0x0002;
/// 允许窗口收到 `WM_LBUTTONDBLCLK`（双击选词依赖它）。
pub const CS_DBLCLKS: UINT = 0x0008;
pub const CW_USEDEFAULT: i32 = -2147483648;
pub const IDC_ARROW: i32 = 32512;
pub const IDC_IBEAM: i32 = 32513;
pub const IDC_HAND: i32 = 32649;
pub const HTCLIENT: i32 = 1;
pub const HTCAPTION: i32 = 2;
pub const HTMINBUTTON: i32 = 8;
pub const HTMAXBUTTON: i32 = 9;
pub const HTLEFT: i32 = 10;
pub const HTRIGHT: i32 = 11;
pub const HTTOP: i32 = 12;
pub const HTTOPLEFT: i32 = 13;
pub const HTTOPRIGHT: i32 = 14;
pub const HTBOTTOM: i32 = 15;
pub const HTBOTTOMLEFT: i32 = 16;
pub const HTBOTTOMRIGHT: i32 = 17;
pub const HTCLOSE: i32 = 20;
/// 最大化时自绘标题栏需要留出的边框宽度（GetSystemMetrics 索引）。
pub const SM_CXSIZEFRAME: i32 = 32;
pub const SM_CYSIZEFRAME: i32 = 33;
pub const SM_CXPADDEDBORDER: i32 = 92;
/// WinUser.h 里 `SM_CYPADDEDBORDER` 就是 `SM_CXPADDEDBORDER`（同为 92）。
pub const SM_CYPADDEDBORDER: i32 = 92;

/// `WM_NCCALCSIZE` 的入参（自绘标题栏：客户区覆盖整个窗口）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NCCALCSIZE_PARAMS {
    pub rgrc: [RECT; 3],
    pub lppos: *mut c_void,
}
/// 无障碍通知：对象 ID 与事件号（MSAA/UIA 通用）。
pub const OBJID_CLIENT: i32 = -4;
pub const CHILDID_SELF: i32 = 0;
pub const EVENT_OBJECT_VALUECHANGE: DWORD = 0x800E;
pub const SRCCOPY: DWORD = 0x00CC_0020;
pub const DIB_RGB_COLORS: UINT = 0;
pub const TRANSPARENT: i32 = 1;
pub const FW_NORMAL: i32 = 400;
pub const FW_BOLD: i32 = 700;
pub const DEFAULT_CHARSET: DWORD = 1;
pub const CLEARTYPE_QUALITY: DWORD = 5;
pub const FIXED_PITCH: DWORD = 1;
pub const FF_MODERN: DWORD = 48;
pub const FILE_TYPE_CHAR: DWORD = 2;
pub const SIZE_MINIMIZED: usize = 1;
pub const ERROR_CLASS_ALREADY_EXISTS: DWORD = 1410;

// 键盘 / 鼠标状态
pub const VK_SHIFT: i32 = 0x10;
pub const VK_CONTROL: i32 = 0x11;
pub const VK_MENU: i32 = 0x12;
pub const VK_F4: u16 = 0x73;
pub const MK_LBUTTON: UINT = 0x0001;
pub const MK_RBUTTON: UINT = 0x0002;
pub const MK_SHIFT: UINT = 0x0004;
pub const MK_CONTROL: UINT = 0x0008;
pub const MK_MBUTTON: UINT = 0x0010;
pub const PM_REMOVE: UINT = 0x0001;

#[link(name = "user32")]
extern "system" {
    pub fn RegisterClassExW(klass: *const WNDCLASSEXW) -> u16;
    pub fn CreateWindowExW(
        ex_style: DWORD,
        class_name: *const u16,
        window_name: *const u16,
        style: DWORD,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: HANDLE,
        menu: HANDLE,
        instance: HINSTANCE,
        param: *mut c_void,
    ) -> HANDLE;
    pub fn DefWindowProcW(hwnd: HANDLE, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    pub fn PeekMessageW(
        msg: *mut MSG,
        hwnd: HANDLE,
        min: UINT,
        max: UINT,
        remove: UINT,
    ) -> BOOL;
    pub fn TranslateMessage(msg: *const MSG) -> BOOL;
    pub fn DispatchMessageW(msg: *const MSG) -> LRESULT;
    pub fn PostMessageW(hwnd: HANDLE, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> BOOL;
    pub fn PostQuitMessage(code: i32);
    pub fn DestroyWindow(hwnd: HANDLE) -> BOOL;
    pub fn GetClientRect(hwnd: HANDLE, rect: *mut RECT) -> BOOL;
    pub fn GetWindowRect(hwnd: HANDLE, rect: *mut RECT) -> BOOL;
    pub fn ScreenToClient(hwnd: HANDLE, point: *mut POINT) -> BOOL;
    pub fn IsZoomed(hwnd: HANDLE) -> BOOL;
    pub fn GetSystemMetrics(index: i32) -> i32;
    pub fn InvalidateRect(hwnd: HANDLE, rect: *const RECT, erase: BOOL) -> BOOL;
    pub fn BeginPaint(hwnd: HANDLE, paint: *mut PAINTSTRUCT) -> HANDLE;
    pub fn EndPaint(hwnd: HANDLE, paint: *const PAINTSTRUCT) -> BOOL;
    pub fn GetDC(hwnd: HANDLE) -> HANDLE;
    pub fn ReleaseDC(hwnd: HANDLE, dc: HANDLE) -> i32;
    /// 逐像素 alpha 呈现（分层窗口）：背景板模式下替代 `BitBlt`。
    pub fn UpdateLayeredWindow(
        hwnd: HANDLE,
        screen_dc: HANDLE,
        dst: *const POINT,
        size: *const SIZE,
        src_dc: HANDLE,
        src: *const POINT,
        color_key: u32,
        blend: *const BLENDFUNCTION,
        flags: u32,
    ) -> BOOL;
    pub fn SetFocus(hwnd: HANDLE) -> HANDLE;
    pub fn GetKeyState(vk: i32) -> i16;
    pub fn SetCapture(hwnd: HANDLE) -> HANDLE;
    pub fn ReleaseCapture() -> BOOL;
    pub fn SetWindowTextW(hwnd: HANDLE, text: *const u16) -> BOOL;
    pub fn GetWindowLongPtrW(hwnd: HANDLE, index: i32) -> isize;
    pub fn SetWindowLongPtrW(hwnd: HANDLE, index: i32, value: isize) -> isize;
    /// 分层窗口整体不透明度（`LWA_ALPHA`）。
    pub fn SetLayeredWindowAttributes(hwnd: HANDLE, key: DWORD, alpha: u8, flags: DWORD) -> BOOL;
    pub fn SetProcessDPIAware() -> BOOL;
    pub fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> HANDLE;
    pub fn SetCursor(cursor: HANDLE) -> HANDLE;
    pub fn ClientToScreen(hwnd: HANDLE, point: *mut POINT) -> BOOL;
    pub fn AdjustWindowRectEx(rect: *mut RECT, style: DWORD, menu: BOOL, ex_style: DWORD) -> BOOL;
    pub fn GetKeyboardState(state: *mut u8) -> BOOL;
    pub fn ToUnicodeEx(
        vk: UINT,
        scan: UINT,
        state: *const u8,
        buffer: *mut u16,
        count: i32,
        flags: UINT,
        layout: HANDLE,
    ) -> i32;
    pub fn GetKeyboardLayout(thread: DWORD) -> HANDLE;
    pub fn SetTimer(hwnd: HANDLE, id: usize, elapse: UINT, func: *mut c_void) -> usize;
    pub fn KillTimer(hwnd: HANDLE, id: usize) -> BOOL;
    pub fn GetWindowPlacement(hwnd: HANDLE, placement: *mut WINDOWPLACEMENT) -> BOOL;
    /// 按窗口类名查找顶层窗口（CLI 把命令发给已运行的 scterm 窗口）。
    pub fn FindWindowW(class: *const u16, title: *const u16) -> HANDLE;
    pub fn SendMessageW(hwnd: HANDLE, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    /// 广播系统设置变更（改 PATH 后通知资源管理器刷新环境变量）。
    pub fn SendMessageTimeoutW(
        hwnd: HANDLE,
        msg: UINT,
        wparam: WPARAM,
        lparam: LPARAM,
        flags: UINT,
        timeout: UINT,
        result: *mut usize,
    ) -> LRESULT;
}

/// `HWND_BROADCAST`
pub const HWND_BROADCAST: HANDLE = 0xFFFF as usize as HANDLE;
/// `WM_SETTINGCHANGE`
pub const WM_SETTINGCHANGE: UINT = 0x001A;
/// `SMTO_ABORTIFHUNG`
pub const SMTO_ABORTIFHUNG: UINT = 0x0002;

// ---------- imm32（输入法） ----------

/// 组字窗位置（COMPOSITIONFORM）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct COMPOSITIONFORM {
    pub dwStyle: DWORD,
    pub ptCurrentPos: POINT,
    pub rcArea: RECT,
}

/// 候选窗位置（CANDIDATEFORM）。`dwIndex` 取 0..=3，对应输入法可能打开的
/// 多个候选列表；`rcArea` 是候选窗要避开的矩形（通常就是组字条本身）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CANDIDATEFORM {
    pub dwIndex: DWORD,
    pub dwStyle: DWORD,
    pub ptCurrentPos: POINT,
    pub rcArea: RECT,
}

/// 窗口尺寸约束（MINMAXINFO）；自绘窗口用它限制最小拖动尺寸。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MINMAXINFO {
    pub ptReserved: POINT,
    pub ptMaxSize: POINT,
    pub ptMaxPosition: POINT,
    pub ptMinTrackSize: POINT,
    pub ptMaxTrackSize: POINT,
}

/// `WM_GETMINMAXINFO`
pub const WM_GETMINMAXINFO: UINT = 0x0024;

/// 窗口位置（WINDOWPLACEMENT）；`rcNormalPosition` 是还原后的矩形。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WINDOWPLACEMENT {
    pub length: UINT,
    pub flags: UINT,
    pub showCmd: UINT,
    pub ptMinPosition: POINT,
    pub ptMaxPosition: POINT,
    pub rcNormalPosition: RECT,
}

/// `WINDOWPLACEMENT.showCmd`：窗口最大化。
pub const SW_SHOWMAXIMIZED: UINT = 3;

#[link(name = "imm32")]
extern "system" {
    pub fn ImmGetContext(hwnd: HANDLE) -> HANDLE;
    pub fn ImmReleaseContext(hwnd: HANDLE, imc: HANDLE) -> BOOL;
    /// `index` 取 `GCS_COMPSTR` / `GCS_RESULTSTR`；返回**字节数**，buf 为空时只查询长度。
    pub fn ImmGetCompositionStringW(
        imc: HANDLE,
        index: DWORD,
        buf: *mut c_void,
        len: DWORD,
    ) -> i32;
    pub fn ImmSetCompositionWindow(imc: HANDLE, form: *const COMPOSITIONFORM) -> BOOL;
    /// 让系统候选窗贴着组字条出现（覆盖层里的文本框同样适用）。
    pub fn ImmSetCandidateWindow(imc: HANDLE, form: *const CANDIDATEFORM) -> BOOL;
}

#[link(name = "gdi32")]
extern "system" {
    pub fn CreateCompatibleDC(dc: HANDLE) -> HANDLE;
    pub fn DeleteDC(dc: HANDLE) -> BOOL;
    pub fn CreateDIBSection(
        dc: HANDLE,
        info: *const BITMAPINFO,
        usage: UINT,
        bits: *mut *mut c_void,
        section: HANDLE,
        offset: DWORD,
    ) -> HANDLE;
    pub fn SelectObject(dc: HANDLE, object: HANDLE) -> HANDLE;
    pub fn DeleteObject(object: HANDLE) -> BOOL;
    pub fn BitBlt(
        dst: HANDLE,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        src: HANDLE,
        src_x: i32,
        src_y: i32,
        rop: DWORD,
    ) -> BOOL;
    pub fn FillRect(dc: HANDLE, rect: *const RECT, brush: HANDLE) -> i32;
    pub fn CreateSolidBrush(color: u32) -> HANDLE;
    pub fn SetTextColor(dc: HANDLE, color: u32) -> u32;
    pub fn SetBkColor(dc: HANDLE, color: u32) -> u32;
    pub fn SetBkMode(dc: HANDLE, mode: i32) -> i32;
    pub fn ExtTextOutW(
        dc: HANDLE,
        x: i32,
        y: i32,
        options: UINT,
        rect: *const RECT,
        text: *const u16,
        count: UINT,
        dx: *const i32,
    ) -> BOOL;
    pub fn GetTextExtentPoint32W(dc: HANDLE, text: *const u16, count: i32, size: *mut SIZE) -> BOOL;
    pub fn GetTextMetricsW(dc: HANDLE, metrics: *mut TEXTMETRICW) -> BOOL;
    pub fn GetTextFaceW(dc: HANDLE, count: i32, face: *mut u16) -> i32;
    pub fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: DWORD,
        underline: DWORD,
        strike_out: DWORD,
        charset: DWORD,
        out_precision: DWORD,
        clip_precision: DWORD,
        quality: DWORD,
        pitch_and_family: DWORD,
        face: *const u16,
    ) -> HANDLE;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    pub fn GetFileType(handle: HANDLE) -> DWORD;
}

// ---------- 工具函数 ----------

/// 转为以 `\0` 结尾的 UTF-16 缓冲区，供 W 系列 API 使用。
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 从以 `\0` 结尾的 UTF-16 指针读取 Rust 字符串。
///
/// # Safety
/// 指针必须指向合法的、以 `\0` 结尾的 UTF-16 数据。
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

pub fn last_error() -> DWORD {
    unsafe { GetLastError() }
}

/// 系统是否安装了指定字体（用 GDI 实际选中的字面判断；缺字体会静默回退）。
pub fn font_exists(face: &str) -> bool {
    if face.trim().is_empty() {
        return false;
    }
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return false;
        }
        let name = wide(face);
        let font = CreateFontW(
            -12,
            0,
            0,
            0,
            FW_NORMAL,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            0,
            0,
            CLEARTYPE_QUALITY,
            FIXED_PITCH | FF_MODERN,
            name.as_ptr(),
        );
        if font.is_null() {
            DeleteDC(dc);
            return false;
        }
        let old = SelectObject(dc, font);
        let mut buffer = [0u16; 64];
        let count = GetTextFaceW(dc, buffer.len() as i32, buffer.as_mut_ptr());
        SelectObject(dc, old);
        DeleteObject(font);
        DeleteDC(dc);
        if count <= 1 {
            return false;
        }
        let actual = String::from_utf16_lossy(&buffer[..count as usize - 1]);
        actual.eq_ignore_ascii_case(face.trim())
    }
}

/// 用系统默认程序打开 URI / 路径（OSC 8 链接）。返回是否成功。
pub fn shell_open(target: &str) -> bool {
    unsafe {
        let op = wide("open");
        let file = wide(target);
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
        result as isize > 32
    }
}
