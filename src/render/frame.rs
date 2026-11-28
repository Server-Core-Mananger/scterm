//! 渲染帧：一帧完整的字符画布，与具体宿主终端无关。
//!
//! 抽象边界：`App` 只负责「状态 → 画布」，把结果装进 `Frame`；
//! 具体怎么显示（conhost 的 VT 字节流 / 自绘窗口的 GDI 绘制）由 `Backend` 决定。
//! 这样阶段 6 新增 GUI 后端时，`emulation` 与 `ui` 的绘制逻辑都不需要改。

use crate::emulation::screen::{Cell, Color};

/// 一帧的默认前景/背景、16 色 ANSI 调色板与真彩色开关。
///
/// conhost 后端把它交给 `Renderer` 决定 SGR；GUI 后端用它解析
/// `Color::Default` 与 `Color::Indexed(0..16)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameStyle {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub palette: Option<[Color; 16]>,
    pub truecolor: bool,
    /// 背景渐变（GUI 按像素绘制；conhost 已把渐变烘进单元格底色）。
    pub gradient: Option<crate::render::Gradient>,
    /// 渐变关闭时的纯色底色。
    pub base: (u8, u8, u8),
    /// 光标颜色（OSC 12 覆盖；`None` 表示沿用前景色）。
    pub cursor: Option<Color>,
}

impl Default for FrameStyle {
    fn default() -> Self {
        FrameStyle {
            foreground: None,
            background: None,
            palette: None,
            truecolor: true,
            gradient: None,
            base: (0x0C, 0x0C, 0x0C),
            cursor: None,
        }
    }
}

/// 背景图片层：GUI 画真实像素，conhost 已把采样颜色烘进单元格。
#[derive(Clone)]
pub struct BackgroundLayer {
    pub image: std::sync::Arc<crate::image::Rgba>,
    /// 不透明度（0–100）。
    pub opacity: u8,
    /// 压暗程度（0–100），越大越暗。
    pub dim: u8,
    pub fit: crate::image::Fit,
}

/// 覆盖在字符画布之上的图片层（阶段 C 启用）。
#[derive(Clone)]
pub struct ImageLayer {
    /// 解码后的 RGBA8 位图（只解码一次，两个后端共用）。
    pub image: std::sync::Arc<crate::image::Rgba>,
    /// 相对画布左上角的偏移（GUI 后端按自身像素换算）。
    pub offset: (i32, i32),
    /// 缩放比例，`1.0` 表示原始像素。
    pub scale: f32,
}

/// 终端内嵌图片（DCS Sixel）：左上角锚定在字符网格上，按 1 像素 = 1 屏幕像素绘制。
#[derive(Clone)]
pub struct TerminalImageLayer {
    pub image: std::sync::Arc<crate::image::Rgba>,
    /// 左上角所在单元格（整帧坐标，含标签栏与状态栏）。
    pub x_cell: i32,
    pub y_cell: i32,
    /// 协议指定的目标尺寸（单元格）；`None` 表示 1 像素 = 1 屏幕像素。
    pub target_cells: Option<(usize, usize)>,
    /// 允许绘制的范围（单元格坐标，`w`/`h` 为宽高），防止画到别的窗格或界面栏上。
    pub clip: (i32, i32, i32, i32),
}

/// 顶部标签栏的像素级绘制数据（GUI 用；GDI/conhost 仍用字符版标签栏）。
#[derive(Clone, Default)]
pub struct TabBarLayer {
    /// 标签栏占用的字符行数（顶部 1 行）。
    pub rows: usize,
    pub items: Vec<TabBarItem>,
    /// 起始列、宽度（列）。
    pub plus: Option<(usize, usize)>,
    /// 图形菜单按钮（设置/关于/默认终端等入口）。
    pub menu: Option<(usize, usize)>,
    /// 菜单按钮是否悬停。
    pub menu_hovered: bool,
    pub dropdown: Option<(usize, usize)>,
    pub slider: Option<(usize, usize)>,
    /// 滑块拇指在轨道里的位置与长度（0.0–1.0）。
    pub slider_thumb: (f32, f32),
    /// 窗口按钮：(0 最小化 / 1 最大化 / 2 关闭, 起始列, 宽度)。
    pub captions: Vec<(u8, usize, usize)>,
    /// 当前悬停的窗口按钮（同上编号）。
    pub caption_hover: Option<u8>,
    /// 「+」按钮是否悬停。
    pub plus_hovered: bool,
}

/// 一个标签卡片：列区间与显示状态。
#[derive(Clone)]
pub struct TabBarItem {
    pub start: usize,
    pub width: usize,
    pub title: String,
    pub active: bool,
    pub hovered: bool,
    /// 悬停淡入进度（0–1，短动效；GUI 用来插值悬停底色）。
    pub hover_mix: f32,
    /// profile 的 `tab_color`；`None` 用默认深色卡片。
    pub color: Option<Color>,
    /// 是否显示关闭按钮（活动或悬停标签）。
    pub close: bool,
    /// 正在被拖动（显示强调色描边）。
    pub dragging: bool,
}

/// 覆盖层（命令面板 / 设置 / 对话框）的像素信息。
#[derive(Clone, Copy)]
pub struct OverlayLayer {
    /// 面板矩形（列, 行, 宽, 高），遮罩会避开这块区域。
    pub rect: (usize, usize, usize, usize),
    /// 背景压暗强度（0–100，已经包含淡入进度）。
    pub dim: u8,
}

/// 像素级滚动条（GUI 用；GDI 回退仍画字符版）。
#[derive(Clone, Copy)]
pub struct ScrollbarLayer {
    pub x_cell: usize,
    pub y_cell: usize,
    pub height: usize,
    /// 拇指起点与长度（单位：单元格）。
    pub thumb_start: f32,
    pub thumb_len: f32,
    /// 悬停 / 拖动中：轨道与拇指提亮。
    pub active: bool,
}

/// 一帧完整的画布：行优先的 `cols * rows` 个单元格 + 光标 + 标题。
#[derive(Clone, Default)]
pub struct Frame {
    pub cells: Vec<Cell>,
    pub cols: usize,
    pub rows: usize,
    /// `None` 表示隐藏光标。
    pub cursor: Option<(usize, usize)>,
    /// 输入法锚点（单元格）：覆盖层文本框的光标；`None` 表示用 `cursor`。
    /// GUI 后端据此定位自绘组字条与系统候选窗。
    pub ime_anchor: Option<(usize, usize)>,
    /// 光标形状（DECSCUSR 的 1..=6，0 表示不改）。
    pub cursor_shape: u8,
    /// 要求整屏重绘（尺寸/主题/字体变化后由后端清掉自己的差异缓存）。
    pub full: bool,
    /// 窗口标题；`None` 表示沿用当前标题。
    pub title: Option<String>,
    pub style: FrameStyle,
    /// 图片层（阶段 C 启用）。
    pub image: Option<ImageLayer>,
    /// 背景图片层（GUI 用真实像素绘制）。
    pub background: Option<BackgroundLayer>,
    /// 与 `cells` 等长：该格原本是 `Color::Default` 背景（GUI 跳过填色，露出背景图）。
    pub default_bg: Vec<bool>,
    /// 终端内嵌图片（Sixel），按加入顺序绘制在文字之上、查看器覆盖层之下。
    pub terminal_images: Vec<TerminalImageLayer>,
    /// 顶部标签栏的像素级数据（GUI 用；`None` 表示没有/竖排标签栏）。
    pub tab_bar: Option<TabBarLayer>,
    /// 覆盖层面板的像素信息（GUI 用：背景遮罩与淡入）。
    pub overlay: Option<OverlayLayer>,
    /// 像素级滚动条（GUI 用；由 `App::set_pixel_ui` 开启）。
    pub scrollbars: Vec<ScrollbarLayer>,
    /// 窗口失焦时把方块光标画成空心框（Windows Terminal 风格）。
    pub cursor_hollow: bool,
}

impl Frame {
    /// 取某个单元格（越界返回 `None`）。
    #[allow(dead_code)]
    pub fn cell(&self, x: usize, y: usize) -> Option<&Cell> {
        if x >= self.cols || y >= self.rows {
            return None;
        }
        self.cells.get(y * self.cols + x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_indexes_cells_row_major() {
        let mut frame = Frame {
            cols: 3,
            rows: 2,
            ..Default::default()
        };
        frame.cells = vec![Cell::default(); 6];
        frame.cells[4].ch = 'x';
        assert_eq!(frame.cell(1, 1).map(|c| c.ch), Some('x'));
        assert!(frame.cell(3, 0).is_none());
        assert!(frame.cell(0, 2).is_none());
    }

    #[test]
    fn default_style_is_truecolor() {
        assert!(FrameStyle::default().truecolor);
        assert_eq!(FrameStyle::default().foreground, None);
    }
}
