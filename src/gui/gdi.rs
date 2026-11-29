//! GDI 后备缓冲：32bpp BGRA 的 DIB、像素填充/混合、画刷缓存与 BitBlt 呈现。
//!
//! 所有绘制先写内存位图，`WM_PAINT` 只做一次 `BitBlt`，避免闪烁与逐窗格重绘。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;

use crate::platform::win32::{self, HANDLE};

/// RGB 三元组（内存/调色板均按此顺序）。
pub type Rgb = (u8, u8, u8);

/// 后备缓冲：一个内存 DC + 与屏幕兼容的 32 位 DIB 段。
pub struct Dib {
    dc: HANDLE,
    bitmap: HANDLE,
    old_bitmap: HANDLE,
    bits: *mut u32,
    width: i32,
    height: i32,
    /// 画刷缓存：COLORREF → HBRUSH（窗口生命周期内复用）。
    brushes: HashMap<u32, HANDLE>,
}

impl Dib {
    pub fn new(width: i32, height: i32) -> Result<Dib, String> {
        let width = width.max(1);
        let height = height.max(1);
        unsafe {
            let dc = win32::CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err(format!(
                    "创建内存 DC 失败（错误码 {}）",
                    win32::last_error()
                ));
            }
            let mut dib = Dib {
                dc,
                bitmap: null_mut(),
                old_bitmap: null_mut(),
                bits: null_mut(),
                width,
                height,
                brushes: HashMap::new(),
            };
            if let Err(e) = dib.create_bitmap(width, height) {
                win32::DeleteDC(dc);
                return Err(e);
            }
            Ok(dib)
        }
    }

    fn create_bitmap(&mut self, width: i32, height: i32) -> Result<(), String> {
        let info = win32::BITMAPINFO {
            bmiHeader: win32::BITMAPINFOHEADER {
                biSize: std::mem::size_of::<win32::BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // 负高度表示自上而下的行序，与字符网格的行优先一致。
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [win32::RGBQUAD::default(); 1],
        };
        unsafe {
            let mut bits: *mut c_void = null_mut();
            let bitmap = win32::CreateDIBSection(
                self.dc,
                &info,
                win32::DIB_RGB_COLORS,
                &mut bits,
                null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    win32::DeleteObject(bitmap);
                }
                // 失败时必须清掉旧指针：旧位图已被删，继续写像素就是写已释放内存。
                self.bits = null_mut();
                self.width = 1;
                self.height = 1;
                return Err(format!(
                    "创建 DIB 后备缓冲失败（错误码 {}）",
                    win32::last_error()
                ));
            }
            let old = win32::SelectObject(self.dc, bitmap);
            self.bitmap = bitmap;
            self.old_bitmap = old;
            self.bits = bits as *mut u32;
            self.width = width;
            self.height = height;
        }
        Ok(())
    }

    /// 调整后备缓冲尺寸；尺寸没变时什么也不做。
    pub fn resize(&mut self, width: i32, height: i32) -> Result<(), String> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        unsafe {
            if !self.old_bitmap.is_null() {
                win32::SelectObject(self.dc, self.old_bitmap);
            }
            if !self.bitmap.is_null() {
                win32::DeleteObject(self.bitmap);
                self.bitmap = null_mut();
            }
        }
        self.create_bitmap(width, height)
    }

    pub fn dc(&self) -> HANDLE {
        self.dc
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// 把另一个缓冲的像素按 (dx, dy) 偏移拷进来（分层窗口需要窗口大小的源位图）。
    pub fn copy_from(&mut self, src: &Dib, dx: i32, dy: i32) {
        if self.bits.is_null() || src.bits.is_null() || dx < 0 || dy < 0 {
            return;
        }
        let width = src.width.min(self.width.saturating_sub(dx));
        if width <= 0 {
            return;
        }
        let rows = src.height.min(self.height.saturating_sub(dy));
        for y in 0..rows.max(0) {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    src.bits.offset(y as isize * src.width as isize),
                    self.bits
                        .offset((y + dy) as isize * self.width as isize + dx as isize),
                    width as usize,
                );
            }
        }
    }

    /// 直接写入像素的纯色填充（用于整屏底色与渐变）。
    pub fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: Rgb) {
        if self.bits.is_null() || width <= 0 || height <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + width).min(self.width);
        let y1 = (y + height).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let pixel = (color.0 as u32) << 16 | (color.1 as u32) << 8 | color.2 as u32;
        for row in y0..y1 {
            let start = row as isize * self.width as isize + x0 as isize;
            let line = unsafe { std::slice::from_raw_parts_mut(self.bits.offset(start), (x1 - x0) as usize) };
            for slot in line {
                *slot = pixel;
            }
        }
    }

    /// 用 GDI `FillRect` 填充（走缓存的画刷，适合大量小矩形）。
    pub fn fill_gdi(&mut self, x: i32, y: i32, width: i32, height: i32, color: Rgb) {
        if width <= 0 || height <= 0 {
            return;
        }
        let brush = self.brush(color);
        if brush.is_null() {
            return;
        }
        let rect = win32::RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        unsafe {
            win32::FillRect(self.dc, &rect, brush);
        }
    }

    fn brush(&mut self, color: Rgb) -> HANDLE {
        let key = (color.0 as u32) | (color.1 as u32) << 8 | (color.2 as u32) << 16;
        if let Some(brush) = self.brushes.get(&key) {
            return *brush;
        }
        let brush = unsafe { win32::CreateSolidBrush(key) };
        if !brush.is_null() {
            self.brushes.insert(key, brush);
        }
        brush
    }

    /// 把 RGBA 位图按 1:1 写进后备缓冲（越界裁剪，alpha 与已有像素混合）。
    ///
    /// 图片层是「真实像素」路径：不经过字符网格，因此不受半块字符的分辨率限制。
    pub fn blit_rgba(&mut self, image: &crate::image::Rgba, x: i32, y: i32) {
        self.blit_rgba_blend(image, x, y, 100, 0);
    }

    /// 带不透明度与压暗的 RGBA 叠加（背景图片用）。
    pub fn blit_rgba_blend(
        &mut self,
        image: &crate::image::Rgba,
        x: i32,
        y: i32,
        opacity: u8,
        dim: u8,
    ) {
        if self.bits.is_null() || opacity == 0 {
            return;
        }
        for sy in 0..image.height {
            let ty = y + sy as i32;
            if ty < 0 || ty >= self.height {
                continue;
            }
            let row = ty as isize * self.width as isize;
            for sx in 0..image.width {
                let tx = x + sx as i32;
                if tx < 0 || tx >= self.width {
                    continue;
                }
                let slot = unsafe { &mut *self.bits.offset(row + tx as isize) };
                blend_pixel(slot, image.pixel(sx, sy), opacity, dim);
            }
        }
    }

    /// 把 RGBA 位图按 1:1 写进后备缓冲，并裁剪到 `clip`（x, y, 宽, 高）内。
    ///
    /// 终端内嵌图片（Sixel）用：图片可能超出所在窗格，裁剪避免画到分隔线/标签栏上。
    pub fn blit_rgba_clipped(
        &mut self,
        image: &crate::image::Rgba,
        x: i32,
        y: i32,
        clip: (i32, i32, i32, i32),
    ) {
        if self.bits.is_null() {
            return;
        }
        let (cx, cy, cw, ch) = clip;
        let x0 = cx.max(0);
        let y0 = cy.max(0);
        let x1 = (cx.saturating_add(cw)).min(self.width);
        let y1 = (cy.saturating_add(ch)).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for sy in 0..image.height {
            let ty = y + sy as i32;
            if ty < y0 || ty >= y1 {
                continue;
            }
            let row = ty as isize * self.width as isize;
            for sx in 0..image.width {
                let tx = x + sx as i32;
                if tx < x0 || tx >= x1 {
                    continue;
                }
                let slot = unsafe { &mut *self.bits.offset(row + tx as isize) };
                blend_pixel(slot, image.pixel(sx, sy), 100, 0);
            }
        }
    }

    /// 测试用：读回某个像素的 RGB（越界返回黑色）。
    #[cfg(test)]
    pub fn pixel(&self, x: i32, y: i32) -> Rgb {
        if self.bits.is_null() || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return (0, 0, 0);
        }
        let value = unsafe { *self.bits.offset(y as isize * self.width as isize + x as isize) };
        (
            ((value >> 16) & 0xFF) as u8,
            ((value >> 8) & 0xFF) as u8,
            (value & 0xFF) as u8,
        )
    }

    /// 平铺：原图 1 像素 = 1 屏幕像素，铺满整个后备缓冲。
    pub fn blit_rgba_tiled(&mut self, image: &crate::image::Rgba, opacity: u8, dim: u8) {
        if self.bits.is_null() || opacity == 0 {
            return;
        }
        for ty in 0..self.height {
            let row = ty as isize * self.width as isize;
            let sy = ty as usize % image.height;
            for tx in 0..self.width {
                let sx = tx as usize % image.width;
                let slot = unsafe { &mut *self.bits.offset(row + tx as isize) };
                blend_pixel(slot, image.pixel(sx, sy), opacity, dim);
            }
        }
    }

    /// 渐变铺底：逐像素插值（GUI 比 conhost 的逐格渐变更平滑）。
    pub fn fill_gradient(
        &mut self,
        gradient: &crate::render::Gradient,
        width: i32,
        height: i32,
    ) {
        if self.bits.is_null() {
            return;
        }
        let width = width.min(self.width).max(1);
        let height = height.min(self.height).max(1);
        for y in 0..height {
            let row = y as isize * self.width as isize;
            for x in 0..width {
                let crate::emulation::screen::Color::Rgb(r, g, b) =
                    gradient.at(x as usize, y as usize, width as usize, height as usize)
                else {
                    continue;
                };
                let slot = unsafe { &mut *self.bits.offset(row + x as isize) };
                *slot = (r as u32) << 16 | (g as u32) << 8 | b as u32;
            }
        }
    }

    /// 整屏底色。
    pub fn clear(&mut self, color: Rgb) {
        let (w, h) = (self.width, self.height);
        self.fill_rect(0, 0, w, h, color);
    }

    /// 把后备缓冲一次性拷到窗口 DC。
    pub fn bitblt(&self, target: HANDLE) {
        if target.is_null() || self.bitmap.is_null() {
            return;
        }
        unsafe {
            win32::BitBlt(
                target,
                0,
                0,
                self.width,
                self.height,
                self.dc,
                0,
                0,
                win32::SRCCOPY,
            );
        }
    }

    /// 背景板模式：把「默认背景格」里的底色像素改成半透明（预乘 alpha），
    /// 其余像素保持不透明。配合 `present_layered` 就能透出后面的 Mica/亚克力模糊。
    ///
    /// 只处理等于 `base` 的像素：文字与图片像素继续不透明，避免发灰。
    pub fn apply_backdrop_alpha(
        &mut self,
        default_bg: &[bool],
        cols: usize,
        cell_w: i32,
        cell_h: i32,
        base: Rgb,
        alpha: u8,
    ) {
        if self.bits.is_null() || cols == 0 || cell_w <= 0 || cell_h <= 0 {
            return;
        }
        let a = alpha.min(255) as u32;
        let target = (base.0 as u32) << 16 | (base.1 as u32) << 8 | base.2 as u32;
        // 先整屏不透明（GDI 填充/文字写出的 alpha 字节是 0）。
        let total = (self.width * self.height) as usize;
        for index in 0..total {
            let slot = unsafe { &mut *self.bits.add(index) };
            *slot |= 0xFF00_0000;
        }
        if a >= 255 {
            return;
        }
        let rows = default_bg.len() / cols;
        for y in 0..rows {
            for x in 0..cols {
                if !default_bg.get(y * cols + x).copied().unwrap_or(false) {
                    continue;
                }
                let x0 = x as i32 * cell_w;
                let y0 = y as i32 * cell_h;
                for py in y0..(y0 + cell_h).min(self.height) {
                    let row = py as isize * self.width as isize;
                    for px in x0..(x0 + cell_w).min(self.width) {
                        let slot = unsafe { &mut *self.bits.offset(row + px as isize) };
                        if *slot & 0x00FF_FFFF != target {
                            continue;
                        }
                        let r = ((*slot >> 16) & 0xFF) * a / 255;
                        let g = ((*slot >> 8) & 0xFF) * a / 255;
                        let b = (*slot & 0xFF) * a / 255;
                        *slot = (a << 24) | (r << 16) | (g << 8) | b;
                    }
                }
            }
        }
    }

    /// 用分层窗口的逐像素 alpha 呈现（背景板模式）。
    pub fn present_layered(&self, hwnd: HANDLE) -> bool {
        if hwnd.is_null() || self.bitmap.is_null() {
            return false;
        }
        unsafe {
            let screen = win32::GetDC(null_mut());
            if screen.is_null() {
                return false;
            }
            let size = win32::SIZE {
                cx: self.width,
                cy: self.height,
            };
            let src = win32::POINT { x: 0, y: 0 };
            let blend = win32::BLENDFUNCTION {
                BlendOp: win32::AC_SRC_OVER,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: win32::AC_SRC_ALPHA,
            };
            let ok = win32::UpdateLayeredWindow(
                hwnd,
                screen,
                std::ptr::null(),
                &size,
                self.dc,
                &src,
                0,
                &blend,
                win32::ULW_ALPHA,
            ) != 0;
            win32::ReleaseDC(null_mut(), screen);
            ok
        }
    }
}

/// 把源像素按不透明度/压暗混合进目标像素（内存序 BGRA，低 24 位是 RGB）。
fn blend_pixel(slot: &mut u32, color: (u8, u8, u8, u8), opacity: u8, dim: u8) {
    let (r, g, b, a) = color;
    if a == 0 {
        return;
    }
    let keep = 100u32.saturating_sub(dim.min(100) as u32);
    let (dr, dg, db) = (
        r as u32 * keep / 100,
        g as u32 * keep / 100,
        b as u32 * keep / 100,
    );
    let alpha = (a as u32 * opacity.min(100) as u32 / 100).min(255);
    if alpha == 255 {
        *slot = (dr << 16) | (dg << 8) | db;
        return;
    }
    let inverse = 255 - alpha;
    let old = *slot;
    let nr = (((old >> 16) & 0xFF) * inverse + dr * alpha) / 255;
    let ng = (((old >> 8) & 0xFF) * inverse + dg * alpha) / 255;
    let nb = ((old & 0xFF) * inverse + db * alpha) / 255;
    *slot = (nr << 16) | (ng << 8) | nb;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_rgba_clipped_keeps_pixels_inside_clip() {
        let mut dib = Dib::new(4, 4).expect("创建 DIB 后备缓冲");
        let image = crate::image::Rgba::new(4, 4, [255, 0, 0, 255].repeat(16));
        dib.blit_rgba_clipped(&image, 0, 0, (1, 1, 2, 2));
        assert_eq!(dib.pixel(1, 1), (255, 0, 0));
        assert_eq!(dib.pixel(2, 2), (255, 0, 0));
        assert_eq!(dib.pixel(0, 0), (0, 0, 0), "裁剪区之外不应被写入");
        assert_eq!(dib.pixel(3, 1), (0, 0, 0));
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.old_bitmap.is_null() {
                win32::SelectObject(self.dc, self.old_bitmap);
            }
            for brush in self.brushes.values() {
                win32::DeleteObject(*brush);
            }
            if !self.bitmap.is_null() {
                win32::DeleteObject(self.bitmap);
            }
            win32::DeleteDC(self.dc);
        }
    }
}
