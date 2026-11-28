//! Sixel 解码：把 DCS `ESC P <参数> q <数据> ESC \` 的正文还原成 RGBA 位图。
//!
//! Sixel 是「六像素高的带（band）」图形：每个数据字符画一列 6 个像素，
//! `-` 换到下一带（向下 6 像素），`$` 回到行首，`#` 选色/定义颜色，`!` 重复。
//! 未绘制的像素保持 alpha 0；DCS 的 P2=1 时用 0 号色铺满整张图。
//!
//! 解码分两遍：第一遍算出绘制范围（宽高），第二遍按范围分配位图并上色。

use super::Rgba;

/// 单边最大像素数，避免异常数据把内存撑爆。
const MAX_SIDE: usize = 4096;
/// 最大总像素数（约 32MB 的 RGBA）。
const MAX_PIXELS: usize = 8 * 1024 * 1024;

type Rgb = (u8, u8, u8);

/// 解码 Sixel 正文（不含 `ESC P ... q` 与 `ESC \`）。
///
/// `background` 对应 DCS 的第二个参数（P2）：`true` 表示用 0 号色填充未绘制像素，
/// `false` 时这些像素是透明的。数据无效或没有画任何东西时返回 `None`。
pub fn decode(data: &[u8], background: bool) -> Option<Rgba> {
    let extents = walk(data, &mut |_, _, _| {});
    if extents.width == 0 || extents.height == 0 {
        return None;
    }
    if extents.width.saturating_mul(extents.height) > MAX_PIXELS {
        return None;
    }
    let (width, height) = (extents.width, extents.height);
    let mut pixels = vec![0u8; width * height * 4];
    walk(data, &mut |x, y, color| {
        if x >= width || y >= height {
            return;
        }
        let index = (y * width + x) * 4;
        pixels[index] = color.0;
        pixels[index + 1] = color.1;
        pixels[index + 2] = color.2;
        pixels[index + 3] = 255;
    });
    let mut image = Rgba::new(width, height, pixels);
    if background {
        let fill = extents.palette[0];
        for y in 0..height {
            for x in 0..width {
                let index = (y * width + x) * 4;
                if image.pixels[index + 3] == 0 {
                    image.pixels[index] = fill.0;
                    image.pixels[index + 1] = fill.1;
                    image.pixels[index + 2] = fill.2;
                    image.pixels[index + 3] = 255;
                }
            }
        }
    }
    Some(image)
}

struct Extents {
    /// 0 表示没有画任何像素。
    width: usize,
    height: usize,
    palette: [Rgb; 256],
}

/// 走一遍六维数据；`paint` 对每个要上色的像素回调一次（顺序即覆盖顺序）。
fn walk(data: &[u8], paint: &mut dyn FnMut(usize, usize, Rgb)) -> Extents {
    let mut palette = default_palette();
    let mut current = 0usize;
    let mut x = 0usize;
    let mut y = 0usize;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut i = 0usize;

    while i < data.len() {
        match data[i] {
            // 数据字符：0x3F..=0x7E，低 6 位依次对应 6 个像素行。
            b'?'..=b'~' => {
                let color = palette[current];
                paint_column(&mut *paint, data[i] - b'?', x, y, color, &mut max_y);
                x = (x + 1).min(MAX_SIDE);
                max_x = max_x.max(x);
                i += 1;
            }
            // `!Pn` 重复后面的数据字符。
            b'!' => {
                i += 1;
                let count = number(data, &mut i).unwrap_or(1).clamp(1, MAX_SIDE);
                let Some(&ch) = data.get(i) else {
                    break;
                };
                if (b'?'..=b'~').contains(&ch) {
                    let bits = ch - b'?';
                    let color = palette[current];
                    for _ in 0..count {
                        paint_column(&mut *paint, bits, x, y, color, &mut max_y);
                        x = (x + 1).min(MAX_SIDE);
                        if x >= MAX_SIDE {
                            break;
                        }
                    }
                    max_x = max_x.max(x);
                    i += 1;
                }
            }
            // `#Pc` 选色，`#Pc;Pu;Px;Py;Pz` 定义颜色。
            b'#' => {
                i += 1;
                let index = number(data, &mut i).unwrap_or(0).min(255);
                current = index;
                if data.get(i) == Some(&b';') {
                    i += 1;
                    let space = number(data, &mut i).unwrap_or(2);
                    let mut component = [0usize; 3];
                    for slot in component.iter_mut() {
                        if data.get(i) == Some(&b';') {
                            i += 1;
                        }
                        *slot = number(data, &mut i).unwrap_or(0);
                    }
                    palette[index] = if space == 1 {
                        hls_to_rgb(component[0], component[1], component[2])
                    } else {
                        rgb(component[0], component[1], component[2])
                    };
                }
            }
            // `"Pan;Pad;Ph;Pv`：像素纵横比与名义尺寸；宽高以实际绘制范围为准。
            b'"' => {
                i += 1;
                for _ in 0..4 {
                    let _ = number(data, &mut i);
                    if data.get(i) == Some(&b';') {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            // 图形回车：回到本带行首。
            b'$' => {
                x = 0;
                i += 1;
            }
            // 图形换行：下一带，行首。
            b'-' => {
                x = 0;
                y += 6;
                i += 1;
            }
            // 空白与未知字节直接跳过（对损坏数据保持宽容）。
            _ => i += 1,
        }
    }

    Extents {
        width: max_x.min(MAX_SIDE),
        height: max_y.min(MAX_SIDE),
        palette,
    }
}

fn paint_column(
    paint: &mut dyn FnMut(usize, usize, Rgb),
    bits: u8,
    x: usize,
    y: usize,
    color: Rgb,
    max_y: &mut usize,
) {
    for row in 0..6 {
        if bits & (1 << row) != 0 {
            paint(x, y + row, color);
            *max_y = (*max_y).max(y + row + 1);
        }
    }
}

/// 读取十进制数字，返回 `None` 表示没有数字；过大的值饱和到 `usize::MAX / 16`。
fn number(data: &[u8], i: &mut usize) -> Option<usize> {
    let start = *i;
    let mut value = 0usize;
    while let Some(&byte) = data.get(*i) {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value
            .saturating_mul(10)
            .saturating_add((byte - b'0') as usize)
            .min(usize::MAX / 16);
        *i += 1;
    }
    if *i == start {
        None
    } else {
        Some(value)
    }
}

/// Sixel 颜色分量是 0–100；超过 100 的按 0–255 处理（部分编码器如此）。
fn scale(value: usize) -> u8 {
    if value > 100 {
        value.min(255) as u8
    } else {
        (value * 255 / 100) as u8
    }
}

fn rgb(r: usize, g: usize, b: usize) -> Rgb {
    (scale(r), scale(g), scale(b))
}

/// HLS（`#Pc;1;Ph;Pl;Ps`，色相 0–360、亮度/饱和度 0–100）转 RGB。
fn hls_to_rgb(h: usize, l: usize, s: usize) -> Rgb {
    let hue = (h % 360) as f64;
    let lightness = (l.min(100) as f64) / 100.0;
    let saturation = (s.min(100) as f64) / 100.0;
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = hue / 60.0;
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (r, g, b) = match sector as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    let to_byte = |value: f64| ((value + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (to_byte(r), to_byte(g), to_byte(b))
}

/// VT340/xterm 的默认 16 色寄存器（百分比），其余寄存器初始为黑色。
fn default_palette() -> [Rgb; 256] {
    const DEFAULTS: [(usize, usize, usize); 16] = [
        (0, 0, 0),
        (20, 20, 80),
        (80, 13, 13),
        (20, 80, 20),
        (80, 20, 80),
        (20, 80, 80),
        (80, 80, 20),
        (80, 80, 80),
        (46, 46, 46),
        (20, 20, 100),
        (100, 22, 22),
        (20, 100, 20),
        (100, 20, 100),
        (20, 100, 100),
        (100, 100, 20),
        (100, 100, 100),
    ];
    let mut palette = [(0u8, 0u8, 0u8); 256];
    for (index, (r, g, b)) in DEFAULTS.iter().enumerate() {
        palette[index] = rgb(*r, *g, *b);
    }
    palette
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red_block() -> Vec<u8> {
        // 定义 1 号色为纯红，然后画两列满高（6 像素）的方块。
        let mut data = b"#1;2;100;0;0#1".to_vec();
        data.extend_from_slice(b"~~");
        data
    }

    #[test]
    fn decodes_red_block() {
        let image = decode(&red_block(), false).expect("应能解码");
        assert_eq!((image.width, image.height), (2, 6));
        assert_eq!(image.pixel(0, 0), (255, 0, 0, 255));
        assert_eq!(image.pixel(1, 5), (255, 0, 0, 255));
    }

    #[test]
    fn repeat_and_band_advance() {
        // 绿色 3 列 × 6 行，`-` 后再画 1 列 → 宽 3、高 12。
        let image = decode(b"#1;2;0;100;0#1!3~-~", false).expect("应能解码");
        assert_eq!((image.width, image.height), (3, 12));
        assert_eq!(image.pixel(2, 0), (0, 255, 0, 255));
        assert_eq!(image.pixel(0, 6), (0, 255, 0, 255));
        assert_eq!(image.pixel(1, 6), (0, 0, 0, 0), "未绘制处应透明");
    }

    #[test]
    fn raster_attributes_are_skipped() {
        // `"1;1;4;4` 后只画一行像素（0x40 = 'A'，值 1 → 只有第 0 行）。
        let image = decode(b"\"1;1;4;4#2;2;0;0;100#2@", false).expect("应能解码");
        assert_eq!((image.width, image.height), (1, 1));
        assert_eq!(image.pixel(0, 0), (0, 0, 255, 255));
    }

    #[test]
    fn carriage_return_restarts_column() {
        // 先画 2 列，再 `$` 回到行首画 1 列：宽度仍是 2，第二遍覆盖第一列。
        let image = decode(b"#1;2;100;0;0#1~~$~", false).expect("应能解码");
        assert_eq!((image.width, image.height), (2, 6));
        assert_eq!(image.pixel(0, 3), (255, 0, 0, 255));
        assert_eq!(image.pixel(1, 3), (255, 0, 0, 255));
    }

    #[test]
    fn opaque_background_fills_holes() {
        // 两列错开画：只有 (0,0) 与 (1,1) 有颜色，P2=1 时空洞应被 0 号色（默认黑）填满。
        let image = decode(b"#1;2;100;0;0#1@A", true).expect("应能解码");
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(image.pixel(0, 0), (255, 0, 0, 255));
        assert_eq!(image.pixel(1, 1), (255, 0, 0, 255));
        assert_eq!(image.pixel(1, 0), (0, 0, 0, 255));
        // 不填背景时同一位置是透明的。
        let transparent = decode(b"#1;2;100;0;0#1@A", false).expect("应能解码");
        assert_eq!(transparent.pixel(1, 0), (0, 0, 0, 0));
    }

    #[test]
    fn hls_conversion_matches_primaries() {
        assert_eq!(hls_to_rgb(0, 50, 100), (255, 0, 0));
        assert_eq!(hls_to_rgb(120, 50, 100), (0, 255, 0));
        assert_eq!(hls_to_rgb(240, 50, 100), (0, 0, 255));
    }

    #[test]
    fn colors_above_100_are_treated_as_255_range() {
        assert_eq!(rgb(255, 128, 0), (255, 128, 0));
    }

    #[test]
    fn empty_or_blank_data_is_rejected() {
        assert!(decode(b"", false).is_none());
        assert!(decode(b"#1;2;100;0;0", false).is_none());
        assert!(decode(b"\"1;1;1;1", false).is_none());
    }
}
