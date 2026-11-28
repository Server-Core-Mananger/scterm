//! Kitty 图形协议：`ESC _ G <控制项>;<base64 数据> ESC \`。
//!
//! 实现的子集：`a=t/T`（传输/传输并显示）、`a=p`（显示已缓存图片）、`a=d`（删除）、
//! `a=f`（动画帧）、`a=a`（动画控制）、`a=q`（支持性查询）；格式 `f=32`（RGBA）、
//! `f=24`（RGB）、`f=100`（PNG/JPG，走 GDI+）。分片传输（`m=1`）会先攒起来，
//! 最后一片再解码。
//!
//! 支持的显示参数：`c`/`r` 目标单元格、`X`/`Y` 格偏移、`p` placement id、
//! `z` 叠放顺序、`x/y/w/h` 源图像裁剪、`U=1` Unicode 占位符、`q` 静默级别。

use super::Rgba;

/// 一次传输（`a=t` / `a=T` / `a=f` 动画帧）。
pub struct Transmit {
    pub id: u32,
    pub image: Rgba,
    /// `a=T` 为真：传完立即在光标处显示。
    pub display: bool,
    /// 目标尺寸（单元格），来自 `c` / `r`。
    pub cols: Option<usize>,
    pub rows: Option<usize>,
    /// `a=f` 动画帧序号（`r`）。
    pub frame: Option<u32>,
    /// 该帧显示时长（毫秒，`z`）。
    pub delay_ms: u32,
    /// 客户端 placement id（`p=`，0 表示未指定）。
    pub placement_id: u32,
    /// 叠放顺序（`z=`，越大越靠上）。
    pub z: i32,
    /// 相对光标的格偏移（`X` / `Y`）。
    pub offset: (usize, usize),
    /// 源图像裁剪矩形（像素，`x,y,w,h`）。
    pub src: Option<(usize, usize, usize, usize)>,
    /// `U=1`：在覆盖的字符格写入 Unicode 占位符。
    pub placeholder: bool,
}

pub enum Step {
    /// 分片还没传完。
    More,
    Transmit(Transmit),
    Display {
        id: u32,
        cols: Option<usize>,
        rows: Option<usize>,
        /// 相对光标的格偏移（`X` / `Y`）。
        offset: (usize, usize),
        placement_id: u32,
        z: i32,
        src: Option<(usize, usize, usize, usize)>,
        placeholder: bool,
    },
    /// 删除：按图片 id / placement id，或全部清除。
    Delete {
        image: Option<u32>,
        placement: Option<u32>,
        all: bool,
    },
    /// `a=q`：查询终端是否支持图形协议。
    Query { id: u32, quiet: u8 },
    /// `a=a`：动画控制（`s=1` 停止，`s=2/3` 播放）。
    Animate { id: u32, run: bool },
    Ignore,
}

/// 分片传输的暂存状态。
#[derive(Default)]
pub struct Pending {
    control: String,
    data: Vec<u8>,
    active: bool,
}

impl Pending {
    fn reset(&mut self) {
        self.control.clear();
        self.data.clear();
        self.active = false;
    }
}

/// 解析一条 APC 消息（含开头的 `G`）。
pub fn parse(payload: &[u8], pending: &mut Pending) -> Step {
    if payload.first() != Some(&b'G') {
        return Step::Ignore;
    }
    let body = &payload[1..];
    let (control, data) = match body.iter().position(|b| *b == b';') {
        Some(index) => (&body[..index], &body[index + 1..]),
        None => (body, &body[body.len()..]),
    };
    let control = String::from_utf8_lossy(control).to_string();
    let keys = parse_control(&control);

    if pending.active {
        pending.data.extend_from_slice(data);
        if lookup(&keys, "m").map(|v| v.as_str()) == Some("1") {
            return Step::More;
        }
        let result = finish(&pending.control.clone(), &pending.data);
        pending.reset();
        return result;
    }

    if lookup(&keys, "m").map(|v| v.as_str()) == Some("1") {
        pending.active = true;
        pending.control = control;
        pending.data.extend_from_slice(data);
        return Step::More;
    }
    finish(&control, data)
}

fn finish(control: &str, data: &[u8]) -> Step {
    let keys = parse_control(control);
    let action = lookup(&keys, "a").map(|v| v.as_str()).unwrap_or("t");
    let id = lookup(&keys, "i").and_then(|v| v.parse().ok()).unwrap_or(0);
    let cols = lookup(&keys, "c").and_then(|v| v.parse().ok());
    let rows = lookup(&keys, "r").and_then(|v| v.parse().ok());
    let placement_id = lookup(&keys, "p").and_then(|v| v.parse().ok()).unwrap_or(0);
    let z = lookup(&keys, "z")
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0);
    let quiet = lookup(&keys, "q")
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0);
    let offset = (
        lookup(&keys, "X").and_then(|v| v.parse().ok()).unwrap_or(0),
        lookup(&keys, "Y").and_then(|v| v.parse().ok()).unwrap_or(0),
    );
    let src = source_rect(&keys);
    let placeholder = lookup(&keys, "U").map(|v| v.as_str()) == Some("1");
    match action {
        "d" => {
            let selector = lookup(&keys, "d")
                .map(|v| v.as_str().to_ascii_lowercase())
                .unwrap_or_else(|| "a".to_string());
            let image = lookup(&keys, "i").and_then(|v| v.parse().ok());
            let placement = lookup(&keys, "p").and_then(|v| v.parse().ok());
            if selector.contains('p') {
                Step::Delete {
                    image: None,
                    placement,
                    all: false,
                }
            } else if selector.contains('i') || selector.contains('n') {
                Step::Delete {
                    image,
                    placement: None,
                    all: false,
                }
            } else if selector.contains('a') {
                Step::Delete {
                    image: None,
                    placement: None,
                    all: true,
                }
            } else if image.is_none() && placement.is_none() {
                Step::Delete {
                    image: None,
                    placement: None,
                    all: true,
                }
            } else {
                Step::Delete {
                    image,
                    placement,
                    all: false,
                }
            }
        }
        "q" => Step::Query { id, quiet },
        "a" => {
            let state = lookup(&keys, "s").and_then(|v| v.parse::<u32>().ok()).unwrap_or(2);
            Step::Animate {
                id,
                run: state != 1,
            }
        }
        "p" => Step::Display {
            id,
            cols,
            rows,
            offset,
            placement_id,
            z,
            src,
            placeholder,
        },
        "t" | "T" | "f" => {
            let format = lookup(&keys, "f")
                .and_then(|v| v.parse().ok())
                .unwrap_or(32u32);
            let Some(bytes) = crate::emulation::parser::base64_decode(
                &String::from_utf8_lossy(data),
            ) else {
                return Step::Ignore;
            };
            let image = match format {
                24 | 32 => {
                    let width = lookup(&keys, "s").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let height = lookup(&keys, "v").and_then(|v| v.parse().ok()).unwrap_or(0);
                    raw_pixels(&bytes, width, height, format == 32)
                }
                100 => crate::image::load_bytes(&bytes),
                _ => None,
            };
            let Some(image) = image else {
                return Step::Ignore;
            };
            Step::Transmit(Transmit {
                id,
                image,
                display: action == "T",
                cols,
                rows,
                frame: (action == "f").then(|| lookup(&keys, "r").and_then(|v| v.parse().ok()).unwrap_or(0)),
                delay_ms: lookup(&keys, "z")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                placement_id,
                z,
                offset,
                src,
                placeholder,
            })
        }
        _ => Step::Ignore,
    }
}

/// `x/y/w/h` 源图像裁剪矩形（像素）；宽或高为 0 时视为未指定。
fn source_rect(keys: &[(String, String)]) -> Option<(usize, usize, usize, usize)> {
    let x = lookup(keys, "x").and_then(|v| v.parse().ok()).unwrap_or(0);
    let y = lookup(keys, "y").and_then(|v| v.parse().ok()).unwrap_or(0);
    let w: usize = lookup(keys, "w").and_then(|v| v.parse().ok()).unwrap_or(0);
    let h: usize = lookup(keys, "h").and_then(|v| v.parse().ok()).unwrap_or(0);
    if w == 0 || h == 0 {
        None
    } else {
        Some((x, y, w, h))
    }
}

/// `k=v,k=v` → 表；空值与非法项忽略。
fn parse_control(control: &str) -> Vec<(String, String)> {
    control
        .split(',')
        .filter_map(|item| {
            let (key, value) = item.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                None
            } else {
                Some((key.to_string(), value.trim().to_string()))
            }
        })
        .collect()
}

fn lookup<'a>(keys: &'a [(String, String)], key: &str) -> Option<&'a String> {
    keys.iter()
        .find(|(existing, _)| existing == key)
        .map(|(_, value)| value)
}

fn raw_pixels(bytes: &[u8], width: usize, height: usize, alpha: bool) -> Option<Rgba> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = width.saturating_mul(height).saturating_mul(if alpha { 4 } else { 3 });
    if bytes.len() < expected {
        return None;
    }
    let mut pixels = Vec::with_capacity(width * height * 4);
    if alpha {
        pixels.extend_from_slice(&bytes[..expected]);
    } else {
        for chunk in bytes[..expected].chunks_exact(3) {
            pixels.extend_from_slice(chunk);
            pixels.push(255);
        }
    }
    Some(Rgba::new(width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(data: &[u8]) -> String {
        const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let value = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(TABLE[(value >> 18) as usize & 63] as char);
            out.push(TABLE[(value >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                TABLE[(value >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[value as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    #[test]
    fn transmits_rgba_image() {
        // 2×1 像素：红、绿
        let raw = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let payload = format!("Ga=T,f=32,s=2,v=1,i=7;{}", b64(&raw));
        let mut pending = Pending::default();
        match parse(payload.as_bytes(), &mut pending) {
            Step::Transmit(t) => {
                assert_eq!((t.image.width, t.image.height), (2, 1));
                assert_eq!(t.image.pixel(0, 0), (255, 0, 0, 255));
                assert_eq!(t.image.pixel(1, 0), (0, 255, 0, 255));
                assert!(t.display);
                assert_eq!(t.id, 7);
            }
            _ => panic!("应识别为传输"),
        }
    }

    #[test]
    fn chunked_transmission_waits_for_last_piece() {
        let raw = [0u8, 0, 255, 255, 0, 0, 255, 255];
        let encoded = b64(&raw);
        let (first, second) = encoded.split_at(4);
        let mut pending = Pending::default();
        let step = parse(format!("Ga=t,f=32,s=1,v=2,m=1;{first}").as_bytes(), &mut pending);
        assert!(matches!(step, Step::More));
        let step = parse(format!("Gm=0;{second}").as_bytes(), &mut pending);
        match step {
            Step::Transmit(t) => {
                assert_eq!((t.image.width, t.image.height), (1, 2));
                assert_eq!(t.image.pixel(0, 0), (0, 0, 255, 255));
            }
            _ => panic!("最后一片应完成解码"),
        }
    }

    #[test]
    fn display_and_delete_commands() {
        let mut pending = Pending::default();
        match parse(b"Ga=p,i=3,c=10,r=5,X=2,Y=1", &mut pending) {
            Step::Display {
                id,
                cols,
                rows,
                offset,
                ..
            } => {
                assert_eq!(id, 3);
                assert_eq!((cols, rows), (Some(10), Some(5)));
                assert_eq!(offset, (2, 1));
            }
            _ => panic!("应识别为显示"),
        }
        match parse(b"Ga=d,d=i,i=7", &mut pending) {
            Step::Delete { image, placement, all } => {
                assert_eq!(image, Some(7));
                assert_eq!(placement, None);
                assert!(!all);
            }
            _ => panic!("应识别为删除指定 id"),
        }
        match parse(b"Ga=d,d=p,p=9", &mut pending) {
            Step::Delete { image, placement, all } => {
                assert_eq!(image, None);
                assert_eq!(placement, Some(9));
                assert!(!all);
            }
            _ => panic!("应识别为按 placement 删除"),
        }
        match parse(b"Ga=d", &mut pending) {
            Step::Delete { image, placement, all } => {
                assert!(image.is_none() && placement.is_none() && all);
            }
            _ => panic!("应识别为全部删除"),
        }
        assert!(matches!(parse(b"Xnot-kitty", &mut pending), Step::Ignore));
    }

    #[test]
    fn parses_query_animation_and_frames() {
        let mut pending = Pending::default();
        match parse(b"Ga=q,i=9", &mut pending) {
            Step::Query { id, quiet } => {
                assert_eq!(id, 9);
                assert_eq!(quiet, 0);
            }
            _ => panic!("应识别为查询"),
        }
        assert!(matches!(
            parse(b"Ga=q,i=9,q=1", &mut pending),
            Step::Query { quiet: 1, .. }
        ));
        match parse(b"Ga=a,i=4,s=1", &mut pending) {
            Step::Animate { id, run } => {
                assert_eq!(id, 4);
                assert!(!run);
            }
            _ => panic!("应识别为动画控制"),
        }
        match parse(b"Ga=f,i=4,r=2,z=80,f=32,s=1,v=1;AAAAAA==", &mut pending) {
            Step::Transmit(t) => {
                assert_eq!(t.id, 4);
                assert_eq!(t.frame, Some(2));
                assert_eq!(t.delay_ms, 80);
                assert!(!t.display);
            }
            _ => panic!("应识别为动画帧"),
        }
    }

    #[test]
    fn parses_placement_z_crop_and_placeholder() {
        let mut pending = Pending::default();
        match parse(b"Ga=p,i=5,p=8,z=-2,x=4,y=6,w=32,h=16,U=1,c=4,r=2", &mut pending) {
            Step::Display {
                placement_id,
                z,
                src,
                placeholder,
                ..
            } => {
                assert_eq!(placement_id, 8);
                assert_eq!(z, -2);
                assert_eq!(src, Some((4, 6, 32, 16)));
                assert!(placeholder);
            }
            _ => panic!("应识别为带 placement 的显示"),
        }
        match parse(b"Ga=T,i=5,p=2,z=7,U=1,f=32,s=1,v=1;AAAAAA==", &mut pending) {
            Step::Transmit(t) => {
                assert_eq!(t.placement_id, 2);
                assert_eq!(t.z, 7);
                assert!(t.placeholder);
                assert!(t.display);
            }
            _ => panic!("应识别为带参数的传输"),
        }
    }
}
