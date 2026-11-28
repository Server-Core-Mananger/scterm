//! 剪贴板读写（CF_UNICODETEXT）。
//!
//! 终端里的粘贴（Ctrl+Shift+V）与 OSC 52 复制都走这里；
//! 剪贴板被其他进程占用时短暂重试，失败则安静降级。

use std::ptr::null_mut;
use std::time::Duration;

use super::win32;

const MAX_TEXT: usize = 1 << 20; // 1 MiB 文本上限，防止 OSC 52 灌爆剪贴板

fn open_clipboard() -> bool {
    for _ in 0..5 {
        if unsafe { win32::OpenClipboard(null_mut()) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// 读取剪贴板文本；没有文本时返回 `None`。
pub fn get_text() -> Option<String> {
    if !open_clipboard() {
        return None;
    }
    let result = unsafe {
        let handle = win32::GetClipboardData(win32::CF_UNICODETEXT);
        if handle.is_null() {
            None
        } else {
            let pointer = win32::GlobalLock(handle) as *const u16;
            let text = if pointer.is_null() {
                None
            } else {
                Some(win32::from_wide_ptr(pointer))
            };
            win32::GlobalUnlock(handle);
            text
        }
    };
    unsafe {
        win32::CloseClipboard();
    }
    result.filter(|text| !text.is_empty())
}

/// 写入剪贴板文本（纯文本）。
pub fn set_text(text: &str) -> Result<(), String> {
    set_text_and_html(text, None)
}

/// 同时写入纯文本与 HTML（`CF_HTML`）：粘贴到 Word/浏览器里保留颜色。
pub fn set_text_and_html(text: &str, html: Option<&str>) -> Result<(), String> {
    if text.len() > MAX_TEXT {
        return Err("内容过大，已忽略".into());
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let html_bytes = html.map(build_cf_html);
    unsafe {
        if !open_clipboard() {
            return Err("无法打开剪贴板".into());
        }
        win32::EmptyClipboard();
        let text_ok = write_block(win32::CF_UNICODETEXT, &wide_bytes(&wide));
        let mut html_ok = true;
        if let Some(bytes) = &html_bytes {
            let format = win32::RegisterClipboardFormatW(win32::wide("HTML Format").as_ptr());
            if format != 0 {
                html_ok = write_block(format, bytes);
            }
        }
        win32::CloseClipboard();
        if !text_ok {
            return Err("写入剪贴板失败".into());
        }
        if html.is_some() && !html_ok {
            return Err("写入 HTML 剪贴板失败".into());
        }
    }
    Ok(())
}

/// `u16` 缓冲按字节借用（剪贴板按字节拷贝）。
fn wide_bytes(wide: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(wide.len() * 2);
    for unit in wide {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// 往剪贴板写一块内存；成功后所有权归系统，调用方不再释放。
unsafe fn write_block(format: u32, bytes: &[u8]) -> bool {
    let mem = win32::GlobalAlloc(win32::GMEM_MOVEABLE, bytes.len());
    if mem.is_null() {
        return false;
    }
    let pointer = win32::GlobalLock(mem) as *mut u8;
    if pointer.is_null() {
        win32::GlobalFree(mem);
        return false;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
    win32::GlobalUnlock(mem);
    if win32::SetClipboardData(format, mem).is_null() {
        win32::GlobalFree(mem);
        return false;
    }
    true
}

/// 按 `CF_HTML` 规范拼出带偏移头的 HTML 片段（偏移量按 UTF-8 字节算）。
fn build_cf_html(fragment: &str) -> Vec<u8> {
    const PREFIX: &str = "<html><body>\r\n<!--StartFragment-->";
    const SUFFIX: &str = "<!--EndFragment-->\r\n</body></html>";
    let placeholder = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
    let start_html = placeholder.len();
    let start_fragment = start_html + PREFIX.len();
    let end_fragment = start_fragment + fragment.len();
    let end_html = end_fragment + SUFFIX.len();
    let header = format!(
        "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n",
        start_html, end_html, start_fragment, end_fragment
    );
    let mut out = String::with_capacity(header.len() + PREFIX.len() + fragment.len() + SUFFIX.len());
    out.push_str(&header);
    out.push_str(PREFIX);
    out.push_str(fragment);
    out.push_str(SUFFIX);
    out.into_bytes()
}

/// 把控制台/终端里的多行文本规整成控制台输入需要的 CR 结尾。
pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_offsets_point_into_fragment() {
        let html = build_cf_html("<span>x</span>");
        let text = String::from_utf8(html).expect("HTML 是 UTF-8");
        let field = |name: &str| -> usize {
            text.lines()
                .find(|line| line.starts_with(name))
                .expect("头部字段存在")
                .split(':')
                .nth(1)
                .expect("字段有值")
                .trim()
                .parse()
                .expect("字段是数字")
        };
        let (start, start_frag) = (field("StartHTML"), field("StartFragment"));
        let (end_frag, end) = (field("EndFragment"), field("EndHTML"));
        assert!(start < start_frag && start_frag < end_frag && end_frag < end);
        assert_eq!(&text[start_frag..end_frag], "<span>x</span>");
        assert_eq!(text.len(), end);
    }
}
