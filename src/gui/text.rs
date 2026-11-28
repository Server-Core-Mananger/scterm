//! 字体、单元格度量、颜色解析与文字/光标绘制。
//!
//! 单元格宽度以 `GetTextExtentPoint32W("M")` 实测步进为准；宽字符占 2 格，
//! 组合符拼在基字符之后一起交给 `ExtTextOutW`。

use std::ptr::null_mut;

use crate::emulation::screen::{
    char_width, combining_text, Cell, Color, ATTR_BOLD, ATTR_DIM, ATTR_HIDDEN, ATTR_ITALIC,
    ATTR_REVERSE, ATTR_STRIKE, ATTR_UNDERLINE, ATTR_WIDE_TAIL,
};
use crate::platform::win32::{self, HANDLE};
use crate::render::frame::{Frame, FrameStyle};

use super::gdi::{Dib, Rgb};

pub(super) const DEFAULT_FG: Rgb = (0xCC, 0xCC, 0xCC);
pub(super) const DEFAULT_BG: Rgb = (0x0C, 0x0C, 0x0C);

/// 常规 / 粗体 / 斜体 / 粗斜体四套字体 + 实测单元格尺寸。
pub struct TextRenderer {
    fonts: [HANDLE; 4],
    cell_w: i32,
    cell_h: i32,
    /// 字体原始行高（不含 1.2 倍行距）；GDI 绘制时文字垂直居中用。
    line_h: i32,
    face: String,
    size: u16,
    /// 行高百分比（100–180），改变时重建渲染器。
    line_height: u16,
    /// DirectWrite 文字后端（有就用：连字、字重、字体回退与彩色 emoji）。
    dwrite: Option<super::dwrite::Dwrite>,
}

impl TextRenderer {
    pub fn new(face: &str, size: u16, line_height: u16) -> Result<TextRenderer, String> {
        let variants = [
            (win32::FW_NORMAL, false),
            (win32::FW_BOLD, false),
            (win32::FW_NORMAL, true),
            (win32::FW_BOLD, true),
        ];
        let mut fonts = [null_mut(); 4];
        for (index, (weight, italic)) in variants.iter().enumerate() {
            fonts[index] = create_font(face, size, *weight, *italic);
            if fonts[index].is_null() {
                for font in fonts.iter() {
                    if !font.is_null() {
                        unsafe {
                            win32::DeleteObject(*font);
                        }
                    }
                }
                return Err(format!("创建字体「{face}」失败"));
            }
        }

        // 用一个临时内存 DC 测量字体度量。
        let (gdi_w, gdi_h) = unsafe {
            let dc = win32::CreateCompatibleDC(null_mut());
            if dc.is_null() {
                for font in fonts.iter() {
                    win32::DeleteObject(*font);
                }
                return Err("创建字体测量 DC 失败".to_string());
            }
            let old = win32::SelectObject(dc, fonts[0]);
            let mut metrics = win32::TEXTMETRICW::default();
            let metrics_ok = win32::GetTextMetricsW(dc, &mut metrics) != 0;
            let sample = win32::wide("M");
            let mut extent = win32::SIZE::default();
            let extent_ok = win32::GetTextExtentPoint32W(dc, sample.as_ptr(), 1, &mut extent) != 0;
            win32::SelectObject(dc, old);
            win32::DeleteDC(dc);
            if !metrics_ok || !extent_ok || metrics.tmHeight <= 0 || extent.cx <= 0 {
                for font in fonts.iter() {
                    win32::DeleteObject(*font);
                }
                return Err(format!("字体「{face}」度量失败"));
            }
            (extent.cx.max(1), metrics.tmHeight.max(1))
        };

        // 有 DirectWrite 就用它排版/绘制，单元格度量也以它的排版结果为准。
        let dwrite = super::dwrite::Dwrite::new(face, size, line_height);
        let pct = line_height.clamp(100, 180) as f32 / 100.0;
        let (cell_w, cell_h, line_h) = match &dwrite {
            Some(dw) => {
                let (width, height) = dw.cell_size();
                (width, height, height)
            }
            // GDI 路径同样按配置行高留白，和 DirectWrite 路径观感一致。
            None => (
                gdi_w,
                ((gdi_h as f32) * pct).round().max(gdi_h as f32) as i32,
                gdi_h,
            ),
        };
        crate::platform::logging::info(&format!(
            "字体后端：{}，单元格 {}x{}（{} {}px）",
            if dwrite.is_some() { "DirectWrite" } else { "GDI" },
            cell_w,
            cell_h,
            face,
            size
        ));

        Ok(TextRenderer {
            fonts,
            cell_w,
            cell_h,
            line_h,
            face: face.to_string(),
            size,
            line_height,
            dwrite,
        })
    }

    pub fn cell_size(&self) -> (i32, i32) {
        (self.cell_w, self.cell_h)
    }

    /// 字体原始行高（不含行高百分比留白），D2D 路径做垂直居中用。
    pub fn line_height_px(&self) -> i32 {
        self.line_h
    }

    /// DirectWrite 实际使用的字号（让 D2D 硬件路径保持同样的字形步进）。
    pub fn fitted_size(&self) -> Option<f32> {
        self.dwrite.as_ref().map(|dwrite| dwrite.fitted_size())
    }

    /// 字体是否仍是同一套（配置热重载时判断要不要重建）。
    pub fn matches(&self, face: &str, size: u16, line_height: u16) -> bool {
        self.face == face && self.size == size && self.line_height == line_height
    }

    /// 绘制一帧：单元格背景（同色 run 合并）→ 文字 → 下划线/删除线 → 光标。
    pub fn draw(&mut self, dib: &mut Dib, frame: &Frame, cursor_visible: bool) {
        let style = &frame.style;
        let base_fg = style
            .foreground
            .map(|color| resolve(color, style, DEFAULT_FG))
            .unwrap_or(DEFAULT_FG);
        let base_bg = style
            .background
            .map(|color| resolve(color, style, DEFAULT_BG))
            .unwrap_or(DEFAULT_BG);
        let (cell_w, cell_h) = (self.cell_w, self.cell_h);
        let dc = dib.dc();
        unsafe {
            win32::SetBkMode(dc, win32::TRANSPARENT);
        }
        let cols = frame.cols;
        let rows = frame.rows;
        if cols == 0 || rows == 0 {
            return;
        }

        // 1) 单元格背景：同色水平 run 合并成一次 FillRect。
        //    有背景图片时，默认背景的格子不填色，让底下的真实像素透出来。
        let has_background = frame.background.is_some();
        for y in 0..rows {
            let row = y * cols;
            let mut x = 0;
            while x < cols {
                let start = x;
                let default = has_background
                    && frame.default_bg.get(row + x).copied().unwrap_or(false);
                let bg = cell_colors(&frame.cells[row + x], style, base_fg, base_bg).1;
                x += 1;
                while x < cols {
                    let next_default = has_background
                        && frame.default_bg.get(row + x).copied().unwrap_or(false);
                    let next = cell_colors(&frame.cells[row + x], style, base_fg, base_bg).1;
                    if next != bg || next_default != default {
                        break;
                    }
                    x += 1;
                }
                if default {
                    continue;
                }
                dib.fill_gdi(
                    start as i32 * cell_w,
                    y as i32 * cell_h,
                    (x - start) as i32 * cell_w,
                    cell_h,
                    bg,
                );
            }
        }

        // 2) 文字：同一属性 run 内只切一次颜色/字体；连续窄字符整段一次输出。
        //    DirectWrite 可用时整段排版（连字/彩色 emoji），否则退回 GDI。
        let mut current_font: i32 = -1;
        let mut current_color: Option<u32> = None;
        let thickness = (cell_h / 14).max(2);
        // GDI 路径：字形在 1.2 倍行高的单元格内垂直居中。
        let text_offset = ((cell_h - self.line_h) / 2).max(0);
        // 下划线/删除线要等 DirectWrite 的 `EndDraw` 之后再画（GDI 直接写像素，
        // 不能和 D2D 的批次交错）。
        let mut decorations: Vec<(i32, i32, i32, i32, Rgb)> = Vec::new();
        if let Some(dw) = self.dwrite.as_mut() {
            dw.bind(dc, dib.width(), dib.height());
            dw.begin();
        }
        for y in 0..rows {
            let row = y * cols;
            let mut x = 0;
            while x < cols {
                let cell = &frame.cells[row + x];
                let flags = cell.attrs.flags;
                if flags & ATTR_WIDE_TAIL != 0 {
                    x += 1;
                    continue;
                }
                let (fg, _) = cell_colors(cell, style, base_fg, base_bg);
                let font = font_index(flags);
                let hidden = flags & ATTR_HIDDEN != 0;
                let narrow =
                    !hidden && cell.combining == 0 && char_width(cell.ch) == 1;
                if narrow {
                    // 等宽字体按字符步进，连续窄字符一次输出不会错位。
                    let start = x;
                    let mut run = String::new();
                    while x < cols {
                        let next = &frame.cells[row + x];
                        let next_flags = next.attrs.flags;
                        if next_flags & ATTR_WIDE_TAIL != 0
                            || next_flags & ATTR_HIDDEN != 0
                            || next.combining != 0
                            || char_width(next.ch) != 1
                        {
                            break;
                        }
                        let (next_fg, _) = cell_colors(next, style, base_fg, base_bg);
                        if font_index(next_flags) != font || next_fg != fg {
                            break;
                        }
                        run.push(next.ch);
                        x += 1;
                    }
                    if let Some(dw) = self.dwrite.as_mut() {
                        dw.text(
                            start as i32 * cell_w,
                            y as i32 * cell_h,
                            &run,
                            font as usize,
                            fg,
                            (cols - start) as i32 * cell_w,
                        );
                    } else {
                        self.select_font(dc, font, &mut current_font);
                        self.set_color(dc, colorref(fg), &mut current_color);
                        emit_text(
                            dc,
                            start as i32 * cell_w,
                            y as i32 * cell_h + text_offset,
                            &run,
                        );
                    }
                    for cx in start..x {
                        let flags = frame.cells[row + cx].attrs.flags;
                        if flags & ATTR_UNDERLINE != 0 {
                            decorations.push((
                                cx as i32 * cell_w,
                                (y as i32 + 1) * cell_h - thickness,
                                cell_w,
                                thickness,
                                fg,
                            ));
                        }
                        if flags & ATTR_STRIKE != 0 {
                            decorations.push((
                                cx as i32 * cell_w,
                                y as i32 * cell_h + cell_h / 2,
                                cell_w,
                                thickness,
                                fg,
                            ));
                        }
                    }
                    continue;
                }

                // 宽字符 / 组合符 / 隐藏单元：单格绘制。
                let text = if hidden { String::new() } else { cell_text(cell) };
                if !text.is_empty() {
                    if let Some(dw) = self.dwrite.as_mut() {
                        dw.text(
                            x as i32 * cell_w,
                            y as i32 * cell_h,
                            &text,
                            font as usize,
                            fg,
                            (cols - x) as i32 * cell_w,
                        );
                    } else {
                        self.select_font(dc, font, &mut current_font);
                        self.set_color(dc, colorref(fg), &mut current_color);
                        emit_text(
                            dc,
                            x as i32 * cell_w,
                            y as i32 * cell_h + text_offset,
                            &text,
                        );
                    }
                }
                if !hidden {
                    if flags & ATTR_UNDERLINE != 0 {
                        decorations.push((
                            x as i32 * cell_w,
                            (y as i32 + 1) * cell_h - thickness,
                            cell_w,
                            thickness,
                            fg,
                        ));
                    }
                    if flags & ATTR_STRIKE != 0 {
                        decorations.push((
                            x as i32 * cell_w,
                            y as i32 * cell_h + cell_h / 2,
                            cell_w,
                            thickness,
                            fg,
                        ));
                    }
                }
                x += 1;
            }
        }

        if let Some(dw) = self.dwrite.as_mut() {
            dw.end();
        }
        for (x, y, width, height, color) in decorations {
            dib.fill_rect(x, y, width, height, color);
        }

        // 3) 光标：块 / 下划线 / 竖线。
        if cursor_visible {
            if let Some((cx, cy)) = frame.cursor {
                if cx < cols && cy < rows {
                    self.draw_cursor(dib, frame, cx, cy, base_fg, base_bg);
                }
            }
        }
    }

    fn select_font(&self, dc: HANDLE, font: i32, current: &mut i32) {
        if *current != font {
            unsafe {
                win32::SelectObject(dc, self.fonts[font as usize]);
            }
            *current = font;
        }
    }

    fn set_color(&self, dc: HANDLE, color: u32, current: &mut Option<u32>) {
        if *current != Some(color) {
            unsafe {
                win32::SetTextColor(dc, color);
            }
            *current = Some(color);
        }
    }

    fn draw_cursor(
        &mut self,
        dib: &mut Dib,
        frame: &Frame,
        cx: usize,
        cy: usize,
        base_fg: Rgb,
        base_bg: Rgb,
    ) {
        let (cell_w, cell_h) = (self.cell_w, self.cell_h);
        let cell = &frame.cells[cy * frame.cols + cx];
        let (fg, bg) = cell_colors(cell, &frame.style, base_fg, base_bg);
        // OSC 12：应用光标颜色（未设置时沿用前景色）。
        let fg = frame
            .style
            .cursor
            .map(|color| resolve(color, &frame.style, base_fg))
            .unwrap_or(fg);
        let x = cx as i32 * cell_w;
        let y = cy as i32 * cell_h;
        let thickness = (cell_h / 14).max(2);
        match frame.cursor_shape {
            // DECSCUSR 3/4：下划线
            3 | 4 => {
                dib.fill_rect(x, y + cell_h - thickness, cell_w, thickness, fg);
            }
            // DECSCUSR 5/6：竖线
            5 | 6 => {
                dib.fill_rect(x, y, (cell_w / 8).max(2), cell_h, fg);
            }
            // 其余：实心方块（反色重画字符）；失焦时画空心框。
            _ => {
                if frame.cursor_hollow {
                    let t = (cell_w / 12).max(1);
                    dib.fill_rect(x, y, cell_w, t, fg);
                    dib.fill_rect(x, y + cell_h - t, cell_w, t, fg);
                    dib.fill_rect(x, y, t, cell_h, fg);
                    dib.fill_rect(x + cell_w - t, y, t, cell_h, fg);
                    return;
                }
                dib.fill_rect(x, y, cell_w, cell_h, fg);
                let text = cell_text(cell);
                if !text.is_empty() {
                    if let Some(dw) = self.dwrite.as_mut() {
                        dw.bind(dib.dc(), dib.width(), dib.height());
                        dw.begin();
                        dw.text(
                            x,
                            y,
                            &text,
                            font_index(cell.attrs.flags) as usize,
                            bg,
                            cell_w,
                        );
                        dw.end();
                    } else {
                        let dc = dib.dc();
                        unsafe {
                            win32::SelectObject(
                                dc,
                                self.fonts[font_index(cell.attrs.flags) as usize],
                            );
                            win32::SetTextColor(dc, colorref(bg));
                            win32::SetBkMode(dc, win32::TRANSPARENT);
                        }
                        let wide = win32::wide(&text);
                        unsafe {
                            win32::ExtTextOutW(
                                dc,
                                x,
                                y + ((cell_h - self.line_h) / 2).max(0),
                                0,
                                std::ptr::null(),
                                wide.as_ptr(),
                                (wide.len() - 1) as u32,
                                std::ptr::null(),
                            );
                        }
                    }
                }
            }
        }
    }

    /// 输入法组字条：在光标处画一个带底色的卡片 + 下划线，最多占 `max_cells` 格。
    pub fn draw_composition(
        &mut self,
        dib: &mut Dib,
        x_cell: usize,
        y_cell: usize,
        text: &str,
        max_cells: usize,
    ) {
        if text.is_empty() || max_cells == 0 {
            return;
        }
        let (cell_w, cell_h) = (self.cell_w, self.cell_h);
        let cells = text.chars().count().min(max_cells).max(1);
        let x = x_cell as i32 * cell_w;
        let y = y_cell as i32 * cell_h;
        let width = cells as i32 * cell_w;
        // 卡片底 + 下划线，和正文区分开。
        dib.fill_rect(x, y, width, cell_h, (0x18, 0x2C, 0x4A));
        dib.fill_rect(x, y + cell_h - 2, width, 2, (0x4F, 0x9C, 0xFF));
        let shown: String = text.chars().take(cells).collect();
        if let Some(dw) = self.dwrite.as_mut() {
            dw.bind(dib.dc(), dib.width(), dib.height());
            dw.begin();
            dw.text(x, y, &shown, 0, (0xF2, 0xF2, 0xF2), width);
            dw.end();
            return;
        }
        let dc = dib.dc();
        let mut font = -1;
        let mut color = None;
        self.select_font(dc, 0, &mut font);
        self.set_color(dc, colorref((0xF2, 0xF2, 0xF2)), &mut color);
        unsafe {
            win32::SetBkMode(dc, win32::TRANSPARENT);
        }
        emit_text(
            dc,
            x,
            y + ((cell_h - self.line_h) / 2).max(0),
            &shown,
        );
    }
}

impl Drop for TextRenderer {
    fn drop(&mut self) {
        for font in self.fonts.iter() {
            if !font.is_null() {
                unsafe {
                    win32::DeleteObject(*font);
                }
            }
        }
    }
}

/// 一次 `ExtTextOutW` 输出（`text` 不含结尾 NUL，长度单独传）。
fn emit_text(dc: HANDLE, x: i32, y: i32, text: &str) {
    if text.is_empty() {
        return;
    }
    let wide = win32::wide(text);
    unsafe {
        win32::ExtTextOutW(
            dc,
            x,
            y,
            0,
            std::ptr::null(),
            wide.as_ptr(),
            (wide.len() - 1) as u32,
            std::ptr::null(),
        );
    }
}

fn create_font(face: &str, size: u16, weight: i32, italic: bool) -> HANDLE {
    let mut name = [0u16; 32];
    for (index, unit) in face.encode_utf16().take(31).enumerate() {
        name[index] = unit;
    }
    unsafe {
        win32::CreateFontW(
            -(size as i32),
            0,
            0,
            0,
            weight,
            if italic { 1 } else { 0 },
            0,
            0,
            win32::DEFAULT_CHARSET,
            0,
            0,
            win32::CLEARTYPE_QUALITY,
            win32::FIXED_PITCH | win32::FF_MODERN,
            name.as_ptr(),
        )
    }
}

/// 单元格显示文本：基字符 + 组合符；宽字符右半格与空白返回空串。
pub(super) fn cell_text(cell: &Cell) -> String {
    let mut text = String::new();
    if cell.ch != '\0' && cell.ch != ' ' && char_width(cell.ch) > 0 {
        text.push(cell.ch);
    }
    if let Some(marks) = combining_text(cell.combining) {
        text.push_str(&marks);
    }
    text
}

pub(super) fn font_index(flags: u16) -> i32 {
    let bold = flags & ATTR_BOLD != 0;
    let italic = flags & ATTR_ITALIC != 0;
    match (bold, italic) {
        (false, false) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (true, true) => 3,
    }
}

pub(super) fn cell_colors(cell: &Cell, style: &FrameStyle, base_fg: Rgb, base_bg: Rgb) -> (Rgb, Rgb) {
    let mut fg = resolve(cell.attrs.fg, style, base_fg);
    let mut bg = resolve(cell.attrs.bg, style, base_bg);
    if cell.attrs.flags & ATTR_REVERSE != 0 {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.attrs.flags & ATTR_DIM != 0 {
        fg = mix(fg, bg, 128);
    }
    (fg, bg)
}

fn mix(from: Rgb, to: Rgb, alpha: u16) -> Rgb {
    let a = alpha.min(255) as u32;
    let inv = 255 - a;
    let blend = |x: u8, y: u8| -> u8 {
        ((x as u32 * inv + y as u32 * a) / 255) as u8
    };
    (
        blend(from.0, to.0),
        blend(from.1, to.1),
        blend(from.2, to.2),
    )
}

/// `Color` → RGB：`Default` 用默认色、`Indexed(0..16)` 用配色调色板、其余查 xterm 256 表。
pub fn resolve(color: Color, style: &FrameStyle, fallback: Rgb) -> Rgb {
    match color {
        Color::Default => fallback,
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => {
            if index < 16 {
                match style.palette {
                    Some(palette) => match palette[index as usize] {
                        Color::Rgb(r, g, b) => (r, g, b),
                        _ => ansi16(index),
                    },
                    None => ansi16(index),
                }
            } else {
                xterm256(index)
            }
        }
    }
}

fn ansi16(index: u8) -> Rgb {
    const TABLE: [Rgb; 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    TABLE[index as usize]
}

fn xterm256(index: u8) -> Rgb {
    if index < 232 {
        let n = (index - 16) as usize;
        let levels = [0u8, 95, 135, 175, 215, 255];
        (
            levels[n / 36],
            levels[(n % 36) / 6],
            levels[n % 6],
        )
    } else {
        let value = 8 + 10 * (index - 232);
        (value, value, value)
    }
}

fn colorref(color: Rgb) -> u32 {
    color.0 as u32 | (color.1 as u32) << 8 | (color.2 as u32) << 16
}
