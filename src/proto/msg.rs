//! 各类帧的 payload 编解码。字符串统一为 `u32 长度 + UTF-8 字节`。

// 阶段 0 只用到了部分帧，其余编解码保留给后续阶段（标签页、窗格树、控制平面）。
#![allow(dead_code)]

use crate::emulation::screen::{combining_text, intern_combining, Attrs, Cell, Color};

/// 小端写入器。
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Writer { buf: Vec::new() }
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn str(&mut self, s: &str) -> &mut Self {
        self.bytes(s.as_bytes())
    }

    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
        self.buf.extend_from_slice(b);
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// 小端读取器，越界一律返回错误而不是 panic。
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    /// 还没读的字节数（用于兼容旧版本帧的追加字段）。
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn need(&self, n: usize) -> Result<(), String> {
        if self.buf.len() - self.pos < n {
            Err(format!(
                "帧 payload 长度不足：需要 {n} 字节，剩余 {}",
                self.buf.len() - self.pos
            ))
        } else {
            Ok(())
        }
    }

    pub fn u8(&mut self) -> Result<u8, String> {
        self.need(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    pub fn u16(&mut self) -> Result<u16, String> {
        self.need(2)?;
        let v = u16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    pub fn i32(&mut self) -> Result<i32, String> {
        self.need(4)?;
        let b = &self.buf[self.pos..self.pos + 4];
        self.pos += 4;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u32(&mut self) -> Result<u32, String> {
        self.need(4)?;
        let b = &self.buf[self.pos..self.pos + 4];
        self.pos += 4;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&mut self) -> Result<u64, String> {
        self.need(8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(u64::from_le_bytes(b))
    }

    pub fn bytes(&mut self) -> Result<Vec<u8>, String> {
        let len = self.u32()? as usize;
        self.need(len)?;
        let v = self.buf[self.pos..self.pos + len].to_vec();
        self.pos += len;
        Ok(v)
    }

    pub fn str(&mut self) -> Result<String, String> {
        let raw = self.bytes()?;
        String::from_utf8(raw).map_err(|e| format!("字符串不是合法 UTF-8：{e}"))
    }
}

pub struct Hello {
    pub proto_ver: u16,
    pub build: u32,
    pub caps: u32,
    pub cols: u16,
    pub rows: u16,
    pub profile: String,
}

impl Hello {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(self.proto_ver)
            .u32(self.build)
            .u32(self.caps)
            .u16(self.cols)
            .u16(self.rows)
            .str(&self.profile);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(Hello {
            proto_ver: r.u16()?,
            build: r.u32()?,
            caps: r.u32()?,
            cols: r.u16()?,
            rows: r.u16()?,
            profile: r.str()?,
        })
    }
}

pub struct HelloAck {
    pub proto_ver: u16,
    pub build: u32,
    pub caps: u32,
    pub session_id: u64,
}

impl HelloAck {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(self.proto_ver)
            .u32(self.build)
            .u32(self.caps)
            .u64(self.session_id);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(HelloAck {
            proto_ver: r.u16()?,
            build: r.u32()?,
            caps: r.u32()?,
            session_id: r.u64()?,
        })
    }
}

pub struct CreatePane {
    pub pane_id: u32,
    pub profile: String,
    pub cols: u16,
    pub rows: u16,
    /// 启动目录（空串 = 用 profile 的 `cwd`）。
    pub cwd: String,
    /// 直接执行的完整命令行（空串 = 用 profile 的命令）。
    ///
    /// 脚本右键与 `--run` 用这个字段绕过 profile，但仍保留 profile 的配色/字体。
    pub run: String,
}

impl CreatePane {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id)
            .str(&self.profile)
            .u16(self.cols)
            .u16(self.rows)
            .str(&self.cwd)
            .str(&self.run);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        let pane_id = r.u32()?;
        let profile = r.str()?;
        let cols = r.u16()?;
        let rows = r.u16()?;
        // 兼容旧帧：没有 cwd 字段时按空串处理。
        let cwd = if r.remaining() > 0 { r.str()? } else { String::new() };
        // 兼容旧帧：没有 run 字段时按空串处理。
        let run = if r.remaining() > 0 { r.str()? } else { String::new() };
        Ok(CreatePane {
            pane_id,
            profile,
            cols,
            rows,
            cwd,
            run,
        })
    }
}

pub struct PaneCreated {
    pub pane_id: u32,
    pub pid: u32,
}

impl PaneCreated {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id).u32(self.pid);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(PaneCreated {
            pane_id: r.u32()?,
            pid: r.u32()?,
        })
    }
}

pub struct PaneData {
    pub pane_id: u32,
    pub data: Vec<u8>,
}

impl PaneData {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id).bytes(&self.data);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(PaneData {
            pane_id: r.u32()?,
            data: r.bytes()?,
        })
    }
}

pub struct Resize {
    pub pane_id: u32,
    pub cols: u16,
    pub rows: u16,
}

impl Resize {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id).u16(self.cols).u16(self.rows);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(Resize {
            pane_id: r.u32()?,
            cols: r.u16()?,
            rows: r.u16()?,
        })
    }
}

pub struct PaneExited {
    pub pane_id: u32,
    pub exit_code: i32,
}

impl PaneExited {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id).i32(self.exit_code);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(PaneExited {
            pane_id: r.u32()?,
            exit_code: r.i32()?,
        })
    }
}

pub struct Token {
    pub value: u64,
}

impl Token {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.value);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(Token { value: r.u64()? })
    }
}

pub struct ErrorMsg {
    pub code: u16,
    pub message: String,
}

pub const ERR_PROTOCOL: u16 = 0x0001;
pub const ERR_PANE_CREATE: u16 = 0x0002;
pub const ERR_BAD_REQUEST: u16 = 0x0003;

impl ErrorMsg {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(self.code).str(&self.message);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(ErrorMsg {
            code: r.u16()?,
            message: r.str()?,
        })
    }
}

pub struct PaneId {
    pub pane_id: u32,
}

impl PaneId {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(PaneId { pane_id: r.u32()? })
    }
}

/// 接入已有会话：会话 ID + 布局表达式 + 布局里的窗格 ID（按叶子顺序）。
///
/// 客户端重开窗口（`--attach`、标签拖出）时带上这三样，服务端只校验窗格归属，
/// 布局由客户端本地重建，避免把「窗口长什么样」耦合进协议。
pub struct Attach {
    pub session_id: u64,
    pub layout: String,
    pub pane_ids: Vec<u32>,
}

impl Attach {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.session_id).str(&self.layout).u32(self.pane_ids.len() as u32);
        for id in &self.pane_ids {
            w.u32(*id);
        }
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        let session_id = r.u64()?;
        let layout = r.str()?;
        let count = r.u32()? as usize;
        let mut pane_ids = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            pane_ids.push(r.u32()?);
        }
        Ok(Attach {
            session_id,
            layout,
            pane_ids,
        })
    }
}

pub struct Attached {
    pub session_id: u64,
    pub pane_count: u32,
}

impl Attached {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.session_id).u32(self.pane_count);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(Attached {
            session_id: r.u64()?,
            pane_count: r.u32()?,
        })
    }
}

pub struct MovePanes {
    pub pane_ids: Vec<u32>,
}

impl MovePanes {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_ids.len() as u32);
        for id in &self.pane_ids {
            w.u32(*id);
        }
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        let count = r.u32()? as usize;
        let mut pane_ids = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            pane_ids.push(r.u32()?);
        }
        Ok(MovePanes { pane_ids })
    }
}

pub struct SessionCreated {
    pub session_id: u64,
}

impl SessionCreated {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.session_id);
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        Ok(SessionCreated {
            session_id: r.u64()?,
        })
    }
}

/// 服务端差分推屏：屏幕变动行 + 新滚出的回看行 + 光标/标题等元数据。
///
/// 客户端收到后直接覆盖本地 `Screen`，不再解析原始字节；`full` 为真时
/// `changed` 覆盖全部行（初次同步 / attach 重放 / 尺寸变化后）。
pub struct ScreenDiff {
    pub pane_id: u32,
    pub full: bool,
    pub cols: u16,
    pub rows: u16,
    pub cursor_x: u16,
    pub cursor_y: u16,
    pub cursor_visible: bool,
    pub cursor_shape: u8,
    /// 服务端累计推入回看缓冲的总行数（客户端据此校准本地计数）。
    pub history_pushed: u64,
    /// 本次新滚出屏幕的行（受服务端缓冲上限约束）。
    pub scroll_lines: Vec<Vec<Cell>>,
    /// 屏幕变动行：(行号, 整行单元格)；`full` 时是 0..rows 的全部行。
    pub changed: Vec<(u16, Vec<Cell>)>,
    /// 标题（空串 = 未变化）。
    pub title: String,
    /// OSC 52 剪贴板文本（空串 = 无）。
    pub clipboard: String,
    /// 剪贴板读取请求的选择区（空串 = 没有请求）。
    pub clipboard_read: String,
    pub bell: bool,
    pub last_exit: Option<i32>,
    pub progress: Option<(u8, u8)>,
}

impl ScreenDiff {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.pane_id)
            .u8(if self.full { 1 } else { 0 })
            .u16(self.cols)
            .u16(self.rows)
            .u16(self.cursor_x)
            .u16(self.cursor_y)
            .u8(if self.cursor_visible { 1 } else { 0 })
            .u8(self.cursor_shape)
            .u64(self.history_pushed);
        w.u32(self.scroll_lines.len() as u32);
        for line in &self.scroll_lines {
            for cell in line {
                write_cell(&mut w, cell);
            }
        }
        w.u32(self.changed.len() as u32);
        for (row, cells) in &self.changed {
            w.u16(*row);
            for cell in cells {
                write_cell(&mut w, cell);
            }
        }
        w.str(&self.title)
            .str(&self.clipboard)
            .str(&self.clipboard_read)
            .u8(if self.bell { 1 } else { 0 });
        match self.last_exit {
            Some(code) => {
                w.u8(1).i32(code);
            }
            None => {
                w.u8(0);
            }
        }
        match self.progress {
            Some((state, percent)) => {
                w.u8(1).u8(state).u8(percent);
            }
            None => {
                w.u8(0);
            }
        }
        w.finish()
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(buf);
        let pane_id = r.u32()?;
        let full = r.u8()? != 0;
        let cols = r.u16()?;
        let rows = r.u16()?;
        let cursor_x = r.u16()?;
        let cursor_y = r.u16()?;
        let cursor_visible = r.u8()? != 0;
        let cursor_shape = r.u8()?;
        let history_pushed = r.u64()?;
        let scroll_count = r.u32()? as usize;
        let mut scroll_lines = Vec::with_capacity(scroll_count.min(4096));
        for _ in 0..scroll_count {
            let mut line = Vec::with_capacity(cols as usize);
            for _ in 0..cols {
                line.push(read_cell(&mut r)?);
            }
            scroll_lines.push(line);
        }
        let changed_count = r.u32()? as usize;
        let mut changed = Vec::with_capacity(changed_count.min(4096));
        for _ in 0..changed_count {
            let row = r.u16()?;
            let mut cells = Vec::with_capacity(cols as usize);
            for _ in 0..cols {
                cells.push(read_cell(&mut r)?);
            }
            changed.push((row, cells));
        }
        let title = r.str()?;
        let clipboard = r.str()?;
        let clipboard_read = r.str()?;
        let bell = r.u8()? != 0;
        let last_exit = if r.u8()? != 0 { Some(r.i32()?) } else { None };
        let progress = if r.u8()? != 0 {
            Some((r.u8()?, r.u8()?))
        } else {
            None
        };
        Ok(ScreenDiff {
            pane_id,
            full,
            cols,
            rows,
            cursor_x,
            cursor_y,
            cursor_visible,
            cursor_shape,
            history_pushed,
            scroll_lines,
            changed,
            title,
            clipboard,
            clipboard_read,
            bell,
            last_exit,
            progress,
        })
    }
}

/// 颜色打包：0 = 默认，1|idx<<8 = 索引色，2|rgb = 真彩色。
fn pack_color(color: Color) -> u32 {
    match color {
        Color::Default => 0,
        Color::Indexed(index) => 1 | ((index as u32) << 8),
        Color::Rgb(r, g, b) => 2 | ((r as u32) << 8) | ((g as u32) << 16) | ((b as u32) << 24),
    }
}

fn unpack_color(value: u32) -> Color {
    match value & 0xFF {
        1 => Color::Indexed(((value >> 8) & 0xFF) as u8),
        2 => Color::Rgb(
            ((value >> 8) & 0xFF) as u8,
            ((value >> 16) & 0xFF) as u8,
            ((value >> 24) & 0xFF) as u8,
        ),
        _ => Color::Default,
    }
}

/// 单元格：字符、前后景色、属性位、链接、组合符文本。
///
/// 组合符按字符串传（两端各自维护 id 表，不能直接传下标）。
fn write_cell(w: &mut Writer, cell: &Cell) {
    w.u32(cell.ch as u32)
        .u32(pack_color(cell.attrs.fg))
        .u32(pack_color(cell.attrs.bg))
        .u16(cell.attrs.flags)
        .u16(cell.link);
    let marks = combining_text(cell.combining).unwrap_or_default();
    w.str(&marks);
}

fn read_cell(r: &mut Reader) -> Result<Cell, String> {
    let ch = char::from_u32(r.u32()?).unwrap_or(' ');
    let fg = unpack_color(r.u32()?);
    let bg = unpack_color(r.u32()?);
    let flags = r.u16()?;
    let link = r.u16()?;
    let marks = r.str()?;
    Ok(Cell {
        ch,
        attrs: Attrs { fg, bg, flags },
        link,
        combining: intern_combining(&marks),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{decode_header, encode, FrameType};

    #[test]
    fn attach_roundtrip() {
        let msg = Attach {
            session_id: 7,
            layout: "h60(cmd,powershell)".to_string(),
            pane_ids: vec![3, 9],
        };
        let decoded = Attach::decode(&msg.encode()).unwrap();
        assert_eq!(decoded.session_id, 7);
        assert_eq!(decoded.layout, "h60(cmd,powershell)");
        assert_eq!(decoded.pane_ids, vec![3, 9]);
    }

    #[test]
    fn move_panes_roundtrip() {
        let msg = MovePanes {
            pane_ids: vec![1, 2, 3],
        };
        assert_eq!(MovePanes::decode(&msg.encode()).unwrap().pane_ids, vec![1, 2, 3]);
        let created = SessionCreated { session_id: 12 };
        assert_eq!(
            SessionCreated::decode(&created.encode()).unwrap().session_id,
            12
        );
    }

    #[test]
    fn pane_data_roundtrip() {
        let msg = PaneData {
            pane_id: 7,
            data: b"hello \xe4\xb8\xad\xe6\x96\x87".to_vec(),
        };
        let decoded = PaneData::decode(&msg.encode()).unwrap();
        assert_eq!(decoded.pane_id, 7);
        assert_eq!(decoded.data, msg.data);
    }

    #[test]
    fn frame_header_roundtrip() {
        let payload = HelloAck {
            proto_ver: 1,
            build: 17763,
            caps: 5,
            session_id: 42,
        }
        .encode();
        let raw = encode(FrameType::HelloAck, &payload);
        let (ty, len) = decode_header(&raw[..12]).unwrap();
        assert_eq!(ty, FrameType::HelloAck);
        assert_eq!(len, payload.len());
        assert_eq!(raw.len(), 12 + payload.len());
    }

    #[test]
    fn truncated_payload_is_error_not_panic() {
        let buf = [1u8, 2, 3];
        assert!(PaneData::decode(&buf).is_err());
    }
}
