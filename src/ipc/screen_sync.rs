//! 服务端差分推屏：每个窗格在服务端跑一份 `Screen`，把「变动的行」发给客户端。
//!
//! 有两点必须守住，否则会退化成「远程画面」而不是「终端」：
//! 1. 元数据（标题、响铃、剪贴板、退出码、进度）随差分一起下发，客户端不再解析字节；
//! 2. 新滚出屏幕的行按顺序补进客户端的回看缓冲，滚动/复制/搜索语义与本地解析一致。

use crate::emulation::screen::{Cell, Screen};
use crate::emulation::Parser;
use crate::proto::msg::ScreenDiff;

pub struct RemoteScreen {
    screen: Screen,
    parser: Parser,
    /// 上一次发出的屏幕内容（逐行），用于算差分。
    last: Vec<Vec<Cell>>,
    prev_pushed: u64,
    prev_title: String,
    /// 是否已经发过整屏快照（没发过时下一次必须是 full）。
    full_sent: bool,
}

impl RemoteScreen {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> RemoteScreen {
        let screen = Screen::new(cols as usize, rows as usize, scrollback);
        let last = rows_of(&screen);
        RemoteScreen {
            screen,
            parser: Parser::new(),
            last,
            prev_pushed: 0,
            prev_title: String::new(),
            full_sent: false,
        }
    }

    /// 喂入原始字节，返回一帧 `ScreenDiff` 的 payload。
    pub fn feed(&mut self, pane_id: u32, data: &[u8]) -> Vec<u8> {
        self.parser.feed(data, &mut self.screen);
        // 第一次一定是整屏快照，客户端才有完整基底做后续差分。
        let full = !self.full_sent;
        self.full_sent = true;
        let mut diff = self.diff(full);
        diff.pane_id = pane_id;
        diff.encode()
    }

    /// 完整快照（首次同步 / attach 重放 / 尺寸变化后）。
    pub fn snapshot(&mut self, pane_id: u32) -> Vec<u8> {
        self.full_sent = true;
        let mut diff = self.diff(true);
        diff.pane_id = pane_id;
        diff.encode()
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let scrollback = self.screen.history_limit();
        let mut screen = Screen::new(cols as usize, rows as usize, scrollback);
        screen.cursor_visible = self.screen.cursor_visible;
        self.screen = screen;
        self.last.clear();
        self.prev_pushed = self.screen.history_pushed();
    }

    /// 解析器攒下的回写字节（DSR 等），由服务端写回子进程。
    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.screen.responses)
    }


    fn diff(&mut self, full: bool) -> ScreenDiff {
        let rows = self.screen.rows;
        let cols = self.screen.cols;
        let current = rows_of(&self.screen);
        let mut changed: Vec<(u16, Vec<Cell>)> = Vec::new();
        if full {
            for (y, row) in current.iter().enumerate() {
                changed.push((y as u16, row.clone()));
            }
        } else {
            for (y, row) in current.iter().enumerate() {
                if self.last.get(y) != Some(row) {
                    changed.push((y as u16, row.clone()));
                }
            }
        }
        self.last = current;

        // 新滚出屏幕的行：服务端计数为准，超出缓冲上限的部分客户端也补不进去。
        let pushed = self.screen.history_pushed();
        let new_lines = pushed.saturating_sub(self.prev_pushed) as usize;
        let scroll_lines = if new_lines == 0 {
            Vec::new()
        } else {
            self.screen.history_tail(new_lines)
        };
        self.prev_pushed = pushed;

        // 标题只在变化时下发，避免每帧重复字符串。
        let title = self.screen.title.clone();
        let title_changed = title != self.prev_title;
        if title_changed {
            self.prev_title = title.clone();
        }
        let clipboard = self.screen.clipboard.take().unwrap_or_default();
        let clipboard_read = self.screen.take_clipboard_read().unwrap_or_default();
        let bell = std::mem::replace(&mut self.screen.bell, false);
        let last_exit = self.screen.last_exit;
        let progress = self.screen.progress;
        // 差分已经带走了响铃/剪贴板，这里清掉本地待取队列，避免重复上报。
        self.screen.clipboard = None;
        self.screen.notifications.clear();

        ScreenDiff {
            pane_id: 0,
            full,
            cols: cols as u16,
            rows: rows as u16,
            cursor_x: self.screen.cursor_x as u16,
            cursor_y: self.screen.cursor_y as u16,
            cursor_visible: self.screen.cursor_visible,
            cursor_shape: self.screen.cursor_shape,
            history_pushed: pushed,
            scroll_lines,
            changed,
            title: if title_changed { title } else { String::new() },
            clipboard,
            clipboard_read,
            bell,
            last_exit,
            progress,
        }
    }
}

fn rows_of(screen: &Screen) -> Vec<Vec<Cell>> {
    (0..screen.rows)
        .map(|y| screen.row(y).map(|cells| cells.to_vec()).unwrap_or_default())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::msg::ScreenDiff;

    #[test]
    fn first_frame_is_full_and_later_frames_are_diffs() {
        let mut remote = RemoteScreen::new(20, 5, 100);
        let first = ScreenDiff::decode(&remote.feed(1, b"hello")).expect("解码首帧");
        assert!(first.full, "首帧必须是整屏快照");
        assert_eq!(first.changed.len(), 5);
        assert!(first.title.is_empty());
        assert_eq!(first.pane_id, 1);

        let second = ScreenDiff::decode(&remote.feed(1, b"\r\nworld")).expect("解码第二帧");
        assert!(!second.full);
        assert!(
            second.changed.len() <= 2,
            "只有变动的行才下发：{}",
            second.changed.len()
        );
    }

    #[test]
    fn scrolled_lines_are_reported_once() {
        let mut remote = RemoteScreen::new(10, 3, 100);
        // 首帧就是整屏快照 + 已滚出的行，客户端由此一次补齐。
        let first = ScreenDiff::decode(
            &remote.feed(1, b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n"),
        )
        .expect("解码首帧");
        assert!(first.full);
        assert!(first.history_pushed >= 2, "应有行滚进回看缓冲");
        assert_eq!(
            first.scroll_lines.len() as u64,
            first.history_pushed,
            "快照里要带上已滚出的全部行"
        );
        // 后续帧不应重复上报同样的滚动行。
        let again = ScreenDiff::decode(&remote.feed(1, b"")).expect("解码");
        assert!(again.scroll_lines.is_empty(), "滚动行不应重复上报");
    }
}
