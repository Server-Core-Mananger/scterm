//! 无障碍：`WM_GETOBJECT(OBJID_CLIENT)` 返回手写的 MSAA `IAccessible` 对象。
//!
//! 读屏软件（Narrator / NVDA / UIA 客户端）通过 MSAA→UIA 桥接拿到窗口的
//! 角色（文本）、状态（可聚焦/已聚焦/只读）、名称（窗口标题）与值（可见文本）。
//! 文本由 `GuiState::draw` 每帧写入全局缓存，因此 COM 方法从任意线程调用都安全。
//!
//! 只实现 `IUnknown` / `IDispatch` / `IAccessible` 三个接口，其余成员返回
//! `S_FALSE` / `E_NOTIMPL`，与「终端是一大块只读文本」的语义一致。

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::win32::{HANDLE, LRESULT, WPARAM};

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// {00000000-0000-0000-C000-000000000046}
const IID_IUNKNOWN: Guid = Guid {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

/// {00020400-0000-0000-C000-000000000046}
const IID_IDISPATCH: Guid = Guid {
    data1: 0x0002_0400,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

/// {618736E0-3C3D-11CF-810C-00AA00389B71}
const IID_IACCESSIBLE: Guid = Guid {
    data1: 0x6187_36E0,
    data2: 0x3C3D,
    data3: 0x11CF,
    data4: [0x81, 0x0C, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_NOTIMPL: i32 = -2147467263; // 0x80004001
const E_INVALIDARG: i32 = -2147024809; // 0x80070057
const E_OUTOFMEMORY: i32 = -2147024882; // 0x8007000E
const DISP_E_MEMBERNOTFOUND: i32 = -2147352573; // 0x80020003
const DISP_E_UNKNOWNNAME: i32 = -2147352570; // 0x80020006

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;

const ROLE_SYSTEM_TEXT: i32 = 42;
const STATE_SYSTEM_FOCUSED: i32 = 0x0000_0004;
const STATE_SYSTEM_FOCUSABLE: i32 = 0x0010_0000;
const STATE_SYSTEM_READONLY: i32 = 0x0000_0040;

/// 供 COM 方法读取的最新可见文本、标题与聚焦状态。
static TEXT: Mutex<String> = Mutex::new(String::new());
static TITLE: Mutex<String> = Mutex::new(String::new());
static FOCUSED: AtomicBool = AtomicBool::new(false);

/// 每帧更新（GUI 主线程调用）。读屏软件从任意线程读取的都是最近一帧的内容。
pub fn update(text: &str, title: Option<&str>, focused: bool) {
    if let Ok(mut slot) = TEXT.lock() {
        if slot.as_str() != text {
            slot.clear();
            slot.push_str(text);
        }
    }
    if let Some(title) = title {
        if let Ok(mut slot) = TITLE.lock() {
            if slot.as_str() != title {
                slot.clear();
                slot.push_str(title);
            }
        }
    }
    FOCUSED.store(focused, Ordering::Relaxed);
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
}

/// GUI 线程启动时调用：MSAA 的 `LresultFromObject` 需要在线程已初始化 COM 后才能封送。
pub fn init_com() {
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    unsafe {
        CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
    }
}

/// 聚焦状态变化（`WM_SETFOCUS` / `WM_KILLFOCUS`）立即生效。
pub fn set_focused(focused: bool) {
    FOCUSED.store(focused, Ordering::Relaxed);
}

fn text_snapshot() -> String {
    TEXT.lock().map(|slot| slot.clone()).unwrap_or_default()
}

fn title_snapshot() -> String {
    TITLE.lock().map(|slot| slot.clone()).unwrap_or_default()
}

#[link(name = "oleacc")]
extern "system" {
    /// 把 COM 对象封送成 `WM_GETOBJECT` 的返回值。
    fn LresultFromObject(riid: *const Guid, wparam: WPARAM, punk: *mut c_void) -> LRESULT;
}

#[link(name = "oleaut32")]
extern "system" {
    fn SysAllocString(text: *const u16) -> *mut u16;
}

/// VARIANT 的最小映射（x64/x86 下 `vt` 在前 8 字节内，联合体从偏移 8 开始）。
#[repr(C)]
struct Variant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    value: usize,
}

impl Variant {
    fn empty() -> Variant {
        Variant {
            vt: VT_EMPTY,
            r1: 0,
            r2: 0,
            r3: 0,
            value: 0,
        }
    }

    fn i4(value: i32) -> Variant {
        Variant {
            vt: VT_I4,
            r1: 0,
            r2: 0,
            r3: 0,
            value: value as usize,
        }
    }

    /// BSTR 变体（调用方负责释放；空串退化为 VT_EMPTY）。
    fn bstr(text: &str) -> Variant {
        if text.is_empty() {
            return Variant::empty();
        }
        let wide = super::win32::wide(text);
        let bstr = unsafe { SysAllocString(wide.as_ptr()) };
        if bstr.is_null() {
            return Variant::empty();
        }
        Variant {
            vt: VT_BSTR,
            r1: 0,
            r2: 0,
            r3: 0,
            value: bstr as usize,
        }
    }
}

/// `varChild` 是否为 `CHILDID_SELF`（VT_I4 且值为 0，或省略参数时的 VT_EMPTY）。
unsafe fn is_self(var: *const Variant) -> bool {
    if var.is_null() {
        return true;
    }
    (*var).vt == VT_EMPTY || ((*var).vt == VT_I4 && (*var).value as i32 == 0)
}

fn system_state() -> i32 {
    let mut state = STATE_SYSTEM_FOCUSABLE | STATE_SYSTEM_READONLY;
    if FOCUSED.load(Ordering::Relaxed) {
        state |= STATE_SYSTEM_FOCUSED;
    }
    state
}

unsafe fn write_variant(out: *mut Variant, value: Variant) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = value;
    S_OK
}

/// 把 Rust 字符串封送成 BSTR；空串返回 `S_FALSE`（`*out` 置空）。
unsafe fn write_bstr(out: *mut *mut u16, text: &str) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = null_mut();
    if text.is_empty() {
        return S_FALSE;
    }
    let wide = super::win32::wide(text);
    let bstr = SysAllocString(wide.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    *out = bstr;
    S_OK
}

fn same_guid(a: &Guid, b: &Guid) -> bool {
    a.data1 == b.data1
        && a.data2 == b.data2
        && a.data3 == b.data3
        && a.data4 == b.data4
}

/// 读取以 NUL 结尾的 UTF-16 字符串（`LPOLESTR`）。
unsafe fn wide_to_string(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *text.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
}

/// IAccessible 成员的 DISPID（oleacc.h 中的负值约定）。
fn acc_disp_id(name: &str) -> Option<i32> {
    let name = name.to_ascii_lowercase();
    Some(match name.as_str() {
        "accparent" => -5000,
        "accchildcount" => -5001,
        "accchild" => -5002,
        "accname" => -5003,
        "accvalue" => -5004,
        "accdescription" => -5005,
        "accrole" => -5006,
        "accstate" => -5007,
        "acchelp" => -5008,
        "acchelptopic" => -5009,
        "acckeyboardshortcut" => -5010,
        "accfocus" => -5011,
        "accselection" => -5012,
        "accdefaultaction" => -5013,
        "accselect" => -5014,
        "acclocation" => -5015,
        "accnavigate" => -5016,
        "acchittest" => -5017,
        "accdodefaultaction" => -5018,
        _ => return None,
    })
}

#[repr(C)]
struct Accessible {
    vtbl: *const Vtbl,
    refs: AtomicUsize,
    hwnd: HANDLE,
}

/// `IAccessible` 虚表：IUnknown(3) + IDispatch(4) + IAccessible(21)。
#[repr(C)]
struct Vtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
    get_ids_of_names: unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        *mut *const u16,
        u32,
        u32,
        *mut i32,
    ) -> i32,
    invoke: unsafe extern "system" fn(
        *mut c_void,
        i32,
        *const Guid,
        u32,
        u16,
        *mut DispParams,
        *mut Variant,
        *mut c_void,
        *mut u32,
    ) -> i32,
    get_acc_parent: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    get_acc_child_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
    get_acc_child: unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut c_void) -> i32,
    get_acc_name: unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut u16) -> i32,
    get_acc_value: unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut u16) -> i32,
    get_acc_description:
        unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut u16) -> i32,
    get_acc_role: unsafe extern "system" fn(*mut c_void, *const Variant, *mut Variant) -> i32,
    get_acc_state: unsafe extern "system" fn(*mut c_void, *const Variant, *mut Variant) -> i32,
    get_acc_help: unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut u16) -> i32,
    get_acc_help_topic: unsafe extern "system" fn(
        *mut c_void,
        *mut *mut u16,
        *const Variant,
        *mut i32,
    ) -> i32,
    get_acc_keyboard_shortcut:
        unsafe extern "system" fn(*mut c_void, *const Variant, *mut *mut u16) -> i32,
    get_acc_focus: unsafe extern "system" fn(*mut c_void, *mut Variant) -> i32,
    get_acc_selection: unsafe extern "system" fn(*mut c_void, *mut Variant) -> i32,
    get_acc_default_action: unsafe extern "system" fn(
        *mut c_void,
        *const Variant,
        *mut *mut u16,
    ) -> i32,
    acc_select: unsafe extern "system" fn(*mut c_void, i32, *const Variant) -> i32,
    acc_location: unsafe extern "system" fn(
        *mut c_void,
        *mut i32,
        *mut i32,
        *mut i32,
        *mut i32,
        *const Variant,
    ) -> i32,
    acc_navigate:
        unsafe extern "system" fn(*mut c_void, i32, *const Variant, *mut Variant) -> i32,
    acc_hit_test: unsafe extern "system" fn(*mut c_void, i32, i32, *mut Variant) -> i32,
    acc_do_default_action: unsafe extern "system" fn(*mut c_void, *const Variant) -> i32,
    put_acc_name: unsafe extern "system" fn(*mut c_void, *const Variant, *const u16) -> i32,
    put_acc_value: unsafe extern "system" fn(*mut c_void, *const Variant, *const u16) -> i32,
}

fn object<'a>(this: *mut c_void) -> &'a mut Accessible {
    unsafe { &mut *(this as *mut Accessible) }
}

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = null_mut();
    let Some(iid) = riid.as_ref() else {
        return E_INVALIDARG;
    };
    if same_guid(iid, &IID_IUNKNOWN)
        || same_guid(iid, &IID_IDISPATCH)
        || same_guid(iid, &IID_IACCESSIBLE)
    {
        *out = this;
        add_ref(this);
        return S_OK;
    }
    // E_NOINTERFACE
    -2147467262
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    object(this).refs.fetch_add(1, Ordering::Relaxed) as u32 + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let refs = object(this).refs.fetch_sub(1, Ordering::AcqRel);
    if refs <= 1 {
        drop(Box::from_raw(this as *mut Accessible));
        return 0;
    }
    (refs - 1) as u32
}

unsafe extern "system" fn get_type_info_count(
    _this: *mut c_void,
    count: *mut u32,
) -> i32 {
    if count.is_null() {
        return E_INVALIDARG;
    }
    *count = 0;
    S_OK
}

unsafe extern "system" fn get_type_info(
    _this: *mut c_void,
    _index: u32,
    _lcid: u32,
    out: *mut *mut c_void,
) -> i32 {
    if !out.is_null() {
        *out = null_mut();
    }
    S_FALSE
}

unsafe extern "system" fn get_ids_of_names(
    _this: *mut c_void,
    _iid: *const Guid,
    names: *mut *const u16,
    count: u32,
    _lcid: u32,
    ids: *mut i32,
) -> i32 {
    if names.is_null() || ids.is_null() {
        return E_INVALIDARG;
    }
    if count == 0 {
        return S_OK;
    }
    let list = std::slice::from_raw_parts(names, count as usize);
    let mut hr = S_OK;
    for (index, name) in list.iter().enumerate() {
        match acc_disp_id(&wide_to_string(*name)) {
            Some(id) => *ids.add(index) = id,
            None => {
                *ids.add(index) = -1;
                hr = DISP_E_UNKNOWNNAME;
            }
        }
    }
    hr
}

/// `IDispatch::Invoke` 的入参（`DISPPARAMS`）。
#[repr(C)]
struct DispParams {
    rgvarg: *mut Variant,
    rgdispid_named: *mut i32,
    c_args: u32,
    c_named_args: u32,
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn invoke(
    _this: *mut c_void,
    member: i32,
    _iid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut DispParams,
    result: *mut Variant,
    _except: *mut c_void,
    _arg_err: *mut u32,
) -> i32 {
    if result.is_null() {
        return E_INVALIDARG;
    }
    *result = Variant::empty();
    // 自动化客户端（VBScript / PowerShell / UIA 桥）走 IDispatch 时也能读到文本。
    let value = match member {
        // 无对应值或写操作的成员：返回空变体（等价于 S_FALSE）。
        -5000 | -5002 | -5008 | -5009 | -5010 | -5012 | -5013 | -5015 | -5016 | -5017
        | -5018 => Variant::empty(),
        -5001 => Variant::i4(0),
        -5003 => Variant::bstr(&title_snapshot()),
        -5004 => Variant::bstr(&text_snapshot()),
        -5005 => Variant::bstr("终端可见文本"),
        -5006 => Variant::i4(ROLE_SYSTEM_TEXT),
        -5007 => Variant::i4(system_state()),
        -5011 => {
            if FOCUSED.load(Ordering::Relaxed) {
                Variant::i4(0)
            } else {
                Variant::empty()
            }
        }
        _ => return DISP_E_MEMBERNOTFOUND,
    };
    *result = value;
    S_OK
}

unsafe extern "system" fn get_acc_parent(_this: *mut c_void, out: *mut *mut c_void) -> i32 {
    if !out.is_null() {
        *out = null_mut();
    }
    S_FALSE
}

unsafe extern "system" fn get_acc_child_count(_this: *mut c_void, count: *mut i32) -> i32 {
    if count.is_null() {
        return E_INVALIDARG;
    }
    // 整窗只有一段文本，没有子元素。
    *count = 0;
    S_OK
}

unsafe extern "system" fn get_acc_child(
    _this: *mut c_void,
    _var: *const Variant,
    out: *mut *mut c_void,
) -> i32 {
    if !out.is_null() {
        *out = null_mut();
    }
    S_FALSE
}

unsafe extern "system" fn get_acc_name(
    _this: *mut c_void,
    var: *const Variant,
    out: *mut *mut u16,
) -> i32 {
    if !is_self(var) {
        return E_INVALIDARG;
    }
    write_bstr(out, &title_snapshot())
}

unsafe extern "system" fn get_acc_value(
    _this: *mut c_void,
    var: *const Variant,
    out: *mut *mut u16,
) -> i32 {
    if !is_self(var) {
        return E_INVALIDARG;
    }
    write_bstr(out, &text_snapshot())
}

unsafe extern "system" fn get_acc_description(
    _this: *mut c_void,
    var: *const Variant,
    out: *mut *mut u16,
) -> i32 {
    if !is_self(var) {
        return E_INVALIDARG;
    }
    write_bstr(out, "终端可见文本")
}

unsafe extern "system" fn get_acc_role(
    _this: *mut c_void,
    var: *const Variant,
    out: *mut Variant,
) -> i32 {
    if !is_self(var) {
        return E_INVALIDARG;
    }
    write_variant(out, Variant::i4(ROLE_SYSTEM_TEXT))
}

unsafe extern "system" fn get_acc_state(
    _this: *mut c_void,
    var: *const Variant,
    out: *mut Variant,
) -> i32 {
    if !is_self(var) {
        return E_INVALIDARG;
    }
    write_variant(out, Variant::i4(system_state()))
}

unsafe extern "system" fn get_acc_help(
    _this: *mut c_void,
    _var: *const Variant,
    out: *mut *mut u16,
) -> i32 {
    if !out.is_null() {
        *out = null_mut();
    }
    S_FALSE
}

unsafe extern "system" fn get_acc_help_topic(
    _this: *mut c_void,
    file: *mut *mut u16,
    _var: *const Variant,
    topic: *mut i32,
) -> i32 {
    if !file.is_null() {
        *file = null_mut();
    }
    if !topic.is_null() {
        *topic = 0;
    }
    S_FALSE
}

unsafe extern "system" fn get_acc_keyboard_shortcut(
    _this: *mut c_void,
    _var: *const Variant,
    out: *mut *mut u16,
) -> i32 {
    if !out.is_null() {
        *out = null_mut();
    }
    S_FALSE
}

unsafe extern "system" fn get_acc_focus(_this: *mut c_void, out: *mut Variant) -> i32 {
    if !FOCUSED.load(Ordering::Relaxed) {
        if !out.is_null() {
            *out = Variant::empty();
        }
        return S_FALSE;
    }
    write_variant(out, Variant::i4(0))
}

unsafe extern "system" fn get_acc_selection(_this: *mut c_void, out: *mut Variant) -> i32 {
    if !out.is_null() {
        *out = Variant::empty();
    }
    S_FALSE
}

unsafe extern "system" fn get_acc_default_action(
    _this: *mut c_void,
    _var: *const Variant,
    out: *mut *mut u16,
) -> i32 {
    if !out.is_null() {
        *out = null_mut();
    }
    S_FALSE
}

unsafe extern "system" fn acc_select(_this: *mut c_void, _flags: i32, _var: *const Variant) -> i32 {
    S_FALSE
}

unsafe extern "system" fn acc_location(
    this: *mut c_void,
    left: *mut i32,
    top: *mut i32,
    width: *mut i32,
    height: *mut i32,
    var: *const Variant,
) -> i32 {
    if !is_self(var) {
        return E_INVALIDARG;
    }
    let hwnd = object(this).hwnd;
    let mut rect = super::win32::RECT::default();
    if hwnd.is_null() || super::win32::GetClientRect(hwnd, &mut rect) == 0 {
        return S_FALSE;
    }
    let mut origin = super::win32::POINT { x: 0, y: 0 };
    if super::win32::ClientToScreen(hwnd, &mut origin) == 0 {
        return S_FALSE;
    }
    if !left.is_null() {
        *left = origin.x + rect.left;
    }
    if !top.is_null() {
        *top = origin.y + rect.top;
    }
    if !width.is_null() {
        *width = rect.right - rect.left;
    }
    if !height.is_null() {
        *height = rect.bottom - rect.top;
    }
    S_OK
}

unsafe extern "system" fn acc_navigate(
    _this: *mut c_void,
    _dir: i32,
    _start: *const Variant,
    out: *mut Variant,
) -> i32 {
    if !out.is_null() {
        *out = Variant::empty();
    }
    S_FALSE
}

unsafe extern "system" fn acc_hit_test(
    _this: *mut c_void,
    _x: i32,
    _y: i32,
    out: *mut Variant,
) -> i32 {
    // 整个客户区都是同一段文本。
    write_variant(out, Variant::i4(0))
}

unsafe extern "system" fn acc_do_default_action(
    _this: *mut c_void,
    _var: *const Variant,
) -> i32 {
    S_FALSE
}

unsafe extern "system" fn put_acc_name(
    _this: *mut c_void,
    _var: *const Variant,
    _text: *const u16,
) -> i32 {
    E_NOTIMPL
}

unsafe extern "system" fn put_acc_value(
    _this: *mut c_void,
    _var: *const Variant,
    _text: *const u16,
) -> i32 {
    E_NOTIMPL
}

static VTBL: Vtbl = Vtbl {
    query_interface,
    add_ref,
    release,
    get_type_info_count,
    get_type_info,
    get_ids_of_names,
    invoke,
    get_acc_parent,
    get_acc_child_count,
    get_acc_child,
    get_acc_name,
    get_acc_value,
    get_acc_description,
    get_acc_role,
    get_acc_state,
    get_acc_help,
    get_acc_help_topic,
    get_acc_keyboard_shortcut,
    get_acc_focus,
    get_acc_selection,
    get_acc_default_action,
    acc_select,
    acc_location,
    acc_navigate,
    acc_hit_test,
    acc_do_default_action,
    put_acc_name,
    put_acc_value,
};

/// `WM_GETOBJECT` 且 `lparam == OBJID_CLIENT` 时调用。
pub fn handle_getobject(hwnd: HANDLE, wparam: WPARAM) -> LRESULT {
    unsafe {
        let object = Box::into_raw(Box::new(Accessible {
            vtbl: &VTBL,
            refs: AtomicUsize::new(1),
            hwnd,
        }));
        let result = LresultFromObject(&IID_IACCESSIBLE, wparam, object as *mut c_void);
        // 交出去之后释放本地引用：`LresultFromObject` 已为客户端持有自己的引用。
        release(object as *mut c_void);
        if result < 0 {
            0
        } else {
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_i4_round_trip() {
        let var = Variant::i4(42);
        assert!(!unsafe { is_self(&var) });
        let var = Variant::i4(0);
        assert!(unsafe { is_self(&var) });
        assert_eq!(Variant::empty().vt, VT_EMPTY);
    }

    #[test]
    fn update_publishes_text_and_title() {
        update("hello", Some("标题"), true);
        assert_eq!(text_snapshot(), "hello");
        assert_eq!(title_snapshot(), "标题");
        assert!(FOCUSED.load(Ordering::Relaxed));
        update("", None, false);
        assert_eq!(text_snapshot(), "");
        assert_eq!(title_snapshot(), "标题");
        assert!(!FOCUSED.load(Ordering::Relaxed));
    }

    #[test]
    fn query_interface_accepts_known_iids() {
        let mut object = Accessible {
            vtbl: &VTBL,
            refs: AtomicUsize::new(1),
            hwnd: null_mut(),
        };
        let ptr = &mut object as *mut Accessible as *mut c_void;
        let mut out: *mut c_void = null_mut();
        let hr = unsafe { query_interface(ptr, &IID_IACCESSIBLE, &mut out) };
        assert_eq!(hr, S_OK);
        assert_eq!(out, ptr);
        let unknown = Guid {
            data1: 0xDEAD_BEEF,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        let hr = unsafe { query_interface(ptr, &unknown, &mut out) };
        assert_eq!(hr, -2147467262);
        assert!(out.is_null());
    }
}
