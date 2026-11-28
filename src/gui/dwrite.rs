//! Direct2D + DirectWrite 文字后端（连字、字重、字体回退与彩色 emoji）。
//!
//! 手写 COM：`LoadLibraryW` + `GetProcAddress` 动态取 `DWriteCreateFactory` /
//! `D2D1CreateFactory`，按虚表下标调用；缺 DLL 或创建失败时返回 `None`，
//! 调用方自动退回 GDI（Server Core 上同样可用）。
//!
//! 渲染目标用 `ID2D1DCRenderTarget` 直接绑到 `Dib` 的内存 DC，
//! 所以呈现路径仍是「先画内存位图、`WM_PAINT` 里一次 `BitBlt`」。
//!
//! 虚表下标来自本机 Windows SDK（10.0.26100）`dwrite.h` / `d2d1.h`。

use std::ffi::c_void;
use std::ptr::null_mut;

use crate::platform::win32::{self, HANDLE};

use super::gdi::Rgb;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// {B859EE5A-D838-4B5B-A2E8-1ADC7D93DB48}
const IID_DWRITE_FACTORY: Guid = Guid {
    data1: 0xB859_EE5A,
    data2: 0xD838,
    data3: 0x4B5B,
    data4: [0xA2, 0xE8, 0x1A, 0xDC, 0x7D, 0x93, 0xDB, 0x48],
};

/// {06152247-6F50-465A-9245-118BFD3B6007}
const IID_D2D1_FACTORY: Guid = Guid {
    data1: 0x0615_2247,
    data2: 0x6F50,
    data3: 0x465A,
    data4: [0x92, 0x45, 0x11, 0x8B, 0xFD, 0x3B, 0x60, 0x07],
};

const DWRITE_FACTORY_TYPE_SHARED: u32 = 0;
const DWRITE_FONT_WEIGHT_NORMAL: u32 = 400;
const DWRITE_FONT_WEIGHT_BOLD: u32 = 700;
const DWRITE_FONT_STYLE_NORMAL: u32 = 0;
const DWRITE_FONT_STYLE_ITALIC: u32 = 2;
const DWRITE_FONT_STRETCH_NORMAL: u32 = 5;
/// `IDWriteTextFormat::SetWordWrapping`
const DWRITE_WORD_WRAPPING_NO_WRAP: u32 = 1;
const DWRITE_TEXT_ALIGNMENT_LEADING: u32 = 0;
const DWRITE_PARAGRAPH_ALIGNMENT_NEAR: u32 = 0;
/// `ID2D1RenderTarget::DrawText` 的选项：让 COLR/CPAL 彩色字形按本色渲染。
const D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT: u32 = 0x4;
const D2D1_FACTORY_TYPE_SINGLE_THREADED: u32 = 0;
const D2D1_RENDER_TARGET_TYPE_DEFAULT: u32 = 0;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const D2D1_ALPHA_MODE_IGNORE: u32 = 3;

// ---------- 结构体 ----------

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RectF {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ColorF {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

/// `D2D1_RENDER_TARGET_PROPERTIES`
#[repr(C)]
#[derive(Clone, Copy)]
struct RenderTargetProperties {
    kind: u32,
    format: u32,
    alpha_mode: u32,
    dpi_x: f32,
    dpi_y: f32,
    usage: u32,
    min_level: u32,
}

/// `DWRITE_TEXT_METRICS`
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TextMetrics {
    left: f32,
    top: f32,
    width: f32,
    width_including_trailing_whitespace: f32,
    height: f32,
    layout_width: f32,
    layout_height: f32,
    max_bidi_reordering_depth: u32,
    line_count: u32,
}

/// 虚表第 `index` 项（IUnknown 占 0..=2）。
unsafe fn vt(ptr: *mut c_void, index: usize) -> *const c_void {
    let vtable = *(ptr as *const *const *const c_void);
    *vtable.add(index)
}

unsafe fn release(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let f: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(vt(ptr, 2));
    f(ptr);
}

/// DirectWrite/Direct2D 文字渲染器；创建失败即整体不可用。
pub struct Dwrite {
    dwrite: *mut c_void,
    d2d: *mut c_void,
    target: *mut c_void,
    brush: *mut c_void,
    /// 常规 / 粗体 / 斜体 / 粗斜体四套 TextFormat。
    formats: [*mut c_void; 4],
    dwrite_lib: HANDLE,
    d2d_lib: HANDLE,
    /// 当前绑定的 DC 与尺寸（`BindDC` 只在变化时调用）。
    dc: HANDLE,
    width: i32,
    height: i32,
    cell_w: i32,
    cell_h: i32,
    /// 字体原始行高（不含 1.2 倍行距）；文字在单元格内垂直居中用。
    line_h: i32,
    /// 对齐整数步进后的实际字号（D2D 硬件路径复用）。
    fitted: f32,
}

impl Dwrite {
    /// 加载 DLL 并创建工厂/渲染目标/四种字重的 TextFormat。
    pub fn new(face: &str, size: u16, line_height: u16) -> Option<Dwrite> {
        unsafe {
            let dwrite_lib = win32::LoadLibraryW(win32::wide("dwrite.dll").as_ptr());
            let d2d_lib = win32::LoadLibraryW(win32::wide("d2d1.dll").as_ptr());
            if dwrite_lib.is_null() || d2d_lib.is_null() {
                if !dwrite_lib.is_null() {
                    win32::FreeLibrary(dwrite_lib);
                }
                if !d2d_lib.is_null() {
                    win32::FreeLibrary(d2d_lib);
                }
                return None;
            }
            let create_dwrite: unsafe extern "system" fn(u32, *const Guid, *mut *mut c_void) -> i32 =
                match win32::GetProcAddress(dwrite_lib, b"DWriteCreateFactory\0".as_ptr()) {
                    ptr if ptr.is_null() => {
                        win32::FreeLibrary(dwrite_lib);
                        win32::FreeLibrary(d2d_lib);
                        return None;
                    }
                    ptr => std::mem::transmute(ptr),
                };
            let create_d2d: unsafe extern "system" fn(
                u32,
                *const Guid,
                *const c_void,
                *mut *mut c_void,
            ) -> i32 =
                match win32::GetProcAddress(d2d_lib, b"D2D1CreateFactory\0".as_ptr()) {
                    ptr if ptr.is_null() => {
                        win32::FreeLibrary(dwrite_lib);
                        win32::FreeLibrary(d2d_lib);
                        return None;
                    }
                    ptr => std::mem::transmute(ptr),
                };

            let mut dwrite: *mut c_void = null_mut();
            if create_dwrite(DWRITE_FACTORY_TYPE_SHARED, &IID_DWRITE_FACTORY, &mut dwrite) < 0
                || dwrite.is_null()
            {
                win32::FreeLibrary(dwrite_lib);
                win32::FreeLibrary(d2d_lib);
                return None;
            }
            let mut d2d: *mut c_void = null_mut();
            if create_d2d(
                D2D1_FACTORY_TYPE_SINGLE_THREADED,
                &IID_D2D1_FACTORY,
                std::ptr::null(),
                &mut d2d,
            ) < 0
                || d2d.is_null()
            {
                release(dwrite);
                win32::FreeLibrary(dwrite_lib);
                win32::FreeLibrary(d2d_lib);
                return None;
            }

            let properties = RenderTargetProperties {
                kind: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alpha_mode: D2D1_ALPHA_MODE_IGNORE,
                dpi_x: 96.0,
                dpi_y: 96.0,
                usage: 0,
                min_level: 0,
            };
            let create_target: unsafe extern "system" fn(
                *mut c_void,
                *const RenderTargetProperties,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(vt(d2d, 16));
            let mut target: *mut c_void = null_mut();
            if create_target(d2d, &properties, &mut target) < 0 || target.is_null() {
                release(d2d);
                release(dwrite);
                win32::FreeLibrary(dwrite_lib);
                win32::FreeLibrary(d2d_lib);
                return None;
            }

            let mut dw = Dwrite {
                dwrite,
                d2d,
                target,
                brush: null_mut(),
                formats: [null_mut(); 4],
                dwrite_lib,
                d2d_lib,
                dc: null_mut(),
                width: 0,
                height: 0,
                cell_w: 1,
                cell_h: 1,
                line_h: 1,
                fitted: size as f32,
            };
            if !dw.create_brush() || !dw.create_formats(face, size as f32) {
                return None;
            }
            // 字号微调：直接按 em 字号排版时，等宽字体的步进是小数（如 6.6px），
            // 整段绘制会累积误差。把字号放大到「步进正好等于整数单元格宽」，
            // 既保留整段排版（连字/彩色 emoji），又不会逐行错位。
            let mut fitted = size as f32;
            let mut cell = None;
            for _ in 0..4 {
                let (advance, height) = dw.measure()?;
                let cell_w = advance.round().max(1.0);
                if (advance - cell_w).abs() <= 0.02 {
                    cell = Some((cell_w as i32, height));
                    break;
                }
                let next = fitted * cell_w / advance;
                if (next - fitted).abs() < 0.01 {
                    cell = Some((cell_w as i32, height));
                    break;
                }
                fitted = next;
                dw.release_formats();
                if !dw.create_formats(face, fitted) {
                    return None;
                }
            }
            let (cell_w, raw_line_h) = cell?;
            dw.cell_w = cell_w;
            // 行高百分比可配（默认 120%）：字形在单元格内垂直居中。
            dw.line_h = raw_line_h.round().max(1.0) as i32;
            let pct = line_height.clamp(100, 180) as f32 / 100.0;
            dw.cell_h = ((raw_line_h * pct).round() as i32).max(dw.line_h);
            dw.fitted = fitted;
            Some(dw)
        }
    }

    /// `measure` 返回 `(步进宽, 行高)`（单位像素，未取整）。
    unsafe fn measure(&mut self) -> Option<(f32, f32)> {
        let sample = win32::wide("M");
        let create: unsafe extern "system" fn(
            *mut c_void,
            *const u16,
            u32,
            *mut c_void,
            f32,
            f32,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vt(self.dwrite, 18));
        let mut layout: *mut c_void = null_mut();
        if create(
            self.dwrite,
            sample.as_ptr(),
            1,
            self.formats[0],
            4096.0,
            4096.0,
            &mut layout,
        ) < 0
            || layout.is_null()
        {
            return None;
        }
        let get_metrics: unsafe extern "system" fn(*mut c_void, *mut TextMetrics) =
            std::mem::transmute(vt(layout, 60));
        let mut metrics = TextMetrics::default();
        get_metrics(layout, &mut metrics);
        release(layout);
        if metrics.width <= 0.0 || metrics.height <= 0.0 {
            return None;
        }
        Some((metrics.width, metrics.height))
    }

    unsafe fn create_brush(&mut self) -> bool {
        let color = ColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        let create: unsafe extern "system" fn(
            *mut c_void,
            *const ColorF,
            *const c_void,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vt(self.target, 8));
        let mut brush: *mut c_void = null_mut();
        if create(self.target, &color, std::ptr::null(), &mut brush) < 0 || brush.is_null() {
            return false;
        }
        self.brush = brush;
        true
    }

    /// 创建（或重建）四套字重的 TextFormat；调用前会先释放旧的。
    unsafe fn create_formats(&mut self, face: &str, size: f32) -> bool {
        self.release_formats();
        let family = win32::wide(face);
        let locale = win32::wide("zh-CN");
        let create: unsafe extern "system" fn(
            *mut c_void,
            *const u16,
            *mut c_void,
            u32,
            u32,
            u32,
            f32,
            *const u16,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vt(self.dwrite, 15));
        let variants = [
            (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL),
            (DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL),
            (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC),
            (DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_ITALIC),
        ];
        for (index, (weight, style)) in variants.iter().enumerate() {
            let mut format: *mut c_void = null_mut();
            let hr = create(
                self.dwrite,
                family.as_ptr(),
                null_mut(),
                *weight,
                *style,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                locale.as_ptr(),
                &mut format,
            );
            if hr < 0 || format.is_null() {
                return false;
            }
            // 不换行、左上对齐：逐段文字按单元格坐标手工排版。
            let set_wrap: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(vt(format, 5));
            let set_align: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(vt(format, 3));
            let set_para: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(vt(format, 4));
            set_wrap(format, DWRITE_WORD_WRAPPING_NO_WRAP);
            set_align(format, DWRITE_TEXT_ALIGNMENT_LEADING);
            set_para(format, DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            self.formats[index] = format;
        }
        true
    }

    unsafe fn release_formats(&mut self) {
        for format in self.formats.iter_mut() {
            release(*format);
            *format = null_mut();
        }
    }

    pub fn cell_size(&self) -> (i32, i32) {
        (self.cell_w, self.cell_h)
    }

    /// 对齐整数步进后的实际字号（D2D 硬件路径用它创建 TextFormat）。
    pub fn fitted_size(&self) -> f32 {
        self.fitted
    }

    /// 把渲染目标绑到后备缓冲的内存 DC（尺寸变化时重绑）。
    pub fn bind(&mut self, dc: HANDLE, width: i32, height: i32) {
        if dc == self.dc && width == self.width && height == self.height {
            return;
        }
        let rect = win32::RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        unsafe {
            let bind: unsafe extern "system" fn(*mut c_void, HANDLE, *const win32::RECT) -> i32 =
                std::mem::transmute(vt(self.target, 57));
            bind(self.target, dc, &rect);
        }
        self.dc = dc;
        self.width = width;
        self.height = height;
    }

    pub fn begin(&mut self) {
        unsafe {
            let begin: unsafe extern "system" fn(*mut c_void) =
                std::mem::transmute(vt(self.target, 48));
            begin(self.target);
        }
    }

    pub fn end(&mut self) {
        unsafe {
            let end: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32 =
                std::mem::transmute(vt(self.target, 49));
            let mut tag1 = 0u32;
            let mut tag2 = 0u32;
            end(self.target, &mut tag1, &mut tag2);
        }
    }

    /// 在 `(x, y)` 画一段文字；`variant` 对应常规/粗/斜/粗斜。
    pub fn text(&mut self, x: i32, y: i32, text: &str, variant: usize, color: Rgb, max_width: i32) {
        if text.is_empty() || self.brush.is_null() || variant >= self.formats.len() {
            return;
        }
        let color = ColorF {
            r: color.0 as f32 / 255.0,
            g: color.1 as f32 / 255.0,
            b: color.2 as f32 / 255.0,
            a: 1.0,
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let offset = ((self.cell_h - self.line_h) / 2).max(0);
        let rect = RectF {
            left: x as f32,
            top: (y + offset) as f32,
            right: (x + max_width.max(1)) as f32,
            bottom: (y + offset + self.line_h + 2) as f32,
        };
        unsafe {
            let set_color: unsafe extern "system" fn(*mut c_void, *const ColorF) =
                std::mem::transmute(vt(self.brush, 8));
            set_color(self.brush, &color);
            let draw: unsafe extern "system" fn(
                *mut c_void,
                *const u16,
                u32,
                *mut c_void,
                *const RectF,
                *mut c_void,
                u32,
                u32,
            ) = std::mem::transmute(vt(self.target, 27));
            draw(
                self.target,
                wide.as_ptr(),
                wide.len() as u32,
                self.formats[variant],
                &rect,
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                0,
            );
        }
    }
}

impl Drop for Dwrite {
    fn drop(&mut self) {
        unsafe {
            for format in self.formats.iter() {
                release(*format);
            }
            release(self.brush);
            release(self.target);
            release(self.d2d);
            release(self.dwrite);
            if !self.dwrite_lib.is_null() {
                win32::FreeLibrary(self.dwrite_lib);
            }
            if !self.d2d_lib.is_null() {
                win32::FreeLibrary(self.d2d_lib);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_metrics_are_plausible_and_integral() {
        // 精简镜像上没有 dwrite.dll 时返回 None，属于预期降级。
        let Some(mut dw) = Dwrite::new("Consolas", 12, 120) else {
            return;
        };
        let (cell_w, cell_h) = dw.cell_size();
        assert!((3..=40).contains(&cell_w), "单元格宽异常：{cell_w}");
        assert!((5..=80).contains(&cell_h), "单元格高异常：{cell_h}");
        // 字号微调后步进应与整数单元格宽对齐（否则整段文字会逐字错位）。
        let (advance, height) = unsafe { dw.measure() }.expect("测量步进");
        assert!(
            (advance - cell_w as f32).abs() <= 0.05,
            "步进 {advance} 未对齐单元格宽 {cell_w}"
        );
        assert!(
            (height - cell_h as f32).abs() <= height * 0.25 + 1.0,
            "行高 {height} 与单元格高 {cell_h} 相差过大（应约 1.2 倍）"
        );
    }
}
