//! GUI 窗口：窗口类注册、创建、消息循环、尺寸同步与输入分派。
//!
//! 窗口过程与主循环都在创建窗口的线程上；GDI 句柄只在该线程使用。
//! reader 线程通过 `PostMessageW(hwnd, WM_APP + 1, ...)` 请求重绘，
//! 真正的 `compose()` + 绘制发生在主线程（窗口过程）里。

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::emulation::screen::{char_width, Color};
use crate::input::KeyEvent;
use crate::platform::win32::{self, HANDLE, LPARAM, LRESULT, UINT, WPARAM};
use crate::proto::{self, msg, FrameType};
use crate::render::frame::Frame;
use crate::ui::App;

use super::gdi::Dib;
use super::input;
use super::text::TextRenderer;

/// 窗口类名（同一进程内只注册一次，重复注册按成功处理）。
pub(crate) const CLASS_NAME: &str = "scterm-gui-window";
/// 定时器 id：兜底刷新（输出洪峰被 16ms 节流时仍能落下最后一帧）。
const TIMER_ID: usize = 1;
const TIMER_MS: u32 = 50;

struct GuiState {
    app: Arc<Mutex<App>>,
    tx: Sender<Vec<u8>>,
    hwnd: HANDLE,
    dib: Dib,
    text: TextRenderer,
    cols: usize,
    rows: usize,
    client_w: i32,
    client_h: i32,
    last_paint: Instant,
    dirty: bool,
    focused: bool,
    last_title: String,
    /// 最近一次鼠标所在单元格（滚轮消息只带屏幕坐标）。
    last_cell: (usize, usize),
    /// 图片缩放缓存：(位图地址, 缩放值位, 宽, 高, 缩放后的位图)。
    image_cache: Option<(usize, u32, i32, i32, crate::image::Rgba)>,
    /// 背景图缩放缓存：(位图地址, 适配方式, 宽, 高, 缩放后的位图)。
    bg_cache: Option<(usize, u8, i32, i32, crate::image::Rgba)>,
    /// 最近一帧的光标位置（单元格），输入法候选窗用它定位。
    last_cursor: Option<(usize, usize)>,
    /// 输入法锚点（单元格）：覆盖层文本框输入时指向文本框光标，否则与 `last_cursor` 相同。
    ime_anchor: Option<(usize, usize)>,
    /// 当前输入法组字串（自绘卡片，空表示没有组字）。
    composition: String,
    /// 光标闪烁的当前相位与上次切换时间。
    cursor_on: bool,
    last_blink: Instant,
    /// 当前生效的整窗不透明度（配置热重载时对比）。
    opacity: u8,
    /// 当前背景板（Mica/亚克力）与终端底色不透明度。
    backdrop: crate::config::Backdrop,
    backdrop_alpha: u8,
    /// 上次给读屏软件发通知的时间（1 秒节流）。
    last_a11y: Instant,
    /// 按单元格尺寸缩放的内嵌图片缓存：(位图地址, 宽, 高, 缩放结果)。
    term_image_cache: Option<(usize, i32, i32, crate::image::Rgba)>,
    /// 任务栏进度（OSC 9;4）；首次有进度时才初始化 COM。
    taskbar: Option<crate::platform::taskbar::Taskbar>,
    /// 当前是否处于 F11 全屏，以及进入前的窗口样式（退出时恢复）。
    fullscreen: bool,
    /// 当前窗口是否置顶（与 `App::always_on_top` 对比后由消息循环应用）。
    always_on_top: bool,
    saved_style: isize,
    /// Direct2D 硬件合成器；`None` 表示走 GDI + DIB。
    d2d: Option<super::d2d::Renderer>,
    /// 最近一帧的终端底色：客户区不是整格像素时，用它补齐右侧/底部条带。
    last_bg: (u8, u8, u8),
    /// 分层窗口（背景板模式）用的「窗口尺寸」缓冲：最大化时窗口比客户区大。
    layered: Option<Dib>,
}

thread_local! {
    /// 窗口过程只能拿到 HWND，这里按线程保存唯一窗口的状态（只在主线程访问）。
    static STATE: RefCell<Option<GuiState>> = RefCell::new(None);
}

fn lock(app: &Arc<Mutex<App>>) -> MutexGuard<'_, App> {
    match app.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn with_state<R>(f: impl FnOnce(&mut GuiState) -> R) -> Option<R> {
    STATE.with(|slot| slot.borrow_mut().as_mut().map(f))
}

impl GuiState {
    /// 客户区尺寸变化：重算列行、重建后备缓冲并通知 `App`。
    fn apply_size(&mut self, width: i32, height: i32) {
        self.client_w = width.max(1);
        self.client_h = height.max(1);
        let (cell_w, cell_h) = self.text.cell_size();
        let cols = (self.client_w / cell_w).max(1) as usize;
        let rows = (self.client_h / cell_h).max(1) as usize;
        // 后备缓冲按客户区像素分配（不是整格尺寸）：
        // 分层窗口呈现时 `UpdateLayeredWindow` 会用位图尺寸改窗口大小，
        // 位图比客户区小就会每帧把窗口缩一次（并同步重入 WM_SIZE）。
        self.resize_buffer();
        if let Some(d2d) = self.d2d.as_mut() {
            d2d.resize(self.client_w, self.client_h);
        }
        self.cols = cols;
        self.rows = rows;
        lock(&self.app).on_resize(cols, rows);
        // 尺寸刚变：立即允许下一帧绘制，避免缩放进过程中闪出未绘制的后备缓冲。
        self.last_paint = Instant::now() - Duration::from_millis(100);
        self.dirty = true;
    }

    fn resize_buffer(&mut self) {
        let width = self.client_w.max(1);
        let height = self.client_h.max(1);
        if width != self.dib.width() || height != self.dib.height() {
            let _ = self.dib.resize(width, height);
        }
    }

    fn ensure_buffer(&mut self) {
        self.resize_buffer();
    }

    /// 客户区尺寸一般不是「整格像素」：右侧和底部会差出几个像素，
    /// 后备缓冲覆盖不到，先用终端底色填上，否则拉伸后会留下黑色条带。
    fn fill_client_gaps(&self, dc: HANDLE) {
        let (cw, ch) = (self.client_w.max(1), self.client_h.max(1));
        let (dw, dh) = (self.dib.width(), self.dib.height());
        if dw >= cw && dh >= ch {
            return;
        }
        let (r, g, b) = self.last_bg;
        let color = r as u32 | ((g as u32) << 8) | ((b as u32) << 16);
        unsafe {
            let brush = win32::CreateSolidBrush(color);
            if brush.is_null() {
                return;
            }
            if dw < cw {
                let rect = win32::RECT {
                    left: dw,
                    top: 0,
                    right: cw,
                    bottom: ch,
                };
                win32::FillRect(dc, &rect, brush);
            }
            if dh < ch {
                let rect = win32::RECT {
                    left: 0,
                    top: dh,
                    right: cw,
                    bottom: ch,
                };
                win32::FillRect(dc, &rect, brush);
            }
            win32::DeleteObject(brush);
        }
    }

    /// 合成并绘制到后备缓冲；是否 `BitBlt` 由 WM_PAINT 决定。
    fn draw(&mut self) {
        let started = Instant::now();
        self.dirty = false;
        self.last_paint = Instant::now();
        let frame = lock(&self.app).compose();
        // 记下本帧底色，WM_PAINT 用它补齐 DIB 覆盖不到的条带。
        self.last_bg = match frame.style.background {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => (0x0C, 0x0C, 0x0C),
        };

        // 主题/字体热重载：Frame.full 为真时检查字体是否变化。
        if frame.full {
            let (face, size, line_height) = {
                let app = lock(&self.app);
                let (face, size) = app.resolved_font();
                (face, size, app.config.render.line_height)
            };
            if !self.text.matches(&face, size, line_height) {
                if let Ok(text) = TextRenderer::new(&face, size, line_height) {
                    self.text = text;
                    self.apply_size(self.client_w, self.client_h);
                    // 字体变了，D2D 的 TextFormat 也要按新字号重建。
                    self.d2d = None;
                    self.init_d2d();
                }
            }
            // 配置热重载：不透明度变化时立即生效。
            let opacity = lock(&self.app).config.gui.opacity;
            if opacity != self.opacity {
                self.opacity = opacity;
                apply_opacity(
                    self.hwnd,
                    opacity,
                    self.backdrop != crate::config::Backdrop::None,
                );
            }
            // 背景板同样支持热重载。
            let (backdrop, backdrop_alpha) = {
                let app = lock(&self.app);
                (app.config.gui.backdrop, app.config.gui.backdrop_alpha)
            };
            self.backdrop_alpha = backdrop_alpha;
            if backdrop != self.backdrop {
                self.backdrop = backdrop;
                apply_backdrop(self.hwnd, backdrop, self.opacity);
                // 分层窗口（Mica/亚克力）必须走 GDI 分层呈现；关闭后尝试恢复 D2D。
                if backdrop != crate::config::Backdrop::None {
                    self.d2d = None;
                    lock(&self.app).set_pixel_ui(false);
                } else {
                    self.init_d2d();
                }
                self.dirty = true;
            }
        }
        self.ensure_buffer();

        // 光标移动或按键时先亮起，再按 530ms 相位闪烁。
        if frame.cursor != self.last_cursor {
            self.cursor_on = true;
            self.last_blink = Instant::now();
        }
        self.last_cursor = frame.cursor;
        self.ime_anchor = frame.ime_anchor.or(frame.cursor);
        let cursor_visible = self.focused && self.cursor_on;
        // 优先 Direct2D 硬件合成；不可用或设备丢失时退回 GDI + DIB。
        let composition = self.composition.clone();
        let anchor = self.ime_anchor;
        let outcome = match self.d2d.as_mut() {
            Some(d2d) => Some(d2d.draw(
                &frame,
                cursor_visible,
                &composition,
                anchor,
                frame.background.as_ref(),
                frame.image.as_ref(),
            )),
            None => None,
        };
        match outcome {
            Some(Ok(())) => {}
            Some(Err(e)) => {
                crate::platform::logging::warn(&format!("D2D 渲染失败，退回 GDI：{e}"));
                self.d2d = None;
                // 退回 GDI 后必须关掉像素级组件，否则字符滚动条被跳过、
                // 而 GDI 路径又不画 frame.scrollbars，滚动条会永久消失。
                lock(&self.app).set_pixel_ui(false);
                self.paint_gdi(&frame);
            }
            None => self.paint_gdi(&frame),
        }
        // 任务栏进度（OSC 9;4）：第一次出现进度时才初始化 COM。
        let progress = lock(&self.app).progress();
        if progress.is_some() && self.taskbar.is_none() {
            self.taskbar = crate::platform::taskbar::Taskbar::new();
        }
        if let Some(taskbar) = &mut self.taskbar {
            taskbar.apply(self.hwnd, progress);
        }
        self.update_title(&frame);
        // 无障碍：把最新可见文本交给 MSAA 对象（COM 方法可能从其他线程调用）。
        {
            let app = lock(&self.app);
            crate::platform::accessibility::update(
                &app.accessible_text(),
                frame.title.as_deref(),
                self.focused,
            );
        }
        // 无障碍：内容变化时通知读屏软件（1 秒节流，避免刷屏）。
        if self.last_a11y.elapsed() >= Duration::from_millis(1000) {
            self.last_a11y = Instant::now();
            unsafe {
                win32::NotifyWinEvent(
                    win32::EVENT_OBJECT_VALUECHANGE,
                    self.hwnd,
                    win32::OBJID_CLIENT,
                    win32::CHILDID_SELF,
                );
            }
        }
        // 背景板模式：把默认底色做成半透明，并用分层窗口直接呈现（不等 WM_PAINT）。
        if self.backdrop != crate::config::Backdrop::None {
            let (cell_w, cell_h) = self.text.cell_size();
            let base = match frame.style.background {
                Some(Color::Rgb(r, g, b)) => (r, g, b),
                _ => (0, 0, 0),
            };
            let alpha = (self.backdrop_alpha as u32 * 255 / 100).min(255) as u8;
            self.dib.apply_backdrop_alpha(
                &frame.default_bg,
                frame.cols,
                cell_w,
                cell_h,
                base,
                alpha,
            );
            self.present_backdrop();
        }
        // 字体热重载时 apply_size 会置位，这里统一清掉，避免定时器重复重绘。
        self.dirty = false;
        // 单帧超过 200ms 记一条，便于定位「窗口无响应」时的卡顿来源。
        let elapsed = started.elapsed();
        if elapsed.as_millis() > 200 {
            crate::platform::logging::warn(&format!(
                "单帧绘制耗时 {}ms（{}x{}，D2D={}）",
                elapsed.as_millis(),
                frame.cols,
                frame.rows,
                if self.d2d.is_some() { "是" } else { "否" }
            ));
        }
    }

    /// 传统 GDI + DIB 绘制路径（D2D 不可用、设备丢失或分层窗口模式）。
    fn paint_gdi(&mut self, frame: &Frame) {
        let base = self.last_bg;
        self.dib.clear(base);
        if let Some(gradient) = &frame.style.gradient {
            let (width, height) = (self.dib.width(), self.dib.height());
            self.dib.fill_gradient(gradient, width, height);
        }
        if let Some(layer) = &frame.background {
            self.draw_background_layer(layer);
        }
        let cursor_visible = self.focused && self.cursor_on;
        self.text.draw(&mut self.dib, frame, cursor_visible);
        if !frame.terminal_images.is_empty() {
            self.draw_terminal_images(&frame.terminal_images);
        }
        if !self.composition.is_empty() {
            if let Some((cx, cy)) = self.ime_anchor {
                let room = frame.cols.saturating_sub(cx);
                let composition = self.composition.clone();
                self.text
                    .draw_composition(&mut self.dib, cx, cy, &composition, room);
            }
        }
        if let Some(layer) = &frame.image {
            self.draw_image_layer(layer);
        }
    }

    /// 按配置与当前字体尝试创建 D2D 硬件渲染器（失败就用 GDI）。
    fn init_d2d(&mut self) {
        self.d2d = None;
        if self.hwnd.is_null() {
            return;
        }
        let (mode, backdrop) = {
            let app = lock(&self.app);
            (app.config.gui.renderer, app.config.gui.backdrop)
        };
        if mode == crate::config::RendererMode::Gdi
            || backdrop != crate::config::Backdrop::None
        {
            crate::platform::logging::info("渲染后端：GDI + DIB（配置指定或分层窗口）");
            return;
        }
        let (face, size) = {
            let app = lock(&self.app);
            app.resolved_font()
        };
        let (cell_w, cell_h) = self.text.cell_size();
        let line_h = self.text.line_height_px();
        let fitted = self.text.fitted_size().unwrap_or(size as f32);
        self.d2d = super::d2d::Renderer::new(
            self.hwnd,
            &face,
            fitted,
            cell_w,
            cell_h,
            line_h,
            self.client_w,
            self.client_h,
        );
        if self.d2d.is_none() {
            crate::platform::logging::info("渲染后端：GDI + DIB");
        }
        // 像素级组件（像素滚动条等）只在 D2D 路径启用。
        lock(&self.app).set_pixel_ui(self.d2d.is_some());
    }

    /// 背景图：真实像素铺底（文字之前），按适配方式缩放，再按不透明度/压暗混合。
    fn draw_background_layer(&mut self, layer: &crate::render::frame::BackgroundLayer) {
        use crate::image::Fit;
        let (width, height) = (self.dib.width().max(1), self.dib.height().max(1));
        let image = &layer.image;
        if layer.fit == Fit::Tile {
            self.dib
                .blit_rgba_tiled(image, layer.opacity, layer.dim);
            return;
        }
        let (target_w, target_h) = if layer.fit == Fit::Stretch {
            (width, height)
        } else {
            let scale = match layer.fit {
                Fit::Cover => (width as f32 / image.width as f32)
                    .max(height as f32 / image.height as f32),
                _ => (width as f32 / image.width as f32)
                    .min(height as f32 / image.height as f32),
            };
            (
                (image.width as f32 * scale).round().max(1.0) as i32,
                (image.height as f32 * scale).round().max(1.0) as i32,
            )
        };
        let key = (
            std::sync::Arc::as_ptr(image) as usize,
            layer.fit as u8,
            target_w,
            target_h,
        );
        let stale = match &self.bg_cache {
            Some((ptr, fit, w, h, _)) => (*ptr, *fit, *w, *h) != key,
            None => true,
        };
        if stale {
            let scaled =
                crate::image::resize_area(image, target_w as usize, target_h as usize);
            self.bg_cache = Some((key.0, key.1, key.2, key.3, scaled));
        }
        let x = (width - target_w) / 2;
        let y = (height - target_h) / 2;
        if let Some((_, _, _, _, scaled)) = &self.bg_cache {
            self.dib
                .blit_rgba_blend(scaled, x, y, layer.opacity, layer.dim);
        }
    }

    /// 图片层：等比缩放后居中，再叠加用户拖动偏移；真实像素直接写进 DIB。
    fn draw_image_layer(&mut self, layer: &crate::render::frame::ImageLayer) {
        let target_w = ((layer.image.width as f32) * layer.scale).round().max(1.0) as i32;
        let target_h = ((layer.image.height as f32) * layer.scale).round().max(1.0) as i32;
        let key = (
            std::sync::Arc::as_ptr(&layer.image) as usize,
            layer.scale.to_bits(),
            target_w,
            target_h,
        );
        let stale = match &self.image_cache {
            Some((ptr, scale, width, height, _)) => {
                (*ptr, *scale, *width, *height) != key
            }
            None => true,
        };
        if stale {
            let scaled = crate::image::resize_area(&layer.image, target_w as usize, target_h as usize);
            self.image_cache = Some((key.0, key.1, key.2, key.3, scaled));
        }
        let x = (self.dib.width() - target_w) / 2 + layer.offset.0;
        // 内容区：避开顶部标签栏与底部状态栏。
        let bar = self.text.cell_size().1.max(1);
        let area_top = bar;
        let area_height = (self.dib.height() - bar * 2).max(1);
        let y = area_top + (area_height - target_h) / 2 + layer.offset.1;
        if let Some((_, _, _, _, scaled)) = &self.image_cache {
            self.dib.blit_rgba(scaled, x, y);
        }
    }

    /// 终端内嵌图片（Sixel / Kitty / iTerm2）：默认 1 像素 = 1 屏幕像素，
    /// 协议给了目标单元格尺寸时按单元格缩放；统一裁剪到所在窗格。
    fn draw_terminal_images(&mut self, layers: &[crate::render::frame::TerminalImageLayer]) {
        let (cell_w, cell_h) = self.text.cell_size();
        for layer in layers {
            let (cx, cy, cw, ch) = layer.clip;
            let clip = (cx * cell_w, cy * cell_h, cw * cell_w, ch * cell_h);
            let x = layer.x_cell * cell_w;
            let y = layer.y_cell * cell_h;
            match layer.target_cells {
                None => self.dib.blit_rgba_clipped(&layer.image, x, y, clip),
                Some((cols, rows)) => {
                    let width = (cols as i32 * cell_w).max(1);
                    let height = (rows as i32 * cell_h).max(1);
                    let key = (std::sync::Arc::as_ptr(&layer.image) as usize, width, height);
                    let stale = match &self.term_image_cache {
                        Some((ptr, w, h, _)) => (*ptr, *w, *h) != key,
                        None => true,
                    };
                    if stale {
                        let scaled =
                            crate::image::resize_area(&layer.image, width as usize, height as usize);
                        self.term_image_cache = Some((key.0, width, height, scaled));
                    }
                    if let Some((_, _, _, scaled)) = &self.term_image_cache {
                        self.dib.blit_rgba_clipped(scaled, x, y, clip);
                    }
                }
            }
        }
    }

    /// 背景板模式的呈现：`UpdateLayeredWindow` 会用源位图尺寸设置窗口大小，
    /// 所以最大化（窗口比客户区各边多出阴影边框）时必须先拼一张「窗口尺寸」的位图，
    /// 否则每帧都会把窗口缩小一圈，连最大化状态都会被打回。
    fn present_backdrop(&mut self) {
        let mut window = win32::RECT::default();
        let got = unsafe { win32::GetWindowRect(self.hwnd, &mut window) != 0 };
        if !got {
            return;
        }
        let win_w = (window.right - window.left).max(1);
        let win_h = (window.bottom - window.top).max(1);
        let client_w = self.dib.width();
        let client_h = self.dib.height();
        if win_w == client_w && win_h == client_h {
            self.dib.present_layered(self.hwnd);
            return;
        }
        // 客户区在窗口里居中（最大化时四周各内缩一个边框宽度）。
        let dx = (win_w - client_w) / 2;
        let dy = (win_h - client_h) / 2;
        let stale = match &self.layered {
            Some(dib) => dib.width() != win_w || dib.height() != win_h,
            None => true,
        };
        if stale {
            match Dib::new(win_w, win_h) {
                Ok(dib) => self.layered = Some(dib),
                Err(e) => {
                    crate::platform::logging::warn(&format!("分层窗口缓冲创建失败：{e}"));
                    return;
                }
            }
        }
        let (r, g, b) = self.last_bg;
        if let Some(layered) = self.layered.as_mut() {
            layered.clear((r, g, b));
            layered.copy_from(&self.dib, dx, dy);
            layered.present_layered(self.hwnd);
        }
    }

    fn update_title(&mut self, frame: &Frame) {
        if let Some(title) = &frame.title {
            if *title != self.last_title {
                let wide = win32::wide(title);
                unsafe {
                    win32::SetWindowTextW(self.hwnd, wide.as_ptr());
                }
                self.last_title = title.clone();
            }
        }
    }

    /// reader 线程请求重绘后的主线程入口：16ms 节流，不足则留给定时器兜底。
    fn request_paint(&mut self) {
        if self.last_paint.elapsed() >= Duration::from_millis(16) {
            self.draw();
            if !self.hwnd.is_null() {
                unsafe {
                    win32::InvalidateRect(self.hwnd, null(), 0);
                }
            }
        } else {
            self.dirty = true;
        }
    }

    /// 定时器兜底：到点后把攒下的改动画出来，同时让状态栏提示自然过期。
    ///
    /// 返回 true 表示 `quit` 动作已置位，调用方需在释放本状态后再 `DestroyWindow`，
    /// 避免销毁窗口触发的消息重入 `with_state`。
    fn flush(&mut self) -> bool {
        crate::ipc::client::ui_heartbeat();
        lock(&self.app).tick();
        // 平滑滚动还没追上目标，或有图片动画在播放：继续出帧。
        let animating = {
            let app = lock(&self.app);
            app.scroll_animating() || app.animation_active() || app.tab_animating()
                || app.overlay_animating()
                || app.tab_hover_animating()
        };
        if animating {
            self.dirty = true;
        }
        // 光标闪烁由 50ms 定时器驱动；相位间隔可配置（默认 530ms）。
        if self.focused {
            let (blink, interval) = {
                let app = lock(&self.app);
                (
                    app.config.render.cursor_blink,
                    app.config.render.cursor_blink_ms.max(200) as u64,
                )
            };
            if blink && self.last_blink.elapsed() >= Duration::from_millis(interval) {
                self.cursor_on = !self.cursor_on;
                self.last_blink = Instant::now();
                self.dirty = true;
            }
        }
        if self.dirty && self.last_paint.elapsed() >= Duration::from_millis(16) {
            self.draw();
            if !self.hwnd.is_null() {
                unsafe {
                    win32::InvalidateRect(self.hwnd, null(), 0);
                }
            }
        }
        !self.hwnd.is_null() && lock(&self.app).quit
    }

    /// 输入法：组字窗与候选窗都贴到当前光标（覆盖层文本框用文本框光标）。
    fn ime_position(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        let (cell_w, cell_h) = self.text.cell_size();
        let (x, y) = self.ime_anchor.unwrap_or((0, 0));
        let origin = win32::POINT {
            x: x as i32 * cell_w,
            y: y as i32 * cell_h,
        };
        let form = win32::COMPOSITIONFORM {
            dwStyle: win32::CFS_POINT,
            ptCurrentPos: origin,
            rcArea: win32::RECT {
                left: 0,
                top: 0,
                right: self.client_w,
                bottom: self.client_h,
            },
        };
        // 候选窗要避开的矩形：组字条本身（宽度按组字串算，最少 1 格）。
        let cells = self
            .composition
            .chars()
            .map(|ch| char_width(ch).max(1))
            .sum::<usize>()
            .max(1);
        let candidate = win32::CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: win32::CFS_EXCLUDE,
            ptCurrentPos: origin,
            rcArea: win32::RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x + cells as i32 * cell_w,
                bottom: origin.y + cell_h,
            },
        };
        unsafe {
            let imc = win32::ImmGetContext(self.hwnd);
            if imc.is_null() {
                return;
            }
            win32::ImmSetCompositionWindow(imc, &form);
            // 输入法可能同时打开多个候选列表（索引 0..=3），逐个定位。
            for index in 0..4u32 {
                let form = win32::CANDIDATEFORM { dwIndex: index, ..candidate };
                win32::ImmSetCandidateWindow(imc, &form);
            }
            win32::ImmReleaseContext(self.hwnd, imc);
        }
    }

    /// `WM_IME_COMPOSITION`：`GCS_COMPSTR` 更新自绘组字条，`GCS_RESULTSTR` 上屏。
    fn handle_ime_composition(&mut self, flags: u32) {
        if flags & win32::GCS_COMPSTR != 0 {
            self.composition = self
                .ime_string(win32::GCS_COMPSTR)
                .unwrap_or_default();
        }
        // 组字串更新后再定位：候选窗要避开整条组字条。
        self.ime_position();
        if flags & win32::GCS_COMPSTR != 0 {
            self.request_paint();
        }
        if flags & win32::GCS_RESULTSTR == 0 {
            return;
        }
        self.composition.clear();
        let Some(text) = self.ime_string(win32::GCS_RESULTSTR) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        self.send_text(&text);
    }

    /// 读取组字串或已上屏结果（UTF-16 → String）。
    fn ime_string(&self, index: u32) -> Option<String> {
        unsafe {
            let imc = win32::ImmGetContext(self.hwnd);
            if imc.is_null() {
                return None;
            }
            let bytes = win32::ImmGetCompositionStringW(imc, index, null_mut(), 0);
            let text = if bytes > 0 {
                let mut buf = vec![0u16; bytes as usize / 2];
                let copied = win32::ImmGetCompositionStringW(
                    imc,
                    index,
                    buf.as_mut_ptr() as *mut std::ffi::c_void,
                    bytes as u32,
                );
                if copied > 0 {
                    Some(String::from_utf16_lossy(&buf[..copied as usize / 2]))
                } else {
                    None
                }
            } else {
                None
            };
            win32::ImmReleaseContext(self.hwnd, imc);
            text
        }
    }

    /// 把已确定的文本按普通按键送进窗格（复用 `App::on_key` 的编码路径）。
    fn send_text(&mut self, text: &str) {
        let mut bytes = Vec::new();
        for ch in text.chars() {
            let event = KeyEvent::simple(0, Some(ch), false, false, false);
            bytes.extend_from_slice(&lock(&self.app).on_key(&event));
        }
        self.send_input(bytes);
    }

    /// 把输入字节发给接收窗格；广播模式下同一份字节发给标签内所有窗格。
    fn send_input(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let panes = lock(&self.app).input_panes();
        for pane_id in panes {
            let data = msg::PaneData {
                pane_id,
                data: bytes.clone(),
            };
            let _ = self.tx.send(proto::encode(FrameType::Input, &data.encode()));
        }
        self.request_paint();
    }

    fn handle_key(&mut self, message: UINT, wparam: WPARAM, lparam: LPARAM) {
        let event = input::key_event(message, wparam, lparam);
        let bytes = lock(&self.app).on_key(&event);
        self.send_input(bytes);
    }

    fn handle_mouse(&mut self, message: UINT, wparam: WPARAM, lparam: LPARAM) {
        let (cell_w, cell_h) = self.text.cell_size();
        let (event, cell) = input::mouse_event(
            message,
            wparam,
            lparam,
            cell_w,
            cell_h,
            self.last_cell,
        );
        self.last_cell = cell;
        if event.wheel != 0 {
            crate::platform::logging::debug(&format!(
                "GUI 滚轮：增量 {} @ 单元格 ({}, {})",
                event.wheel, event.x, event.y
            ));
        }
        if let Some((pane_id, bytes)) = lock(&self.app).on_mouse(&event) {
            if !bytes.is_empty() {
                let data = msg::PaneData {
                    pane_id,
                    data: bytes,
                };
                let _ = self
                    .tx
                    .send(proto::encode(FrameType::Input, &data.encode()));
            }
        }
        self.request_paint();
    }
}

/// 已创建的 GUI 窗口；`run` 之后由 `Drop` 销毁窗口与 GDI 资源。
pub struct Window {
    hwnd: HANDLE,
}

impl Window {
    /// 创建窗口、后台缓冲并画出首帧（此时还没有进入消息循环）。
    ///
    /// `visible` 为 false 时窗口保持隐藏（Quake 模式等热键呼出）。
    pub fn create(
        app: Arc<Mutex<App>>,
        tx: Sender<Vec<u8>>,
        visible: bool,
    ) -> Result<Window, String> {
        unsafe {
            win32::SetProcessDPIAware();
        }
        // MSAA 对象封送要求窗口线程已初始化 COM（STA）。
        crate::platform::accessibility::init_com();

        let (face, size, line_height) = {
            let app = lock(&app);
            let (face, size) = app.resolved_font();
            (face, size, app.config.render.line_height)
        };
        let text = TextRenderer::new(&face, size, line_height)?;
        let (cell_w, cell_h) = text.cell_size();
        let (cols, rows) = {
            let app = lock(&app);
            (app.cols.max(20), app.rows.max(6))
        };
        let client_w = (cols as i32 * cell_w).max(320);
        let client_h = (rows as i32 * cell_h).max(200);

        let instance = unsafe { win32::GetModuleHandleW(null()) };
        let class_name = win32::wide(CLASS_NAME);
        let mut class = win32::WNDCLASSEXW::default();
        class.cbSize = std::mem::size_of::<win32::WNDCLASSEXW>() as u32;
        class.style = win32::CS_HREDRAW | win32::CS_VREDRAW | win32::CS_DBLCLKS;
        class.lpfnWndProc = Some(wnd_proc);
        class.hInstance = instance;
        class.hCursor =
            unsafe { win32::LoadCursorW(null_mut(), win32::IDC_ARROW as *const u16) };
        class.lpszClassName = class_name.as_ptr();
        let atom = unsafe { win32::RegisterClassExW(&class) };
        if atom == 0 {
            let error = win32::last_error();
            if error != win32::ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!("注册窗口类失败（错误码 {error}）"));
            }
        }

        // 自绘标题栏没有非客户区：客户区尺寸就是窗口尺寸，无需 AdjustWindowRectEx。
        let rect = win32::RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        // 上次的窗口位置/尺寸优先（只记录正常状态，最大化另外标记）。
        // 注意：全屏/最大化时保存的矩形可能接近屏幕尺寸，这种「伪正常尺寸」会
        // 让下次启动看起来又是全屏，直接丢弃并回到按列行计算的默认窗口。
        let saved = crate::window_state::load().filter(|state| {
            let screen_w = unsafe { win32::GetSystemMetrics(win32::SM_CXSCREEN) };
            let screen_h = unsafe { win32::GetSystemMetrics(win32::SM_CYSCREEN) };
            state.width < screen_w.saturating_sub(16) && state.height < screen_h.saturating_sub(16)
        });
        // `--pos` / `--size` 显式指定时优先于上次保存的窗口矩形。
        let (start_pos, start_size) = {
            let app = lock(&app);
            (app.start_pos, app.start_size)
        };
        let (width, height) = match start_size {
            Some((cols, rows)) => {
                let (cell_w, cell_h) = text.cell_size();
                (
                    ((cols as i32) * cell_w).max(320),
                    ((rows as i32) * cell_h).max(200),
                )
            }
            None => match saved {
                Some(state) => (state.width, state.height),
                None => (rect.right - rect.left, rect.bottom - rect.top),
            },
        };
        let (window_x, window_y) = match start_pos {
            Some((x, y)) => (x, y),
            None => match saved {
                Some(state) => (state.x, state.y),
                None => (win32::CW_USEDEFAULT, win32::CW_USEDEFAULT),
            },
        };

        let dib = Dib::new(client_w, client_h)?;
        STATE.with(|slot| {
            *slot.borrow_mut() = Some(GuiState {
                app: app.clone(),
                tx: tx.clone(),
                hwnd: null_mut(),
                dib,
                text,
                cols: cols as usize,
                rows: rows as usize,
                client_w,
                client_h,
                last_paint: Instant::now() - Duration::from_secs(1),
                dirty: true,
                focused: true,
                last_title: String::new(),
                last_cell: (0, 0),
                image_cache: None,
                bg_cache: None,
                last_cursor: None,
                ime_anchor: None,
                composition: String::new(),
                cursor_on: true,
                last_blink: Instant::now(),
                opacity: 100,
                backdrop: crate::config::Backdrop::None,
                backdrop_alpha: 82,
                last_a11y: Instant::now() - Duration::from_secs(2),
                term_image_cache: None,
                taskbar: None,
                fullscreen: false,
                always_on_top: false,
                saved_style: 0,
                d2d: None,
                last_bg: (0x0C, 0x0C, 0x0C),
                layered: None,
            });
        });

        let title = win32::wide("scterm");
        let hwnd = unsafe {
            win32::CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                win32::WS_OVERLAPPEDWINDOW,
                window_x,
                window_y,
                width,
                height,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            )
        };
        if hwnd.is_null() {
            let error = win32::last_error();
            STATE.with(|slot| {
                *slot.borrow_mut() = None;
            });
            return Err(format!("创建窗口失败（错误码 {error}）"));
        }

        // 客户区实际尺寸（考虑边框/DPI）→ 列行 → 首帧。
        let mut client = win32::RECT::default();
        unsafe {
            win32::GetClientRect(hwnd, &mut client);
        }
        with_state(|state| state.hwnd = hwnd);
        // Windows 11：窗口圆角（Server Core / 旧系统不支持时静默跳过）。
        apply_window_corners(hwnd);
        apply_border_color(hwnd, true);
        // 允许把文件/文件夹拖进窗口：WM_DROPFILES 里转成转义后的路径文本。
        unsafe {
            win32::DragAcceptFiles(hwnd, 1);
        }
        // 整窗不透明度（<100 时用分层窗口；无 DWM 的 Server Core 上无害）。
        with_state(|state| {
            let (opacity, backdrop) = {
                let app = lock(&state.app);
                (app.config.gui.opacity, app.config.gui.backdrop)
            };
            state.opacity = opacity;
            apply_opacity(hwnd, opacity, backdrop != crate::config::Backdrop::None);
        });
        // 背景板：有 DWM 就启用 Mica/亚克力，没有则安静跳过。
        with_state(|state| {
            let (backdrop, alpha) = {
                let app = lock(&state.app);
                (app.config.gui.backdrop, app.config.gui.backdrop_alpha)
            };
            state.backdrop = backdrop;
            state.backdrop_alpha = alpha;
            apply_backdrop(hwnd, backdrop, state.opacity);
        });
        // D2D 硬件合成（分层窗口/Server Core 不可用时自动留在 GDI 路径）。
        with_state(|state| state.init_d2d());
        with_state(|state| state.apply_size(client.right - client.left, client.bottom - client.top));
        with_state(|state| state.draw());

        // 先用窗口 DC 画一次，避免显示瞬间的空白（背景板模式由分层呈现负责）。
        let layered = with_state(|state| state.backdrop != crate::config::Backdrop::None)
            .unwrap_or(false);
        let has_d2d = with_state(|state| state.d2d.is_some()).unwrap_or(false);
        if !layered && !has_d2d {
            unsafe {
                let dc = win32::GetDC(hwnd);
                with_state(|state| state.dib.bitblt(dc));
                win32::ReleaseDC(hwnd, dc);
            }
        }

        if visible {
            // `startup_mode = "maximized"` 时以最大化显示；默认仍是普通窗口。
            let maximized = with_state(|state| lock(&state.app).start_maximized).unwrap_or(false);
            unsafe {
                win32::ShowWindow(
                    hwnd,
                    if maximized {
                        win32::SW_SHOWMAXIMIZED as i32
                    } else {
                        win32::SW_SHOW
                    },
                );
            }
        }
        // 除 `startup_mode = "maximized"` 外不自动最大化：默认普通窗口，全屏请按 F11。
        unsafe {
            win32::SetTimer(hwnd, TIMER_ID, TIMER_MS, null_mut());
            win32::InvalidateRect(hwnd, null(), 0);
        }
        Ok(Window { hwnd })
    }

    pub fn hwnd(&self) -> HANDLE {
        self.hwnd
    }

    /// 运行消息循环，直到窗口关闭。
    pub fn run(&self) -> Result<(), String> {
        let mut message = win32::MSG::default();
        loop {
            let result = unsafe { win32::GetMessageW(&mut message, null_mut(), 0, 0) };
            if result == 0 {
                return Ok(());
            }
            if result == -1 {
                return Err(format!(
                    "消息循环失败（错误码 {}）",
                    win32::last_error()
                ));
            }
            unsafe {
                win32::TranslateMessage(&message);
                win32::DispatchMessageW(&message);
            }
            // 全屏切换必须放在消息循环里：`SetWindowPos` 会同步派发 `WM_SIZE`，
            // 若在 `draw()`（处于 RefCell 借用中）里调用会重入借用并 panic。
            sync_fullscreen();
            sync_always_on_top();
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            win32::KillTimer(self.hwnd, TIMER_ID);
            win32::DestroyWindow(self.hwnd);
        }
        STATE.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

/// 窗口置顶切换：与全屏一样放在消息循环里调用，避免 RefCell 重入。
fn sync_always_on_top() {
    let Some(desired) = with_state(|state| lock(&state.app).always_on_top) else {
        return;
    };
    let Some(current) = with_state(|state| state.always_on_top) else {
        return;
    };
    if desired == current {
        return;
    }
    let Some(hwnd) = with_state(|state| {
        state.always_on_top = desired;
        state.hwnd
    }) else {
        return;
    };
    if hwnd.is_null() {
        return;
    }
    unsafe {
        win32::SetWindowPos(
            hwnd,
            if desired {
                win32::HWND_TOPMOST
            } else {
                win32::HWND_NOTOPMOST
            },
            0,
            0,
            0,
            0,
            win32::SWP_NOMOVE | win32::SWP_NOSIZE | win32::SWP_NOACTIVATE,
        );
    }
}

/// F11 全屏：进入时记住窗口样式并铺满主屏，退出时恢复样式并最大化。
/// 在消息循环里调用，`WM_SIZE` 重入时不会撞上 RefCell 借用。
fn sync_fullscreen() {
    let Some(desired) = with_state(|state| lock(&state.app).fullscreen) else {
        return;
    };
    let Some(current) = with_state(|state| state.fullscreen) else {
        return;
    };
    if desired == current {
        return;
    }
    crate::platform::logging::debug(&format!(
        "全屏切换：desired={desired} current={current}"
    ));
    let Some((hwnd, mut saved)) = with_state(|state| {
        state.fullscreen = desired;
        (state.hwnd, std::mem::replace(&mut state.saved_style, 0))
    }) else {
        return;
    };
    apply_fullscreen(hwnd, desired, &mut saved);
    with_state(|state| {
        state.saved_style = saved;
        state.request_paint();
    });
}

/// F11 全屏：进入时记住窗口样式并铺满主屏，退出时恢复样式并最大化。
fn apply_fullscreen(hwnd: HANDLE, on: bool, saved_style: &mut isize) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        if on {
            *saved_style = win32::GetWindowLongPtrW(hwnd, win32::GWL_STYLE);
            let style = (win32::WS_POPUP | win32::WS_VISIBLE) as isize;
            win32::SetWindowLongPtrW(hwnd, win32::GWL_STYLE, style);
            let width = win32::GetSystemMetrics(win32::SM_CXSCREEN).max(1);
            let height = win32::GetSystemMetrics(win32::SM_CYSCREEN).max(1);
            crate::platform::logging::debug(&format!(
                "进入全屏：old_style=0x{:X} screen={width}x{height}",
                *saved_style
            ));
            win32::SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                width,
                height,
                win32::SWP_FRAMECHANGED | win32::SWP_SHOWWINDOW,
            );
        } else {
            win32::SetWindowLongPtrW(hwnd, win32::GWL_STYLE, *saved_style);
            crate::platform::logging::debug(&format!(
                "退出全屏：恢复样式 0x{:X}",
                *saved_style
            ));
            // 只重算非客户区，尺寸交给随后的最大化。
            win32::SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                win32::SWP_NOMOVE
                    | win32::SWP_NOSIZE
                    | win32::SWP_FRAMECHANGED
                    | win32::SWP_SHOWWINDOW,
            );
            win32::ShowWindow(hwnd, win32::SW_SHOWMAXIMIZED as i32);
        }
    }
}

/// 整窗不透明度：`<100` 时加分层窗口样式并设置统一 alpha，`100` 时恢复不透明。
///
/// `keep_layered` 用于背景板（Mica/亚克力）模式：那条路径靠
/// `UpdateLayeredWindow` 逐像素呈现，必须一直保留 `WS_EX_LAYERED`，
/// 否则把不透明度调回 100 会让窗口变全黑。
fn apply_opacity(hwnd: HANDLE, opacity: u8, keep_layered: bool) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let style = win32::GetWindowLongPtrW(hwnd, win32::GWL_EXSTYLE);
        let want_layered = opacity < 100 || keep_layered;
        if !want_layered {
            if style & win32::WS_EX_LAYERED != 0 {
                win32::SetWindowLongPtrW(hwnd, win32::GWL_EXSTYLE, style & !win32::WS_EX_LAYERED);
            }
            return;
        }
        if style & win32::WS_EX_LAYERED == 0 {
            win32::SetWindowLongPtrW(hwnd, win32::GWL_EXSTYLE, style | win32::WS_EX_LAYERED);
        }
        if opacity < 100 {
            let alpha = (opacity as u32 * 255 / 100).clamp(1, 255) as u8;
            win32::SetLayeredWindowAttributes(hwnd, 0, alpha, win32::LWA_ALPHA);
        }
    }
}

/// Windows 11 圆角：`DWMWA_WINDOW_CORNER_PREFERENCE`(33) = `DWMWCP_ROUND`(2)。
fn apply_window_corners(hwnd: HANDLE) {
    if hwnd.is_null() {
        return;
    }
    let module = unsafe { win32::LoadLibraryW(win32::wide("dwmapi.dll").as_ptr()) };
    if module.is_null() {
        return;
    }
    let set: Option<unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32) -> i32> =
        unsafe {
            let ptr = win32::GetProcAddress(module, b"DwmSetWindowAttribute\0".as_ptr());
            if ptr.is_null() {
                None
            } else {
                Some(std::mem::transmute(ptr))
            }
        };
    if let Some(set) = set {
        let mut preference: i32 = 2;
        unsafe {
            set(hwnd, 33, &mut preference as *mut i32 as *mut c_void, 4);
        }
    }
    unsafe {
        win32::FreeLibrary(module);
    }
}

/// 聚焦边框高光：`DWMWA_BORDER_COLOR`(34)。Win11 22H2+ 才支持，旧系统静默跳过。
fn apply_border_color(hwnd: HANDLE, focused: bool) {
    if hwnd.is_null() {
        return;
    }
    let module = unsafe { win32::LoadLibraryW(win32::wide("dwmapi.dll").as_ptr()) };
    if module.is_null() {
        return;
    }
    let set: Option<unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32) -> i32> = unsafe {
        let ptr = win32::GetProcAddress(module, b"DwmSetWindowAttribute\0".as_ptr());
        if ptr.is_null() {
            None
        } else {
            Some(std::mem::transmute(ptr))
        }
    };
    if let Some(set) = set {
        // 聚焦：强调蓝 #0078D4；失焦：中性 #2A2A2A（COLORREF 0x00BBGGRR）。
        let mut color: i32 = if focused { 0x00D4_7800 } else { 0x002A_2A2A };
        unsafe {
            set(hwnd, 34, &mut color as *mut i32 as *mut c_void, 4);
        }
    }
    unsafe {
        win32::FreeLibrary(module);
    }
}

/// 背景板：Win11 用 DWM 系统背景（Mica/亚克力），旧系统退回未公开的
/// `SetWindowCompositionAttribute`（ACCENT_ENABLE_ACRYLICBLURBEHIND）。
/// 没有 DWM（Server Core / 远程会话）时静默跳过，界面按不透明照常工作。
fn apply_backdrop(hwnd: HANDLE, backdrop: crate::config::Backdrop, opacity: u8) {
    use crate::config::Backdrop;
    if hwnd.is_null() {
        return;
    }
    let module = unsafe { win32::LoadLibraryW(win32::wide("dwmapi.dll").as_ptr()) };
    let set_attribute: Option<unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32) -> i32> =
        if module.is_null() {
            None
        } else {
            unsafe {
                let ptr = win32::GetProcAddress(module, b"DwmSetWindowAttribute\0".as_ptr());
                if ptr.is_null() {
                    None
                } else {
                    Some(std::mem::transmute(ptr))
                }
            }
        };
    if backdrop == Backdrop::None {
        // 关闭系统背景；分层样式交还给不透明度逻辑决定（否则窗口会变全黑）。
        if let Some(set) = set_attribute {
            let mut value: i32 = 1;
            unsafe {
                set(hwnd, 38, &mut value as *mut i32 as *mut c_void, 4);
            }
        }
        if opacity >= 100 {
            unsafe {
                let style = win32::GetWindowLongPtrW(hwnd, win32::GWL_EXSTYLE);
                if style & win32::WS_EX_LAYERED != 0 {
                    win32::SetWindowLongPtrW(
                        hwnd,
                        win32::GWL_EXSTYLE,
                        style & !win32::WS_EX_LAYERED,
                    );
                }
            }
        }
        if !module.is_null() {
            unsafe {
                win32::FreeLibrary(module);
            }
        }
        return;
    }

    // 背景板需要逐像素 alpha：加分层窗口样式。
    unsafe {
        let style = win32::GetWindowLongPtrW(hwnd, win32::GWL_EXSTYLE);
        if style & win32::WS_EX_LAYERED == 0 {
            win32::SetWindowLongPtrW(hwnd, win32::GWL_EXSTYLE, style | win32::WS_EX_LAYERED);
        }
    }
    if module.is_null() {
        return;
    }
    let function = set_attribute;
    match backdrop {
        Backdrop::None => {}
        Backdrop::Mica | Backdrop::Acrylic => {
            // DWMWA_USE_IMMERSIVE_DARK_MODE = 20：深色标题栏，和终端配色一致。
            if let Some(set) = function {
                let mut dark: i32 = 1;
                unsafe {
                    set(hwnd, 20, &mut dark as *mut i32 as *mut c_void, 4);
                }
            }
            let mut applied = false;
            if let Some(set) = function {
                let kind: i32 = if backdrop == Backdrop::Mica { 2 } else { 3 };
                let mut value = kind;
                let hr = unsafe { set(hwnd, 38, &mut value as *mut i32 as *mut c_void, 4) };
                applied = hr >= 0;
            }
            if !applied {
                apply_legacy_acrylic(hwnd);
            }
            crate::platform::logging::info(&format!(
                "背景板：{}（{}）",
                backdrop.name(),
                if applied { "DWM 系统背景" } else { "旧版亚克力接口" }
            ));
        }
    }
    unsafe {
        win32::FreeLibrary(module);
    }
}

/// Win10 1803+ 的亚克力：`SetWindowCompositionAttribute` + ACCENT_ENABLE_ACRYLICBLURBEHIND。
fn apply_legacy_acrylic(hwnd: HANDLE) {
    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }
    #[repr(C)]
    struct WindowCompositionAttribData {
        attribute: u32,
        data: *mut c_void,
        size: usize,
    }
    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
    unsafe {
        let user32 = win32::GetModuleHandleW(win32::wide("user32.dll").as_ptr());
        if user32.is_null() {
            return;
        }
        let ptr = win32::GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr());
        if ptr.is_null() {
            return;
        }
        let set: unsafe extern "system" fn(HANDLE, *mut WindowCompositionAttribData) -> i32 =
            std::mem::transmute(ptr);
        let mut policy = AccentPolicy {
            state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
            flags: 2,
            // AABBGGRR；半透明黑，交给系统做模糊。
            gradient_color: 0x9900_0000,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut AccentPolicy as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        set(hwnd, &mut data);
    }
}

/// 读取 `WM_DROPFILES` 里的文件列表并释放 HDROP。
fn dropped_files(drop: HANDLE) -> Vec<String> {
    let mut paths = Vec::new();
    unsafe {
        let count = win32::DragQueryFileW(drop, 0xFFFF_FFFF, null_mut(), 0);
        for index in 0..count {
            let len = win32::DragQueryFileW(drop, index, null_mut(), 0);
            if len == 0 {
                continue;
            }
            let mut buffer = vec![0u16; len as usize + 1];
            let copied = win32::DragQueryFileW(drop, index, buffer.as_mut_ptr(), len + 1);
            if copied == 0 {
                continue;
            }
            paths.push(String::from_utf16_lossy(&buffer[..copied as usize]));
        }
        win32::DragFinish(drop);
    }
    paths
}

/// 拖放路径拼成要输入的文本：含空白的加双引号，多个文件用空格分隔。
fn quote_paths(paths: &[String]) -> String {
    paths
        .iter()
        .map(|path| {
            if path.chars().any(char::is_whitespace) {
                format!("\"{path}\"")
            } else {
                path.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 关闭前记录窗口位置：`rcNormalPosition` 是还原后的矩形，最大化时也能记住正常尺寸。
fn save_window_state(hwnd: HANDLE) {
    unsafe {
        let mut placement = win32::WINDOWPLACEMENT::default();
        placement.length = std::mem::size_of::<win32::WINDOWPLACEMENT>() as u32;
        if win32::GetWindowPlacement(hwnd, &mut placement) == 0 {
            return;
        }
        let rect = placement.rcNormalPosition;
        let state = crate::window_state::WindowState {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
            maximized: placement.showCmd == win32::SW_SHOWMAXIMIZED,
        };
        if state.width >= 200 && state.height >= 100 {
            let _ = crate::window_state::save(&state);
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HANDLE,
    message: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        win32::WM_CLOSE => {
            save_window_state(hwnd);
            with_state(|state| {
                lock(&state.app).quit = true;
            });
            win32::DestroyWindow(hwnd);
            0
        }
        win32::WM_DESTROY => {
            win32::PostQuitMessage(0);
            0
        }
        // 自己绘制整个客户区，交给系统擦背景只会闪。
        win32::WM_ERASEBKGND => 1,
        // 自绘标题栏：客户区覆盖整窗；最大化时内缩系统为阴影留出的边框，
        // 内容才不会被推到屏幕外（分层呈现用窗口大小的缓冲，见 present_backdrop）。
        win32::WM_NCCALCSIZE => {
            let inset = |rect: &mut win32::RECT| {
                if win32::IsZoomed(hwnd) != 0 {
                    let border_x = win32::GetSystemMetrics(win32::SM_CXSIZEFRAME)
                        + win32::GetSystemMetrics(win32::SM_CXPADDEDBORDER);
                    let border_y = win32::GetSystemMetrics(win32::SM_CYSIZEFRAME)
                        + win32::GetSystemMetrics(win32::SM_CYPADDEDBORDER);
                    rect.left += border_x;
                    rect.right -= border_x;
                    rect.top += border_y;
                    rect.bottom -= border_y;
                }
            };
            if wparam == 0 {
                // 创建/首次计算时传的是 RECT*（提议的客户区）：改成整窗矩形。
                let rect = lparam as *mut win32::RECT;
                if !rect.is_null() {
                    let mut window = win32::RECT::default();
                    if win32::GetWindowRect(hwnd, &mut window) != 0 {
                        let mut client = window;
                        inset(&mut client);
                        *rect = client;
                    }
                }
                return 0;
            }
            let params = lparam as *mut win32::NCCALCSIZE_PARAMS;
            if !params.is_null() {
                // rgrc[0] 是「本次改尺寸后的新窗口矩形」，rgrc[1] 是旧窗口矩形。
                // 这里必须用 rgrc[0]：用旧矩形会让客户区永远落后一版，
                // 拉伸/移动后新露出的区域就没有客户区（全黑），UI 也整体错位。
                let mut client = (*params).rgrc[0];
                inset(&mut client);
                (*params).rgrc[0] = client;
            }
            0
        }
        // 拖动缩放时的最小尺寸：至少 32 列 × 10 行，避免把窗口拉到无法操作。
        win32::WM_GETMINMAXINFO => {
            let info = lparam as *mut win32::MINMAXINFO;
            if !info.is_null() {
                let (cell_w, cell_h) = with_state(|state| state.text.cell_size()).unwrap_or((9, 21));
                unsafe {
                    (*info).ptMinTrackSize = win32::POINT {
                        x: cell_w.max(1) * 32,
                        y: cell_h.max(1) * 10,
                    };
                }
            }
            0
        }
        // 自绘标题栏命中：窗口按钮 > 边缘缩放 > 标签栏空白拖动。
        win32::WM_NCHITTEST => {
            let mut point = win32::POINT {
                x: (lparam as i32 & 0xffff) as i16 as i32,
                y: (((lparam as usize) >> 16) as u16 as i16) as i32,
            };
            win32::ScreenToClient(hwnd, &mut point);
            let Some((client_w, client_h, (cell_w, cell_h), tab_on_top)) = with_state(|state| {
                let app = lock(&state.app);
                (
                    state.client_w,
                    state.client_h,
                    state.text.cell_size(),
                    app.tab_bar_on_top(),
                )
            }) else {
                return win32::DefWindowProcW(hwnd, message, wparam, lparam);
            };
            let (cell_w, cell_h) = (cell_w.max(1), cell_h.max(1));
            if point.x < 0 || point.y < 0 {
                return win32::HTCLIENT as LRESULT;
            }
            let (cx, cy) = ((point.x / cell_w) as usize, (point.y / cell_h) as usize);
            // 1) 标题栏按钮优先：它们紧贴窗口顶部与右边缘，
            //    如果先判缩放热区就会被吞掉，点最小化/关闭变成拖边缘。
            let (caption, blank) = with_state(|state| {
                let app = lock(&state.app);
                (app.caption_hit(cx, cy), app.tab_bar_blank(cx, cy))
            })
            .unwrap_or((None, false));
            if let Some(button) = caption {
                return match button {
                    crate::ui::app::CaptionButton::Minimize => win32::HTMINBUTTON,
                    crate::ui::app::CaptionButton::Maximize => win32::HTMAXBUTTON,
                    crate::ui::app::CaptionButton::Close => win32::HTCLOSE,
                } as LRESULT;
            }
            // 顶部标签栏那一行让给标题栏/标签（拖它移动窗口），不做上边缘缩放。
            let on_top_bar = tab_on_top && point.y < cell_h;
            if win32::IsZoomed(hwnd) == 0 {
                // 自绘窗口没有系统可见边框，留 8px 的命中区，拖边缘即可缩放。
                let border = 8;
                let left = point.x < border;
                let right = point.x >= client_w - border;
                let top = point.y < border && !on_top_bar;
                let bottom = point.y >= client_h - border;
                let hit = match (left, right, top, bottom) {
                    (true, _, true, _) => Some(win32::HTTOPLEFT),
                    (_, true, true, _) => Some(win32::HTTOPRIGHT),
                    (true, _, _, true) => Some(win32::HTBOTTOMLEFT),
                    (_, true, _, true) => Some(win32::HTBOTTOMRIGHT),
                    (true, _, _, _) => Some(win32::HTLEFT),
                    (_, true, _, _) => Some(win32::HTRIGHT),
                    (_, _, true, _) => Some(win32::HTTOP),
                    (_, _, _, true) => Some(win32::HTBOTTOM),
                    _ => None,
                };
                if let Some(hit) = hit {
                    return hit as LRESULT;
                }
            } else if point.y < 8 && !on_top_bar {
                // 最大化时拖顶部可以恢复成普通窗口再继续缩放（系统标准行为）。
                return win32::HTTOP as LRESULT;
            }
            if blank {
                return win32::HTCAPTION as LRESULT;
            }
            win32::HTCLIENT as LRESULT
        }
        win32::WM_NCMOUSEMOVE => {
            let mut point = win32::POINT {
                x: (lparam as i32 & 0xffff) as i16 as i32,
                y: (((lparam as usize) >> 16) as u16 as i16) as i32,
            };
            win32::ScreenToClient(hwnd, &mut point);
            with_state(|state| {
                let (cell_w, cell_h) = state.text.cell_size();
                let cell = if point.x >= 0 && point.y >= 0 {
                    Some((
                        (point.x / cell_w.max(1)) as usize,
                        (point.y / cell_h.max(1)) as usize,
                    ))
                } else {
                    None
                };
                lock(&state.app).set_hover_cell(cell);
                state.request_paint();
            });
            0
        }
        // 自绘标题栏按钮：窗口没有系统标题栏，DefWindowProc 对这些命中码不会动作，
        // 必须自己执行最小化/最大化/关闭（否则点按钮完全没反应）。
        win32::WM_NCLBUTTONDOWN => {
            let code = (wparam as usize & 0xFFFF) as i32;
            match code {
                win32::HTMINBUTTON => {
                    win32::ShowWindow(hwnd, win32::SW_MINIMIZE);
                    0
                }
                win32::HTMAXBUTTON => {
                    let command = if win32::IsZoomed(hwnd) != 0 {
                        win32::SW_RESTORE
                    } else {
                        win32::SW_MAXIMIZE
                    };
                    win32::ShowWindow(hwnd, command);
                    0
                }
                win32::HTCLOSE => {
                    // 交给标准关闭流程（保存窗口状态 + 置位 quit），避免重入销毁窗口。
                    win32::PostMessageW(hwnd, win32::WM_CLOSE, 0, 0);
                    0
                }
                _ => win32::DefWindowProcW(hwnd, message, wparam, lparam),
            }
        }
        // 双击标签栏空白：最大化/还原（与系统标题栏一致）。
        win32::WM_NCLBUTTONDBLCLK => {
            let code = (wparam as usize & 0xFFFF) as i32;
            if code == win32::HTCAPTION {
                let command = if win32::IsZoomed(hwnd) != 0 {
                    win32::SW_RESTORE
                } else {
                    win32::SW_MAXIMIZE
                };
                win32::ShowWindow(hwnd, command);
                0
            } else {
                win32::DefWindowProcW(hwnd, message, wparam, lparam)
            }
        }
        win32::WM_SIZE => {
            let width = ((lparam as usize) & 0xFFFF) as i32;
            let height = (((lparam as usize) >> 16) & 0xFFFF) as i32;
            if width > 0 && height > 0 {
                with_state(|state| {
                    state.apply_size(width, height);
                    state.request_paint();
                });
            }
            0
        }
        win32::WM_PAINT => {
            let mut paint = win32::PAINTSTRUCT::default();
            let dc = win32::BeginPaint(hwnd, &mut paint);
            // 背景板模式下画面由 UpdateLayeredWindow 呈现；D2D 由 EndDraw 自行呈现。
            let layered = with_state(|state| state.backdrop != crate::config::Backdrop::None)
                .unwrap_or(false);
            let has_d2d = with_state(|state| state.d2d.is_some()).unwrap_or(false);
            if !layered && !has_d2d {
                with_state(|state| {
                    state.fill_client_gaps(dc);
                    state.dib.bitblt(dc);
                });
            }
            win32::EndPaint(hwnd, &paint);
            0
        }
        win32::WM_TIMER => {
            // `quit` 动作只置位不关窗；这里统一走标准关闭流程（与 WM_CLOSE 一致）。
            let close = with_state(|state| state.flush()).unwrap_or(false);
            if close {
                save_window_state(hwnd);
                win32::DestroyWindow(hwnd);
            }
            0
        }
        win32::WM_SETFOCUS => {
            with_state(|state| state.focused = true);
            with_state(|state| lock(&state.app).window_focused = true);
            with_state(|state| apply_border_color(state.hwnd, true));
            with_state(|state| state.request_paint());
            crate::platform::accessibility::set_focused(true);
            0
        }
        win32::WM_KILLFOCUS => {
            with_state(|state| state.focused = false);
            with_state(|state| lock(&state.app).window_focused = false);
            with_state(|state| apply_border_color(state.hwnd, false));
            with_state(|state| state.request_paint());
            crate::platform::accessibility::set_focused(false);
            0
        }
        win32::WM_SETCURSOR => {
            let hit_test = (lparam as usize & 0xFFFF) as i32;
            // 非客户区（缩放边框、最小化/最大化/关闭按钮）交给系统设置光标，
            // 这样拖边缘时会显示对应的双向箭头。客户区仍用自己的手形/文本光标。
            if hit_test != win32::HTCLIENT {
                return win32::DefWindowProcW(hwnd, message, wparam, lparam);
            }
            let hand = with_state(|state| lock(&state.app).pointer_over_clickable())
                .unwrap_or(false);
            let cursor = if hand {
                win32::LoadCursorW(null_mut(), win32::IDC_HAND as *const u16)
            } else {
                win32::LoadCursorW(null_mut(), win32::IDC_IBEAM as *const u16)
            };
            win32::SetCursor(cursor);
            1
        }
        // 字符统一从 WM_KEYDOWN 的 ToUnicodeEx 取，WM_CHAR 直接丢弃避免重复输入。
        win32::WM_CHAR => 0,
        // 无障碍：读屏软件用 WM_GETTEXT 取窗口内容（聚焦窗格的可见文本）。
        win32::WM_GETTEXT => {
            let text = with_state(|state| lock(&state.app).accessible_text()).unwrap_or_default();
            let wide: Vec<u16> = text.encode_utf16().collect();
            let capacity = wparam as usize;
            if lparam == 0 || capacity == 0 {
                return 0;
            }
            let count = wide.len().min(capacity.saturating_sub(1));
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), lparam as *mut u16, count);
                *(lparam as *mut u16).add(count) = 0;
            }
            count as LRESULT
        }
        win32::WM_GETTEXTLENGTH => {
            let text = with_state(|state| lock(&state.app).accessible_text()).unwrap_or_default();
            text.encode_utf16().count() as LRESULT
        }
        // 无障碍：MSAA/UIA 客户端请求客户区对象时返回手写的 IAccessible。
        win32::WM_GETOBJECT => {
            if lparam as i32 == win32::OBJID_CLIENT {
                crate::platform::accessibility::handle_getobject(hwnd, wparam)
            } else {
                unsafe { win32::DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
        // CLI 控制命令（`scterm new-tab` 等）：数据来自其他进程，只读本次调用。
        win32::WM_COPYDATA => {
            let data = unsafe { std::ptr::read_unaligned(lparam as *const win32::COPYDATASTRUCT) };
            if data.dwData != crate::ipc::control::COPYDATA_MAGIC
                || data.lpData.is_null()
                || data.cbData == 0
            {
                return 0;
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize)
            };
            let text = String::from_utf8_lossy(bytes);
            crate::platform::logging::info(&format!("窗口命令：{text}"));
            let handled = with_state(|state| {
                let outcome = {
                    let mut app = lock(&state.app);
                    let result = app.run_window_command(&text);
                    if let Err(e) = &result {
                        crate::platform::logging::warn(&format!("窗口命令失败：{e}"));
                        app.set_status(format!("窗口命令失败：{e}"));
                    }
                    result.is_ok()
                };
                state.request_paint();
                outcome
            });
            if handled.unwrap_or(false) {
                1
            } else {
                0
            }
        }
        win32::WM_KEYDOWN
        | win32::WM_KEYUP
        | win32::WM_SYSKEYDOWN
        | win32::WM_SYSKEYUP => {
            // Alt+F4 走标准关闭流程（消息被我们截获后不会再进 DefWindowProc）。
            if message == win32::WM_SYSKEYDOWN
                && wparam as u16 == win32::VK_F4
                && win32::GetKeyState(win32::VK_MENU) < 0
            {
                with_state(|state| {
                    lock(&state.app).quit = true;
                });
                save_window_state(hwnd);
                win32::DestroyWindow(hwnd);
                return 0;
            }
            with_state(|state| state.handle_key(message, wparam, lparam));
            0
        }
        win32::WM_IME_STARTCOMPOSITION => {
            with_state(|state| state.ime_position());
            0
        }
        win32::WM_IME_COMPOSITION => {
            with_state(|state| state.handle_ime_composition(lparam as u32));
            0
        }
        win32::WM_IME_ENDCOMPOSITION => {
            with_state(|state| {
                state.composition.clear();
                state.request_paint();
            });
            0
        }
        // 组字条由我们自己画：去掉「显示系统组字窗」这一位，候选窗仍交给系统。
        win32::WM_IME_SETCONTEXT => {
            let stripped = lparam & !win32::ISC_SHOWUICOMPOSITIONWINDOW;
            win32::DefWindowProcW(hwnd, message, wparam, stripped)
        }
        win32::WM_MOUSEMOVE
        | win32::WM_LBUTTONDOWN
        | win32::WM_LBUTTONUP
        | win32::WM_LBUTTONDBLCLK
        | win32::WM_RBUTTONDOWN
        | win32::WM_RBUTTONUP
        | win32::WM_MBUTTONDOWN
        | win32::WM_MBUTTONUP
        | win32::WM_MOUSEWHEEL
        | win32::WM_MOUSEHWHEEL => {
            // 拖拽选区时把鼠标捕获到窗口里，移出客户区也能继续拖。
            if message == win32::WM_LBUTTONDOWN {
                win32::SetCapture(hwnd);
            } else if message == win32::WM_LBUTTONUP {
                win32::ReleaseCapture();
            }
            with_state(|state| state.handle_mouse(message, wparam, lparam));
            0
        }
        win32::WM_DROPFILES => {
            let paths = dropped_files(wparam as HANDLE);
            let text = quote_paths(&paths);
            with_state(|state| state.send_text(&text));
            0
        }
        win32::WM_APP_FRAME => {
            // reader 线程通过 WM_APP + 1 请求重绘；先解除「已排队」标记，
            // 这样处理期间的新输出还能再请求一帧。
            crate::ipc::client::frame_handled();
            with_state(|state| state.request_paint());
            0
        }
        _ => win32::DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_paths_quotes_whitespace_and_joins() {
        let paths = vec![
            "C:\\Program Files\\a.txt".to_string(),
            "C:\\b.png".to_string(),
        ];
        assert_eq!(
            quote_paths(&paths),
            "\"C:\\Program Files\\a.txt\" C:\\b.png"
        );
        assert_eq!(quote_paths(&[]), "");
    }
}
