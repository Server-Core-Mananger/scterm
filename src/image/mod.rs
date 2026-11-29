//! 图片：解码、等比缩放与半块字符渲染。
//!
//! 零第三方依赖：优先用 GDI+（`platform::gdiplus`）解码 PNG/JPG/GIF/BMP 等；
//! 没有 GDI+ 时回退到内置的 24/32 位未压缩 BMP 解码器。
//!
//! 终端里用「半块字符」近似显示图片：一个单元格输出 `▀`，
//! 上半像素做前景色、下半像素做背景色，一列字符等于 1×2 像素。

use std::path::Path;

use crate::emulation::screen::Color;
use crate::platform::gdiplus;

pub mod kitty;
pub mod sixel;

/// 盒式模糊：水平/垂直各两遍，近似高斯，用来柔化背景图（半径 1–20）。
pub fn blur(src: &Rgba, radius: usize) -> Rgba {
    if src.width < 3 || src.height < 3 {
        return src.clone();
    }
    let radius = radius.clamp(1, 20);
    let mut pixels = src.pixels.clone();
    let mut temp = vec![0u8; pixels.len()];
    for _ in 0..2 {
        blur_pass(&pixels, &mut temp, src.width, src.height, radius, true);
        blur_pass(&temp, &mut pixels, src.width, src.height, radius, false);
    }
    Rgba::new(src.width, src.height, pixels)
}

fn blur_pass(src: &[u8], dst: &mut [u8], width: usize, height: usize, radius: usize, horizontal: bool) {
    let (outer, inner) = if horizontal {
        (height, width)
    } else {
        (width, height)
    };
    let window = (radius * 2 + 1) as u32;
    let mut prefix = vec![0u32; (inner + 1) * 4];
    for line in 0..outer {
        // 逐行/逐列做前缀和，窗口求和 O(1)，避免半径大时卡顿。
        for pos in 0..inner {
            let (x, y) = if horizontal { (pos, line) } else { (line, pos) };
            let index = (y * width + x) * 4;
            for channel in 0..4 {
                prefix[(pos + 1) * 4 + channel] =
                    prefix[pos * 4 + channel] + src[index + channel] as u32;
            }
        }
        let edge = |pos: usize| -> usize {
            let (x, y) = if horizontal { (pos, line) } else { (line, pos) };
            (y * width + x) * 4
        };
        for pos in 0..inner {
            let start = pos.saturating_sub(radius);
            let end = (pos + radius).min(inner - 1);
            let left_pad = radius.saturating_sub(pos) as u32;
            let right_pad = ((pos + radius).saturating_sub(inner - 1)) as u32;
            let (x, y) = if horizontal { (pos, line) } else { (line, pos) };
            let index = (y * width + x) * 4;
            for channel in 0..4 {
                let sum = prefix[(end + 1) * 4 + channel] - prefix[start * 4 + channel]
                    + left_pad * src[edge(0) + channel] as u32
                    + right_pad * src[edge(inner - 1) + channel] as u32;
                dst[index + channel] = (sum / window) as u8;
            }
        }
    }
}

/// 解码后的 RGBA8 位图，行优先。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Rgba {
    /// `pixels` 必须是 `width * height * 4` 字节；长度不符时按空白图处理。
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Rgba {
        let width = width.max(1);
        let height = height.max(1);
        let pixels = if pixels.len() == width * height * 4 {
            pixels
        } else {
            vec![0; width * height * 4]
        };
        Rgba {
            width,
            height,
            pixels,
        }
    }

    pub fn pixel(&self, x: usize, y: usize) -> (u8, u8, u8, u8) {
        if x >= self.width || y >= self.height {
            return (0, 0, 0, 0);
        }
        let index = (y * self.width + x) * 4;
        (
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
            self.pixels[index + 3],
        )
    }

    /// 按像素矩形裁剪（越界自动钳制；宽高为 0 时按 1 处理）。
    pub fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> Rgba {
        let x0 = x.min(self.width.saturating_sub(1));
        let y0 = y.min(self.height.saturating_sub(1));
        let w = w.min(self.width - x0).max(1);
        let h = h.min(self.height - y0).max(1);
        if x0 == 0 && y0 == 0 && w == self.width && h == self.height {
            return self.clone();
        }
        let mut pixels = Vec::with_capacity(w * h * 4);
        for row in 0..h {
            let start = ((y0 + row) * self.width + x0) * 4;
            pixels.extend_from_slice(&self.pixels[start..start + w * 4]);
        }
        Rgba {
            width: w,
            height: h,
            pixels,
        }
    }

    /// 合成到黑色背景后的不透明 RGB（终端里没有真正的透明层）。
    pub fn blended(&self, x: usize, y: usize) -> (u8, u8, u8) {
        let (r, g, b, a) = self.pixel(x, y);
        if a == 255 {
            return (r, g, b);
        }
        if a == 0 {
            return (0, 0, 0);
        }
        let alpha = a as u16;
        let mix = |v: u8| -> u8 { ((v as u16 * alpha) / 255) as u8 };
        (mix(r), mix(g), mix(b))
    }

    /// 整体亮度（0–255），ASCII 降级用。
    pub fn luminance(&self, x: usize, y: usize) -> u8 {
        let (r, g, b) = self.blended(x, y);
        ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as u8
    }
}

/// GDI+ 解码结果转成统一的 `Rgba`。
pub fn from_gdiplus(image: &gdiplus::Image) -> Rgba {
    Rgba::new(image.width, image.height, image.pixels.clone())
}

/// 读取并解码图片：GDI+ 优先，失败时回退内置 BMP 解码。
pub fn load(path: &Path) -> Result<Rgba, String> {
    if let Some(image) = gdiplus::load(path) {
        return Ok(from_gdiplus(&image));
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("无法读取图片 {}：{e}", path.display()))?;
    if let Some(image) = load_bmp(&bytes) {
        return Ok(image);
    }
    Err(format!(
        "无法解码图片 {}：GDI+ 不可用，且文件不是受支持的 BMP（24/32 位未压缩）",
        path.display()
    ))
}

/// 从内存解码图片（Kitty / iTerm2 进程内图片协议用）：GDI+ 优先，BMP 兜底。
pub fn load_bytes(bytes: &[u8]) -> Option<Rgba> {
    if let Some(image) = gdiplus::load_bytes(bytes) {
        return Some(from_gdiplus(&image));
    }
    load_bmp(bytes)
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn i32_at(bytes: &[u8], offset: usize) -> Option<i32> {
    u32_at(bytes, offset).map(|value| value as i32)
}

/// 内置 BMP 解码：只支持 24/32 位、`BI_RGB`（未压缩）、自下而上或自上而下。
pub fn load_bmp(bytes: &[u8]) -> Option<Rgba> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return None;
    }
    let data_offset = u32_at(bytes, 10)? as usize;
    let header_size = u32_at(bytes, 14)?;
    if header_size < 40 {
        return None;
    }
    let width = i32_at(bytes, 18)?;
    let raw_height = i32_at(bytes, 22)?;
    let bit_count = u16_at(bytes, 28)?;
    let compression = u32_at(bytes, 30)?;
    if width <= 0 || raw_height == 0 || compression != 0 {
        return None;
    }
    if bit_count != 24 && bit_count != 32 {
        return None;
    }
    let width = width as usize;
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs() as usize;
    let bytes_per_pixel = (bit_count / 8) as usize;
    // 全部用 checked 运算：损坏/恶意 BMP 的宽高会让 stride*height 溢出，
    // 溢出后绕过边界校验就会越界切片 panic，或分配超大内存。
    let stride = width.checked_mul(bytes_per_pixel)?.checked_add(3)? & !3;
    let data_end = data_offset.checked_add(stride.checked_mul(height)?)?;
    if data_offset < 54 || data_end > bytes.len() {
        return None;
    }
    let total = width.checked_mul(height)?.checked_mul(4)?;
    if total > 1 << 30 {
        return None;
    }

    let mut pixels = vec![0u8; total];
    for y in 0..height {
        let source_row = if top_down { y } else { height - 1 - y };
        let row = data_offset + source_row * stride;
        for x in 0..width {
            let index = row + x * bytes_per_pixel;
            let b = bytes[index];
            let g = bytes[index + 1];
            let r = bytes[index + 2];
            // BI_RGB 的 32 位 BMP 常把 alpha 留成 0，这里按不透明处理。
            let a = if bytes_per_pixel == 4 && bytes[index + 3] != 0 {
                bytes[index + 3]
            } else {
                255
            };
            let out = (y * width + x) * 4;
            pixels[out] = r;
            pixels[out + 1] = g;
            pixels[out + 2] = b;
            pixels[out + 3] = a;
        }
    }
    Some(Rgba {
        width,
        height,
        pixels,
    })
}

/// 面积平均缩放（缩小用；放大时退化为最近邻）。
pub fn resize_area(src: &Rgba, width: usize, height: usize) -> Rgba {
    let width = width.max(1);
    let height = height.max(1);
    if src.width == width && src.height == height {
        return src.clone();
    }
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        let sy0 = y * src.height / height;
        let sy1 = (((y + 1) * src.height) / height)
            .max(sy0 + 1)
            .min(src.height);
        for x in 0..width {
            let sx0 = x * src.width / width;
            let sx1 = (((x + 1) * src.width) / width)
                .max(sx0 + 1)
                .min(src.width);
            let (mut r, mut g, mut b, mut a, mut count) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let index = (sy * src.width + sx) * 4;
                    r += src.pixels[index] as u64;
                    g += src.pixels[index + 1] as u64;
                    b += src.pixels[index + 2] as u64;
                    a += src.pixels[index + 3] as u64;
                    count += 1;
                }
            }
            let count = count.max(1);
            let out = (y * width + x) * 4;
            pixels[out] = (r / count) as u8;
            pixels[out + 1] = (g / count) as u8;
            pixels[out + 2] = (b / count) as u8;
            pixels[out + 3] = (a / count) as u8;
        }
    }
    Rgba {
        width,
        height,
        pixels,
    }
}

/// 按终端列数算出的行数：像素网格是 `cols × rows*2`，保持原图宽高比。
pub fn rows_for_columns(img: &Rgba, cols: usize) -> usize {
    let cols = cols.max(1);
    let rows = cols as f64 * img.height as f64 / img.width.max(1) as f64 / 2.0;
    (rows.round() as usize).max(1)
}

/// 一个半块字符单元格：上半像素颜色 + 下半像素颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HalfCell {
    pub top: Color,
    pub bottom: Color,
}

/// 把图片缩放成 `cols × (rows*2)` 像素，再配成半块单元格。
pub fn half_blocks(src: &Rgba, cols: usize, rows: usize) -> Vec<HalfCell> {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let scaled = resize_area(src, cols, rows * 2);
    let mut cells = Vec::with_capacity(cols * rows);
    for y in 0..rows {
        for x in 0..cols {
            let (tr, tg, tb) = scaled.blended(x, y * 2);
            let (br, bg, bb) = scaled.blended(x, y * 2 + 1);
            cells.push(HalfCell {
                top: Color::Rgb(tr, tg, tb),
                bottom: Color::Rgb(br, bg, bb),
            });
        }
    }
    cells
}

/// 背景图适配方式（`[render] background_fit`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// 等比填满，裁掉溢出部分（默认）。
    #[default]
    Cover,
    /// 等比完整显示，四周留背景。
    Contain,
    /// 拉伸填满，可能变形。
    Stretch,
    /// 原图 1 像素 = 1 个单元格/1 个屏幕像素，平铺。
    Tile,
}

impl Fit {
    pub fn parse(text: &str) -> Option<Fit> {
        match text.trim().to_ascii_lowercase().as_str() {
            "cover" => Some(Fit::Cover),
            "contain" => Some(Fit::Contain),
            "stretch" => Some(Fit::Stretch),
            "tile" => Some(Fit::Tile),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Fit::Cover => "cover",
            Fit::Contain => "contain",
            Fit::Stretch => "stretch",
            Fit::Tile => "tile",
        }
    }

    /// 设置面板里的中文名。
    pub fn label(self) -> &'static str {
        match self {
            Fit::Cover => "填满裁剪",
            Fit::Contain => "完整留边",
            Fit::Stretch => "拉伸",
            Fit::Tile => "平铺",
        }
    }
}

/// 某个矩形区域的平均颜色（越界部分裁掉；完全在界外返回 `None`）。
fn average_rect(img: &Rgba, x0: f64, y0: f64, x1: f64, y1: f64) -> Option<(u8, u8, u8)> {
    let left = x0.floor().max(0.0) as usize;
    let top = y0.floor().max(0.0) as usize;
    let right = x1.ceil().min(img.width as f64).max(0.0) as usize;
    let bottom = y1.ceil().min(img.height as f64).max(0.0) as usize;
    if right <= left || bottom <= top {
        return None;
    }
    let mut r = 0u64;
    let mut g = 0u64;
    let mut b = 0u64;
    let mut count = 0u64;
    for y in top..bottom {
        for x in left..right {
            let (pr, pg, pb) = img.blended(x, y);
            r += pr as u64;
            g += pg as u64;
            b += pb as u64;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some(((r / count) as u8, (g / count) as u8, (b / count) as u8))
}

/// 按适配方式把图片采样成「每格一个颜色」；`None` 表示该格没有图片内容。
pub fn sample_cells(img: &Rgba, cols: usize, rows: usize, fit: Fit) -> Vec<Option<(u8, u8, u8)>> {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let mut out = vec![None; cols * rows];
    if fit == Fit::Tile {
        // 原图 1 像素对应 1 格，适合纹理类小图。
        for y in 0..rows {
            for x in 0..cols {
                out[y * cols + x] = Some(img.blended(x % img.width, y % img.height));
            }
        }
        return out;
    }

    // 在「单元格坐标系」里算出图片占据的矩形（可能超出画布）。
    let (dw, dh) = match fit {
        Fit::Stretch => (cols as f64, rows as f64),
        Fit::Cover => {
            let scale = (cols as f64 / img.width as f64).max(rows as f64 / img.height as f64);
            (img.width as f64 * scale, img.height as f64 * scale)
        }
        _ => {
            let scale = (cols as f64 / img.width as f64).min(rows as f64 / img.height as f64);
            (img.width as f64 * scale, img.height as f64 * scale)
        }
    };
    let ox = (cols as f64 - dw) / 2.0;
    let oy = (rows as f64 - dh) / 2.0;
    if dw <= 0.0 || dh <= 0.0 {
        return out;
    }
    for y in 0..rows {
        // 单元格在单元格坐标系里的范围 → 映射回原图像素范围。
        let sy0 = (y as f64 - oy) * img.height as f64 / dh;
        let sy1 = (y as f64 + 1.0 - oy) * img.height as f64 / dh;
        if sy1 <= 0.0 || sy0 >= img.height as f64 {
            continue;
        }
        for x in 0..cols {
            let sx0 = (x as f64 - ox) * img.width as f64 / dw;
            let sx1 = (x as f64 + 1.0 - ox) * img.width as f64 / dw;
            if sx1 <= 0.0 || sx0 >= img.width as f64 {
                continue;
            }
            out[y * cols + x] = average_rect(img, sx0, sy0, sx1, sy1);
        }
    }
    out
}

/// `scterm img` 的参数（`--256` 走 256 色、`--ascii` 只输出字符）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    pub color256: bool,
    pub ascii: bool,
}

const ASCII_RAMP: [u8; 10] = [b' ', b'.', b':', b'-', b'=', b'+', b'*', b'#', b'%', b'@'];

/// 生成 ANSI 转义序列（真彩色或 256 色），每行以 `\x1b[0m` + 换行结束。
pub fn to_ansi(img: &Rgba, cols: usize, rows: usize, options: &Options) -> String {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let mut out = String::with_capacity(cols * rows * 24);
    if options.ascii {
        let scaled = resize_area(img, cols, rows * 2);
        for y in 0..rows {
            for x in 0..cols {
                let top = scaled.luminance(x, y * 2) as usize;
                let bottom = scaled.luminance(x, y * 2 + 1) as usize;
                let level = (top + bottom) / 2 * (ASCII_RAMP.len() - 1) / 255;
                out.push(ASCII_RAMP[level.min(ASCII_RAMP.len() - 1)] as char);
            }
            out.push('\n');
        }
        return out;
    }

    let blocks = half_blocks(img, cols, rows);
    for y in 0..rows {
        for x in 0..cols {
            let block = blocks[y * cols + x];
            let (tr, tg, tb) = rgb_of(block.top);
            let (br, bg, bb) = rgb_of(block.bottom);
            if options.color256 {
                out.push_str(&format!(
                    "\x1b[38;5;{}m\x1b[48;5;{}m▀",
                    crate::render::quantize(tr, tg, tb),
                    crate::render::quantize(br, bg, bb)
                ));
            } else {
                out.push_str(&format!(
                    "\x1b[38;2;{tr};{tg};{tb}m\x1b[48;2;{br};{bg};{bb}m▀"
                ));
            }
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

fn rgb_of(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (0, 0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: usize, height: usize, pixels: Vec<u8>) -> Rgba {
        Rgba::new(width, height, pixels)
    }

    #[test]
    fn blur_softens_impulse_and_keeps_size() {
        let mut pixels = vec![0u8; 5 * 3 * 4];
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let center = (5 + 2) * 4;
        pixels[center] = 255;
        pixels[center + 1] = 255;
        pixels[center + 2] = 255;
        let out = blur(&Rgba::new(5, 3, pixels), 1);
        assert_eq!((out.width, out.height), (5, 3));
        assert!(out.pixel(2, 1).0 < 255, "中心应被柔化");
        assert!(out.pixel(1, 1).0 > 0, "邻域应被扩散");
    }

    #[test]
    fn resize_area_averages_pixels() {
        // 2x2：黑白各半，缩成 1x1 应得到中灰。
        let src = image(
            2,
            2,
            vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ],
        );
        let out = resize_area(&src, 1, 1);
        assert_eq!(out.width, 1);
        assert_eq!(out.height, 1);
        assert_eq!(out.pixel(0, 0), (127, 127, 127, 255));
    }

    #[test]
    fn half_blocks_take_two_pixel_rows() {
        let src = image(
            1,
            2,
            vec![255, 0, 0, 255, 0, 0, 255, 255],
        );
        let blocks = half_blocks(&src, 1, 1);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].top, Color::Rgb(255, 0, 0));
        assert_eq!(blocks[0].bottom, Color::Rgb(0, 0, 255));
    }

    #[test]
    fn rows_for_columns_keeps_square_image_square() {
        let src = image(100, 100, vec![0; 100 * 100 * 4]);
        assert_eq!(rows_for_columns(&src, 40), 20);
    }

    #[test]
    fn decodes_24bit_bmp() {
        // 2x2、24 位、自下而上：左下红、右下绿、左上蓝、右上白。
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&70u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&54u32.to_le_bytes());
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        // 第一行（图片底部）：蓝(BGR 255,0,0)、白
        bytes.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        // 第二行（图片顶部）：红(BGR 0,0,255)、绿
        bytes.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);

        let img = load_bmp(&bytes).expect("应能解码 24 位 BMP");
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(img.pixel(0, 0), (255, 0, 0, 255), "左上应为红色");
        assert_eq!(img.pixel(1, 0), (0, 255, 0, 255), "右上应为绿色");
        assert_eq!(img.pixel(0, 1), (0, 0, 255, 255), "左下应为蓝色");
        assert_eq!(img.pixel(1, 1), (255, 255, 255, 255));
    }

    #[test]
    fn ansi_output_uses_half_blocks() {
        let src = image(1, 2, vec![255, 0, 0, 255, 0, 255, 0, 255]);
        let text = to_ansi(&src, 1, 1, &Options::default());
        assert!(text.contains("▀"));
        assert!(text.contains("38;2;255;0;0"));
        assert!(text.ends_with("\x1b[0m\n"));
        let ascii = to_ansi(&src, 1, 1, &Options { ascii: true, ..Default::default() });
        assert_eq!(ascii.lines().count(), 1);
        assert!(!ascii.contains('\u{1b}'));
    }

    #[test]
    fn sample_cells_stretch_averages_and_contain_leaves_margins() {
        // 2×2 黑白各半，拉伸到 1 格应为中灰。
        let src = image(
            2,
            2,
            vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ],
        );
        let cells = sample_cells(&src, 1, 1, Fit::Stretch);
        assert_eq!(cells, vec![Some((127, 127, 127))]);

        // 1×1 图放进 3×1，只有中间一格有内容。
        let white = image(1, 1, vec![255, 255, 255, 255]);
        let cells = sample_cells(&white, 3, 1, Fit::Contain);
        assert_eq!(cells[0], None);
        assert_eq!(cells[1], Some((255, 255, 255)));
        assert_eq!(cells[2], None);
    }

    #[test]
    fn sample_cells_tile_repeats_image() {
        let src = image(1, 2, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        let cells = sample_cells(&src, 2, 2, Fit::Tile);
        assert_eq!(
            cells,
            vec![
                Some((255, 0, 0)),
                Some((255, 0, 0)),
                Some((0, 0, 255)),
                Some((0, 0, 255)),
            ]
        );
    }

    #[test]
    fn fit_parses_known_names() {
        assert_eq!(Fit::parse("COVER"), Some(Fit::Cover));
        assert_eq!(Fit::parse("contain"), Some(Fit::Contain));
        assert_eq!(Fit::parse("stretch"), Some(Fit::Stretch));
        assert_eq!(Fit::parse("tile"), Some(Fit::Tile));
        assert_eq!(Fit::parse("zoom"), None);
    }
}
