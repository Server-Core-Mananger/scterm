//! GUI 输入：窗口键盘/鼠标消息 → 现有 `KeyEvent` / `MouseEvent`。
//!
//! 字符只从 `WM_KEYDOWN` 的 `ToUnicodeEx` 取一次，不再处理 `WM_CHAR`，
//! 避免同一个字符被投递两遍。

use crate::input::{KeyEvent, MouseEvent};
use crate::platform::win32::{self, UINT};

fn key_down(vk: i32) -> bool {
    unsafe { win32::GetKeyState(vk) < 0 }
}

/// 把 `WM_KEYDOWN` / `WM_KEYUP` / `WM_SYSKEY*` 组装成与 conhost 一致的按键事件。
pub fn key_event(msg: UINT, wparam: usize, lparam: isize) -> KeyEvent {
    let vk = wparam as u16;
    let scan = ((lparam >> 16) & 0xFF) as u16;
    let down = msg == win32::WM_KEYDOWN || msg == win32::WM_SYSKEYDOWN;

    // 只在按下时翻译字符：ToUnicodeEx 会读写键盘状态里的死键（dead key），
    // 抬起时再调一次会把在途死键吃掉，法语/德语等的重音输入就失效了。
    let ch = if down {
        // ToUnicodeEx 需要消息到达时的键盘状态；AltGr 等组合也能得到正确字符。
        let mut state = [0u8; 256];
        let layout = unsafe {
            win32::GetKeyboardState(state.as_mut_ptr());
            win32::GetKeyboardLayout(0)
        };
        let mut buffer = [0u16; 4];
        let count = unsafe {
            win32::ToUnicodeEx(
                vk as u32,
                scan as u32,
                state.as_ptr(),
                buffer.as_mut_ptr(),
                buffer.len() as i32,
                0,
                layout,
            )
        };
        if count > 0 {
            char::from_u32(buffer[0] as u32).filter(|c| *c != '\0')
        } else {
            None
        }
    } else {
        None
    };

    KeyEvent {
        vk,
        scan,
        repeat: 1,
        down,
        ch,
        ctrl: key_down(win32::VK_CONTROL),
        alt: key_down(win32::VK_MENU),
        shift: key_down(win32::VK_SHIFT),
    }
}

/// 鼠标消息 → `MouseEvent`；返回事件与最新单元格坐标（滚轮消息的 lParam 是屏幕坐标，
/// 由调用方传入上一次的鼠标单元格位置）。
pub fn mouse_event(
    msg: UINT,
    wparam: usize,
    lparam: isize,
    cell_w: i32,
    cell_h: i32,
    wheel_cell: (usize, usize),
) -> (MouseEvent, (usize, usize)) {
    let cell_w = cell_w.max(1);
    let cell_h = cell_h.max(1);
    let wheel = msg == win32::WM_MOUSEWHEEL;
    let hwheel = msg == win32::WM_MOUSEHWHEEL;

    let cell = if wheel || hwheel {
        wheel_cell
    } else {
        let x = ((lparam as u32) & 0xFFFF) as u16 as i16 as i32;
        let y = (((lparam as u32) >> 16) & 0xFFFF) as u16 as i16 as i32;
        ((x.max(0) / cell_w) as usize, (y.max(0) / cell_h) as usize)
    };

    let state = wparam as UINT;
    let mut buttons = 0u32;
    if state & win32::MK_LBUTTON != 0 {
        buttons |= crate::input::FROM_LEFT_1ST_BUTTON_PRESSED;
    }
    if state & win32::MK_RBUTTON != 0 {
        buttons |= crate::input::RIGHTMOST_BUTTON_PRESSED;
    }
    if state & win32::MK_MBUTTON != 0 {
        buttons |= crate::input::FROM_LEFT_2ND_BUTTON_PRESSED;
    }

    // 与 conhost 一致：滚轮增量保留原始 120 单位（`App` 内部按 120=3 行换算）。
    let delta = (wparam >> 16) as u16 as i16;
    let event = MouseEvent {
        x: cell.0,
        y: cell.1,
        buttons,
        ctrl: state & win32::MK_CONTROL != 0,
        alt: key_down(win32::VK_MENU),
        shift: state & win32::MK_SHIFT != 0,
        wheel: if wheel { delta } else { 0 },
        hwheel: if hwheel { delta } else { 0 },
        moved: msg == win32::WM_MOUSEMOVE,
        double_click: msg == win32::WM_LBUTTONDBLCLK,
    };
    (event, cell)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_delta_keeps_raw_120_units() {
        // WM_MOUSEWHEEL 的 wParam 高 16 位是原始增量（一格 = 120），
        // 不能除以 120：App 内部按「120 → 3 行」换算。
        let wparam = (120u32 << 16) as usize;
        let (event, cell) = mouse_event(win32::WM_MOUSEWHEEL, wparam, 0, 8, 16, (3, 4));
        assert_eq!(event.wheel, 120);
        assert_eq!(cell, (3, 4));

        let wparam = ((-120i32 as u32) << 16) as usize;
        let (event, _) = mouse_event(win32::WM_MOUSEWHEEL, wparam, 0, 8, 16, (0, 0));
        assert_eq!(event.wheel, -120);
    }
}
