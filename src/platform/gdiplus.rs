//! GDI+ 动态加载：把背景图片解码成像素（零依赖、Server Core 优先）。
//!
//! `gdiplus.dll` 用 `LoadLibraryW` + `GetProcAddress` 现场绑定：
//! 精简版 Server Core 没有这个库时整块功能自动禁用，不影响终端启动。

use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;

use super::win32::{wide, GetProcAddress, LoadLibraryW};

/// 全局内存句柄（`CreateStreamOnHGlobal` 用）。
type HGLOBAL = *mut c_void;
const GMEM_MOVEABLE: u32 = 0x0002;

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> HGLOBAL;
    fn GlobalLock(memory: HGLOBAL) -> *mut c_void;
    fn GlobalUnlock(memory: HGLOBAL) -> i32;
    fn GlobalFree(memory: HGLOBAL) -> HGLOBAL;
}

#[link(name = "ole32")]
extern "system" {
    /// 在全局内存上包一层 IStream（GDI+ 从内存解码用它）。
    fn CreateStreamOnHGlobal(
        memory: HGLOBAL,
        delete_on_release: i32,
        stream: *mut *mut c_void,
    ) -> i32;
}

/// `IStream::Release`（IUnknown 虚表第 3 项）。
unsafe fn release(stream: *mut c_void) {
    if stream.is_null() {
        return;
    }
    let vtable = *(stream as *const *const *const c_void);
    let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(*vtable.add(2));
    release_fn(stream);
}

#[repr(C)]
#[derive(Default)]
struct StartupInput {
    version: u32,
    callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
#[derive(Default)]
struct GpRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[repr(C)]
#[derive(Default)]
struct BitmapData {
    width: u32,
    height: u32,
    stride: i32,
    pixel_format: u32,
    scan0: *mut u8,
    reserved: usize,
}

type Status = i32;
type StartupFn = unsafe extern "system" fn(*mut usize, *mut StartupInput, *mut c_void) -> Status;
type CreateFromFileFn = unsafe extern "system" fn(*const u16, *mut *mut c_void) -> Status;
type CreateFromStreamFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Status;
type GetSizeFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> Status;
type LockBitsFn =
    unsafe extern "system" fn(*mut c_void, *const GpRect, i32, i32, *mut BitmapData) -> Status;
type UnlockBitsFn = unsafe extern "system" fn(*mut c_void, *mut BitmapData) -> Status;
type DisposeFn = unsafe extern "system" fn(*mut c_void) -> Status;

/// 绑定到的 GDI+ 函数表；`None` 表示这台机器没有 gdiplus.dll。
struct Api {
    create_from_file: CreateFromFileFn,
    create_from_stream: Option<CreateFromStreamFn>,
    get_width: GetSizeFn,
    get_height: GetSizeFn,
    lock_bits: LockBitsFn,
    unlock_bits: UnlockBitsFn,
    dispose_image: DisposeFn,
}

const IMAGE_LOCK_READ: i32 = 1;
const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;

static API: OnceLock<Option<Api>> = OnceLock::new();

fn api() -> Option<&'static Api> {
    API.get_or_init(|| unsafe {
        let module = LoadLibraryW(wide("gdiplus.dll").as_ptr());
        if module.is_null() {
            return None;
        }
        let startup: StartupFn = resolve(module, "GdiplusStartup")?;
        let create_from_file: CreateFromFileFn =
            resolve(module, "GdipCreateBitmapFromFile")?;
        // 内存解码：进程内图片协议（Kitty / iTerm2）用；个别老系统可能没有。
        let create_from_stream: Option<CreateFromStreamFn> =
            resolve(module, "GdipCreateBitmapFromStream");
        let get_width: GetSizeFn = resolve(module, "GdipGetImageWidth")?;
        let get_height: GetSizeFn = resolve(module, "GdipGetImageHeight")?;
        let lock_bits: LockBitsFn = resolve(module, "GdipBitmapLockBits")?;
        let unlock_bits: UnlockBitsFn = resolve(module, "GdipBitmapUnlockBits")?;
        let dispose_image: DisposeFn = resolve(module, "GdipDisposeImage")?;

        let mut token = 0usize;
        let mut input = StartupInput {
            version: 1,
            ..Default::default()
        };
        if startup(&mut token, &mut input, std::ptr::null_mut()) != 0 {
            return None;
        }
        Some(Api {
            create_from_file,
            create_from_stream,
            get_width,
            get_height,
            lock_bits,
            unlock_bits,
            dispose_image,
        })
    })
    .as_ref()
}

unsafe fn resolve<T: Copy>(module: *mut c_void, name: &str) -> Option<T> {
    // GetProcAddress 只接受窄字符（LPCSTR），不能传 UTF-16。
    let c_name = std::ffi::CString::new(name).ok()?;
    let ptr = GetProcAddress(module, c_name.as_ptr() as *const u8);
    if ptr.is_null() {
        return None;
    }
    Some(std::mem::transmute_copy(&ptr))
}

/// 解码后的图片：RGBA8，行优先。
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Image {
    /// 取某个像素的 RGBA（越界时返回全透明）。
    #[cfg(test)]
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
}

/// 这台机器上 GDI+ 是否可用（设置页显示提示用）。
pub fn available() -> bool {
    api().is_some()
}

/// 读取图片文件；失败（文件不存在、格式不支持、无 GDI+）返回 `None`。
pub fn load(path: &Path) -> Option<Image> {
    let api = api()?;
    let name = wide(&path.to_string_lossy());
    unsafe {
        let mut bitmap: *mut c_void = std::ptr::null_mut();
        if (api.create_from_file)(name.as_ptr(), &mut bitmap) != 0 || bitmap.is_null() {
            return None;
        }
        read_bitmap(api, bitmap)
    }
}

/// 从内存解码图片（PNG/JPG/GIF/BMP，取决于 GDI+ 支持的编解码器）。
///
/// 用于 Kitty / iTerm2 这类进程内图片协议：数据来自终端字节流，不落盘。
pub fn load_bytes(bytes: &[u8]) -> Option<Image> {
    if bytes.is_empty() {
        return None;
    }
    let api = api()?;
    let create_from_stream = api.create_from_stream?;
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if memory.is_null() {
            return None;
        }
        let dest = GlobalLock(memory);
        if dest.is_null() {
            GlobalFree(memory);
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest as *mut u8, bytes.len());
        GlobalUnlock(memory);

        let mut stream: *mut c_void = std::ptr::null_mut();
        // 让流负责释放内存（delete_on_release = 1）。
        if CreateStreamOnHGlobal(memory, 1, &mut stream) != 0 || stream.is_null() {
            GlobalFree(memory);
            return None;
        }
        let mut bitmap: *mut c_void = std::ptr::null_mut();
        let status = create_from_stream(stream, &mut bitmap);
        release(stream);
        if status != 0 || bitmap.is_null() {
            return None;
        }
        read_bitmap(api, bitmap)
    }
}

/// GDI+ 位图 → RGBA8（把 32bppARGB 拷出来，并转成 RGBA 顺序）。
unsafe fn read_bitmap(api: &'static Api, bitmap: *mut c_void) -> Option<Image> {
    {
        let mut width = 0u32;
        let mut height = 0u32;
        let (width_ok, height_ok) = (
            (api.get_width)(bitmap, &mut width),
            (api.get_height)(bitmap, &mut height),
        );
        if width_ok != 0 || height_ok != 0 || width == 0 || height == 0 {
            (api.dispose_image)(bitmap);
            return None;
        }

        let rect = GpRect {
            x: 0,
            y: 0,
            width: width as i32,
            height: height as i32,
        };
        let mut data = BitmapData::default();
        if (api.lock_bits)(
            bitmap,
            &rect,
            IMAGE_LOCK_READ,
            PIXEL_FORMAT_32BPP_ARGB,
            &mut data,
        ) != 0
            || data.scan0.is_null()
        {
            (api.dispose_image)(bitmap);
            return None;
        }

        let (w, h) = (width as usize, height as usize);
        let stride = data.stride.unsigned_abs() as usize;
        let mut pixels = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let src = data.scan0.add(y * stride + x * 4);
                pixels.push(*src.add(2));
                pixels.push(*src.add(1));
                pixels.push(*src.add(0));
                pixels.push(*src.add(3));
            }
        }
        (api.unlock_bits)(bitmap, &mut data);
        (api.dispose_image)(bitmap);
        Some(Image {
            width: w,
            height: h,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 现场写一个 2×2 的 BMP 再读回来，验证 LoadLibraryW / GetProcAddress
    /// 绑定到的 GDI+ 函数签名与结构体布局都对得上。
    #[test]
    fn loads_bmp_file_when_gdiplus_available() {
        if !available() {
            return; // Server Core 精简版可能没有 gdiplus.dll
        }
        let dir = std::env::temp_dir().join("scterm-gdiplus-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("dot.bmp");

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&(54u32 + 16).to_le_bytes()); // 文件大小
        bytes.extend_from_slice(&0u32.to_le_bytes()); // 保留
        bytes.extend_from_slice(&54u32.to_le_bytes()); // 像素数据偏移
        bytes.extend_from_slice(&40u32.to_le_bytes()); // 信息头大小
        bytes.extend_from_slice(&2i32.to_le_bytes()); // 宽
        bytes.extend_from_slice(&2i32.to_le_bytes()); // 高（正数 = 自下而上）
        bytes.extend_from_slice(&1u16.to_le_bytes()); // 平面数
        bytes.extend_from_slice(&24u16.to_le_bytes()); // 位深
        bytes.extend_from_slice(&0u32.to_le_bytes()); // 不压缩
        bytes.extend_from_slice(&16u32.to_le_bytes()); // 像素数据大小
        for _ in 0..4 {
            bytes.extend_from_slice(&0u32.to_le_bytes()); // 分辨率与调色板字段
        }
        // 底行：左蓝(255,0,0) 右绿(0,255,0)，行尾补齐到 4 字节
        bytes.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]);
        // 顶行：左红(0,0,255) 右白(255,255,255)
        bytes.extend_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]);
        std::fs::write(&path, &bytes).expect("写入测试 BMP 失败");

        let image = load(&path).expect("应能解码 BMP");
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(image.pixel(0, 0), (255, 0, 0, 255), "左上应为红色");
        assert_eq!(image.pixel(0, 1), (0, 0, 255, 255), "左下应为蓝色");
        let _ = std::fs::remove_file(&path);
    }
}
