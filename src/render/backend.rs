//! 渲染后端：把一帧 `Frame` 呈现到具体目标。
//!
//! 阶段 A 只有 conhost 后端（VT 字节流）；阶段 6 增加自绘窗口的 GUI 后端。
//! 后端之间共享同一个 `Frame`，因此标签栏、窗格、覆盖层、图片层的绘制逻辑只写一份。

use crate::emulation::screen::{Attrs, Cell};
use crate::image::HalfCell;
use crate::platform::console::{console_size, StdOut};
use crate::platform::win32;
use crate::render::frame::Frame;
use crate::render::Renderer;

pub trait Backend {
    /// 后端当前的终端尺寸（列, 行）。
    fn size(&self) -> (usize, usize);

    /// 呈现一帧；失败表示宿主终端已不可用（例如管道断开）。
    ///
    /// 帧以可变引用传入：conhost 后端需要把图片层降级成半块字符写进画布。
    fn present(&mut self, frame: &mut Frame) -> Result<(), String>;
}

/// conhost 后端：差异渲染成 VT 序列写到标准输出。
pub struct ConsoleBackend {
    renderer: Renderer,
    out: StdOut,
    last_title: String,
    /// 图片半块字符缓存：(位图地址, 宽, 高, 单元格)。
    image_cache: Option<(usize, usize, usize, Vec<HalfCell>)>,
}

impl ConsoleBackend {
    pub fn new() -> ConsoleBackend {
        ConsoleBackend {
            renderer: Renderer::new(),
            out: StdOut::stdout(),
            last_title: String::new(),
            image_cache: None,
        }
    }

    /// 内嵌图片（Sixel）降级：conhost 没有像素层，按所在窗格裁剪后画成半块字符。
    fn draw_terminal_images(&mut self, frame: &mut Frame) {
        if frame.terminal_images.is_empty() {
            return;
        }
        let cols = frame.cols.max(1);
        let rows = frame.rows.max(1);
        let layers = frame.terminal_images.clone();
        for layer in &layers {
            let (clip_x, clip_y, clip_w, clip_h) = layer.clip;
            let x0 = layer.x_cell.max(clip_x);
            let y0 = layer.y_cell.max(clip_y);
            let max_w = (clip_x + clip_w - x0).max(0) as usize;
            let max_h = (clip_y + clip_h - y0).max(0) as usize;
            if max_w == 0 || max_h == 0 {
                continue;
            }
            let (width, height) = match layer.target_cells {
                // 协议给了目标尺寸：直接按单元格数铺。
                Some((cols, rows)) => (cols.min(max_w).max(1), rows.min(max_h).max(1)),
                // 否则半块字符一个格子吃掉 2 个像素宽，按这个比例等比缩放。
                None => {
                    let width = (layer.image.width / 2).min(max_w).max(1);
                    let height = crate::image::rows_for_columns(&layer.image, width)
                        .min(max_h)
                        .max(1);
                    (width, height)
                }
            };
            let blocks = crate::image::half_blocks(&layer.image, width, height);
            for y in 0..height {
                for x in 0..width {
                    let tx = x0 as usize + x;
                    let ty = y0 as usize + y;
                    if tx >= cols || ty >= rows {
                        continue;
                    }
                    let block = blocks[y * width + x];
                    if let Some(cell) = frame.cells.get_mut(ty * cols + tx) {
                        *cell = Cell {
                            ch: '▀',
                            attrs: Attrs {
                                fg: block.top,
                                bg: block.bottom,
                                flags: 0,
                            },
                            link: 0,
                            combining: 0,
                        };
                    }
                }
            }
        }
    }

    /// 图片降级：按字符格等比缩放，居中画成半块字符。
    fn draw_image(&mut self, frame: &mut Frame) {
        let Some(layer) = &frame.image else {
            return;
        };
        let cols = frame.cols.max(1);
        let rows = frame.rows.max(1);
        let image = layer.image.clone();
        // 只占内容区：顶部标签栏 1 行、底部状态栏 1 行留给界面。
        let max_w = cols.saturating_sub(2).max(1);
        let max_h = rows.saturating_sub(3).max(1);
        let width = max_w.min(image.width).max(1);
        let height = crate::image::rows_for_columns(&image, width)
            .min(max_h)
            .max(1);
        let x0 = (cols - width) / 2;
        let y0 = 1 + (rows.saturating_sub(2) - height) / 2;

        let key = (std::sync::Arc::as_ptr(&layer.image) as usize, width, height);
        let stale = match &self.image_cache {
            Some((ptr, w, h, _)) => (*ptr, *w, *h) != key,
            None => true,
        };
        if stale {
            self.image_cache = Some((
                key.0,
                key.1,
                key.2,
                crate::image::half_blocks(&image, width, height),
            ));
        }
        let Some((_, _, _, blocks)) = &self.image_cache else {
            return;
        };
        for y in 0..height {
            for x in 0..width {
                let Some(block) = blocks.get(y * width + x) else {
                    continue;
                };
                let index = (y0 + y) * cols + x0 + x;
                if let Some(cell) = frame.cells.get_mut(index) {
                    *cell = Cell {
                        ch: '▀',
                        attrs: Attrs {
                            fg: block.top,
                            bg: block.bottom,
                            flags: 0,
                        },
                        link: 0,
                        combining: 0,
                    };
                }
            }
        }
    }
}

impl Default for ConsoleBackend {
    fn default() -> Self {
        ConsoleBackend::new()
    }
}

impl Backend for ConsoleBackend {
    fn size(&self) -> (usize, usize) {
        let handle = unsafe { win32::GetStdHandle(win32::STD_OUTPUT_HANDLE) };
        let (cols, rows) = console_size(handle);
        (cols as usize, rows as usize)
    }

    fn present(&mut self, frame: &mut Frame) -> Result<(), String> {
        if frame.full {
            self.renderer.invalidate();
        }
        self.draw_terminal_images(frame);
        self.draw_image(frame);
        self.renderer.set_scheme(
            frame.style.foreground,
            frame.style.background,
            frame.style.palette,
        );
        self.renderer.set_truecolor(frame.style.truecolor);
        let bytes = self.renderer.paint(
            &frame.cells,
            frame.cols,
            frame.rows,
            frame.cursor,
            frame.cursor_shape,
        );
        if !bytes.is_empty() {
            self.out.write(&bytes)?;
        }
        // 标题只在变化时设置，避免每帧都调 SetConsoleTitleW。
        if let Some(title) = &frame.title {
            if *title != self.last_title {
                let wide = win32::wide(title);
                unsafe {
                    win32::SetConsoleTitleW(wide.as_ptr());
                }
                self.last_title = title.clone();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emulation::screen::Cell;

    #[test]
    fn present_writes_vt_for_changed_cells() {
        // 用 Frame 走一遍 Renderer（不写 stdout：这里只验证 renderer 的输入映射）。
        let mut renderer = Renderer::new();
        let mut frame = Frame {
            cols: 4,
            rows: 2,
            cells: vec![Cell::default(); 8],
            ..Default::default()
        };
        frame.cells[0].ch = 'A';
        frame.cursor = Some((1, 0));
        let bytes = renderer.paint(
            &frame.cells,
            frame.cols,
            frame.rows,
            frame.cursor,
            frame.cursor_shape,
        );
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains('A'), "首帧应包含单元格内容");
    }
}
