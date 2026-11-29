//! Windows 集成：默认终端检测、文件夹右键菜单、开始菜单快捷方式。
//!
//! 完整的「默认终端」接管需要 conhost 内部的 `ConsoleEstablishHandoff`
//! （本机 conhost.exe 并不导出），项目又是零依赖单 exe，所以这里采用
//! Windows Terminal 早期同款的替代方案：把 scterm 加进文件夹右键菜单与
//! 开始菜单，并只读检测系统当前默认终端用于设置页展示。

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use super::win32::{self, Guid, HANDLE};

/// 默认终端注册表位置（`HKCU\Console\%%Startup`）。
const STARTUP_KEY: &str = "Console\\%%Startup";
const DELEGATION_CONSOLE: &str = "DelegationConsole";
const DELEGATION_TERMINAL: &str = "DelegationTerminal";

/// Windows 控制台主机（conhost）的 CLSID。
const CONHOST_CLSID: &str = "{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}";

/// Windows Terminal 各发行通道的 console handoff CLSID。
const WT_CLSIDS: &[(&str, &str)] = &[
    ("{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}", "Windows Terminal"),
    ("{06EC847C-C0A5-46B8-92CB-7C92F6E35CD5}", "Windows Terminal 预览版"),
    ("{A854D02A-F2FE-44A5-BB24-D03F4CF830D4}", "Windows Terminal 金丝雀版"),
];

/// 右键菜单注册位置（目录、目录空白处、磁盘盘符）。
const MENU_KEYS: [(&str, &str); 3] = [
    ("Software\\Classes\\Directory\\shell\\scterm", "%1"),
    (
        "Software\\Classes\\Directory\\Background\\shell\\scterm",
        "%V",
    ),
    ("Software\\Classes\\Drive\\shell\\scterm", "%1"),
];

const APP_PATH_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\scterm.exe";

/// 用户环境变量（PATH 追加在这里，不用管理员权限）。
const ENV_KEY: &str = "Environment";

/// `scterm://` 协议注册位置。
const PROTOCOL_KEY: &str = "Software\\Classes\\scterm";

/// 脚本右键菜单：扩展名 → 交给 scterm 窗格执行的启动命令。
const SCRIPT_MENUS: [(&str, &str); 3] = [
    (
        "Software\\Classes\\SystemFileAssociations\\.ps1\\shell\\scterm",
        "powershell -NoExit -ExecutionPolicy Bypass -File",
    ),
    (
        "Software\\Classes\\SystemFileAssociations\\.cmd\\shell\\scterm",
        "cmd /k",
    ),
    (
        "Software\\Classes\\SystemFileAssociations\\.bat\\shell\\scterm",
        "cmd /k",
    ),
];

/// 系统当前默认终端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultTerminal {
    /// 未配置 / 全零 GUID：由 Windows 决定。
    WindowsDecides,
    /// Windows 控制台主机（conhost）。
    Conhost,
    /// Windows Terminal（发行通道名称）。
    WindowsTerminal(&'static str),
    /// 其他自定义 CLSID（原样展示）。
    Custom(String),
}

impl DefaultTerminal {
    pub fn label(&self) -> String {
        match self {
            DefaultTerminal::WindowsDecides => "由 Windows 决定".to_string(),
            DefaultTerminal::Conhost => "Windows 控制台主机".to_string(),
            DefaultTerminal::WindowsTerminal(name) => (*name).to_string(),
            DefaultTerminal::Custom(value) => format!("自定义（{value}）"),
        }
    }
}

/// 读取 `HKCU\Console\%%Startup` 判断当前默认终端。
pub fn current_default_terminal() -> DefaultTerminal {
    let console = query_string(win32::HKEY_CURRENT_USER, STARTUP_KEY, DELEGATION_CONSOLE);
    let terminal = query_string(win32::HKEY_CURRENT_USER, STARTUP_KEY, DELEGATION_TERMINAL);
    classify(
        console.as_deref().unwrap_or_default(),
        terminal.as_deref().unwrap_or_default(),
    )
}

/// 分离出来方便单测：GUID 对 → 默认终端分类。
fn classify(console: &str, terminal: &str) -> DefaultTerminal {
    let console = console.trim();
    let terminal = terminal.trim();
    if console.is_empty() || terminal.is_empty() || is_zero_guid(console) || is_zero_guid(terminal)
    {
        return DefaultTerminal::WindowsDecides;
    }
    if console.eq_ignore_ascii_case(CONHOST_CLSID) || terminal.eq_ignore_ascii_case(CONHOST_CLSID) {
        return DefaultTerminal::Conhost;
    }
    if let Some((_, name)) = WT_CLSIDS.iter().find(|(clsid, _)| {
        console.eq_ignore_ascii_case(clsid) || terminal.eq_ignore_ascii_case(clsid)
    }) {
        return DefaultTerminal::WindowsTerminal(name);
    }
    DefaultTerminal::Custom(format!("{console} / {terminal}"))
}

fn is_zero_guid(value: &str) -> bool {
    value
        .trim_matches(|ch| ch == '{' || ch == '}')
        .eq_ignore_ascii_case("00000000-0000-0000-0000-000000000000")
}

/// 是否已把 scterm 加进右键菜单。
pub fn integrated() -> bool {
    key_exists(win32::HKEY_CURRENT_USER, MENU_KEYS[0].0)
}

/// 开始菜单快捷方式路径。
pub fn start_menu_shortcut() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default();
    base.join("Microsoft\\Windows\\Start Menu\\Programs\\scterm.lnk")
}

/// 写入右键菜单 / PATH / 协议 / 脚本菜单 / App Paths / 开始菜单快捷方式。
pub fn apply() -> Result<Vec<String>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径：{e}"))?;
    let exe_text = exe.display().to_string();
    let quoted = format!("\"{exe_text}\"");
    let mut steps = Vec::new();
    for (path, arg) in MENU_KEYS {
        if !set_string(win32::HKEY_CURRENT_USER, path, "", "在 scterm 中打开") {
            return Err(format!("写入注册表失败：{path}"));
        }
        let _ = set_string(win32::HKEY_CURRENT_USER, path, "Icon", &exe_text);
        let command = format!("{quoted} -d \"{arg}\"");
        if !set_string(
            win32::HKEY_CURRENT_USER,
            &format!("{path}\\command"),
            "",
            &command,
        ) {
            return Err(format!("写入右键菜单命令失败：{path}"));
        }
    }
    steps.push("文件夹右键菜单".to_string());
    if set_string(win32::HKEY_CURRENT_USER, APP_PATH_KEY, "", &exe_text) {
        steps.push("App Paths".to_string());
    }
    if install_path(&exe_text) {
        steps.push("PATH".to_string());
    }
    install_protocol(&quoted)?;
    steps.push("scterm:// 协议".to_string());
    install_script_menus(&exe_text)?;
    steps.push("脚本右键".to_string());
    let link = start_menu_shortcut();
    if let Some(dir) = link.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    create_shortcut(&link, &exe_text)?;
    steps.push("开始菜单快捷方式".to_string());
    shell_notify();
    broadcast_env_change();
    Ok(steps)
}

/// 移除右键菜单、PATH、协议、脚本菜单、App Paths 与开始菜单快捷方式。
pub fn remove() -> Result<(), String> {
    for (path, _) in MENU_KEYS {
        delete_tree(win32::HKEY_CURRENT_USER, path);
    }
    delete_tree(win32::HKEY_CURRENT_USER, APP_PATH_KEY);
    delete_tree(win32::HKEY_CURRENT_USER, PROTOCOL_KEY);
    for (path, _) in SCRIPT_MENUS {
        delete_tree(win32::HKEY_CURRENT_USER, path);
    }
    remove_path();
    let link = start_menu_shortcut();
    if link.exists() {
        std::fs::remove_file(&link).map_err(|e| format!("删除快捷方式失败：{e}"))?;
    }
    shell_notify();
    broadcast_env_change();
    Ok(())
}

/// 把 exe 所在目录追加进用户 PATH（已存在时不动）。写入成功返回 true。
fn install_path(exe: &str) -> bool {
    let Some(dir) = Path::new(exe).parent() else {
        return false;
    };
    let dir_text = dir.display().to_string();
    let (current, ty) = read_value(win32::HKEY_CURRENT_USER, ENV_KEY, "Path").unwrap_or_default();
    if path_contains(&current, &dir_text) {
        return true;
    }
    let value = if current.trim().is_empty() {
        dir_text
    } else {
        format!("{};{}", current.trim_end_matches(';'), dir_text)
    };
    write_path(&value, ty)
}

/// 从用户 PATH 里移除 exe 所在目录。
fn remove_path() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let dir_text = dir.display().to_string();
    let Some((current, ty)) = read_value(win32::HKEY_CURRENT_USER, ENV_KEY, "Path") else {
        return;
    };
    if !path_contains(&current, &dir_text) {
        return;
    }
    let value = current
        .split(';')
        .filter(|part| !same_dir(part, &dir_text) && !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(";");
    if value.trim().is_empty() {
        delete_value(win32::HKEY_CURRENT_USER, ENV_KEY, "Path");
    } else {
        write_path(&value, ty);
    }
}

fn write_path(value: &str, existing_type: u32) -> bool {
    // 保留原有类型：REG_EXPAND_SZ 的 PATH 里可能含 %USERPROFILE% 等变量。
    let ty = if existing_type == win32::REG_EXPAND_SZ {
        win32::REG_EXPAND_SZ
    } else {
        win32::REG_SZ
    };
    set_string_typed(win32::HKEY_CURRENT_USER, ENV_KEY, "Path", value, ty)
}

fn path_contains(path: &str, dir: &str) -> bool {
    path.split(';').any(|part| same_dir(part, dir))
}

/// 目录比较：忽略大小写与末尾分隔符。
fn same_dir(a: &str, b: &str) -> bool {
    let norm = |text: &str| text.trim().trim_matches('"').trim_end_matches('\\').to_string();
    norm(a).eq_ignore_ascii_case(&norm(b))
}

/// 注册 `scterm://` 协议：`scterm://new?profile=cmd&cwd=D%3A%5Cwork`。
fn install_protocol(quoted: &str) -> Result<(), String> {
    let icon = format!("{quoted},0");
    let open = format!("{quoted} \"%1\"");
    let ok = set_string(
        win32::HKEY_CURRENT_USER,
        PROTOCOL_KEY,
        "",
        "URL:scterm Protocol",
    ) && set_string(
        win32::HKEY_CURRENT_USER,
        PROTOCOL_KEY,
        "URL Protocol",
        "",
    ) && set_string(
        win32::HKEY_CURRENT_USER,
        &format!("{PROTOCOL_KEY}\\DefaultIcon"),
        "",
        &icon,
    ) && set_string(
        win32::HKEY_CURRENT_USER,
        &format!("{PROTOCOL_KEY}\\shell\\open\\command"),
        "",
        &open,
    );
    if ok {
        Ok(())
    } else {
        Err("写入 scterm:// 协议失败".to_string())
    }
}

/// 脚本右键「在 scterm 中运行」：新窗口里用对应 shell 执行脚本。
fn install_script_menus(exe: &str) -> Result<(), String> {
    for (key, launcher) in SCRIPT_MENUS {
        let command = script_command(exe, launcher);
        if !set_string(win32::HKEY_CURRENT_USER, key, "", "在 scterm 中运行")
            || !set_string(win32::HKEY_CURRENT_USER, key, "Icon", exe)
            || !set_string(
                win32::HKEY_CURRENT_USER,
                &format!("{key}\\command"),
                "",
                &command,
            )
        {
            return Err(format!("写入脚本右键菜单失败：{key}"));
        }
    }
    Ok(())
}

/// `%1` 是脚本路径，`%W` 是资源管理器传入的工作目录。
///
/// 末尾补 `\.`：盘符根目录 `C:\` 直接放进引号会被命令行解析成转义引号。
fn script_command(exe: &str, launcher: &str) -> String {
    format!("\"{exe}\" --run \"{launcher} \\\"%1\\\"\" -d \"%W\\.\"")
}

fn shell_notify() {
    unsafe {
        win32::SHChangeNotify(
            win32::SHCNE_ASSOCCHANGED,
            win32::SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

/// 广播环境变量变更，让新开的资源管理器 / 终端拿到最新 PATH。
fn broadcast_env_change() {
    let env = win32::wide("Environment");
    unsafe {
        let _ = win32::SendMessageTimeoutW(
            win32::HWND_BROADCAST,
            win32::WM_SETTINGCHANGE,
            0,
            env.as_ptr() as isize,
            win32::SMTO_ABORTIFHUNG,
            1000,
            std::ptr::null_mut(),
        );
    }
}

// ---------- 注册表 ----------

unsafe fn wide_ptr(text: &str) -> Vec<u16> {
    win32::wide(text)
}

fn open_key(root: HANDLE, path: &str) -> Option<HANDLE> {
    unsafe {
        let path = wide_ptr(path);
        let mut key: HANDLE = std::ptr::null_mut();
        let status = win32::RegOpenKeyExW(root, path.as_ptr(), 0, win32::KEY_READ, &mut key);
        (status == 0 && !key.is_null()).then_some(key)
    }
}

fn create_key(root: HANDLE, path: &str) -> Option<HANDLE> {
    unsafe {
        let path = wide_ptr(path);
        let mut key: HANDLE = std::ptr::null_mut();
        let mut disposition = 0u32;
        let status = win32::RegCreateKeyExW(
            root,
            path.as_ptr(),
            0,
            std::ptr::null(),
            0,
            win32::KEY_WRITE,
            std::ptr::null(),
            &mut key,
            &mut disposition,
        );
        (status == 0 && !key.is_null()).then_some(key)
    }
}

pub fn key_exists(root: HANDLE, path: &str) -> bool {
    match open_key(root, path) {
        Some(key) => {
            unsafe {
                win32::RegCloseKey(key);
            }
            true
        }
        None => false,
    }
}

pub fn query_string(root: HANDLE, path: &str, name: &str) -> Option<String> {
    read_value(root, path, name).map(|(text, _)| text)
}

/// 读取字符串值，同时返回注册表类型（`REG_SZ` / `REG_EXPAND_SZ`）。
///
/// `REG_EXPAND_SZ` 原样返回，不展开 `%VAR%`：写回时要保持原值。
pub fn read_value(root: HANDLE, path: &str, name: &str) -> Option<(String, u32)> {
    unsafe {
        let key = open_key(root, path)?;
        let name = wide_ptr(name);
        let mut ty = 0u32;
        let mut len = 0u32;
        let mut status = win32::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        );
        if status != 0 || len == 0 {
            win32::RegCloseKey(key);
            return None;
        }
        let mut buffer = vec![0u8; len as usize];
        status = win32::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            buffer.as_mut_ptr(),
            &mut len,
        );
        win32::RegCloseKey(key);
        if status != 0 {
            return None;
        }
        let units: Vec<u16> = buffer[..len as usize]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let text = String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string();
        (!text.is_empty()).then_some((text, ty))
    }
}

pub fn set_string(root: HANDLE, path: &str, name: &str, value: &str) -> bool {
    set_string_typed(root, path, name, value, win32::REG_SZ)
}

/// 按指定类型写入字符串值（PATH 需要保留 `REG_EXPAND_SZ`）。
pub fn set_string_typed(root: HANDLE, path: &str, name: &str, value: &str, ty: u32) -> bool {
    unsafe {
        let Some(key) = create_key(root, path) else {
            return false;
        };
        let name = wide_ptr(name);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let status = win32::RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            ty,
            data.as_ptr() as *const u8,
            (data.len() * 2) as u32,
        );
        win32::RegCloseKey(key);
        status == 0
    }
}

pub fn delete_tree(root: HANDLE, path: &str) {
    unsafe {
        let path = wide_ptr(path);
        let _ = win32::RegDeleteTreeW(root, path.as_ptr());
    }
}

fn delete_value(root: HANDLE, path: &str, name: &str) {
    unsafe {
        let Some(key) = create_key(root, path) else {
            return;
        };
        let name = wide_ptr(name);
        let _ = win32::RegDeleteValueW(key, name.as_ptr());
        win32::RegCloseKey(key);
    }
}

// ---------- 开始菜单快捷方式（IShellLinkW + IPersistFile） ----------

unsafe fn vt(ptr: *mut c_void, index: usize) -> *const c_void {
    let table = *(ptr as *const *const *const c_void);
    *table.add(index)
}

unsafe fn release(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(ptr, 2));
    f(ptr);
}

fn create_shortcut(link: &Path, exe: &str) -> Result<(), String> {
    unsafe {
        let hr = win32::CoInitializeEx(
            std::ptr::null_mut(),
            win32::COINIT_APARTMENTTHREADED,
        );
        let result = (|| -> Result<(), String> {
            if hr < 0 {
                return Err(format!("COM 初始化失败：0x{:08X}", hr as u32));
            }
            // CLSID_ShellLink / IID_IShellLinkW。
            let clsid = Guid {
                data1: 0x0002_1401,
                data2: 0,
                data3: 0,
                data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
            };
            let iid_link = Guid {
                data1: 0x0002_14F9,
                data2: 0,
                data3: 0,
                data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
            };
            let mut shell_link: *mut c_void = std::ptr::null_mut();
            let status = win32::CoCreateInstance(
                &clsid,
                std::ptr::null_mut(),
                win32::CLSCTX_INPROC_SERVER,
                &iid_link,
                &mut shell_link,
            );
            if status < 0 || shell_link.is_null() {
                return Err(format!("创建快捷方式对象失败：0x{:08X}", status as u32));
            }
            let set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                std::mem::transmute(vt(shell_link, 20));
            let set_link_args: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                std::mem::transmute(vt(shell_link, 11));
            let set_workdir: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                std::mem::transmute(vt(shell_link, 9));
            let set_icon: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(vt(shell_link, 17));
            let set_desc: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                std::mem::transmute(vt(shell_link, 7));
            let exe_w = win32::wide(exe);
            set_path(shell_link, exe_w.as_ptr());
            set_link_args(shell_link, std::ptr::null());
            let workdir = Path::new(exe)
                .parent()
                .map(|dir| win32::wide(&dir.display().to_string()))
                .unwrap_or_default();
            if !workdir.is_empty() {
                set_workdir(shell_link, workdir.as_ptr());
            }
            set_icon(shell_link, exe_w.as_ptr(), 0);
            let desc = win32::wide("scterm");
            set_desc(shell_link, desc.as_ptr());

            let iid_persist = Guid {
                data1: 0x0000_010b,
                data2: 0,
                data3: 0,
                data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
            };
            let mut persist: *mut c_void = std::ptr::null_mut();
            let query: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
                std::mem::transmute(vt(shell_link, 0));
            let qhr = query(shell_link, &iid_persist, &mut persist);
            if qhr < 0 || persist.is_null() {
                release(shell_link);
                return Err(format!("获取 IPersistFile 失败：0x{:08X}", qhr as u32));
            }
            let save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(vt(persist, 6));
            let link_w = win32::wide(&link.display().to_string());
            let shr = save(persist, link_w.as_ptr(), 1);
            release(persist);
            release(shell_link);
            if shr < 0 {
                return Err(format!("保存快捷方式失败：0x{:08X}", shr as u32));
            }
            Ok(())
        })();
        if hr >= 0 {
            win32::CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_default_terminal_guids() {
        assert_eq!(
            classify("", ""),
            DefaultTerminal::WindowsDecides,
            "缺失值应由 Windows 决定"
        );
        assert_eq!(
            classify(
                "{00000000-0000-0000-0000-000000000000}",
                "{00000000-0000-0000-0000-000000000000}"
            ),
            DefaultTerminal::WindowsDecides
        );
        assert_eq!(
            classify(CONHOST_CLSID, CONHOST_CLSID),
            DefaultTerminal::Conhost
        );
        assert_eq!(
            classify(
                "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}",
                "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}"
            ),
            DefaultTerminal::WindowsTerminal("Windows Terminal")
        );
        assert!(matches!(
            classify("{11111111-2222-3333-4444-555555555555}", "{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}"),
            DefaultTerminal::Custom(_)
        ));
    }

    #[test]
    fn zero_guid_detection_accepts_braces_and_case() {
        assert!(is_zero_guid("{00000000-0000-0000-0000-000000000000}"));
        assert!(is_zero_guid("00000000-0000-0000-0000-000000000000"));
        assert!(!is_zero_guid(CONHOST_CLSID));
    }

    #[test]
    fn start_menu_shortcut_is_under_roaming_appdata() {
        let path = start_menu_shortcut();
        assert!(path.ends_with("scterm.lnk"));
        assert!(path
            .to_string_lossy()
            .contains("Microsoft\\Windows\\Start Menu\\Programs"));
    }

    #[test]
    fn path_entries_compare_case_insensitively() {
        assert!(path_contains("C:\\Windows;C:\\Tools\\", "c:\\tools"));
        assert!(path_contains("\"D:\\a b\"", "D:\\a b\\"));
        assert!(!path_contains("C:\\Windows;C:\\Tools", "C:\\Tool"));
    }

    #[test]
    fn script_command_quotes_script_path() {
        assert_eq!(
            script_command("C:\\bin\\scterm.exe", "cmd /k"),
            "\"C:\\bin\\scterm.exe\" --run \"cmd /k \\\"%1\\\"\" -d \"%W\\.\""
        );
    }

    #[test]
    #[ignore = "会写入当前用户 HKCU 注册表与开始菜单，需要手动运行"]
    fn apply_and_remove_roundtrip() {
        let exe_dir = std::env::current_exe()
            .expect("定位测试程序")
            .parent()
            .expect("测试程序目录")
            .display()
            .to_string();
        let steps = apply().expect("应能写入右键菜单与快捷方式");
        assert!(steps.iter().any(|step| step.contains("右键菜单")));
        assert!(steps.iter().any(|step| step == "PATH"));
        assert!(steps.iter().any(|step| step.contains("协议")));
        assert!(integrated(), "写入后应检测到集成");

        // 协议与脚本命令必须真的落到注册表里。
        assert_eq!(
            query_string(win32::HKEY_CURRENT_USER, PROTOCOL_KEY, "").as_deref(),
            Some("URL:scterm Protocol")
        );
        let open = query_string(
            win32::HKEY_CURRENT_USER,
            &format!("{PROTOCOL_KEY}\\shell\\open\\command"),
            "",
        )
        .expect("应写入协议打开命令");
        assert!(open.contains("\"%1\""), "{open}");
        let script = query_string(
            win32::HKEY_CURRENT_USER,
            &format!("{}\\command", SCRIPT_MENUS[0].0),
            "",
        )
        .expect("应写入脚本右键命令");
        assert!(script.contains("--run") && script.contains("%1"), "{script}");
        let (path, _) = read_value(win32::HKEY_CURRENT_USER, ENV_KEY, "Path")
            .expect("应写入用户 PATH");
        assert!(path_contains(&path, &exe_dir), "{path}");

        remove().expect("应能移除集成");
        assert!(!integrated(), "移除后不应再检测到集成");
        assert!(
            query_string(win32::HKEY_CURRENT_USER, PROTOCOL_KEY, "").is_none(),
            "移除后协议应清理"
        );
        assert!(
            read_value(win32::HKEY_CURRENT_USER, ENV_KEY, "Path")
                .map_or(true, |(path, _)| !path_contains(&path, &exe_dir)),
            "移除后 PATH 不应再包含程序目录"
        );
    }
}
