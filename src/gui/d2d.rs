//! Direct2D 硬件合成（`ID2D1HwndRenderTarget`）：整帧底色、文字、图片一次提交。
//!
//! 手写 COM，虚表下标按本机 SDK（10.0.26100）`d2d1.h` / `dwrite.h` 核对：
//! 工厂 `CreateHwndRenderTarget` 是第 14 项；渲染目标 `FillRectangle` 17、
//! `DrawText` 27、`PushAxisAlignedClip` 45、`Clear` 47、`BeginDraw` 48、
//! `EndDraw` 49；`ID2D1HwndRenderTarget::Resize` 是 58。
//!
//! 创建失败（无 D2D、无 GPU/WARP、分层窗口模式）时返回 `None`，
//! 调用方自动退回现有的 GDI + DIB 路径。

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::null_mut;

use crate::emulation::screen::{
    char_width, ATTR_HIDDEN, ATTR_STRIKE, ATTR_UNDERLINE, ATTR_WIDE_TAIL,
};
use crate::image::Rgba;
use crate::platform::win32::{self, HANDLE};
use crate::render::frame::{Frame, FrameStyle};

use super::gdi::Rgb;
use super::text::{cell_colors, cell_text, font_index, resolve, DEFAULT_BG, DEFAULT_FG};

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
const DWRITE_WORD_WRAPPING_NO_WRAP: u32 = 1;
const DWRITE_TEXT_ALIGNMENT_LEADING: u32 = 0;
const DWRITE_PARAGRAPH_ALIGNMENT_NEAR: u32 = 0;
const DWRITE_PARAGRAPH_ALIGNMENT_CENTER: u32 = 1;

const D2D1_FACTORY_TYPE_SINGLE_THREADED: u32 = 0;
const D2D1_RENDER_TARGET_TYPE_DEFAULT: u32 = 0;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const D2D1_ALPHA_MODE_IGNORE: u32 = 3;
const D2D1_ALPHA_MODE_PREMULTIPLIED: u32 = 1;
const D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT: u32 = 0x4;
const D2D1_BITMAP_INTERPOLATION_MODE_LINEAR: u32 = 1;
const D2D1_GAMMA_22: u32 = 0;
const D2D1_EXTEND_MODE_CLAMP: u32 = 0;
/// `D2DERR_RECREATE_TARGET`
const D2DERR_RECREATE_TARGET: i32 = 0x8899_000C_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RectF {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

/// `D2D1_ROUNDED_RECT`（标签卡片 / 圆角按钮）。
#[repr(C)]
#[derive(Clone, Copy)]
struct RoundedRect {
    rect: RectF,
    radius_x: f32,
    radius_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ColorF {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SizeU {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PointF {
    x: f32,
    y: f32,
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

/// `D2D1_HWND_RENDER_TARGET_PROPERTIES`
#[repr(C)]
#[derive(Clone, Copy)]
struct HwndRenderTargetProperties {
    hwnd: HANDLE,
    width: u32,
    height: u32,
    present: u32,
}

/// `D2D1_PIXEL_FORMAT`
#[repr(C)]
#[derive(Clone, Copy)]
struct PixelFormat {
    format: u32,
    alpha_mode: u32,
}

/// `D2D1_BITMAP_PROPERTIES`
#[repr(C)]
#[derive(Clone, Copy)]
struct BitmapProperties {
    format: PixelFormat,
    dpi_x: f32,
    dpi_y: f32,
}

/// `D2D1_GRADIENT_STOP`
#[repr(C)]
#[derive(Clone, Copy)]
struct GradientStop {
    position: f32,
    color: ColorF,
}

/// `D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES`
#[repr(C)]
#[derive(Clone, Copy)]
struct LinearGradientBrushProperties {
    start: PointF,
    end: PointF,
}

unsafe fn vt(ptr: *mut c_void, index: usize) -> *const c_void {
    let vtable = *(ptr as *const *const *const c_void);
    *vtable.add(index)
}

unsafe fn release(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vt(ptr, 2));
    f(ptr);
}

fn color_f(color: Rgb, alpha: f32) -> ColorF {
    ColorF {
        r: color.0 as f32 / 255.0,
        g: color.1 as f32 / 255.0,
        b: color.2 as f32 / 255.0,
        a: alpha,
    }
}

/// 两色线性插值（标签悬停淡入等短动效）。
fn lerp_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| ((x as f32) * (1.0 - t) + (y as f32) * t).round() as u8;
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

struct CachedBitmap {
    /// (源图地址, 目标宽, 目标高, 不透明度, 压暗, 内容指纹)
    key: (usize, i32, i32, u8, u8, usize),
    bitmap: *mut c_void,
}

/// Direct2D 硬件整帧渲染器。
pub struct Renderer {
    dwrite_lib: HANDLE,
    d2d_lib: HANDLE,
    dwrite: *mut c_void,
    d2d: *mut c_void,
    target: *mut c_void,
    brush: *mut c_void,
    formats: [*mut c_void; 4],
    /// 标签栏小字号（常规 / 粗体），用于标签标题与窗口按钮。
    tag_formats: [*mut c_void; 2],
    cell_w: i32,
    cell_h: i32,
    /// 字体原始行高（不含 1.2 倍行距），文字在单元格内垂直居中。
    line_h: i32,
    width: i32,
    height: i32,
    bitmaps: VecDeque<CachedBitmap>,
}

impl Renderer {
    /// 在窗口上创建硬件渲染目标；不支持的机器返回 `None`。
    pub fn new(
        hwnd: HANDLE,
        face: &str,
        size: f32,
        cell_w: i32,
        cell_h: i32,
        line_h: i32,
        width: i32,
        height: i32,
    ) -> Option<Renderer> {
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
            let hwnd_properties = HwndRenderTargetProperties {
                hwnd,
                width: width.max(1) as u32,
                height: height.max(1) as u32,
                present: 0,
            };
            let create_target: unsafe extern "system" fn(
                *mut c_void,
                *const RenderTargetProperties,
                *const HwndRenderTargetProperties,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(vt(d2d, 14));
            let mut target: *mut c_void = null_mut();
            if create_target(d2d, &properties, &hwnd_properties, &mut target) < 0
                || target.is_null()
            {
                release(d2d);
                release(dwrite);
                win32::FreeLibrary(dwrite_lib);
                win32::FreeLibrary(d2d_lib);
                return None;
            }

            let mut renderer = Renderer {
                dwrite_lib,
                d2d_lib,
                dwrite,
                d2d,
                target,
                brush: null_mut(),
                formats: [null_mut(); 4],
                tag_formats: [null_mut(); 2],
                cell_w: cell_w.max(1),
                cell_h: cell_h.max(1),
                line_h: line_h.clamp(1, cell_h.max(1)),
                width: width.max(1),
                height: height.max(1),
                bitmaps: VecDeque::new(),
            };
            if !renderer.create_brush()
                || !renderer.create_formats(face, size)
                || !renderer.create_tag_formats(face, (size * 0.72).max(10.0))
            {
                return None;
            }
            crate::platform::logging::info("渲染后端：Direct2D 硬件合成（HwndRenderTarget）");
            Some(renderer)
        }
    }

    pub fn resize(&mut self, width: i32, height: i32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        unsafe {
            let size = SizeU {
                width: width as u32,
                height: height as u32,
            };
            let resize: unsafe extern "system" fn(*mut c_void, *const SizeU) -> i32 =
                std::mem::transmute(vt(self.target, 58));
            resize(self.target, &size);
        }
    }

    unsafe fn create_brush(&mut self) -> bool {
        let create: unsafe extern "system" fn(
            *mut c_void,
            *const ColorF,
            *const c_void,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vt(self.target, 8));
        let mut brush: *mut c_void = null_mut();
        if create(
            self.target,
            &color_f((0, 0, 0), 1.0),
            std::ptr::null(),
            &mut brush,
        ) < 0
            || brush.is_null()
        {
            return false;
        }
        self.brush = brush;
        true
    }

    unsafe fn create_formats(&mut self, face: &str, size: f32) -> bool {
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

    /// 标签栏小字号格式（常规/粗体），段落垂直居中。
    unsafe fn create_tag_formats(&mut self, face: &str, size: f32) -> bool {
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
        for (index, weight) in [DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_BOLD]
            .iter()
            .enumerate()
        {
            let mut format: *mut c_void = null_mut();
            let hr = create(
                self.dwrite,
                family.as_ptr(),
                null_mut(),
                *weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                locale.as_ptr(),
                &mut format,
            );
            if hr < 0 || format.is_null() {
                return false;
            }
            let set_wrap: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(vt(format, 5));
            let set_align: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(vt(format, 3));
            let set_para: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(vt(format, 4));
            set_wrap(format, DWRITE_WORD_WRAPPING_NO_WRAP);
            set_align(format, DWRITE_TEXT_ALIGNMENT_LEADING);
            set_para(format, DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            self.tag_formats[index] = format;
        }
        true
    }

    fn set_brush(&self, color: Rgb, alpha: f32) {
        unsafe {
            let set: unsafe extern "system" fn(*mut c_void, *const ColorF) =
                std::mem::transmute(vt(self.brush, 8));
            set(self.brush, &color_f(color, alpha));
        }
    }

    fn fill_rect(&self, x: i32, y: i32, width: i32, height: i32, color: Rgb, alpha: f32) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.set_brush(color, alpha);
        let rect = RectF {
            left: x as f32,
            top: y as f32,
            right: (x + width) as f32,
            bottom: (y + height) as f32,
        };
        unsafe {
            let fill: unsafe extern "system" fn(*mut c_void, *const RectF, *mut c_void) =
                std::mem::transmute(vt(self.target, 17));
            fill(self.target, &rect, self.brush);
        }
    }

    fn text(&self, x: i32, y: i32, text: &str, variant: usize, color: Rgb, max_width: i32) {
        if text.is_empty() || variant >= self.formats.len() || self.formats[variant].is_null() {
            return;
        }
        self.set_brush(color, 1.0);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let offset = ((self.cell_h - self.line_h) / 2).max(0);
        let rect = RectF {
            left: x as f32,
            top: (y + offset) as f32,
            right: (x + max_width.max(1)) as f32,
            bottom: (y + offset + self.line_h + 2) as f32,
        };
        unsafe {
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

    /// 圆角矩形填充（标签卡片与圆角按钮）。
    fn fill_round_rect(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        radius: f32,
        color: Rgb,
        alpha: f32,
    ) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.set_brush(color, alpha);
        let rounded = RoundedRect {
            rect: RectF {
                left: x as f32,
                top: y as f32,
                right: (x + width) as f32,
                bottom: (y + height) as f32,
            },
            radius_x: radius,
            radius_y: radius,
        };
        unsafe {
            let fill: unsafe extern "system" fn(
                *mut c_void,
                *const RoundedRect,
                *mut c_void,
            ) = std::mem::transmute(vt(self.target, 19));
            fill(self.target, &rounded, self.brush);
        }
    }

    /// 一条直线（按钮图标 / 分隔线）：`DrawLine` 比字形更锐利。
    fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Rgb, alpha: f32) {
        self.set_brush(color, alpha);
        let p0 = PointF { x: x1, y: y1 };
        let p1 = PointF { x: x2, y: y2 };
        unsafe {
            let draw: unsafe extern "system" fn(
                *mut c_void,
                PointF,
                PointF,
                *mut c_void,
                f32,
                *mut c_void,
            ) = std::mem::transmute(vt(self.target, 15));
            draw(self.target, p0, p1, self.brush, width, null_mut());
        }
    }

    /// 1px 矩形描边（最大化按钮图标）。
    fn stroke_rect(&self, x: f32, y: f32, width: f32, height: f32, color: Rgb) {
        if width <= 1.0 || height <= 1.0 {
            return;
        }
        let (l, t) = (x + 0.5, y + 0.5);
        let (r, b) = (x + width - 0.5, y + height - 0.5);
        self.draw_line(l, t, r, t, 1.0, color, 1.0);
        self.draw_line(l, b, r, b, 1.0, color, 1.0);
        self.draw_line(l, t, l, b, 1.0, color, 1.0);
        self.draw_line(r, t, r, b, 1.0, color, 1.0);
    }

    /// 圆角矩形描边（拖动中的标签卡片）。
    fn stroke_round_rect(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        radius: f32,
        stroke: f32,
        color: Rgb,
        alpha: f32,
    ) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.set_brush(color, alpha);
        let rounded = RoundedRect {
            rect: RectF {
                left: x as f32,
                top: y as f32,
                right: (x + width) as f32,
                bottom: (y + height) as f32,
            },
            radius_x: radius,
            radius_y: radius,
        };
        unsafe {
            let draw: unsafe extern "system" fn(
                *mut c_void,
                *const RoundedRect,
                *mut c_void,
                f32,
                *mut c_void,
            ) = std::mem::transmute(vt(self.target, 18));
            draw(self.target, &rounded, self.brush, stroke, null_mut());
        }
    }

    /// 标签栏小字号文字（`rect` 内垂直居中）。
    fn tag_text(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        text: &str,
        bold: bool,
        color: Rgb,
    ) {
        let format = self.tag_formats[usize::from(bold)];
        if text.is_empty() || format.is_null() || width <= 0 {
            return;
        }
        self.set_brush(color, 1.0);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let rect = RectF {
            left: x as f32,
            top: y as f32,
            right: (x + width) as f32,
            bottom: (y + height) as f32,
        };
        unsafe {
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
                format,
                &rect,
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                0,
            );
        }
    }

    /// 像素级单行标签栏：圆角标签卡片、强调线、圆角按钮、细滑块与窗口三键。
    ///
    /// 活动卡片上下贴边并与内容区连通；其余卡片留 2px 内边距。
    /// 图标用 `DrawLine` 矢量绘制，悬停底色按 110ms 淡入插值。
    fn draw_tab_bar(&mut self, layer: &crate::render::frame::TabBarLayer, style: &FrameStyle) {
        let (cell_w, cell_h) = (self.cell_w.max(1), self.cell_h.max(1));
        let bar_h = (layer.rows as i32 * cell_h).max(1);
        self.fill_rect(0, 0, self.width, bar_h, (0x1F, 0x1F, 0x1F), 1.0);
        // 底部分隔线：活动标签段留空，让卡片与内容区连成一体。
        let active_range = layer.items.iter().find(|item| item.active).map(|item| {
            let x = item.start as i32 * cell_w + 1;
            (x, x + item.width as i32 * cell_w - 2)
        });
        if bar_h > 2 {
            let sep = (0x2A, 0x2A, 0x2A);
            match active_range {
                Some((left, right)) => {
                    let left = left.clamp(0, self.width);
                    let right = right.clamp(0, self.width);
                    self.fill_rect(0, bar_h - 1, left, 1, sep, 1.0);
                    self.fill_rect(right, bar_h - 1, (self.width - right).max(0), 1, sep, 1.0);
                }
                None => self.fill_rect(0, bar_h - 1, self.width, 1, sep, 1.0),
            }
        }
        let close_w = 16;
        for item in &layer.items {
            let x = item.start as i32 * cell_w + 1;
            let width = item.width as i32 * cell_w - 2;
            if width <= 8 {
                continue;
            }
            // 活动卡片贴到内容区（向上 1px、向下到底），其余卡片留 2px 内边距。
            let (card_y, card_h) = if item.active {
                (1, (bar_h - 1).max(10))
            } else {
                (2, (bar_h - 4).max(9))
            };
            let mut bg = if item.active {
                (0x0C, 0x0C, 0x0C)
            } else {
                lerp_rgb((0x1F, 0x1F, 0x1F), (0x2D, 0x2D, 0x2D), item.hover_mix)
            };
            if let Some(color) = item.color {
                bg = resolve(color, style, (0x1F, 0x1F, 0x1F));
            }
            self.fill_round_rect(x, card_y, width, card_h, 4.0, bg, 1.0);
            if item.active {
                // 底部两角改直角，和终端内容无缝衔接。
                self.fill_rect(x, card_y + card_h - 4, width, 4, bg, 1.0);
            }
            if item.dragging {
                // 拖动中的标签：强调色描边，拖动落点更直观。
                self.stroke_round_rect(
                    x,
                    card_y,
                    width,
                    card_h,
                    4.0,
                    1.0,
                    (0x00, 0x78, 0xD4),
                    1.0,
                );
            }
            if item.active {
                // 顶部 1px 高光 + 底部 2px 圆角强调条：单行也能看出层级。
                self.fill_round_rect(
                    x + 2,
                    card_y,
                    (width - 4).max(4),
                    1,
                    0.5,
                    (0x3A, 0x3A, 0x3A),
                    1.0,
                );
                self.fill_round_rect(
                    x + 6,
                    card_y + card_h - 2,
                    (width - 12).max(4),
                    2,
                    1.0,
                    (0x00, 0x78, 0xD4),
                    1.0,
                );
            }
            let text_room = width - 14 - if item.close { close_w } else { 0 };
            let fg = if item.active {
                (0xFF, 0xFF, 0xFF)
            } else if item.hovered {
                (0xE8, 0xE8, 0xE8)
            } else {
                (0xCC, 0xCC, 0xCC)
            };
            self.tag_text(x + 7, card_y, text_room.max(8), card_h, &item.title, item.active, fg);
            if item.close {
                let size = (card_h - 4).clamp(9, 13);
                let bx = x + width - close_w + (close_w - size) / 2;
                let by = card_y + (card_h - size) / 2;
                if item.hovered {
                    self.fill_round_rect(bx, by, size, size, 3.0, (0x3A, 0x3A, 0x3A), 1.0);
                }
                let (cx, cy) = (bx as f32 + size as f32 / 2.0, by as f32 + size as f32 / 2.0);
                let half = (size as f32 * 0.3).max(2.5);
                let ink = (0xDD, 0xDD, 0xDD);
                self.draw_line(cx - half, cy - half, cx + half, cy + half, 1.2, ink, 1.0);
                self.draw_line(cx - half, cy + half, cx + half, cy - half, 1.2, ink, 1.0);
            }
        }
        // 「+」/下拉/滑块统一用非活动卡片的内边距。
        let card_y = 2;
        let card_h = (bar_h - 4).max(9);
        if let Some((start, width)) = layer.plus {
            let x = start as i32 * cell_w + 2;
            let width = width as i32 * cell_w - 4;
            let color = if layer.plus_hovered {
                (0x1F, 0x8C, 0xEB)
            } else {
                (0x00, 0x78, 0xD4)
            };
            self.fill_round_rect(x, card_y, width, card_h, 4.0, color, 1.0);
            let (cx, cy) = (x as f32 + width as f32 / 2.0, card_y as f32 + card_h as f32 / 2.0);
            let arm = (card_h as f32 * 0.26).clamp(3.0, 5.0);
            self.draw_line(cx - arm, cy, cx + arm, cy, 1.6, (0xFF, 0xFF, 0xFF), 1.0);
            self.draw_line(cx, cy - arm, cx, cy + arm, 1.6, (0xFF, 0xFF, 0xFF), 1.0);
        }
        if let Some((start, width)) = layer.menu {
            // 「⋯」图形菜单按钮：三个圆点，悬停铺一层浅色底。
            let x = start as i32 * cell_w + 1;
            let w = width as i32 * cell_w - 2;
            if layer.menu_hovered {
                self.fill_round_rect(x, card_y, w, card_h, 4.0, (0x2D, 0x2D, 0x2D), 1.0);
            }
            let cx = x as f32 + w as f32 / 2.0;
            let cy = (card_y + card_h / 2) as f32;
            let ink = (0xCC, 0xCC, 0xCC);
            for offset in [-4.0f32, 0.0, 4.0] {
                self.fill_round_rect(
                    (cx + offset - 1.0) as i32,
                    (cy - 1.0) as i32,
                    2,
                    2,
                    1.0,
                    ink,
                    1.0,
                );
            }
        }
        if let Some((start, width)) = layer.dropdown {
            let cx = (start as f32 + width as f32 / 2.0) * cell_w as f32;
            let cy = (card_y + card_h / 2) as f32 + 0.5;
            let ink = (0xCC, 0xCC, 0xCC);
            self.draw_line(cx - 3.0, cy - 1.5, cx, cy + 1.5, 1.2, ink, 1.0);
            self.draw_line(cx, cy + 1.5, cx + 3.0, cy - 1.5, 1.2, ink, 1.0);
        }
        if let Some((start, width)) = layer.slider {
            let x = start as i32 * cell_w;
            let width = (width as i32 * cell_w).max(8);
            let track = (width - 4).max(2);
            let y = card_y + (card_h - 3) / 2;
            self.fill_round_rect(x + 2, y, track, 3, 1.5, (0x3A, 0x3A, 0x3A), 1.0);
            let (pos, len) = layer.slider_thumb;
            let thumb_x = x + 2 + ((track as f32) * pos) as i32;
            let thumb_w = ((track as f32) * len).max(6.0) as i32;
            self.fill_round_rect(
                thumb_x,
                y,
                thumb_w.min(track).max(4),
                3,
                1.5,
                (0x8A, 0x8A, 0x8A),
                1.0,
            );
        }
        for (kind, start, width) in &layer.captions {
            let x = *start as i32 * cell_w;
            let width = *width as i32 * cell_w;
            let hovered = layer.caption_hover == Some(*kind);
            if hovered {
                let color = if *kind == 2 {
                    (0xC4, 0x2B, 0x1C)
                } else {
                    (0x2D, 0x2D, 0x2D)
                };
                self.fill_round_rect(
                    x + 2,
                    card_y,
                    (width - 4).max(4),
                    card_h,
                    4.0,
                    color,
                    1.0,
                );
            }
            let (cx, cy) = (x as f32 + width as f32 / 2.0, bar_h as f32 / 2.0);
            let ink = if hovered {
                (0xFF, 0xFF, 0xFF)
            } else {
                (0xE8, 0xE8, 0xE8)
            };
            match *kind {
                // 最小化：一条居中横线。
                0 => self.draw_line(cx - 4.5, cy, cx + 4.5, cy, 1.0, ink, 1.0),
                // 最大化：7×7 描边方框。
                1 => self.stroke_rect(cx - 3.5, cy - 3.5, 7.0, 7.0, ink),
                // 关闭：× 由两条斜线组成。
                _ => {
                    let half = 4.0;
                    self.draw_line(cx - half, cy - half, cx + half, cy + half, 1.2, ink, 1.0);
                    self.draw_line(cx - half, cy + half, cx + half, cy - half, 1.2, ink, 1.0);
                }
            }
        }
    }

    /// 覆盖层遮罩：在面板四周铺半透明黑，并给面板加一圈柔和阴影。
    fn draw_overlay_scrim(&self, layer: &crate::render::frame::OverlayLayer) {
        let alpha = layer.dim.min(100) as f32 / 100.0;
        if alpha <= 0.0 {
            return;
        }
        let (cw, ch) = (self.cell_w.max(1), self.cell_h.max(1));
        let (x, y, w, h) = layer.rect;
        let left = (x as i32 * cw).clamp(0, self.width);
        let top = (y as i32 * ch).clamp(0, self.height);
        let right = ((x + w) as i32 * cw).clamp(0, self.width);
        let bottom = ((y + h) as i32 * ch).clamp(0, self.height);
        let ink = (0x00, 0x00, 0x00);
        self.fill_rect(0, 0, self.width, top, ink, alpha);
        self.fill_rect(0, bottom, self.width, self.height - bottom, ink, alpha);
        self.fill_rect(0, top, left, (bottom - top).max(0), ink, alpha);
        self.fill_rect(right, top, self.width - right, (bottom - top).max(0), ink, alpha);
        // 柔和投影：三层逐渐变淡的描边，代替真实高斯模糊。
        let (pw, ph) = (right - left, bottom - top);
        if pw > 6 && ph > 6 {
            for (offset, shade) in [(1i32, 0.28f32), (3, 0.16), (5, 0.08)] {
                self.stroke_round_rect(
                    left - offset,
                    top - offset,
                    pw + offset * 2,
                    ph + offset * 2,
                    6.0 + offset as f32,
                    2.0,
                    ink,
                    shade,
                );
            }
        }
    }

    /// 像素级滚动条：3px 圆角轨道 + 圆角拇指，悬停时提亮。
    fn draw_scrollbar_layer(&self, bar: &crate::render::frame::ScrollbarLayer) {
        let (cw, ch) = (self.cell_w.max(1), self.cell_h.max(1));
        let x = bar.x_cell as i32 * cw + cw - 5;
        let y = bar.y_cell as i32 * ch;
        let height = (bar.height as i32 * ch).max(1);
        let track = if bar.active {
            (0x4A, 0x4A, 0x4A)
        } else {
            (0x33, 0x33, 0x33)
        };
        let thumb = if bar.active {
            (0x8A, 0x8A, 0x8A)
        } else {
            (0x6A, 0x6A, 0x6A)
        };
        self.fill_round_rect(x, y, 3, height, 1.5, track, 0.9);
        let offset = (bar.thumb_start * ch as f32).round() as i32;
        let thumb_h = (bar.thumb_len * ch as f32)
            .round()
            .max(12.0)
            .min(height as f32) as i32;
        let thumb_y = (y + offset).clamp(y, y + height - thumb_h);
        self.fill_round_rect(x, thumb_y, 3, thumb_h, 1.5, thumb, 1.0);
    }

    /// 把 RGBA 图片按目标尺寸画到 `(dx,dy)`；`opacity`/`dim` 为百分比。
    fn draw_image(
        &mut self,
        image: &Rgba,
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        opacity: u8,
        dim: u8,
    ) {
        if dw <= 0 || dh <= 0 {
            return;
        }
        let Some(bitmap) = self.bitmap_for(image, dw, dh, opacity, dim) else {
            return;
        };
        let dst = RectF {
            left: dx as f32,
            top: dy as f32,
            right: (dx + dw) as f32,
            bottom: (dy + dh) as f32,
        };
        unsafe {
            let draw: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const RectF,
                f32,
                u32,
                *const RectF,
            ) = std::mem::transmute(vt(self.target, 26));
            draw(
                self.target,
                bitmap,
                &dst,
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                std::ptr::null(),
            );
        }
    }

    fn bitmap_for(
        &mut self,
        image: &Rgba,
        width: i32,
        height: i32,
        opacity: u8,
        dim: u8,
    ) -> Option<*mut c_void> {
        // 源图地址 + 尺寸 + 参数 + 像素指纹：地址被复用时不至于命中旧位图。
        let signature = (image.pixels.first().copied().unwrap_or(0) as usize)
            ^ ((image.pixels.last().copied().unwrap_or(0) as usize) << 8)
            ^ (image.pixels.len() << 16);
        let key = (
            image as *const Rgba as usize,
            width,
            height,
            opacity,
            dim,
            signature,
        );
        if let Some(entry) = self.bitmaps.iter().find(|entry| entry.key == key) {
            return Some(entry.bitmap);
        }
        let scaled = if width as usize == image.width && height as usize == image.height {
            image.clone()
        } else {
            crate::image::resize_area(image, width as usize, height as usize)
        };
        let pixels = to_bgra_premultiplied(&scaled, opacity, dim);
        let size = SizeU {
            width: width as u32,
            height: height as u32,
        };
        let properties = BitmapProperties {
            format: PixelFormat {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alpha_mode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpi_x: 96.0,
            dpi_y: 96.0,
        };
        let mut bitmap: *mut c_void = null_mut();
        unsafe {
            let create: unsafe extern "system" fn(
                *mut c_void,
                *const SizeU,
                *const u8,
                u32,
                *const BitmapProperties,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(vt(self.target, 4));
            if create(
                self.target,
                &size,
                pixels.as_ptr(),
                (width * 4) as u32,
                &properties,
                &mut bitmap,
            ) < 0
                || bitmap.is_null()
            {
                return None;
            }
        }
        if self.bitmaps.len() >= 8 {
            if let Some(old) = self.bitmaps.pop_front() {
                unsafe { release(old.bitmap) };
            }
        }
        self.bitmaps.push_back(CachedBitmap { key, bitmap });
        Some(bitmap)
    }

    fn gradient(&self, frame: &Frame) {
        let Some(gradient) = frame.style.gradient else {
            return;
        };
        let (from, to) = (gradient.from, gradient.to);
        unsafe {
            let stops = [
                GradientStop {
                    position: 0.0,
                    color: color_f(from, 1.0),
                },
                GradientStop {
                    position: 1.0,
                    color: color_f(to, 1.0),
                },
            ];
            let mut collection: *mut c_void = null_mut();
            let create_stops: unsafe extern "system" fn(
                *mut c_void,
                *const GradientStop,
                u32,
                u32,
                u32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(vt(self.target, 9));
            if create_stops(
                self.target,
                stops.as_ptr(),
                stops.len() as u32,
                D2D1_GAMMA_22,
                D2D1_EXTEND_MODE_CLAMP,
                &mut collection,
            ) < 0
                || collection.is_null()
            {
                return;
            }
            let (width, height) = (self.width as f32, self.height as f32);
            let (start, end) = match gradient.dir {
                crate::render::GradientDir::Vertical => {
                    (PointF { x: 0.0, y: 0.0 }, PointF { x: 0.0, y: height })
                }
                crate::render::GradientDir::Horizontal => {
                    (PointF { x: 0.0, y: 0.0 }, PointF { x: width, y: 0.0 })
                }
                crate::render::GradientDir::Diagonal => {
                    (PointF { x: 0.0, y: 0.0 }, PointF { x: width, y: height })
                }
            };
            let properties = LinearGradientBrushProperties { start, end };
            let mut brush: *mut c_void = null_mut();
            let create_brush: unsafe extern "system" fn(
                *mut c_void,
                *const LinearGradientBrushProperties,
                *const c_void,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(vt(self.target, 10));
            if create_brush(
                self.target,
                &properties,
                std::ptr::null(),
                collection,
                &mut brush,
            ) < 0
                || brush.is_null()
            {
                release(collection);
                return;
            }
            let rect = RectF {
                left: 0.0,
                top: 0.0,
                right: width,
                bottom: height,
            };
            let fill: unsafe extern "system" fn(*mut c_void, *const RectF, *mut c_void) =
                std::mem::transmute(vt(self.target, 17));
            fill(self.target, &rect, brush);
            release(brush);
            release(collection);
        }
    }

    /// 画一帧；设备丢失时返回 `Err`，调用方销毁本渲染器并退回 GDI。
    pub fn draw(
        &mut self,
        frame: &Frame,
        cursor_visible: bool,
        composition: &str,
        anchor: Option<(usize, usize)>,
        background: Option<&crate::render::frame::BackgroundLayer>,
        image: Option<&crate::render::frame::ImageLayer>,
    ) -> Result<(), String> {
        unsafe {
            let begin: unsafe extern "system" fn(*mut c_void) =
                std::mem::transmute(vt(self.target, 48));
            begin(self.target);
            let antialias: unsafe extern "system" fn(*mut c_void, u32) =
                std::mem::transmute(vt(self.target, 34));
            antialias(self.target, 0); // ClearType
        }
        let (cell_w, cell_h) = (self.cell_w, self.cell_h);
        let style = &frame.style;
        let base_fg = style
            .foreground
            .map(|color| resolve(color, style, DEFAULT_FG))
            .unwrap_or(DEFAULT_FG);
        let base_bg = style
            .background
            .map(|color| resolve(color, style, DEFAULT_BG))
            .unwrap_or(DEFAULT_BG);
        // 1) 底色 / 渐变（背景图铺在其上）。
        self.fill_rect(0, 0, self.width, self.height, base_bg, 1.0);
        self.gradient(frame);
        // 2) 背景图片。
        if let Some(layer) = background {
            self.draw_background_layer(layer);
        }
        // 2.5) 像素级标签栏（GUI 专属）：覆盖顶部 1 行，并跳过这行的字符绘制。
        let first_row = frame.tab_bar.as_ref().map(|layer| layer.rows).unwrap_or(0);
        if let Some(layer) = &frame.tab_bar {
            self.draw_tab_bar(layer, style);
        }
        // 3) 单元格底色（同色水平 run 合并；有背景图时跳过默认底色）。
        let cols = frame.cols;
        let rows = frame.rows;
        let has_background = background.is_some();
        for y in first_row..rows {
            let row = y * cols;
            let mut x = 0;
            while x < cols {
                let start = x;
                let default =
                    has_background && frame.default_bg.get(row + x).copied().unwrap_or(false);
                let (_, bg) = cell_colors(&frame.cells[row + x], style, base_fg, base_bg);
                x += 1;
                while x < cols {
                    let next_default =
                        has_background && frame.default_bg.get(row + x).copied().unwrap_or(false);
                    let (_, next_bg) =
                        cell_colors(&frame.cells[row + x], style, base_fg, base_bg);
                    if next_bg != bg || next_default != default {
                        break;
                    }
                    x += 1;
                }
                if default {
                    continue;
                }
                self.fill_rect(
                    start as i32 * cell_w,
                    y as i32 * cell_h,
                    (x - start) as i32 * cell_w,
                    cell_h,
                    bg,
                    1.0,
                );
            }
        }
        // 4) 文字：同一属性 run 内整段绘制（连字/彩色 emoji）。
        let mut decorations: Vec<(i32, i32, i32, i32, Rgb)> = Vec::new();
        let thickness = (cell_h / 14).max(2);
        for y in first_row..rows {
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
                let font = font_index(flags) as usize;
                let hidden = flags & ATTR_HIDDEN != 0;
                let narrow = !hidden && cell.combining == 0 && char_width(cell.ch) == 1;
                if narrow {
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
                        if font_index(next_flags) as usize != font || next_fg != fg {
                            break;
                        }
                        run.push(next.ch);
                        x += 1;
                    }
                    self.text(
                        start as i32 * cell_w,
                        y as i32 * cell_h,
                        &run,
                        font,
                        fg,
                        (cols - start) as i32 * cell_w,
                    );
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
                let text = if hidden { String::new() } else { cell_text(cell) };
                if !text.is_empty() {
                    self.text(
                        x as i32 * cell_w,
                        y as i32 * cell_h,
                        &text,
                        font,
                        fg,
                        (cols - x) as i32 * cell_w,
                    );
                }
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
                x += 1;
            }
        }
        for (x, y, width, height, color) in decorations {
            self.fill_rect(x, y, width, height, color, 1.0);
        }
        // 5) 终端内嵌图片（裁剪到所在窗格）。
        for layer in &frame.terminal_images {
            let (cx, cy, cw, ch) = layer.clip;
            let clip = RectF {
                left: (cx * cell_w) as f32,
                top: (cy * cell_h) as f32,
                right: ((cx + cw) * cell_w) as f32,
                bottom: ((cy + ch) * cell_h) as f32,
            };
            unsafe {
                let push: unsafe extern "system" fn(*mut c_void, *const RectF, u32) =
                    std::mem::transmute(vt(self.target, 45));
                push(self.target, &clip, 0);
            }
            let (width, height) = match layer.target_cells {
                Some((cols, rows)) => ((cols * cell_w as usize) as i32, (rows * cell_h as usize) as i32),
                None => (layer.image.width as i32, layer.image.height as i32),
            };
            let x = layer.x_cell * cell_w;
            let y = layer.y_cell * cell_h;
            self.draw_image(&layer.image, x, y, width, height, 100, 0);
            unsafe {
                let pop: unsafe extern "system" fn(*mut c_void) =
                    std::mem::transmute(vt(self.target, 46));
                pop(self.target);
            }
        }
        // 5.2) 像素级滚动条（D2D 路径；字符版已被 App 跳过）。
        for bar in &frame.scrollbars {
            self.draw_scrollbar_layer(bar);
        }
        // 5.5) 覆盖层遮罩（命令面板/设置/对话框的淡入压暗）。
        if let Some(layer) = &frame.overlay {
            self.draw_overlay_scrim(layer);
        }
        // 6) 输入法组字卡片。
        if !composition.is_empty() {
            if let Some((cx, cy)) = anchor {
                let cells = composition.chars().count().min(cols.saturating_sub(cx)).max(1);
                let x = cx as i32 * cell_w;
                let y = cy as i32 * cell_h;
                let width = cells as i32 * cell_w;
                self.fill_rect(x, y, width, cell_h, (0x18, 0x2C, 0x4A), 1.0);
                self.fill_rect(x, y + cell_h - 2, width, 2, (0x4F, 0x9C, 0xFF), 1.0);
                let shown: String = composition.chars().take(cells).collect();
                self.text(x, y, &shown, 0, (0xF2, 0xF2, 0xF2), width);
            }
        }
        // 7) 图片查看器（等比居中 + 拖动偏移）。
        if let Some(layer) = image {
            let target_w = (layer.image.width as f32 * layer.scale).round().max(1.0) as i32;
            let target_h = (layer.image.height as f32 * layer.scale).round().max(1.0) as i32;
            let x = (self.width - target_w) / 2 + layer.offset.0;
            let area_top = cell_h;
            let area_height = (self.height - cell_h * 2).max(1);
            let y = area_top + (area_height - target_h) / 2 + layer.offset.1;
            self.draw_image(&layer.image, x, y, target_w, target_h, 100, 0);
        }
        // 8) 光标。
        if cursor_visible {
            if let Some((cx, cy)) = frame.cursor {
                if cx < cols && cy < rows {
                    let cell = &frame.cells[cy * cols + cx];
                    let (fg, bg) = cell_colors(cell, style, base_fg, base_bg);
                    let fg = style
                        .cursor
                        .map(|color| resolve(color, style, base_fg))
                        .unwrap_or(fg);
                    let x = cx as i32 * cell_w;
                    let y = cy as i32 * cell_h;
                    match frame.cursor_shape {
                        3 | 4 => self.fill_rect(
                            x,
                            y + cell_h - thickness,
                            cell_w,
                            thickness,
                            fg,
                            1.0,
                        ),
                        5 | 6 => {
                            self.fill_rect(x, y, (cell_w / 8).max(2), cell_h, fg, 1.0)
                        }
                        _ => {
                            if frame.cursor_hollow {
                                // 失焦：空心方块（Windows Terminal 风格）。
                                let t = (cell_w / 12).max(1);
                                self.fill_rect(x, y, cell_w, t, fg, 1.0);
                                self.fill_rect(x, y + cell_h - t, cell_w, t, fg, 1.0);
                                self.fill_rect(x, y, t, cell_h, fg, 1.0);
                                self.fill_rect(x + cell_w - t, y, t, cell_h, fg, 1.0);
                            } else {
                                self.fill_rect(x, y, cell_w, cell_h, fg, 1.0);
                                let text = cell_text(cell);
                                if !text.is_empty() {
                                    self.text(
                                        x,
                                        y,
                                        &text,
                                        font_index(cell.attrs.flags) as usize,
                                        bg,
                                        cell_w,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        unsafe {
            let end: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32 =
                std::mem::transmute(vt(self.target, 49));
            let mut tag1 = 0u32;
            let mut tag2 = 0u32;
            let hr = end(self.target, &mut tag1, &mut tag2);
            if hr == D2DERR_RECREATE_TARGET {
                return Err("Direct2D 渲染目标需要重建".to_string());
            }
            if hr < 0 {
                return Err(format!("Direct2D EndDraw 失败：0x{:08X}", hr as u32));
            }
        }
        Ok(())
    }

    fn draw_background_layer(&mut self, layer: &crate::render::frame::BackgroundLayer) {
        let (width, height) = (self.width.max(1), self.height.max(1));
        let image = &layer.image;
        if layer.fit == crate::image::Fit::Tile {
            let (tw, th) = (image.width as i32, image.height as i32);
            if tw <= 0 || th <= 0 {
                return;
            }
            let mut y = 0;
            let mut guard = 0;
            while y < height && guard < 512 {
                let mut x = 0;
                while x < width && guard < 512 {
                    self.draw_image(image, x, y, tw, th, layer.opacity, layer.dim);
                    x += tw;
                    guard += 1;
                }
                y += th;
            }
            return;
        }
        let (target_w, target_h) = if layer.fit == crate::image::Fit::Stretch {
            (width, height)
        } else {
            let scale = match layer.fit {
                crate::image::Fit::Cover => (width as f32 / image.width as f32)
                    .max(height as f32 / image.height as f32),
                _ => (width as f32 / image.width as f32)
                    .min(height as f32 / image.height as f32),
            };
            (
                (image.width as f32 * scale).round().max(1.0) as i32,
                (image.height as f32 * scale).round().max(1.0) as i32,
            )
        };
        let x = (width - target_w) / 2;
        let y = (height - target_h) / 2;
        self.draw_image(image, x, y, target_w, target_h, layer.opacity, layer.dim);
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            for entry in self.bitmaps.drain(..) {
                release(entry.bitmap);
            }
            for format in self.formats.iter() {
                release(*format);
            }
            for format in self.tag_formats.iter() {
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

/// RGBA（非预乘）→ BGRA（预乘），同时应用不透明度与压暗。
fn to_bgra_premultiplied(image: &Rgba, opacity: u8, dim: u8) -> Vec<u8> {
    let scale = (opacity.min(100) as f32 / 100.0) * (1.0 - dim.min(100) as f32 / 100.0);
    let mut out = Vec::with_capacity(image.pixels.len());
    for pixel in image.pixels.chunks_exact(4) {
        let alpha = pixel[3] as f32 / 255.0 * scale;
        let r = (pixel[0] as f32 * alpha).round().min(255.0) as u8;
        let g = (pixel[1] as f32 * alpha).round().min(255.0) as u8;
        let b = (pixel[2] as f32 * alpha).round().min(255.0) as u8;
        let a = (alpha * 255.0).round().min(255.0) as u8;
        out.extend_from_slice(&[b, g, r, a]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies_and_swizzles() {
        let image = Rgba::new(1, 1, vec![255, 128, 0, 255]);
        let bgra = to_bgra_premultiplied(&image, 100, 0);
        assert_eq!(bgra, vec![0, 128, 255, 255]);
        let half = to_bgra_premultiplied(&image, 50, 0);
        assert_eq!(half, vec![0, 64, 128, 128]);
        let dimmed = to_bgra_premultiplied(&image, 100, 50);
        assert_eq!(dimmed[2], 128);
    }
}
