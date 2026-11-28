//! GUI 渲染后端：自建 Win32 窗口 + GDI 软件渲染（阶段 B）。
//!
//! 客户端把整屏合成成 `render::frame::Frame`，本模块负责：
//! 窗口与 DPI、32 位后备缓冲、字体与单元格度量、属性映射、光标、键鼠输入。
//! conhost 后端仍由 `render::backend::ConsoleBackend` 提供，两者共用同一份 `App`/`Frame`。

pub mod d2d;
pub mod dwrite;
pub mod gdi;
pub mod input;
pub mod text;
pub mod window;
