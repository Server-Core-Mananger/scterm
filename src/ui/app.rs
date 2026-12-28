//! 应用状态：标签页、窗格树、命令面板、搜索、合成绘制。

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use crate::action::{Action, Chord, Direction, Registry, SequenceMatch, SplitAxis};
use crate::config::{
    ColorScheme, Config, ConfigEdit, GradientOverride, Profile, StartupMode, TrueColorMode,
};
use crate::emulation::screen::{
    char_width, Attrs, Cell, Color, Screen, ATTR_REVERSE, ATTR_BOLD, ATTR_UNDERLINE,
    ATTR_WIDE_TAIL,
};
use crate::emulation::Parser;
use crate::input::{
    encode_key, encode_win32_key, KeyEvent, MouseEvent, FROM_LEFT_1ST_BUTTON_PRESSED,
    FROM_LEFT_2ND_BUTTON_PRESSED, RIGHTMOST_BUTTON_PRESSED,
};
use crate::proto::{self, msg, FrameType};
use crate::render::frame::{Frame, FrameStyle};
use crate::render::{tint, Gradient, Renderer};
use crate::ui::layout::{compute, neighbor, Axis, LayoutNode, Node, Rect};
use crate::ui::palette::{self, PaletteState};
use crate::ui::search::{self, SearchState};
use crate::ui::settings::{self, Row, SettingsState};

/// Windows Terminal 深色 UI 层级：标签栏 / 状态栏 / 选区。
const UI_BAR_BG: Color = Color::Rgb(0x1F, 0x1F, 0x1F);
const UI_BAR_FG: Color = Color::Rgb(0xCC, 0xCC, 0xCC);
const UI_HOVER_BG: Color = Color::Rgb(0x2D, 0x2D, 0x2D);
const UI_ACCENT: Color = Color::Rgb(0x00, 0x78, 0xD4);
const UI_DIM_FG: Color = Color::Rgb(0x9D, 0x9D, 0x9D);
const UI_TRACK: Color = Color::Rgb(0x3A, 0x3A, 0x3A);
const UI_THUMB: Color = Color::Rgb(0x6A, 0x6A, 0x6A);
const TAB_ACTIVE_BG: Color = Color::Rgb(0x0C, 0x0C, 0x0C);
const SELECTION_BG: Color = Color::Rgb(0x26, 0x4F, 0x78);
/// 覆盖层面板：比标签栏亮一档的层级底色，配中性描边，避免以前用 ANSI 蓝边框。
const OVERLAY_BG: Color = Color::Rgb(0x20, 0x20, 0x20);
const OVERLAY_BORDER: Color = Color::Rgb(0x3A, 0x3A, 0x3A);
const OVERLAY_HEADER_BG: Color = Color::Rgb(0x29, 0x29, 0x29);
const OVERLAY_FG: Color = Color::Rgb(0xE8, 0xE8, 0xE8);
const OVERLAY_DIM: Color = Color::Rgb(0x9D, 0x9D, 0x9D);
const OVERLAY_SEL_BG: Color = Color::Rgb(0x26, 0x4F, 0x78);
const OVERLAY_WARN: Color = Color::Rgb(0xF4, 0x71, 0x71);

pub struct PaneState {
    pub profile: String,
    pub screen: Screen,
    parser: Parser,
    pub scheme: ColorScheme,
    /// 回看目标位置（滚轮/动作直接改它）。
    pub scroll_offset: usize,
    /// 平滑滚动时实际显示的位置，由 `tick()` 逐帧逼近 `scroll_offset`。
    pub scroll_visible: usize,
    pub exited: Option<i32>,
}

pub struct Tab {
    pub title: String,
    pub custom_title: bool,
    pub tree: Node,
    pub focus: u32,
    /// 该标签最近一条命令的退出码（来自 OSC 133;D），`None` 表示未知或正在执行。
    pub last_exit: Option<i32>,
    /// 后台标签收到过响铃，切过去后清除。
    pub bell: bool,
    /// 窗格放大：聚焦窗格独占内容区，其余窗格暂时隐藏。
    pub zoom: bool,
    /// 广播输入：键盘输入同时发给该标签的所有窗格。
    pub broadcast: bool,
}

pub enum Overlay {
    Palette(PaletteState),
    Search(SearchState),
    Rename { text: String },
    /// 重命名窗口（标题栏文字，同时作为 CLI `-w` 的目标）。
    WindowName { text: String },
    Settings(SettingsState),
    /// 危险操作前的确认框（关闭标签、多行粘贴）。
    Confirm {
        prompt: String,
        action: ConfirmAction,
    },
    /// 新建标签页前选择 profile。
    ProfilePicker { selected: usize },
    /// 输入背景图片路径；保存设置面板状态，确认/取消后回到设置。
    BackgroundPath {
        text: String,
        state: SettingsState,
    },
    /// 输入要查看的图片路径（阶段 C：`Ctrl+Shift+I`）。
    ImagePath { text: String },
    /// 标签页切换器（Ctrl+Alt+Tab）。
    TabSwitcher { selected: usize },
    /// 命令历史面板（shell 集成上报的命令行，最新在前）。
    CommandHistory {
        selected: usize,
        commands: Vec<String>,
    },
    /// 标签右键菜单。
    TabMenu { index: usize, selected: usize },
    /// 图形菜单（标签栏「⋯」按钮 / 状态栏 profile 徽标打开）：设置、关于等 GUI 入口。
    MainMenu { selected: usize },
    /// 关于 scterm：版本、官网、配置路径；从设置进入时保留设置状态。
    About { settings: Option<SettingsState> },
    /// 默认终端集成：展示当前默认终端并提供右键菜单/开始菜单集成。
    DefaultTerminal { settings: Option<SettingsState> },
    /// 程序请求读取剪贴板：确认后才回写内容（`pane` 是发起请求的窗格，
    /// 回复必须送回它，而不是当前聚焦窗格）。
    ClipboardAsk { selection: String, pane: u32 },
}

/// 覆盖层里可点击的动作（绘制时和矩形一起记录）。
#[derive(Debug, Clone)]
enum OverlayClick {
    /// 命令面板项：直接执行（不必再依赖选中下标）。
    Palette {
        index: usize,
        action: Action,
        profile: Option<String>,
        tab: Option<usize>,
    },
    /// 列表项：先选中第 N 项，再走一次 Enter 的既有逻辑。
    Select(usize),
    /// 关于页：打开官网。
    Homepage,
    /// 默认终端：应用 / 移除集成。
    IntegrationApply,
    IntegrationRemove,
    /// 确认框 / 剪贴板询问。
    ConfirmYes,
    ConfirmNo,
    /// 关闭当前覆盖层（Esc 同义）。
    Close,
}

/// 正在查看的图片：解码结果 + 缩放/平移。
pub struct ImageView {
    pub image: Arc<crate::image::Rgba>,
    pub scale: f32,
    pub offset: (i32, i32),
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    CloseTab(usize),
    Paste { text: String, bracketed: bool },
}

/// 背景图片的状态：解码结果 + 按当前网格采样出来的单元格颜色。
///
/// 采样只跟「路径 / 网格尺寸 / 适配方式」有关；不透明度与压暗在合成时叠加，
/// 所以调这两个滑块不需要重新采样（阶段 6 优化）。
struct BackgroundState {
    /// 配置里的原始写法（相对路径或绝对路径），用来判断是否需要重新加载。
    name: String,
    image: Option<Arc<crate::image::Rgba>>,
    /// 每格一个颜色；`None` 表示该格没有图片内容（contain 留边）。
    sampled: Vec<Option<(u8, u8, u8)>>,
    cols: usize,
    rows: usize,
    fit: crate::image::Fit,
    /// 加载时使用的模糊半径（配置变化时重新采样）。
    blur: u8,
}

/// 正在拖动的分隔线：路径用于定位窗格树里的 Split 节点。
#[derive(Debug, Clone)]
struct DragTarget {
    path: Vec<bool>,
    axis: Axis,
    rect: Rect,
}

/// 顶部标签栏的可见布局：标签裁剪区、右侧「+」与溢出滑块。
struct TabBarLayout {
    area: Rect,
    plus: Option<Rect>,
    /// 「+」左侧的 profile 下拉箭头（有 profile 时显示）。
    dropdown: Option<Rect>,
    /// 图形菜单按钮（「⋯」，设置/关于/默认终端等入口）。
    menu: Option<Rect>,
    slider: Option<Rect>,
    /// 已钳制到有效范围的滚动偏移。
    scroll: usize,
}

/// 文本选区：坐标是 (列, 绝对行号)，绝对行号把回看缓冲和屏幕连续编号。
#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub pane: u32,
    pub anchor: (usize, usize),
    pub head: (usize, usize),
    pub dragging: bool,
    /// 矩形（块）选择：Alt+拖动或块模式。
    pub block: bool,
}

impl Selection {
    fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        let key = |p: (usize, usize)| (p.1, p.0);
        if key(self.anchor) <= key(self.head) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// 矩形范围：(左列, 首行, 右列, 末行)。
    fn block_bounds(&self) -> (usize, usize, usize, usize) {
        (
            self.anchor.0.min(self.head.0),
            self.anchor.1.min(self.head.1),
            self.anchor.0.max(self.head.0),
            self.anchor.1.max(self.head.1),
        )
    }
}

pub struct App {
    pub config: Config,
    pub registry: Registry,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub panes: HashMap<u32, PaneState>,
    pub overlay: Option<Overlay>,
    /// 本帧覆盖层里可点击的区域（绘制时记录，鼠标点击按它命中）。
    overlay_hits: Vec<(Rect, OverlayClick)>,
    /// 后台注册表集成任务的返回通道：避免界面线程卡在注册表/广播调用上。
    integration_task: Option<Receiver<Result<String, String>>>,
    pub cols: usize,
    pub rows: usize,
    pub quit: bool,
    pub status: Option<(String, Instant)>,
    /// 要求下一帧整屏重绘（尺寸/主题/字体变化后置位）。
    needs_full: bool,
    tx: Sender<Vec<u8>>,
    next_pane_id: u32,
    pub warnings: Vec<String>,
    config_path: std::path::PathBuf,
    config_mtime: Option<std::time::SystemTime>,
    last_config_check: Instant,
    drag: Option<DragTarget>,
    /// 最近按下的鼠标键（0 左、1 中、2 右），释放事件需要它。
    mouse_button: u8,
    /// 当前文本选区。
    selection: Option<Selection>,
    /// 键盘标记模式：方向键移动选区头，Enter 复制，Esc 退出。
    mark_mode: bool,
    /// 矩形（块）选择模式：开启后拖动按矩形选区（等同按住 Alt）。
    block_select_mode: bool,
    /// 滚轮增量累计值（触控板/部分鼠标的单次增量小于 120）。
    wheel_accum: i32,
    /// 连续点击计数（1 单击、2 双击选词、3 三击选整行）。
    click_streak: u8,
    /// 上一次左键按下的时间与位置，用来判断连击。
    last_click: Option<(Instant, (usize, usize))>,
    /// 最近一次鼠标位置，用于滚动条悬停显示。
    hover: Option<(usize, usize)>,
    /// 正在拖动的滚动条（窗格 id 与所在矩形）。
    scrollbar_drag: Option<(u32, Rect)>,
    /// 标签栏按下时的（标签下标, 列号），用于拖动重排。
    tab_press: Option<(usize, usize)>,
    /// 左键按住移动后置位：拖动的标签显示强调色描边。
    tab_dragging: bool,
    /// 标签悬停淡入进度（0–1）与动画起点。
    tab_hover_mix: f32,
    tab_hover_target: Option<usize>,
    tab_hover_since: Instant,
    /// 最近执行过的动作（命令面板置顶排序）。
    recent_actions: Vec<Action>,
    /// 顶部标签栏的横向滚动偏移（列）。
    tab_scroll: usize,
    /// 标签栏滚动动画：(起点, 终点, 开始时间)。
    tab_scroll_anim: Option<(isize, isize, Instant)>,
    /// 待确认的剪贴板读取请求（程序通过 OSC 52/5522 发起）：(来源窗格, 选择项)。
    pending_clipboard: Option<(u32, String)>,
    /// 正在拖动标签栏滑块。
    tab_slider_drag: bool,
    /// 会话内字号增量（Ctrl+= / Ctrl+- 调整，Ctrl+0 归零）。
    font_delta: i16,
    /// 滚动条标记：窗格 ID → 绝对行号（含回看缓冲）。
    marks: HashMap<u32, Vec<usize>>,
    /// 多键序列（chord 串）已经按下的键；超时没接上后续键就丢弃。
    pending_keys: Vec<Chord>,
    pending_since: Instant,
    /// 背景图片缓存（路径/尺寸/不透明度变了才重新采样）。
    background: Option<BackgroundState>,
    /// 正在查看的图片（阶段 C）；`None` 表示没有图片覆盖层。
    view_image: Option<ImageView>,
    /// 中键拖动图片时的上一个鼠标位置（单元格坐标）。
    image_drag: Option<(usize, usize)>,
    /// 最近一次应用到控制台的字体（profile 覆盖生效后去重）。
    last_font: Option<(Option<String>, Option<u16>)>,
    /// 是否跟随 profile 切换应用字体；仅真实控制台入口启用（单测不碰宿主字体）。
    profile_font_enabled: bool,
    /// 当前窗口接入的后台会话 ID（0 表示还没有握手信息）。
    pub session_id: u64,
    /// 下一次创建窗格时使用的启动目录（`-d` / 窗口命令的 cwd，消费一次）。
    pub starting_cwd: Option<String>,
    /// 下一次创建窗格时直接执行的命令行（`--run` / 脚本右键，消费一次）。
    pub starting_run: Option<String>,
    /// `--pos x,y`：GUI 窗口初始位置。
    pub start_pos: Option<(i32, i32)>,
    /// `--size w,h`：GUI 窗口初始尺寸。
    pub start_size: Option<(i32, i32)>,
    /// 等待服务端确认的标签拖出：(布局表达式, 窗格 ID)。
    pending_tear_off: Option<(String, Vec<u32>)>,
    /// 外部进程插件（配置里的 `[[plugins]]`）。
    plugins: crate::plugin::PluginHost,
    /// 服务端差分推屏已协商：窗格内容由 `ScreenDiff` 帧更新，不再解析原始字节。
    screen_diff: bool,
    /// GUI 使用像素级组件（D2D）：滚动条等改由像素层绘制。
    pixel_ui: bool,
    /// GUI 全屏（F11）；conhost 模式只记录状态。
    pub fullscreen: bool,
    /// GUI 窗口当前是否有焦点（未聚焦外观据此切换配色）。
    pub window_focused: bool,
    /// 用户指定的窗口名（重命名窗口后生效，也用于 CLI `-w` 匹配）。
    pub window_name: Option<String>,
    /// 只读模式：键盘/鼠标上报不送进程序，滚动、选择、复制仍可用。
    pub read_only: bool,
    /// GUI 窗口置顶（由窗口消息循环消费）。
    pub always_on_top: bool,
    /// 启动时最大化（`startup_mode = "maximized"`，GUI 创建窗口时消费一次）。
    pub start_maximized: bool,
    /// 专注模式：隐藏标签栏与状态栏，只留终端内容（Windows Terminal 的 focus mode）。
    focus_mode: bool,
    /// 覆盖层出现的时间，用来做背景遮罩的淡入。
    overlay_since: Option<Instant>,
}

impl App {
    /// 新建客户端状态，并打开一个默认标签页（测试与简单嵌入用）。
    #[cfg(test)]
    pub fn new(config: Config, cols: usize, rows: usize, tx: Sender<Vec<u8>>) -> App {
        let mut app = App::new_empty(config, cols, rows, tx);
        app.new_tab();
        app
    }

    /// 新建客户端状态但不打开标签页；供布局启动 / 会话恢复先按需建标签页。
    pub fn new_empty(config: Config, cols: usize, rows: usize, tx: Sender<Vec<u8>>) -> App {
        let (registry, mut warnings) = Registry::from_config(&config.action_bindings);
        warnings.extend(config.warnings.clone());
        let plugins = crate::plugin::PluginHost::new(&config.plugins);
        if !plugins.is_empty() {
            crate::platform::logging::info(&format!(
                "外部插件：{}",
                plugins.names().join("、")
            ));
        }
        App {
            config,
            registry,
            tabs: Vec::new(),
            active: 0,
            panes: HashMap::new(),
            overlay: None,
            overlay_hits: Vec::new(),
            integration_task: None,
            cols,
            rows,
            quit: false,
            status: warnings.first().map(|w| (w.clone(), Instant::now())),
            needs_full: true,
            tx,
            next_pane_id: 1,
            warnings,
            config_path: crate::config::Config::path(),
            config_mtime: crate::config::Config::path()
                .metadata()
                .and_then(|m| m.modified())
                .ok(),
            last_config_check: Instant::now(),
            drag: None,
            mouse_button: 0,
            selection: None,
            mark_mode: false,
            block_select_mode: false,
            wheel_accum: 0,
            click_streak: 0,
            last_click: None,
            hover: None,
            scrollbar_drag: None,
            tab_press: None,
            tab_dragging: false,
            tab_hover_mix: 0.0,
            tab_hover_target: None,
            tab_hover_since: Instant::now(),
            recent_actions: Vec::new(),
            tab_scroll: 0,
            tab_scroll_anim: None,
            pending_clipboard: None,
            tab_slider_drag: false,
            font_delta: 0,
            marks: HashMap::new(),
            pending_keys: Vec::new(),
            pending_since: Instant::now(),
            background: None,
            view_image: None,
            image_drag: None,
            last_font: None,
            profile_font_enabled: false,
            session_id: 0,
            starting_cwd: None,
            starting_run: None,
            start_pos: None,
            start_size: None,
            pending_tear_off: None,
            plugins,
            screen_diff: false,
            pixel_ui: false,
            fullscreen: false,
            window_focused: true,
            window_name: None,
            read_only: false,
            always_on_top: false,
            start_maximized: false,
            focus_mode: false,
            overlay_since: None,
        }
    }

    /// 握手结果：是否启用服务端差分推屏。
    pub fn set_screen_diff(&mut self, enabled: bool) {
        self.screen_diff = enabled;
        crate::platform::logging::info(if enabled {
            "推屏模式：服务端差分（ScreenDiff）"
        } else {
            "推屏模式：原始字节流"
        });
    }

    /// 应用 `[behavior] startup_mode` 与 `startup_actions`（首个标签页创建后调用）。
    pub fn apply_startup(&mut self) {
        match self.config.behavior.startup_mode {
            StartupMode::Default => {}
            StartupMode::Maximized => self.start_maximized = true,
            StartupMode::Fullscreen => self.fullscreen = true,
            StartupMode::Focus => self.focus_mode = true,
        }
        let actions: Vec<Action> = self
            .config
            .behavior
            .startup_actions
            .iter()
            .filter_map(|id| match Action::from_id(id) {
                Some(action) => Some(action),
                None => {
                    crate::platform::logging::warn(&format!(
                        "startup_actions 中未知的动作「{id}」，已忽略"
                    ));
                    None
                }
            })
            .collect();
        for action in actions {
            self.execute(action);
        }
    }

    // ---------- 标签页 ----------

    pub fn new_tab(&mut self) {
        let profile_name = self.config.default_profile.clone();
        self.new_tab_with_profile(&profile_name);
    }

    /// 用指定 profile 新建标签页（标签标题跟随 profile 名）。
    pub fn new_tab_with_profile(&mut self, profile_name: &str) {
        let profile_name = if self.config.profile(profile_name).is_some() {
            profile_name.to_string()
        } else {
            self.config.default_profile.clone()
        };
        let content = self.content_rect();
        let id = self.spawn_pane(&profile_name, content.w as u16, content.h as u16);
        self.tabs.push(Tab {
            title: profile_name.clone(),
            custom_title: false,
            tree: Node::leaf(id),
            focus: id,
            last_exit: None,
            bell: false,
            zoom: false,
            broadcast: false,
        });
        self.active = self.tabs.len() - 1;
        self.sync_layout();
        self.apply_active_profile_font();
        self.plugins.emit(
            "tab-new",
            &[
                ("tab", crate::plugin::json_string(&profile_name)),
                ("profile", crate::plugin::json_string(&profile_name)),
            ],
        );
    }

    /// 处理 CLI 发来的窗口命令（`scterm new-tab` / `split-pane` / `focus-tab` / `swap-pane`）。
    pub fn run_window_command(&mut self, text: &str) -> Result<(), String> {
        let command = crate::ipc::control::WindowCommand::parse(text)?;
        match command {
            crate::ipc::control::WindowCommand::NewTab { profile, cwd, run } => {
                let profile = profile.unwrap_or_else(|| self.config.default_profile.clone());
                if self.config.profile(&profile).is_none() {
                    return Err(format!("profile「{profile}」不存在"));
                }
                self.starting_cwd = cwd;
                self.starting_run = run;
                self.new_tab_with_profile(&profile);
            }
            crate::ipc::control::WindowCommand::SplitPane { axis, profile, cwd } => {
                if let Some(name) = profile.as_deref() {
                    if self.config.profile(name).is_none() {
                        return Err(format!("profile「{name}」不存在"));
                    }
                }
                self.starting_cwd = cwd;
                self.split_focused_with_profile(axis, profile.as_deref());
            }
            crate::ipc::control::WindowCommand::FocusTab { index } => {
                if index == 0 || index > self.tabs.len() {
                    return Err(format!("标签页 {index} 不存在（共 {} 个）", self.tabs.len()));
                }
                self.activate_tab(index - 1);
            }
            crate::ipc::control::WindowCommand::SwapPane { direction } => {
                self.swap_focused_pane(direction);
            }
        }
        Ok(())
    }

    /// 按布局表达式新建标签页（`--layout` 与会话恢复共用）。
    pub fn new_tab_with_layout(&mut self, layout: &LayoutNode) {
        let content = self.content_rect();
        let tree = self.build_layout(layout, content.w as u16, content.h as u16);
        let leaves = tree.leaves();
        let focus = leaves.first().copied().unwrap_or(1);
        let title = self
            .panes
            .get(&focus)
            .map(|pane| pane.profile.clone())
            .unwrap_or_else(|| self.config.default_profile.clone());
        self.tabs.push(Tab {
            title,
            custom_title: false,
            tree,
            focus,
            last_exit: None,
            bell: false,
            zoom: false,
            broadcast: false,
        });
        self.active = self.tabs.len() - 1;
        self.sync_layout();
        self.apply_active_profile_font();
    }

    /// 复制当前标签页：沿用布局与各窗格 profile，在新标签里重新启动。
    fn duplicate_tab(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let profiles: HashMap<u32, String> = tab
            .tree
            .leaves()
            .into_iter()
            .filter_map(|id| {
                self.panes
                    .get(&id)
                    .map(|pane| (id, pane.profile.clone()))
            })
            .collect();
        let spec = crate::ui::layout::node_to_spec(&tab.tree, &profiles);
        match crate::ui::layout::LayoutNode::parse(&spec) {
            Ok(layout) => self.new_tab_with_layout(&layout),
            Err(_) => {
                let profile = profiles
                    .values()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| self.config.default_profile.clone());
                self.new_tab_with_profile(&profile);
            }
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.zoom = false;
        }
        self.set_status("已复制标签页".to_string());
    }

    /// 键盘移动当前标签页（`delta` 为 -1 左移、1 右移）。
    fn shift_tab(&mut self, delta: isize) {
        let len = self.tabs.len();
        if len < 2 {
            return;
        }
        let from = self.active;
        let to = (from as isize + delta).clamp(0, len as isize - 1) as usize;
        if to == from {
            return;
        }
        self.move_tab(from, to);
        self.active = to;
        self.set_status(format!("标签页移到第 {} 位", to + 1));
    }

    /// 接入已有会话：布局沿用本窗口的布局表达式，窗格用服务端里已有的 ID。
    ///
    /// 与恢复会话的区别：这里**不发** `CreatePane`，复用后台正在跑的进程，
    /// 服务端随后重放各窗格最近的输出（断线期间的画面不会丢）。
    pub fn attach_tab(&mut self, layout: &LayoutNode, pane_ids: &[u32], session_id: u64) -> bool {
        self.session_id = session_id;
        if pane_ids.is_empty() {
            return false;
        }
        let content = self.content_rect();
        let mut ids = pane_ids.iter().copied();
        let Some(tree) = self.build_attached(layout, &mut ids, content.w as u16, content.h as u16)
        else {
            return false;
        };
        let leaves = tree.leaves();
        let Some(&first) = leaves.first() else {
            return false;
        };
        if ids.next().is_some() {
            crate::platform::logging::warn("接入参数里的窗格数量多于布局叶子，多余的已忽略");
        }
        let title = self
            .panes
            .get(&first)
            .map(|pane| pane.profile.clone())
            .unwrap_or_else(|| self.config.default_profile.clone());
        self.tabs.push(Tab {
            title,
            custom_title: false,
            tree,
            focus: first,
            last_exit: None,
            bell: false,
            zoom: false,
            broadcast: false,
        });
        self.active = self.tabs.len() - 1;
        self.sync_layout();
        self.apply_active_profile_font();
        true
    }

    /// 按布局递归绑定已有窗格 ID（不新建进程）。
    fn build_attached(
        &mut self,
        layout: &LayoutNode,
        ids: &mut impl Iterator<Item = u32>,
        cols: u16,
        rows: u16,
    ) -> Option<Node> {
        match layout {
            LayoutNode::Pane(name) => {
                let id = ids.next()?;
                let profile = if self.config.profile(name).is_some() {
                    name.clone()
                } else {
                    self.config.default_profile.clone()
                };
                self.spawn_pane_state(&profile, id, cols, rows);
                self.next_pane_id = self.next_pane_id.max(id.saturating_add(1));
                Some(Node::leaf(id))
            }
            LayoutNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first = self.build_attached(first, ids, cols, rows)?;
                let second = self.build_attached(second, ids, cols, rows)?;
                Some(Node::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                })
            }
        }
    }

    /// 按布局表达式递归创建窗格；未知 profile 回退到默认 profile。
    fn build_layout(&mut self, layout: &LayoutNode, cols: u16, rows: u16) -> Node {
        match layout {
            LayoutNode::Pane(name) => {
                let profile = if self.config.profile(name).is_some() {
                    name.clone()
                } else {
                    self.config.default_profile.clone()
                };
                Node::leaf(self.spawn_pane(&profile, cols, rows))
            }
            LayoutNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first = self.build_layout(first, cols, rows);
                let second = self.build_layout(second, cols, rows);
                Node::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }
            }
        }
    }

    /// 从会话快照恢复标签页；返回恢复出的标签页数量。
    ///
    /// 坏布局或已删除的 profile 不会阻断启动：布局解析失败就跳过该标签页，
    /// profile 缺失由 `build_layout` 回退到默认 profile。
    pub fn restore_session(&mut self, session: &crate::session::Session) -> usize {
        for saved in &session.tabs {
            let Ok(layout) = LayoutNode::parse(&saved.layout) else {
                crate::platform::logging::warn(&format!(
                    "会话中的布局「{}」无法解析，已跳过",
                    saved.layout
                ));
                continue;
            };
            let content = self.content_rect();
            let tree = self.build_layout(&layout, content.w as u16, content.h as u16);
            let leaves = tree.leaves();
            let Some(&first) = leaves.first() else {
                continue;
            };
            let focus = leaves.get(saved.focus).copied().unwrap_or(first);
            let title = if saved.custom_title {
                saved.title.clone()
            } else {
                self.panes
                    .get(&first)
                    .map(|pane| pane.profile.clone())
                    .unwrap_or_else(|| self.config.default_profile.clone())
            };
            self.tabs.push(Tab {
                title,
                custom_title: saved.custom_title,
                tree,
                focus,
                last_exit: None,
                bell: false,
                zoom: false,
                broadcast: false,
            });
        }
        if !self.tabs.is_empty() {
            self.active = session.active.min(self.tabs.len() - 1);
            self.sync_layout();
            self.apply_active_profile_font();
            self.status = Some((
                format!("已恢复 {} 个标签页", self.tabs.len()),
                Instant::now(),
            ));
        }
        self.tabs.len()
    }

    pub fn close_tab(&mut self) {
        self.close_tab_at(self.active);
    }

    /// 关闭指定标签页（中键点击标签、点 × 时使用）。
    ///
    /// `behavior.confirm_close` 打开时先弹确认框，避免误关正在跑任务的标签。
    pub fn close_tab_at(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if self.config.behavior.confirm_close {
            let title = self.tabs[index].title.clone();
            self.overlay = Some(Overlay::Confirm {
                prompt: format!("关闭标签「{title}」？其中正在运行的进程会被终止"),
                action: ConfirmAction::CloseTab(index),
            });
            return;
        }
        self.close_tab_now(index);
    }

    fn close_tab_now(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        for id in tab.tree.leaves() {
            self.close_pane_state(id);
        }
        if index < self.active {
            self.active -= 1;
        }
        if self.tabs.is_empty() {
            self.quit = true;
            self.active = 0;
            return;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.sync_layout();
        self.apply_active_profile_font();
    }

    /// 关闭除当前标签外的全部标签页（批量操作不再逐个确认）。
    fn close_other_tabs(&mut self) {
        if self.tabs.len() < 2 {
            return;
        }
        let keep = self.tabs.remove(self.active);
        let mut closed_ids = Vec::new();
        for tab in self.tabs.drain(..) {
            closed_ids.extend(tab.tree.leaves());
        }
        for id in closed_ids {
            self.close_pane_state(id);
        }
        self.tabs.push(keep);
        self.active = 0;
        self.sync_layout();
        self.apply_active_profile_font();
        self.set_status("已关闭其他标签页".to_string());
    }

    /// 关闭当前标签右侧的全部标签页。
    fn close_tabs_to_right(&mut self) {
        if self.active + 1 >= self.tabs.len() {
            self.set_status("右侧没有标签页".to_string());
            return;
        }
        let closed = self.tabs.len() - self.active - 1;
        while self.tabs.len() > self.active + 1 {
            let index = self.tabs.len() - 1;
            let tab = self.tabs.remove(index);
            for id in tab.tree.leaves() {
                self.close_pane_state(id);
            }
        }
        self.sync_layout();
        self.apply_active_profile_font();
        self.set_status(format!("已关闭右侧 {closed} 个标签页"));
    }

    /// 执行标签右键菜单项。
    fn run_tab_menu(&mut self, index: usize, item: usize) {
        match item {
            0 => self.new_tab(),
            1 => {
                self.activate_tab(index);
                self.duplicate_tab();
            }
            2 => {
                let title = self
                    .tabs
                    .get(index)
                    .map(|tab| tab.title.clone())
                    .unwrap_or_default();
                self.activate_tab(index);
                self.overlay = Some(Overlay::Rename { text: title });
            }
            3 => self.close_tab_at(index),
            4 => {
                self.activate_tab(index);
                self.close_other_tabs();
            }
            5 => {
                self.activate_tab(index);
                self.close_tabs_to_right();
            }
            _ => {}
        }
    }

    /// 打开命令历史面板（数据来自 shell 集成的 OSC 133;E）。
    fn open_command_history(&mut self) {
        let Some(pane) = self.focused_pane() else {
            return;
        };
        let mut commands: Vec<String> = pane
            .screen
            .command_history
            .iter()
            .rev()
            .take(200)
            .cloned()
            .collect();
        if commands.is_empty() {
            self.set_status("没有命令历史".to_string());
            return;
        }
        commands.shrink_to_fit();
        self.overlay = Some(Overlay::CommandHistory {
            selected: 0,
            commands,
        });
    }

    /// 把历史命令写回聚焦窗格并回车执行。
    fn run_history_command(&mut self, command: &str) {
        let pane_id = self.focused_pane_id();
        let data = msg::PaneData {
            pane_id,
            data: format!("{command}\r").into_bytes(),
        };
        let _ = self.tx.send(proto::encode(FrameType::Input, &data.encode()));
        if let Some(pane) = self.focused_pane_mut() {
            pane.scroll_offset = 0;
        }
        let preview: String = command.chars().take(40).collect();
        self.set_status(format!("已执行历史命令：{preview}"));
    }

    /// 新开一个 scterm 窗口（启动当前可执行文件）。
    fn spawn_new_window(&mut self) {
        let exe = match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                self.set_status(format!("无法定位 scterm.exe：{error}"));
                return;
            }
        };
        match std::process::Command::new(&exe).spawn() {
            Ok(_) => self.set_status("已打开新窗口".to_string()),
            Err(error) => self.set_status(format!("打开新窗口失败：{error}")),
        }
    }

    /// 标签拖出成新窗口：把该标签的窗格搬到新会话。
    ///
    /// 服务端确认（`SessionCreated`）后才拉起新窗口并丢掉本地标签；
    /// 本地丢弃走 `forget_tab`，**不发** `ClosePane`，进程保持运行。
    pub fn tear_off_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() <= 1 {
            self.set_status("只剩一个标签，无法拖出成新窗口".to_string());
            return;
        }
        let leaves = self.tabs[index].tree.leaves();
        if leaves.is_empty() {
            return;
        }
        let profiles: HashMap<u32, String> = leaves
            .iter()
            .filter_map(|id| self.panes.get(id).map(|pane| (*id, pane.profile.clone())))
            .collect();
        let spec = crate::ui::layout::node_to_spec(&self.tabs[index].tree, &profiles);
        let move_msg = msg::MovePanes {
            pane_ids: leaves.clone(),
        };
        if self
            .tx
            .send(proto::encode(FrameType::MovePanes, &move_msg.encode()))
            .is_err()
        {
            self.set_status("与后台服务的连接已断开，无法拖出标签".to_string());
            return;
        }
        self.pending_tear_off = Some((spec, leaves));
        self.set_status("正在把标签搬到新窗口…".to_string());
    }

    /// 服务端已把窗格搬到新会话：拉起新窗口并丢弃本地标签（不杀进程）。
    pub fn on_session_created(&mut self, session_id: u64) {
        let Some((spec, leaves)) = self.pending_tear_off.take() else {
            crate::platform::logging::debug(&format!("收到未请求的会话 {session_id}"));
            return;
        };
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.tree.leaves() == leaves);
        let pane_list = leaves
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let args = vec![
            "--gui".to_string(),
            "--attach".to_string(),
            session_id.to_string(),
            "--layout".to_string(),
            spec,
            "--attach-panes".to_string(),
            pane_list,
        ];
        match std::process::Command::new(std::env::current_exe().unwrap_or_default())
            .args(&args)
            .spawn()
        {
            Ok(_) => {
                crate::platform::logging::info(&format!(
                    "标签已拖出到新窗口（会话 {session_id}）"
                ));
            }
            Err(e) => {
                crate::platform::logging::error(&format!("拉起新窗口失败：{e}"));
                self.set_status(format!("拉起新窗口失败：{e}"));
                return;
            }
        }
        if let Some(index) = index {
            self.forget_tab(index);
            self.set_status("标签已拖出到新窗口".to_string());
        }
    }

    /// 丢掉本地标签与窗格状态，但不通知服务端关闭进程（标签已搬到别的会话）。
    fn forget_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        for id in tab.tree.leaves() {
            self.panes.remove(&id);
            if self.selection.map(|s| s.pane == id).unwrap_or(false) {
                self.selection = None;
            }
        }
        if index < self.active {
            self.active -= 1;
        }
        if self.tabs.is_empty() {
            self.quit = true;
            self.active = 0;
            return;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.sync_layout();
        self.apply_active_profile_font();
    }

    pub fn next_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.activate_tab((self.active + 1) % self.tabs.len());
        }
    }

    pub fn prev_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.activate_tab((self.active + self.tabs.len() - 1) % self.tabs.len());
        }
    }

    /// 切换标签：清掉该标签的响铃标记与选区，并同步窗格尺寸。
    fn activate_tab(&mut self, index: usize) {
        // 覆盖层里可能存着已经失效的下标（标签被拖出/关闭），越界直接忽略，
        // 否则 active 越界会让布局返回空、界面变成一块空白。
        if index >= self.tabs.len() {
            return;
        }
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.bell = false;
        }
        self.active = index;
        self.selection = None;
        self.mark_mode = false;
        self.sync_layout();
        self.apply_active_profile_font();
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn focused_pane(&self) -> Option<&PaneState> {
        let tab = self.active_tab()?;
        self.panes.get(&tab.focus)
    }

    pub fn focused_pane_id(&self) -> u32 {
        self.active_tab().map(|t| t.focus).unwrap_or(0)
    }

    /// 聚焦窗格报告的任务栏进度（OSC 9;4）。
    pub fn progress(&self) -> Option<(u8, u8)> {
        self.focused_pane().and_then(|pane| pane.screen.progress)
    }

    /// 是否还有平滑滚动在缓冲（GUI 据此继续重绘）。
    pub fn scroll_animating(&self) -> bool {
        self.panes
            .values()
            .any(|pane| pane.scroll_visible != pane.scroll_offset)
    }

    /// 是否有正在播放的内嵌图片动画（GUI 定时器据此持续出帧）。
    pub fn animation_active(&self) -> bool {
        self.panes
            .values()
            .any(|pane| pane.screen.animation_active())
    }

    /// 键盘输入的目标窗格：广播模式下是当前标签的所有窗格。
    pub fn input_panes(&self) -> Vec<u32> {
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        if tab.broadcast {
            tab.tree.leaves()
        } else {
            vec![tab.focus]
        }
    }

    fn focused_pane_mut(&mut self) -> Option<&mut PaneState> {
        let focus = self.active_tab()?.focus;
        self.panes.get_mut(&focus)
    }

    // ---------- profile 外观覆盖 ----------

    /// 当前聚焦窗格所属的 profile 名。
    fn current_profile_name(&self) -> String {
        self.focused_pane()
            .map(|pane| pane.profile.clone())
            .unwrap_or_else(|| self.config.default_profile.clone())
    }

    fn current_profile(&self) -> Option<&Profile> {
        let name = self.current_profile_name();
        self.config.profile(&name)
    }

    /// 当前 profile 生效的背景设置：(路径, 适配, 不透明度, 压暗, 模糊)。
    fn effective_background(&self) -> (Option<String>, crate::image::Fit, u8, u8, u8) {
        match self.current_profile() {
            Some(profile) => profile.effective_background(&self.config.render),
            None => (
                self.config.render.background_image.clone(),
                self.config.render.background_fit,
                self.config.render.background_image_opacity,
                self.config.render.background_dim,
                self.config.render.background_blur,
            ),
        }
    }

    fn current_profile_mut(&mut self) -> Option<&mut Profile> {
        let name = self.current_profile_name();
        self.config
            .profiles
            .iter_mut()
            .find(|profile| profile.name == name)
    }

    /// profile 未设置的字体键回退到全局 `[render]`（两项独立回退）。
    ///
    /// 会话内字号缩放（Ctrl+= / Ctrl+- / Ctrl+0）叠加在这里，窗口与 conhost
    /// 都通过它取最终字号；增量归零时回到配置值。
    pub fn effective_font(&self) -> (Option<String>, Option<u16>) {
        let profile = self.current_profile();
        let face = profile
            .and_then(|profile| profile.font_face.clone())
            .or_else(|| self.config.render.font_face.clone());
        let size = profile
            .and_then(|profile| profile.font_size)
            .or(self.config.render.font_size);
        let size = if self.font_delta == 0 {
            size
        } else {
            let base = size.unwrap_or(16) as i16;
            Some((base + self.font_delta).clamp(6, 48) as u16)
        };
        (face, size)
    }

    /// GUI 字体最终值（含默认值）；窗口创建/缩放后重建字体用。
    pub fn resolved_font(&self) -> (String, u16) {
        let (face, size) = self.effective_font();
        (
            face.unwrap_or_else(default_gui_font),
            size.unwrap_or(16).max(6),
        )
    }

    /// 会话内字号缩放：`delta` 为 0 时复位到配置值。
    fn zoom_font(&mut self, delta: i16) {
        self.font_delta = if delta == 0 {
            0
        } else {
            (self.font_delta + delta).clamp(-6, 12)
        };
        // 让控制台与 GUI 都重新应用一次字体。
        self.last_font = None;
        self.needs_full = true;
        self.apply_active_profile_font();
        match self.effective_font().1 {
            Some(size) => self.set_status(format!("字号：{size}px（Ctrl+0 复位）")),
            None => self.set_status("字号：默认（Ctrl+0 复位）".to_string()),
        }
    }

    /// 真实控制台入口启用：标签切换时按 profile 字体应用到整个控制台。
    pub fn enable_profile_font(&mut self) {
        self.profile_font_enabled = true;
        self.last_font = None;
        self.apply_active_profile_font();
    }

    /// 按当前标签的 profile 应用字体；conhost 只能有一个控制台字体。
    fn apply_active_profile_font(&mut self) {
        // 字体/字号变了要整屏重绘：GUI 路径靠 Frame.full 触发
        // window.rs 里的 TextRenderer 重建（否则设置面板改字号预览不变）。
        self.needs_full = true;
        if !self.profile_font_enabled {
            return;
        }
        let (face, size) = self.effective_font();
        if self.last_font.as_ref() == Some(&(face.clone(), size)) {
            return;
        }
        let label = face.clone().unwrap_or_else(|| "默认".to_string());
        match crate::platform::console::apply_font(face.as_deref(), size) {
            Ok(()) => {
                self.last_font = Some((face, size));
                let suffix = size.map(|size| format!(" {size}px")).unwrap_or_default();
                self.set_status(format!("字体：{label}{suffix}"));
            }
            Err(e) => self.set_status(format!("设置字体失败：{e}")),
        }
    }


    // ---------- 窗格 ----------

    pub fn split_focused(&mut self, axis: SplitAxis) {
        self.split_focused_with_profile(axis, None);
    }

    /// 按指定 profile 分屏（`None` 表示沿用聚焦窗格的 profile）。
    fn split_focused_with_profile(&mut self, axis: SplitAxis, profile: Option<&str>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let focus = tab.focus;
        let profile = profile
            .filter(|name| self.config.profile(name).is_some())
            .map(str::to_string)
            .unwrap_or_else(|| {
                self.panes
                    .get(&focus)
                    .map(|p| p.profile.clone())
                    .unwrap_or_else(|| self.config.default_profile.clone())
            });
        let id = self.next_pane_id;
        self.next_pane_id += 1;

        // 先占位创建（尺寸在 sync_layout 里校正）
        let content = self.content_rect();
        self.spawn_pane_with_id(&profile, id, (content.w / 2) as u16, content.h as u16);
        let axis = match axis {
            SplitAxis::Horizontal => Axis::Horizontal,
            SplitAxis::Vertical => Axis::Vertical,
        };
        // 放大状态下先还原，否则新窗格会被藏在聚焦窗格后面。
        self.tabs[self.active].zoom = false;
        let tab = &mut self.tabs[self.active];
        tab.tree.split_at(focus, axis, id, 50);
        tab.focus = id;
        self.sync_layout();
    }

    pub fn close_focused_pane(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let focus = tab.focus;
        if tab.tree.leaves().len() <= 1 {
            self.close_tab();
            return;
        }
        let tab = &mut self.tabs[self.active];
        tab.tree.remove(focus);
        let next_focus = tab.tree.first_leaf();
        tab.focus = next_focus;
        tab.zoom = false;
        self.close_pane_state(focus);
        self.sync_layout();
    }

    pub fn focus_direction(&mut self, dir: Direction) {
        if self.tabs.get(self.active).map(|t| t.zoom).unwrap_or(false) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let (panes, _) = compute(&tab.tree, self.content_rect());
        if let Some(next) = neighbor(&panes, tab.focus, dir) {
            self.tabs[self.active].focus = next;
        }
    }

    /// 放大/还原聚焦窗格：放大时其余窗格被隐藏，键盘焦点不会移走。
    pub fn toggle_pane_zoom(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.tree.leaves().len() <= 1 {
            return;
        }
        tab.zoom = !tab.zoom;
        if tab.zoom {
            self.selection = None;
        }
        self.sync_layout();
    }

    /// 专注模式（Windows Terminal 的 focus mode）：隐藏标签栏与状态栏，内容区占满窗口。
    pub fn toggle_focus_mode(&mut self) {
        self.focus_mode = !self.focus_mode;
        self.selection = None;
        self.needs_full = true;
        self.sync_layout();
        self.set_status(
            if self.focus_mode {
                "专注模式：已隐藏标签栏与状态栏（再切换一次退出）"
            } else {
                "已退出专注模式"
            }
            .to_string(),
        );
    }

    #[cfg(test)]
    fn focus_mode_rects(&self) -> (Rect, Rect) {
        (self.content_rect(), self.tab_bar_rect())
    }

    /// 与指定方向的相邻窗格交换位置，焦点跟随被交换的窗格。
    pub fn swap_focused_pane(&mut self, dir: Direction) {
        if self.tabs.get(self.active).map(|t| t.zoom).unwrap_or(false) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let focus = tab.focus;
        let (panes, _) = compute(&tab.tree, self.content_rect());
        let Some(other) = neighbor(&panes, focus, dir) else {
            return;
        };
        let tab = &mut self.tabs[self.active];
        // 焦点始终跟着同一个窗格内容走（它被换到相邻位置）。
        tab.tree.swap_leaves(focus, other);
        self.sync_layout();
    }

    /// 把聚焦窗格移到新标签页；原标签只剩一个窗格时不处理。
    pub fn move_focused_pane_to_new_tab(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let focus = tab.focus;
        if tab.tree.leaves().len() <= 1 {
            return;
        }
        let profile = self
            .panes
            .get(&focus)
            .map(|p| p.profile.clone())
            .unwrap_or_else(|| self.config.default_profile.clone());
        let tab = &mut self.tabs[self.active];
        tab.tree.remove(focus);
        tab.focus = tab.tree.first_leaf();
        tab.zoom = false;
        self.tabs.push(Tab {
            title: profile,
            custom_title: false,
            tree: Node::leaf(focus),
            focus,
            last_exit: None,
            bell: false,
            zoom: false,
            broadcast: false,
        });
        self.active = self.tabs.len() - 1;
        self.selection = None;
        self.sync_layout();
    }

    /// 按方向调整紧邻的分隔线（每次 5%）。
    pub fn resize_focused_pane(&mut self, dir: Direction) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let focus = tab.focus;
        let (axis, delta) = match dir {
            Direction::Left => (Axis::Horizontal, -5),
            Direction::Right => (Axis::Horizontal, 5),
            Direction::Up => (Axis::Vertical, -5),
            Direction::Down => (Axis::Vertical, 5),
        };
        if self.tabs[self.active].tree.resize(focus, axis, delta) {
            self.sync_layout();
        }
    }

    pub fn scroll_focused(&mut self, delta: isize) {
        if let Some(pane) = self.focused_pane_mut() {
            let history = pane.screen.history_len();
            let offset = pane.scroll_offset as isize + delta;
            pane.scroll_offset = offset.clamp(0, history as isize) as usize;
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        if let Some(pane) = self.focused_pane_mut() {
            pane.scroll_offset = 0;
        }
    }

    fn scroll_pane(&mut self, pane_id: u32, steps: isize) {
        let Some(pane) = self.panes.get_mut(&pane_id) else {
            return;
        };
        let max = pane.screen.history_len() as isize;
        pane.scroll_offset = (pane.scroll_offset as isize + steps).clamp(0, max) as usize;
    }

    /// 滚轮增量 → 行数：120 是一个标准刻度（3 行）。
    /// 触控板/部分鼠标的单次增量只有 30–60，必须累计，否则会被整除截断成 0。
    fn wheel_lines(&mut self, delta: i16) -> isize {
        self.wheel_accum += delta as i32;
        let lines = (self.wheel_accum as f32 / 120.0 * 3.0).round() as isize;
        if lines != 0 {
            self.wheel_accum -= ((lines as f32 / 3.0) * 120.0) as i32;
        }
        lines
    }

    /// 跳到上/下一条命令的提示符（依赖 shell 发送的 OSC 133;A 标记）。
    fn jump_prompt(&mut self, backward: bool) {
        let Some((panes, _)) = self.pane_layout() else {
            return;
        };
        let focus = self.tabs[self.active].focus;
        let Some((_, rect)) = panes.iter().find(|(id, _)| *id == focus).copied() else {
            return;
        };
        let visible = rect.h.max(1) as isize;
        let Some(pane) = self.panes.get_mut(&focus) else {
            return;
        };
        let total = (pane.screen.history_len() + pane.screen.rows) as isize;
        let top = (total - visible - pane.scroll_offset as isize).max(0);
        let marks = &pane.screen.prompt_marks;
        let target = if backward {
            marks
                .iter()
                .copied()
                .filter(|mark| (*mark as isize) < top)
                .max()
                .or_else(|| marks.front().copied())
        } else {
            marks
                .iter()
                .copied()
                .filter(|mark| (*mark as isize) > top)
                .min()
        };
        if let Some(mark) = target {
            let limit = pane.screen.history_len() as isize;
            pane.scroll_offset = (total - visible - mark as isize).clamp(0, limit) as usize;
        } else if !backward {
            pane.scroll_offset = 0;
        }
    }

    /// 跳到最早 / 最新一条命令的提示符（Ctrl+Shift+Home 之类）。
    fn jump_prompt_edge(&mut self, first: bool) {
        let Some((panes, _)) = self.pane_layout() else {
            return;
        };
        let focus = self.tabs[self.active].focus;
        let Some((_, rect)) = panes.iter().find(|(id, _)| *id == focus).copied() else {
            return;
        };
        let visible = rect.h.max(1) as isize;
        let Some(pane) = self.panes.get_mut(&focus) else {
            return;
        };
        let mark = if first {
            pane.screen.prompt_marks.front().copied()
        } else {
            pane.screen.prompt_marks.back().copied()
        };
        let Some(mark) = mark else {
            return;
        };
        let total = (pane.screen.history_len() + pane.screen.rows) as isize;
        let limit = pane.screen.history_len() as isize;
        pane.scroll_offset = (total - visible - mark as isize).clamp(0, limit) as usize;
    }

    /// 命中滚动条：鼠标在窗格最右一列，且滚动条当前可见（正在回看或悬停在该列）。
    fn scrollbar_hit(&self, id: u32, rect: Rect, x: usize, y: usize) -> bool {
        let Some(pane) = self.panes.get(&id) else {
            return false;
        };
        if pane.screen.history_len() == 0 || rect.w < 2 || rect.h < 2 {
            return false;
        }
        if x + 1 != rect.right() || y < rect.y || y >= rect.bottom() {
            return false;
        }
        self.scrollbar_visible(id, rect, pane)
    }

    /// 滚动条是否显示：有回看历史，且正在回看 / 鼠标悬停 / 正在拖动。
    ///
    /// 平时隐藏是为了不永久占用窗格最右一列（否则满宽输出会少一个字符）。
    fn scrollbar_visible(&self, id: u32, rect: Rect, pane: &PaneState) -> bool {
        if pane.screen.history_len() == 0 || rect.w < 2 || rect.h < 2 {
            return false;
        }
        pane.scroll_visible > 0
            || self.scrollbar_drag.map(|(d, _)| d == id).unwrap_or(false)
            || self
                .marks
                .get(&id)
                .map(|list| !list.is_empty())
                .unwrap_or(false)
            || self
                .hover
                .map(|(x, y)| x + 1 == rect.right() && y >= rect.y && y < rect.bottom())
                .unwrap_or(false)
    }

    /// 聚焦窗格的可见矩形（标记相关操作需要）。
    fn focused_pane_rect(&self) -> Option<(u32, Rect)> {
        let id = self.tabs.get(self.active)?.focus;
        let (panes, _) = self.pane_layout()?;
        panes.into_iter().find(|(pane_id, _)| *pane_id == id)
    }

    /// 标记当前屏（同一位置再次执行则清除）。
    fn toggle_mark_screen(&mut self) {
        let Some((id, rect)) = self.focused_pane_rect() else {
            return;
        };
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let row = pane_start_row(pane, rect);
        let list = self.marks.entry(id).or_default();
        if let Some(position) = list.iter().position(|mark| *mark == row) {
            list.remove(position);
            self.set_status("已清除当前屏标记".to_string());
        } else {
            list.push(row);
            list.sort_unstable();
            self.set_status(format!("已标记第 {} 行", row + 1));
        }
    }

    /// 跳到上 / 下一个滚动条标记（`direction` 为 1 向下、-1 向上）。
    fn jump_mark(&mut self, direction: i32) {
        let Some((id, rect)) = self.focused_pane_rect() else {
            return;
        };
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        let current = pane_start_row(pane, rect);
        let visible = rect.h.min(pane.screen.rows.max(1));
        let total = pane.screen.history_len() + pane.screen.rows;
        let Some(list) = self.marks.get(&id) else {
            self.set_status("没有滚动条标记".to_string());
            return;
        };
        if list.is_empty() {
            self.set_status("没有滚动条标记".to_string());
            return;
        }
        let target = if direction > 0 {
            list.iter()
                .find(|mark| **mark > current)
                .copied()
                .or_else(|| list.first().copied())
        } else {
            list.iter()
                .rev()
                .find(|mark| **mark < current)
                .copied()
                .or_else(|| list.last().copied())
        };
        let Some(target) = target else {
            return;
        };
        let scroll = total.saturating_sub(visible + target);
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.scroll_offset = scroll.min(pane.screen.history_len());
        }
        self.set_status(format!("跳到标记：第 {} 行", target + 1));
    }

    /// 键盘扩选：Shift+方向键 / Home / End（Ctrl+Shift+左右按词）。
    ///
    /// 返回 true 表示已处理，按键不再送进窗格。Ctrl+Shift+上下/Home/End
    /// 仍保留给提示符跳转，这里直接放行。
    fn keyboard_selection_key(&mut self, ev: &KeyEvent) -> bool {
        use crate::input::{VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_UP};
        if !ev.shift || ev.alt {
            return false;
        }
        let horizontal = matches!(ev.vk, VK_LEFT | VK_RIGHT);
        let vertical = matches!(ev.vk, VK_UP | VK_DOWN | VK_HOME | VK_END);
        if !horizontal && !vertical {
            return false;
        }
        // Ctrl+Shift+上/下/Home/End 是指令跳转，不拦截。
        if ev.ctrl && !horizontal {
            return false;
        }
        let Some((id, rect)) = self.focused_pane_rect() else {
            return false;
        };
        let (cursor_abs, cursor_col, total, visible, start) = {
            let Some(pane) = self.panes.get(&id) else {
                return false;
            };
            (
                pane.screen.history_len() + pane.screen.cursor_y,
                pane.screen.cursor_x,
                pane.screen.history_len() + pane.screen.rows,
                rect.h.min(pane.screen.rows.max(1)),
                pane_start_row(pane, rect),
            )
        };
        let mut selection = match self.selection {
            Some(selection) if selection.pane == id => selection,
            _ => Selection {
                pane: id,
                anchor: (cursor_col, cursor_abs),
                head: (cursor_col, cursor_abs),
                dragging: false,
                block: false,
            },
        };
        let (mut col, mut row) = selection.head;
        match ev.vk {
            VK_LEFT => {
                col = if ev.ctrl {
                    let text = self.absolute_row_chars(id, row);
                    word_left(&text, col, &self.config.behavior.word_delimiters)
                } else {
                    col.saturating_sub(1)
                };
            }
            VK_RIGHT => {
                col = if ev.ctrl {
                    let text = self.absolute_row_chars(id, row);
                    word_right(&text, col, &self.config.behavior.word_delimiters)
                } else {
                    col + 1
                };
            }
            VK_UP => row = row.saturating_sub(1),
            VK_DOWN => row = (row + 1).min(total.saturating_sub(1)),
            VK_HOME => col = 0,
            VK_END => col = self.absolute_row_chars(id, row).len(),
            _ => {}
        }
        // 行内列号按该行长度收敛，避免越过行尾。
        let line_len = self.absolute_row_chars(id, row).len();
        col = col.min(line_len);
        selection.head = (col, row);
        self.selection = Some(selection);
        // 选区头移出视口时同步滚动（键盘操作直接生效，不等平滑动画）。
        if let Some(pane) = self.panes.get_mut(&id) {
            let scroll = if row < start {
                total.saturating_sub(visible + row)
            } else if row >= start + visible {
                total.saturating_sub(visible + (row - visible + 1))
            } else {
                pane.scroll_offset
            };
            let scroll = scroll.min(pane.screen.history_len());
            pane.scroll_offset = scroll;
            pane.scroll_visible = scroll;
        }
        true
    }

    /// 双击选词 / Ctrl+左右跳词使用的「词内字符」判断（分隔符来自配置）。
    fn word_char(&self, ch: char) -> bool {
        is_word_char(ch, &self.config.behavior.word_delimiters)
    }

    /// 绝对行（回看 + 屏幕）的字符内容。
    fn absolute_row_chars(&self, id: u32, row: usize) -> Vec<char> {
        let Some(pane) = self.panes.get(&id) else {
            return Vec::new();
        };
        let cells: Vec<Cell> = if row < pane.screen.history_len() {
            pane.screen.history_row(row).unwrap_or_default()
        } else {
            pane.screen
                .row(row - pane.screen.history_len())
                .unwrap_or(&[])
                .to_vec()
        };
        cells.iter().map(|cell| cell.ch).collect()
    }
    fn drag_scrollbar(&mut self, id: u32, rect: Rect, y: usize) {
        let Some(pane) = self.panes.get_mut(&id) else {
            return;
        };
        let history = pane.screen.history_len();
        if history == 0 {
            return;
        }
        let (thumb_h, _) = scrollbar_geometry(rect.h, history, pane.scroll_offset);
        let avail = rect.h.saturating_sub(thumb_h);
        if avail == 0 {
            pane.scroll_offset = 0;
            return;
        }
        let row = y.clamp(rect.y, rect.bottom().saturating_sub(1)) - rect.y;
        let shift = row.saturating_sub(thumb_h / 2).min(avail);
        pane.scroll_offset = (history - history * shift / avail).min(history);
    }

    // ---------- 鼠标 ----------

    /// 处理鼠标事件；返回需要转发给某个窗格子进程的字节。
    pub fn on_mouse(&mut self, ev: &MouseEvent) -> Option<(u32, Vec<u8>)> {
        self.hover = Some((ev.x, ev.y));
        if let Some(Overlay::Settings(_)) = self.overlay {
            self.settings_mouse(ev);
            return None;
        }
        if self.overlay.is_some() {
            self.overlay_mouse(ev);
            return None;
        }
        // 图片查看：滚轮缩放、中键拖动平移，其余事件不再传给窗格。
        if self.view_image.is_some() {
            self.image_mouse(ev);
            return None;
        }
        // Ctrl+滚轮：缩放正文字号（与 Windows Terminal 一致）。
        if ev.ctrl && ev.wheel != 0 {
            self.zoom_font(if ev.wheel > 0 { 1 } else { -1 });
            return None;
        }
        // 标记模式下用鼠标点击/滚轮即退出（纯移动不退出）。
        if self.mark_mode && (ev.buttons != 0 || ev.wheel != 0 || ev.hwheel != 0) {
            self.exit_mark_mode();
        }
        // 拖动滚动条中：左键按住就按位置换算回看偏移，松开结束。
        if let Some((id, rect)) = self.scrollbar_drag {
            if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                self.drag_scrollbar(id, rect, ev.y);
            } else {
                self.scrollbar_drag = None;
            }
            return None;
        }
        // 拖动分隔线中：左键按住就更新比例，松开结束。
        if let Some(drag) = self.drag.clone() {
            if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                self.update_drag(&drag, ev);
            } else {
                self.drag = None;
            }
            return None;
        }

        // 正在拖动标签：指针很可能已经移出标签栏，所以必须在下面的
        // 「栏内命中」判断之前处理，否则拖出成新窗口的分支永远走不到。
        if ev.moved && ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
            if let Some((from, _)) = self.tab_press {
                self.tab_dragging = true;
                if let Some(to) = self.tab_at_point(ev.x, ev.y) {
                    if to != from {
                        self.move_tab(from, to);
                        self.tab_press = Some((to, ev.x));
                    }
                } else {
                    let bar = self.tab_bar_rect();
                    // 横向标签栏拖到下方、竖向标签栏拖到右侧，视为拖出。
                    if ev.y >= bar.bottom().saturating_add(2)
                        || ev.x >= bar.right().saturating_add(2)
                    {
                        self.tab_press = None;
                        self.tab_dragging = false;
                        self.tear_off_tab(from);
                    }
                }
                return None;
            }
        }
        // 松开左键（任何位置）都要清理标签拖动状态，避免状态残留。
        if ev.buttons == 0 && (self.tab_press.is_some() || self.tab_dragging) {
            self.tab_press = None;
            self.tab_dragging = false;
        }

        // 标签栏滑块：拖动或点箭头横向滚动（只在顶部模式、标签溢出时出现）。
        let slider = self.tab_bar_layout(self.cols).slider;
        if let Some(slider) = slider {
            let inside = ev.x >= slider.x
                && ev.x < slider.right()
                && ev.y >= slider.y
                && ev.y < slider.bottom();
            if inside && ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                self.tab_slider_drag = true;
                if ev.x <= slider.x {
                    self.tab_scroll = self.tab_scroll.saturating_sub(6);
                } else if ev.x + 1 >= slider.right() {
                    self.tab_scroll = self.tab_scroll.saturating_add(6);
                } else {
                    self.tab_slider_scroll_to(ev.x);
                }
                self.clamp_tab_scroll();
                return None;
            }
            if self.tab_slider_drag {
                if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                    self.tab_slider_scroll_to(ev.x);
                } else {
                    self.tab_slider_drag = false;
                }
                self.clamp_tab_scroll();
                return None;
            }
        } else {
            self.tab_slider_drag = false;
        }

        // 标签栏：滚轮切换、中键关闭、点「+」新建、左键切标签。横排/竖排共用同一套命中逻辑。
        let bar = self.tab_bar_rect();
        if ev.x >= bar.x && ev.x < bar.right() && ev.y >= bar.y && ev.y < bar.bottom() {
            if ev.hwheel != 0 {
                // 触控板横向滚动：直接平移标签栏。
                self.tab_scroll = if ev.hwheel > 0 {
                    self.tab_scroll.saturating_sub(6)
                } else {
                    self.tab_scroll.saturating_add(6)
                };
                self.clamp_tab_scroll();
                return None;
            }
            if ev.wheel != 0 {
                if ev.shift {
                    // Shift+滚轮：横向滚动标签栏，而不是切换标签。
                    self.tab_scroll = if ev.wheel > 0 {
                        self.tab_scroll.saturating_sub(6)
                    } else {
                        self.tab_scroll.saturating_add(6)
                    };
                    self.clamp_tab_scroll();
                } else if ev.wheel > 0 {
                    self.prev_tab();
                } else {
                    self.next_tab();
                }
                return None;
            }
            if ev.buttons & FROM_LEFT_2ND_BUTTON_PRESSED != 0 && !ev.moved {
                if let Some(index) = self.tab_at_point(ev.x, ev.y) {
                    self.close_tab_at(index);
                }
                return None;
            }
            // 右键标签：打开标签菜单（与 Windows Terminal 一致）。
            if ev.buttons & RIGHTMOST_BUTTON_PRESSED != 0 && !ev.moved {
                if let Some(index) = self.tab_at_point(ev.x, ev.y) {
                    self.overlay = Some(Overlay::TabMenu { index, selected: 0 });
                }
                return None;
            }
            if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 && !ev.moved {
                let dropdown_hit = self
                    .tab_bar_layout(self.cols)
                    .dropdown
                    .map(|rect| {
                        ev.x >= rect.x
                            && ev.x < rect.right()
                            && ev.y >= rect.y
                            && ev.y < rect.bottom()
                    })
                    .unwrap_or(false);
                if dropdown_hit {
                    // 「▾」：选择 profile 后新建标签。
                    self.overlay = Some(Overlay::ProfilePicker { selected: 0 });
                } else if self
                    .tab_bar_layout(self.cols)
                    .menu
                    .map(|rect| {
                        ev.x >= rect.x
                            && ev.x < rect.right()
                            && ev.y >= rect.y
                            && ev.y < rect.bottom()
                    })
                    .unwrap_or(false)
                {
                    // 「⋯」：图形菜单（设置 / 关于 / 默认终端等入口）。
                    self.overlay = Some(Overlay::MainMenu { selected: 0 });
                } else if self
                    .tab_plus_rect()
                    .map(|rect| {
                        ev.x >= rect.x
                            && ev.x < rect.right()
                            && ev.y >= rect.y
                            && ev.y < rect.bottom()
                    })
                    .unwrap_or(false)
                {
                    // 点「+」直接新建；右侧的「▾」或 Alt+点「+」弹出 profile 选择。
                    if ev.alt && !self.config.profiles.is_empty() {
                        self.overlay = Some(Overlay::ProfilePicker { selected: 0 });
                    } else {
                        self.new_tab();
                    }
                } else if let Some(index) = self.tab_close_at_point(ev.x, ev.y) {
                    // 标签末尾的「×」：关闭该标签（是否确认由 confirm_close 决定）。
                    self.close_tab_at(index);
                } else if let Some(index) = self.tab_at_point(ev.x, ev.y) {
                    self.activate_tab(index);
                    self.tab_press = Some((index, ev.x));
                    self.tab_dragging = false;
                }
                return None;
            }
            if ev.buttons == 0 {
                self.tab_press = None;
                self.tab_dragging = false;
            }
            return None;
        }

        // 状态栏左侧 profile 徽标：点击打开图形菜单（设置 / 关于等 GUI 入口）。
        if ev.y == self.rows.saturating_sub(1)
            && ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0
            && !ev.moved
            && ev.x < self.status_chip_width()
        {
            self.overlay = Some(Overlay::MainMenu { selected: 0 });
            return None;
        }

        let content = self.content_rect();
        let tree = self.tabs.get(self.active).map(|t| t.tree.clone())?;
        let zoomed = self.tabs.get(self.active).map(|t| t.zoom).unwrap_or(false);
        let (panes, _) = self.pane_layout()?;

        // Ctrl+左键点击 OSC 8 链接：交给系统默认程序打开。
        if ev.ctrl && !ev.moved && ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
            if let Some((id, rect)) = pane_at(&panes, ev.x, ev.y) {
                if let Some(url) = self.link_at_mouse(id, rect, ev.x, ev.y) {
                    let ok = crate::platform::win32::shell_open(&url);
                    self.set_status(if ok {
                        format!("已打开链接：{url}")
                    } else {
                        format!("无法打开链接：{url}")
                    });
                    return None;
                }
            }
        }

        // 选区拖动中：按鼠标位置更新 head，松开后保留选区供复制。
        if let Some(mut selection) = self.selection {
            if selection.dragging {
                if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                    if let Some((_, rect)) = panes
                        .iter()
                        .find(|(id, _)| *id == selection.pane)
                        .copied()
                    {
                        // 拖出视口上下边界时自动滚动，选区头贴着边界行延伸。
                        let (history, start, visible) = self
                            .panes
                            .get(&selection.pane)
                            .map(|pane| {
                                (
                                    pane.screen.history_len(),
                                    pane_start_row(pane, rect),
                                    rect.h.min(pane.screen.rows.max(1)),
                                )
                            })
                            .unwrap_or((0, 0, rect.h));
                        if ev.y < rect.y {
                            self.scroll_pane(selection.pane, -1);
                        } else if ev.y >= rect.bottom() {
                            self.scroll_pane(selection.pane, 1);
                        }
                        // 拖动选择时立即跟手，不等平滑滚动动画。
                        if let Some(pane) = self.panes.get_mut(&selection.pane) {
                            pane.scroll_visible = pane.scroll_offset;
                        }
                        let x = ev.x.clamp(rect.x, rect.right().saturating_sub(1)) - rect.x;
                        let row_in_view = if ev.y < rect.y {
                            0
                        } else if ev.y >= rect.bottom() {
                            visible.saturating_sub(1)
                        } else {
                            ev.y - rect.y
                        };
                        // 重新取一次起点：滚动后可视区起点会变。
                        let start = self
                            .panes
                            .get(&selection.pane)
                            .map(|pane| pane_start_row(pane, rect))
                            .unwrap_or(start);
                        let absolute = (start + row_in_view).min(history + visible.saturating_sub(1));
                        selection.head = (x, absolute);
                        self.selection = Some(selection);
                    }
                    return None;
                }
                selection.dragging = false;
                self.selection = Some(selection);
                // 「选中即复制」：松开鼠标就把选区写入剪贴板。
                if self.config.behavior.copy_on_select {
                    self.copy_selection();
                }
                return None;
            }
        }

        // 滚轮：应用开了鼠标追踪就转发（Shift 强制滚回看），否则滚动回看缓冲。
        if ev.wheel != 0 {
            if let Some((id, rect)) = pane_at(&panes, ev.x, ev.y) {
                let tracking = self
                    .panes
                    .get(&id)
                    .map(|p| p.screen.mouse_mode != 0)
                    .unwrap_or(false);
                if tracking && !ev.shift && !self.read_only {
                    return self.mouse_report(id, rect, ev);
                }
                let lines = self.wheel_lines(ev.wheel);
                if lines != 0 {
                    self.scroll_pane(id, lines);
                }
            }
            return None;
        }
        if ev.hwheel != 0 {
            return None;
        }

        // 左键按下滚动条：开始拖动（必须先于选区命中判断）。
        if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 && !ev.moved && !ev.shift {
            if let Some((id, rect)) = panes
                .iter()
                .find(|(id, rect)| self.scrollbar_hit(*id, *rect, ev.x, ev.y))
                .copied()
            {
                self.scrollbar_drag = Some((id, rect));
                self.tabs[self.active].focus = id;
                self.drag_scrollbar(id, rect, ev.y);
                return None;
            }
        }

        // 左键按下：命中分隔线就开始拖拽（放大模式下没有分隔线）。
        if !zoomed && ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 && !ev.moved {
            if let Some((path, axis, rect)) = tree.find_separator(content, ev.x, ev.y) {
                self.drag = Some(DragTarget { path, axis, rect });
                return None;
            }
        }

        if let Some((id, rect)) = pane_at(&panes, ev.x, ev.y) {
            let tracking = self
                .panes
                .get(&id)
                .map(|p| p.screen.mouse_mode != 0)
                .unwrap_or(false);
            // Alt+左键是块选择，不转发给应用，否则无法在全屏程序里选文本。
            let block_select = ev.alt && ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0;
            if tracking && !block_select && !self.read_only {
                if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                    self.tabs[self.active].focus = id;
                }
                return self.mouse_report(id, rect, ev);
            }

            // 右键：有选区时复制并清除选区，没有选区时粘贴（Windows Terminal 习惯）。
            if ev.buttons & RIGHTMOST_BUTTON_PRESSED != 0 && !ev.moved {
                self.tabs[self.active].focus = id;
                if self.selection.is_some() {
                    self.copy_selection();
                } else if !self.read_only {
                    self.paste_clipboard();
                }
                return None;
            }

            if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 && !ev.moved {
                // 绝对行号必须和绘制/拖动用同一套换算（含回看偏移），
                // 否则回看状态下点击的锚点会偏 scroll_offset 行。
                let absolute = self
                    .panes
                    .get(&id)
                    .map(|pane| pane_start_row(pane, rect) + ev.y.saturating_sub(rect.y))
                    .unwrap_or_else(|| ev.y.saturating_sub(rect.y));
                let position = (ev.x - rect.x, absolute);
                let streak = self.click_streak_at(ev);
                if ev.shift && self.selection.map(|s| s.pane == id).unwrap_or(false) {
                    // Shift+点击：扩展已有选区
                    if let Some(selection) = self.selection.as_mut() {
                        selection.head = position;
                        selection.dragging = true;
                    }
                } else if streak >= 3 {
                    // 三击选整行（含折行）
                    self.selection = self.line_selection(id, position);
                    if self.config.behavior.copy_on_select {
                        self.copy_selection();
                    }
                } else if ev.double_click || streak == 2 {
                    // 双击选词
                    self.selection = self.word_selection(id, position);
                    if self.config.behavior.copy_on_select {
                        self.copy_selection();
                    }
                } else {
                    // Alt+左键：矩形（块）选择，即使子进程开了鼠标上报也优先。
                    self.selection = Some(Selection {
                        pane: id,
                        anchor: position,
                        head: position,
                        dragging: true,
                        block: ev.alt || self.block_select_mode,
                    });
                }
                self.tabs[self.active].focus = id;
                return None;
            }

            if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                self.tabs[self.active].focus = id;
            }
        }
        None
    }

    /// 鼠标是否停在覆盖层的可点击区域（GUI 用来切换手形光标）。
    pub fn pointer_over_clickable(&self) -> bool {
        if self.overlay.is_none() {
            return false;
        }
        let Some((x, y)) = self.hover else {
            return false;
        };
        self.overlay_hits.iter().any(|(rect, _)| {
            x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
        })
    }

    /// 覆盖层的鼠标操作：点列表项 / 按钮，点面板外关闭。
    fn overlay_mouse(&mut self, ev: &MouseEvent) {
        // 文本输入类覆盖层仍然只用键盘，但吞掉鼠标避免穿透到终端。
        if matches!(
            self.overlay,
            Some(Overlay::Rename { .. })
                | Some(Overlay::WindowName { .. })
                | Some(Overlay::BackgroundPath { .. })
                | Some(Overlay::ImagePath { .. })
                | Some(Overlay::Search(_))
        ) {
            return;
        }
        // 滚轮：列表类覆盖层上下移动选中项（复用键盘逻辑）。
        if ev.wheel != 0 {
            let vk = if ev.wheel > 0 {
                crate::input::VK_UP
            } else {
                crate::input::VK_DOWN
            };
            let times = ((ev.wheel.unsigned_abs() / 120).max(1)).min(3) as usize;
            for _ in 0..times {
                self.on_overlay_key(&KeyEvent::simple(vk, None, false, false, false));
            }
            return;
        }
        let hit = self
            .overlay_hits
            .iter()
            .rev()
            .find(|(rect, _)| {
                ev.x >= rect.x && ev.x < rect.right() && ev.y >= rect.y && ev.y < rect.bottom()
            })
            .map(|(_, click)| click.clone());
        if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED == 0 || ev.moved {
            // 悬停：列表项跟随鼠标高亮（点击前就有反馈）。
            if let Some(OverlayClick::Select(index)) | Some(OverlayClick::Palette { index, .. }) =
                &hit
            {
                self.set_overlay_selected(*index);
            }
            return;
        }
        let Some(hit) = hit else {
            // 点面板外：菜单 / 确认类直接关闭（与 Esc 同义）。
            if Self::overlay_closes_on_outside(&self.overlay) {
                self.close_overlay_key();
            }
            return;
        };
        match hit {
            OverlayClick::Palette {
                action, profile, tab, ..
            } => {
                self.overlay = None;
                match (profile, tab) {
                    (Some(profile), _) => self.new_tab_with_profile(&profile),
                    (None, Some(index)) => self.activate_tab(index),
                    (None, None) => self.execute(action),
                }
            }
            OverlayClick::Select(index) => {
                self.set_overlay_selected(index);
                self.on_overlay_key(&KeyEvent::simple(
                    crate::input::VK_RETURN,
                    None,
                    false,
                    false,
                    false,
                ));
            }
            OverlayClick::Homepage | OverlayClick::ConfirmYes => {
                self.on_overlay_key(&KeyEvent::simple(
                    crate::input::VK_RETURN,
                    None,
                    false,
                    false,
                    false,
                ));
            }
            OverlayClick::ConfirmNo | OverlayClick::Close => self.close_overlay_key(),
            OverlayClick::IntegrationApply => {
                self.on_default_terminal_key(&KeyEvent::simple(
                    crate::input::VK_RETURN,
                    None,
                    false,
                    false,
                    false,
                ));
            }
            OverlayClick::IntegrationRemove => {
                self.on_default_terminal_key(&KeyEvent::simple(
                    0x52,
                    Some('r'),
                    false,
                    false,
                    false,
                ));
            }
        }
    }

    /// 面板外的点击是否关闭当前覆盖层（文本输入/搜索/设置保持打开）。
    fn overlay_closes_on_outside(overlay: &Option<Overlay>) -> bool {
        matches!(
            overlay,
            Some(Overlay::Palette(_))
                | Some(Overlay::MainMenu { .. })
                | Some(Overlay::ProfilePicker { .. })
                | Some(Overlay::TabMenu { .. })
                | Some(Overlay::TabSwitcher { .. })
                | Some(Overlay::CommandHistory { .. })
                | Some(Overlay::Confirm { .. })
                | Some(Overlay::ClipboardAsk { .. })
                | Some(Overlay::About { .. })
                | Some(Overlay::DefaultTerminal { .. })
        )
    }

    fn set_overlay_selected(&mut self, index: usize) {
        match &mut self.overlay {
            Some(Overlay::Palette(state)) => state.selected = index,
            Some(Overlay::MainMenu { selected })
            | Some(Overlay::ProfilePicker { selected })
            | Some(Overlay::TabSwitcher { selected }) => *selected = index,
            Some(Overlay::TabMenu { selected, .. })
            | Some(Overlay::CommandHistory { selected, .. }) => *selected = index,
            _ => {}
        }
    }

    /// 与 Esc 等价地关闭覆盖层。
    fn close_overlay_key(&mut self) {
        self.on_overlay_key(&KeyEvent::simple(
            crate::input::VK_ESCAPE,
            None,
            false,
            false,
            false,
        ));
    }

    /// 连击计数：同一格（±1）500ms 内连续按下依次是 1/2/3。
    fn click_streak_at(&mut self, ev: &MouseEvent) -> u8 {
        const WINDOW: std::time::Duration = std::time::Duration::from_millis(500);
        let same = self
            .last_click
            .map(|(at, (x, y))| {
                at.elapsed() < WINDOW
                    && x.abs_diff(ev.x) <= 1
                    && y.abs_diff(ev.y) <= 1
            })
            .unwrap_or(false);
        self.click_streak = if same {
            (self.click_streak + 1).min(3)
        } else {
            1
        };
        self.last_click = Some((Instant::now(), (ev.x, ev.y)));
        self.click_streak
    }

    /// 三击：选中当前行（折行时把上下相连的满行一起选中）。
    fn line_selection(&self, pane_id: u32, position: (usize, usize)) -> Option<Selection> {
        let pane = self.panes.get(&pane_id)?;
        let cols = pane.screen.cols.max(1);
        let max_row = pane.screen.rows.saturating_sub(1) + pane.screen.history_len();
        let row_full = |row: usize| {
            let cells = absolute_row_cells(pane, row);
            cells.len() >= cols
                && cells.last().map(|cell| cell.ch != ' ').unwrap_or(false)
        };
        let mut first = position.1;
        while first > 0 && row_full(first - 1) {
            first -= 1;
        }
        let mut last = position.1;
        while last < max_row && row_full(last) {
            last += 1;
        }
        let last_cells = absolute_row_cells(pane, last);
        let end_col = last_cells.len().saturating_sub(1);
        Some(Selection {
            pane: pane_id,
            anchor: (0, first),
            head: (end_col, last),
            dragging: false,
            block: false,
        })
    }

    /// 双击时按「词」扩展选区（字母数字与常见路径字符）。
    fn word_selection(
        &self,
        pane_id: u32,
        position: (usize, usize),
    ) -> Option<Selection> {
        let pane = self.panes.get(&pane_id)?;
        let cells = absolute_row_cells(pane, position.1);
        if cells.is_empty() {
            return None;
        }
        let column = position.0.min(cells.len() - 1);
        if !self.word_char(cells[column].ch) {
            return None;
        }
        let mut start = column;
        while start > 0 && self.word_char(cells[start - 1].ch) {
            start -= 1;
        }
        let mut end = column;
        while end + 1 < cells.len() && self.word_char(cells[end + 1].ch) {
            end += 1;
        }
        Some(Selection {
            pane: pane_id,
            anchor: (start, position.1),
            head: (end, position.1),
            dragging: false,
            block: false,
        })
    }

    /// Ctrl+Shift+C：把选区写入剪贴板。
    fn copy_selection(&mut self) {
        let Some(selection) = self.selection else {
            self.set_status("没有选中文本：按住左键拖动选择".to_string());
            return;
        };
        let Some(text) = self.selection_text(selection) else {
            self.set_status("选区为空".to_string());
            self.selection = None;
            return;
        };
        let html = self.selection_html(selection);
        match crate::platform::clipboard::set_text_and_html(&text, html.as_deref()) {
            Ok(()) => self.set_status(format!(
                "已复制 {} 个字符{}",
                text.chars().count(),
                if html.is_some() { "（含颜色）" } else { "" }
            )),
            Err(e) => self.set_status(format!("复制失败：{e}")),
        }
        self.selection = None;
    }

    /// Ctrl+Shift+A：选中整个缓冲区（回看 + 当前屏幕）。
    fn select_all(&mut self) {
        let Some(pane) = self.focused_pane() else {
            return;
        };
        let id = self.focused_pane_id();
        let cols = pane.screen.cols;
        let rows = pane.screen.rows;
        let history = pane.screen.history_len();
        if cols == 0 || rows == 0 {
            return;
        }
        self.selection = Some(Selection {
            pane: id,
            anchor: (0, 0),
            head: (cols - 1, history + rows - 1),
            dragging: false,
            block: false,
        });
        self.set_status("已选中整个缓冲区".to_string());
    }

    /// 把聚焦窗格的历史 + 屏幕导出为 UTF-8 文本（写到「文档」目录）。
    fn export_buffer(&mut self) {
        let Some(pane) = self.focused_pane() else {
            return;
        };
        let mut text = String::new();
        let total = pane.screen.history_len() + pane.screen.rows;
        for row in 0..total {
            let cells = absolute_row_cells(pane, row);
            let mut line = String::new();
            for cell in cells {
                if cell.ch != '\0' {
                    line.push(cell.ch);
                }
                if cell.combining != 0 {
                    if let Some(marks) = crate::emulation::screen::combining_text(cell.combining) {
                        line.push_str(&marks);
                    }
                }
            }
            text.push_str(line.trim_end());
            text.push_str("\r\n");
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let dir = std::env::var_os("USERPROFILE")
            .map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join("Documents");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("scterm-buffer-{stamp}.txt"));
        match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => self.set_status(format!("缓冲区已导出：{}", path.display())),
            Err(e) => self.set_status(format!("导出失败：{e}")),
        }
    }

    /// 选区的 HTML 片段：逐行生成带 `color` 的 `<span>`，粘贴到富文本里保留配色。
    fn selection_html(&self, selection: Selection) -> Option<String> {
        let pane = self.panes.get(&selection.pane)?;
        let scheme = &pane.scheme;
        let (start, end) = if selection.block {
            let (left, top, right, bottom) = selection.block_bounds();
            ((left, top), (right, bottom))
        } else {
            selection.ordered()
        };
        let mut out = String::from("<pre style=\"font-family:Consolas,monospace;white-space:pre;\">");
        let mut rows = 0usize;
        for row in start.1..=end.1 {
            let cells = absolute_row_cells(pane, row);
            if cells.is_empty() {
                continue;
            }
            let from = if row == start.1 { start.0.min(cells.len()) } else { 0 };
            let to = if row == end.1 {
                (end.0 + 1).min(cells.len())
            } else {
                cells.len()
            };
            let mut line = String::new();
            let mut current: Option<String> = None;
            for cell in cells[from.min(to)..to].iter() {
                let mut text = String::new();
                if cell.ch != '\0' {
                    text.push(cell.ch);
                }
                if cell.combining != 0 {
                    if let Some(marks) = crate::emulation::screen::combining_text(cell.combining) {
                        text.push_str(&marks);
                    }
                }
                if text.is_empty() {
                    continue;
                }
                let style = html_style(cell, scheme);
                if current.as_deref() != Some(style.as_str()) {
                    if current.is_some() {
                        line.push_str("</span>");
                    }
                    line.push_str(&format!("<span style=\"{style}\">"));
                    current = Some(style);
                }
                line.push_str(&escape_html(&text));
            }
            if current.is_some() {
                line.push_str("</span>");
            }
            out.push_str(line.trim_end());
            if row != end.1 {
                out.push('\n');
            }
            rows += 1;
        }
        out.push_str("</pre>");
        if rows == 0 {
            None
        } else {
            Some(out)
        }
    }

    // ---------- 标记模式 ----------

    /// Ctrl+Shift+M：进入/退出键盘标记模式。
    fn toggle_mark_mode(&mut self) {
        if self.mark_mode {
            self.exit_mark_mode();
            self.set_status("已退出标记模式".to_string());
            return;
        }
        let Some(pane) = self.focused_pane() else {
            return;
        };
        let id = self.focused_pane_id();
        let history = pane.screen.history_len();
        let head = (pane.screen.cursor_x, history + pane.screen.cursor_y);
        self.selection = Some(Selection {
            pane: id,
            anchor: head,
            head,
            dragging: false,
            block: false,
        });
        self.mark_mode = true;
        if let Some(pane) = self.focused_pane_mut() {
            pane.scroll_offset = 0;
        }
        self.set_status("标记模式".to_string());
    }

    fn exit_mark_mode(&mut self) {
        self.mark_mode = false;
        self.selection = None;
    }

    /// 标记模式下的按键；返回 `Some(空)` 表示已消费，`None` 表示交给后续处理。
    fn mark_mode_key(&mut self, ev: &KeyEvent) -> Option<Vec<u8>> {
        let ctrl_shift = ev.ctrl && ev.shift;
        match ev.vk {
            crate::input::VK_ESCAPE => {
                self.exit_mark_mode();
                return Some(Vec::new());
            }
            crate::input::VK_RETURN => {
                let empty = self
                    .selection
                    .map(|s| s.anchor == s.head)
                    .unwrap_or(true);
                if empty {
                    self.exit_mark_mode();
                    self.set_status("没有选中文本".to_string());
                } else {
                    self.copy_selection();
                    self.mark_mode = false;
                }
                return Some(Vec::new());
            }
            _ if ctrl_shift && ev.vk == 0x43 => {
                // Ctrl+Shift+C：复制并退出。
                if self.selection.map(|s| s.anchor == s.head).unwrap_or(true) {
                    self.exit_mark_mode();
                    self.set_status("没有选中文本".to_string());
                } else {
                    self.copy_selection();
                    self.mark_mode = false;
                }
                return Some(Vec::new());
            }
            _ if ctrl_shift && ev.vk == 0x4D => {
                self.exit_mark_mode();
                return Some(Vec::new());
            }
            _ => {}
        }

        let pane_rows = self
            .focused_pane()
            .map(|pane| pane.screen.rows.max(1))
            .unwrap_or(1);
        let width = self
            .focused_pane()
            .map(|pane| pane.screen.cols.max(1))
            .unwrap_or(1);
        let handled = match ev.vk {
            crate::input::VK_LEFT if ev.ctrl => {
                self.mark_word_step(-1);
                true
            }
            crate::input::VK_RIGHT if ev.ctrl => {
                self.mark_word_step(1);
                true
            }
            crate::input::VK_LEFT => {
                self.mark_move(-1, 0);
                true
            }
            crate::input::VK_RIGHT => {
                self.mark_move(1, 0);
                true
            }
            crate::input::VK_UP => {
                self.mark_move(0, -1);
                true
            }
            crate::input::VK_DOWN => {
                self.mark_move(0, 1);
                true
            }
            crate::input::VK_HOME if ev.ctrl => {
                self.mark_set_head((0, 0));
                true
            }
            crate::input::VK_END if ev.ctrl => {
                self.mark_set_head((width - 1, self.mark_last_row()));
                true
            }
            crate::input::VK_HOME => {
                let row = self.mark_head().1;
                self.mark_set_head((0, row));
                true
            }
            crate::input::VK_END => {
                let row = self.mark_head().1;
                self.mark_set_head((width - 1, row));
                true
            }
            crate::input::VK_PRIOR => {
                self.mark_move(0, -(pane_rows as isize));
                true
            }
            crate::input::VK_NEXT => {
                self.mark_move(0, pane_rows as isize);
                true
            }
            _ => false,
        };
        if handled {
            return Some(Vec::new());
        }
        // 其他按键：退出标记模式，交给正常动作/输入处理。
        self.mark_mode = false;
        None
    }

    fn mark_head(&self) -> (usize, usize) {
        self.selection.map(|s| s.head).unwrap_or((0, 0))
    }

    fn mark_last_row(&self) -> usize {
        self.focused_pane()
            .map(|pane| {
                (pane.screen.history_len() + pane.screen.rows).saturating_sub(1)
            })
            .unwrap_or(0)
    }

    fn mark_set_head(&mut self, head: (usize, usize)) {
        if let Some(selection) = self.selection.as_mut() {
            selection.head = head;
        }
        self.mark_ensure_visible(head.1);
    }

    fn mark_move(&mut self, dx: isize, dy: isize) {
        let Some(selection) = self.selection else {
            return;
        };
        let Some(pane) = self.panes.get(&selection.pane) else {
            return;
        };
        let width = pane.screen.cols.max(1);
        let last_row = (pane.screen.history_len() + pane.screen.rows).saturating_sub(1);
        let x = (selection.head.0 as isize + dx).clamp(0, (width - 1) as isize) as usize;
        let y = (selection.head.1 as isize + dy).clamp(0, last_row as isize) as usize;
        self.mark_set_head((x, y));
    }

    fn mark_word_step(&mut self, direction: isize) {
        let Some(selection) = self.selection else {
            return;
        };
        let Some(pane) = self.panes.get(&selection.pane) else {
            return;
        };
        let cells = absolute_row_cells(pane, selection.head.1);
        if cells.is_empty() {
            return;
        }
        let last = cells.len() - 1;
        let mut column = selection.head.0.min(last);
        if direction > 0 {
            if column < last {
                column += 1;
            }
            while column < last
                && self.word_char(cells[column].ch)
                && self.word_char(cells[column + 1].ch)
            {
                column += 1;
            }
        } else {
            if column > 0 {
                column -= 1;
            }
            while column > 0
                && self.word_char(cells[column].ch)
                && self.word_char(cells[column - 1].ch)
            {
                column -= 1;
            }
        }
        self.mark_set_head((column, selection.head.1));
    }

    /// 让选区头所在行保持在视口内（必要时滚动回看缓冲）。
    fn mark_ensure_visible(&mut self, row: usize) {
        let Some(selection) = self.selection else {
            return;
        };
        let Some(pane) = self.panes.get_mut(&selection.pane) else {
            return;
        };
        let history = pane.screen.history_len();
        let visible = pane.screen.rows.max(1);
        let top = history.saturating_sub(pane.scroll_offset);
        let bottom = top + visible - 1;
        if row < top {
            pane.scroll_offset = history.saturating_sub(row).min(history);
        } else if row > bottom {
            let needed = (history + visible - 1).saturating_sub(row);
            pane.scroll_offset = needed.min(history);
        }
    }

    /// 把选区对应的屏幕内容拼成文本（行尾空白去掉，行间用 CRLF；块选区保留列内空格）。
    fn selection_text(&self, selection: Selection) -> Option<String> {
        let pane = self.panes.get(&selection.pane)?;
        if selection.block {
            return self.block_selection_text(pane, selection);
        }
        let (start, end) = selection.ordered();
        let mut text = String::new();
        let mut copied_rows = 0usize;
        for row in start.1..=end.1 {
            let cells = absolute_row_cells(pane, row);
            if cells.is_empty() {
                continue;
            }
            let from = if row == start.1 { start.0.min(cells.len()) } else { 0 };
            let to = if row == end.1 {
                (end.0 + 1).min(cells.len())
            } else {
                cells.len()
            };
            let mut line = String::new();
            for cell in cells[from.min(to)..to].iter() {
                line.push(cell.ch);
                // 组合符跟着基字符一起复制，粘贴出去仍是原来的字。
                if cell.combining != 0 {
                    if let Some(marks) =
                        crate::emulation::screen::combining_text(cell.combining)
                    {
                        line.push_str(&marks);
                    }
                }
            }
            text.push_str(line.trim_end());
            if row != end.1 {
                text.push_str("\r\n");
            }
            copied_rows += 1;
        }
        if copied_rows == 0 {
            None
        } else {
            Some(text)
        }
    }

    /// 矩形选择：每行取相同列区间，保留区间内的空格。
    fn block_selection_text(&self, pane: &PaneState, selection: Selection) -> Option<String> {
        let (left, top, right, bottom) = selection.block_bounds();
        let mut text = String::new();
        let mut copied_rows = 0usize;
        for row in top..=bottom {
            let cells = absolute_row_cells(pane, row);
            let mut line = String::new();
            for column in left..=right {
                let Some(cell) = cells.get(column) else {
                    break;
                };
                line.push(cell.ch);
                if cell.combining != 0 {
                    if let Some(marks) = crate::emulation::screen::combining_text(cell.combining)
                    {
                        line.push_str(&marks);
                    }
                }
            }
            text.push_str(&line);
            if row != bottom {
                text.push_str("\r\n");
            }
            copied_rows += 1;
        }
        if copied_rows == 0 {
            None
        } else {
            Some(text)
        }
    }

    fn update_drag(&mut self, drag: &DragTarget, ev: &MouseEvent) {
        let ratio = match drag.axis {
            Axis::Horizontal => {
                let usable = drag.rect.w.saturating_sub(1);
                if usable == 0 {
                    return;
                }
                (ev.x.saturating_sub(drag.rect.x) * 100 / usable) as u16
            }
            Axis::Vertical => {
                let usable = drag.rect.h.saturating_sub(1);
                if usable == 0 {
                    return;
                }
                (ev.y.saturating_sub(drag.rect.y) * 100 / usable) as u16
            }
        };
        let changed = self
            .tabs
            .get_mut(self.active)
            .map(|tab| tab.tree.set_ratio(&drag.path, ratio))
            .unwrap_or(false);
        if changed {
            self.sync_layout();
        }
    }

    /// 底部状态栏右侧的文字（临时提示、回看偏移、当前目录），用「·」分隔。
    fn status_text(&self, cols: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.active_tab().map(|tab| tab.broadcast).unwrap_or(false) {
            parts.push("广播".to_string());
        }
        if let Some((text, _)) = &self.status {
            if !text.is_empty() {
                parts.push(text.clone());
            }
        }
        let scroll = self.focused_pane().map(|p| p.scroll_offset).unwrap_or(0);
        if scroll > 0 {
            parts.push(format!("↑ 回看 {scroll} 行"));
        }
        let mut right = parts.join(" · ");
        // 当前目录（OSC 7）放在右侧信息的最左边：空间不够时优先截断它。
        if let Some(dir) = self.focused_pane().and_then(|p| p.screen.cwd.clone()) {
            let room = cols.saturating_sub(cells_width(&right) + 14);
            if room >= 8 {
                let short = truncate_left(&dir, room);
                right = if right.is_empty() {
                    short
                } else {
                    format!("{short} · {right}")
                };
            }
        }
        right
    }

    /// 窗口后端告知是否启用了像素级 UI（Direct2D）。
    pub fn set_pixel_ui(&mut self, enabled: bool) {
        if self.pixel_ui != enabled {
            self.pixel_ui = enabled;
            self.needs_full = true;
        }
    }

    /// 状态栏左侧 profile 徽标的列宽（点击命中用）。
    fn status_chip_width(&self) -> usize {
        let profile = self
            .current_profile()
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| "scterm".to_string());
        cells_width(&format!(" {} ", truncate_right(&profile, 16))).min(self.cols)
    }

    /// 每个标签在标签栏里的 (起始列, 宽度)，宽度已包含末尾的关闭按钮区域。
    fn tab_segments(&self) -> Vec<(usize, usize)> {
        let mut segments = Vec::with_capacity(self.tabs.len());
        let mut start = 0usize;
        let mode = self.config.gui.tab_width_mode;
        let max_width = self.config.gui.tab_max_width.clamp(6, 60);
        let labels: Vec<String> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| tab_label(index, tab, &self.tab_display_name(index)))
            .collect();
        // equal 模式所有标签等宽（取最宽者，仍受上限约束）；title 模式固定窄宽。
        let equal_width = labels
            .iter()
            .map(|label| cells_width(label).min(max_width))
            .max()
            .unwrap_or(0);
        for label in labels.iter() {
            let text_width = match mode {
                crate::config::TabWidthMode::Equal => equal_width,
                crate::config::TabWidthMode::Title => cells_width(label).min(18),
                crate::config::TabWidthMode::Compact => cells_width(label).min(max_width),
            };
            let width = text_width.max(4) + TAB_CLOSE_WIDTH;
            segments.push((start, width));
            start += width;
        }
        segments
    }

    /// 「+」按钮区域的起始列：固定在右侧，宽度不足时隐藏。
    fn tab_bar_plus_x(&self, cols: usize) -> Option<usize> {
        // 顶部标签栏右侧要给自绘标题栏的三个按钮留位置。
        let right = match self.config.gui.tab_position {
            crate::config::TabPosition::Top => cols.saturating_sub(CAPTION_WIDTH),
            crate::config::TabPosition::Left => cols,
        };
        (right >= TAB_PLUS_WIDTH + 9).then(|| right - TAB_PLUS_WIDTH)
    }

    /// 鼠标悬停单元格（GUI 在非客户区移动时也要更新标题栏按钮高亮）。
    pub fn set_hover_cell(&mut self, cell: Option<(usize, usize)>) {
        if self.hover != cell {
            self.hover = cell;
            self.needs_full = true;
        }
    }

    /// GUI 像素级标签栏数据；GDI/conhost 仍使用字符版，这里返回 `None` 的场景由字符版接管。
    fn tab_bar_layer(&self) -> Option<crate::render::frame::TabBarLayer> {
        use crate::render::frame::{TabBarItem, TabBarLayer};
        if self.focus_mode || self.config.gui.tab_position != crate::config::TabPosition::Top {
            return None;
        }
        let layout = self.tab_bar_layout(self.cols);
        let hovered = self.hover.and_then(|(x, y)| {
            if y < TAB_BAR_ROWS {
                self.tab_at_point(x, y)
            } else {
                None
            }
        });
        let segments = self.tab_segments();
        let items: Vec<TabBarItem> = segments
            .iter()
            .enumerate()
            .filter_map(|(index, (start, width))| {
                let x0 = *start as isize - layout.scroll as isize;
                let vis_start = x0.max(0) as usize;
                let vis_end = (x0 + *width as isize).clamp(0, layout.area.w as isize) as usize;
                if vis_end <= vis_start {
                    return None;
                }
                let title = tab_label(index, &self.tabs[index], &self.tab_display_name(index));
                let inner = width.saturating_sub(TAB_CLOSE_WIDTH);
                Some(TabBarItem {
                    start: vis_start,
                    width: vis_end - vis_start,
                    title: truncate_right(&title, inner),
                    active: index == self.active,
                    hovered: hovered == Some(index),
                    hover_mix: if hovered == Some(index) {
                        self.tab_hover_mix
                    } else {
                        0.0
                    },
                    color: self.tab_color_for(index),
                    close: index == self.active || hovered == Some(index),
                    dragging: self.tab_dragging
                        && self.tab_press.map(|(dragged, _)| dragged) == Some(index),
                })
            })
            .collect();
        let total: usize = segments.iter().map(|(_, width)| *width).sum();
        let max_scroll = total.saturating_sub(layout.area.w);
        let slider_thumb = match layout.slider {
            Some(rect) => {
                let track_w = rect.w.saturating_sub(2).max(1);
                let thumb_w = (track_w * layout.area.w / total.max(1)).clamp(1, track_w);
                let pos = if max_scroll == 0 {
                    0
                } else {
                    layout.scroll * (track_w - thumb_w) / max_scroll
                };
                (
                    pos as f32 / track_w as f32,
                    thumb_w as f32 / track_w as f32,
                )
            }
            None => (0.0, 0.0),
        };
        let captions = if self.cols >= CAPTION_WIDTH + 6 {
            let start = self.cols - CAPTION_WIDTH;
            vec![
                (0u8, start, CAPTION_BUTTON_W),
                (1, start + CAPTION_BUTTON_W, CAPTION_BUTTON_W),
                (2, start + CAPTION_BUTTON_W * 2, CAPTION_BUTTON_W),
            ]
        } else {
            Vec::new()
        };
        let caption_hover = self.hover.and_then(|(x, y)| {
            self.caption_hit(x, y).map(|button| match button {
                CaptionButton::Minimize => 0,
                CaptionButton::Maximize => 1,
                CaptionButton::Close => 2,
            })
        });
        let plus_hovered = match (self.hover, layout.plus) {
            (Some((x, y)), Some(rect)) => {
                y < TAB_BAR_ROWS && x >= rect.x && x < rect.right()
            }
            _ => false,
        };
        let menu_hovered = match (self.hover, layout.menu) {
            (Some((x, y)), Some(rect)) => {
                y < TAB_BAR_ROWS && x >= rect.x && x < rect.right()
            }
            _ => false,
        };
        Some(TabBarLayer {
            rows: TAB_BAR_ROWS,
            items,
            plus: layout.plus.map(|rect| (rect.x, rect.w)),
            menu: layout.menu.map(|rect| (rect.x, rect.w)),
            menu_hovered,
            dropdown: layout.dropdown.map(|rect| (rect.x, rect.w)),
            slider: layout.slider.map(|rect| (rect.x, rect.w)),
            slider_thumb,
            captions,
            caption_hover,
            plus_hovered,
        })
    }

    /// 顶部标签栏是否占据第 0 行（自绘标题栏区域）。
    pub fn tab_bar_on_top(&self) -> bool {
        !self.focus_mode && self.config.gui.tab_position == crate::config::TabPosition::Top
    }

    /// 自绘标题栏按钮命中（列, 行 → 按钮）。只在顶部标签栏、非专注模式生效。
    pub fn caption_hit(&self, x: usize, y: usize) -> Option<CaptionButton> {
        if y >= TAB_BAR_ROWS || !self.tab_bar_on_top() {
            return None;
        }
        let start = self.cols.saturating_sub(CAPTION_WIDTH);
        if x < start || x >= self.cols {
            return None;
        }
        Some(match (x - start) / CAPTION_BUTTON_W {
            0 => CaptionButton::Minimize,
            1 => CaptionButton::Maximize,
            _ => CaptionButton::Close,
        })
    }

    /// 标签栏空白区域（可拖动窗口 / 双击最大化）。
    pub fn tab_bar_blank(&self, x: usize, y: usize) -> bool {
        if y >= TAB_BAR_ROWS
            || self.focus_mode
            || self.config.gui.tab_position != crate::config::TabPosition::Top
        {
            return false;
        }
        if self.caption_hit(x, y).is_some() || self.tab_at_point(x, y).is_some() {
            return false;
        }
        let layout = self.tab_bar_layout(self.cols);
        for rect in [layout.plus, layout.menu, layout.dropdown, layout.slider]
            .into_iter()
            .flatten()
        {
            if x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom() {
                return false;
            }
        }
        true
    }

    /// 标签栏滚动动画进行中（GUI 定时器据此继续出帧）。
    pub fn tab_animating(&self) -> bool {
        self.tab_scroll_anim.is_some()
    }

    /// 启动标签栏滚动动画；起点/终点相同则直接结束。
    fn animate_tab_scroll(&mut self, target: usize) {
        if target == self.tab_scroll {
            self.tab_scroll_anim = None;
            return;
        }
        self.tab_scroll_anim = Some((self.tab_scroll as isize, target as isize, Instant::now()));
    }

    /// 覆盖层遮罩强度：配置值乘以 120ms 淡入进度。
    fn overlay_dim(&self) -> u8 {
        let target = self.config.render.overlay_dim;
        let ramp = self
            .overlay_since
            .map(|since| (since.elapsed().as_millis() as f32 / 120.0).min(1.0))
            .unwrap_or(1.0);
        (target as f32 * ramp).round() as u8
    }

    /// 覆盖层淡入还没结束（GUI 定时器据此持续出帧）。
    pub fn overlay_animating(&self) -> bool {
        self.overlay.is_some()
            && self
                .overlay_since
                .map(|since| since.elapsed().as_millis() < 120)
                .unwrap_or(true)
    }

    /// 标签悬停淡入还没结束（GUI 定时器据此持续出帧）。
    pub fn tab_hover_animating(&self) -> bool {
        self.tab_hover_target.is_some() && self.tab_hover_mix < 1.0
    }

    /// 把当前标签完整滚进可视区（切换标签时自动触发，带动画）。
    fn ensure_active_tab_visible(&mut self) {
        if self.tab_scroll_anim.is_some() || self.focus_mode {
            return;
        }
        let layout = self.tab_bar_layout(self.cols);
        let area = layout.area.w;
        if area == 0 {
            return;
        }
        if let Some((start, width)) = self.tab_segments().get(self.active).copied() {
            let end = start + width;
            let mut target = self.tab_scroll;
            if start < target {
                target = start;
            } else if end > target + area {
                target = end.saturating_sub(area);
            }
            self.animate_tab_scroll(target);
        }
    }

    /// 顶部标签栏布局：标签裁剪区、右侧「+」，以及溢出时才出现的滑块。
    fn tab_bar_layout(&self, cols: usize) -> TabBarLayout {
        if self.focus_mode {
            return TabBarLayout {
                area: Rect::new(0, 0, 0, 0),
                plus: None,
                dropdown: None,
                menu: None,
                slider: None,
                scroll: 0,
            };
        }
        let total: usize = self.tab_segments().iter().map(|(_, width)| *width).sum();
        let plus = self
            .tab_bar_plus_x(cols)
            .map(|x| Rect::new(x, 0, TAB_PLUS_WIDTH, TAB_BAR_ROWS));
        let dropdown = if self.config.profiles.is_empty() {
            None
        } else {
            plus.map(|rect| Rect::new(rect.x.saturating_sub(2), 0, 2, TAB_BAR_ROWS))
        };
        let anchor = dropdown
            .map(|rect| rect.x)
            .or_else(|| plus.map(|rect| rect.x.saturating_sub(1)))
            .unwrap_or(cols);
        // 「⋯」菜单按钮：空间足够时放在「+」/下拉箭头左侧。
        let menu = (anchor >= TAB_MENU_WIDTH + 10)
            .then(|| Rect::new(anchor - TAB_MENU_WIDTH - 1, 0, TAB_MENU_WIDTH, TAB_BAR_ROWS));
        let usable = menu.map(|rect| rect.x).unwrap_or(anchor);
        let slider_w = if total > usable && usable >= TAB_SLIDER_W + 8 {
            TAB_SLIDER_W
        } else {
            0
        };
        let area_w = usable.saturating_sub(slider_w + usize::from(slider_w > 0));
        let slider = (slider_w > 0).then(|| Rect::new(area_w + 1, 0, slider_w, TAB_BAR_ROWS));
        TabBarLayout {
            area: Rect::new(0, 0, area_w, TAB_BAR_ROWS),
            plus,
            dropdown,
            menu,
            slider,
            scroll: self.tab_scroll.min(total.saturating_sub(area_w)),
        }
    }

    /// 标签在当前布局下的可见矩形（滚动与裁剪后）。
    fn tab_rect(&self, index: usize, layout: &TabBarLayout) -> Option<Rect> {
        match self.config.gui.tab_position {
            crate::config::TabPosition::Top => {
                let (start, width) = *self.tab_segments().get(index)?;
                let x0 = start as isize - layout.scroll as isize;
                let vis_start = x0.max(0) as usize;
                let vis_end = (x0 + width as isize).clamp(0, layout.area.w as isize) as usize;
                (vis_end > vis_start).then(|| {
                    Rect::new(vis_start, 0, vis_end - vis_start, TAB_BAR_ROWS)
                })
            }
            crate::config::TabPosition::Left => {
                let area = self.tab_bar_rect();
                if index >= area.h.saturating_sub(1) {
                    return None;
                }
                Some(Rect::new(0, index, area.w, 1))
            }
        }
    }

    /// 每个标签的可点击矩形（顺序与 `tabs` 一致，不可见的标签被跳过）。
    fn tab_rects(&self) -> Vec<Rect> {
        let layout = self.tab_bar_layout(self.cols);
        (0..self.tabs.len())
            .filter_map(|index| self.tab_rect(index, &layout))
            .collect()
    }

    /// 坐标命中的标签。
    fn tab_at_point(&self, x: usize, y: usize) -> Option<usize> {
        let layout = self.tab_bar_layout(self.cols);
        (0..self.tabs.len()).find(|index| {
            self.tab_rect(*index, &layout)
                .map(|rect| x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom())
                .unwrap_or(false)
        })
    }

    /// 坐标命中的标签关闭按钮。
    fn tab_close_at_point(&self, x: usize, y: usize) -> Option<usize> {
        let layout = self.tab_bar_layout(self.cols);
        let area = self.tab_bar_rect();
        for index in 0..self.tabs.len() {
            let Some(rect) = self.tab_rect(index, &layout) else {
                continue;
            };
            if y < rect.y || y >= rect.bottom() {
                continue;
            }
            let close_start = match self.config.gui.tab_position {
                crate::config::TabPosition::Top => rect.right().saturating_sub(TAB_CLOSE_WIDTH),
                crate::config::TabPosition::Left => area.w.saturating_sub(TAB_CLOSE_WIDTH),
            };
            if close_start < rect.x {
                continue;
            }
            if x >= close_start && x < close_start + TAB_CLOSE_WIDTH {
                return Some(index);
            }
        }
        None
    }

    /// 把标签栏滚动偏移限制在有效范围内（标签数量变化后调用）。
    fn clamp_tab_scroll(&mut self) {
        if self.config.gui.tab_position != crate::config::TabPosition::Top {
            self.tab_scroll = 0;
            return;
        }
        let layout = self.tab_bar_layout(self.cols);
        self.tab_scroll = layout.scroll;
    }

    /// 滑块拖动：按横坐标换算成滚动偏移。
    fn tab_slider_scroll_to(&mut self, x: usize) {
        let layout = self.tab_bar_layout(self.cols);
        let Some(rect) = layout.slider else {
            return;
        };
        let track_w = rect.w.saturating_sub(2);
        if track_w == 0 {
            return;
        }
        let total: usize = self.tab_segments().iter().map(|(_, width)| *width).sum();
        let max_scroll = total.saturating_sub(layout.area.w);
        let pos = x.saturating_sub(rect.x + 1).min(track_w - 1);
        self.tab_scroll = if max_scroll == 0 {
            0
        } else {
            pos * max_scroll / (track_w - 1).max(1)
        };
    }

    /// 标签显示名：手动重命名优先，其次窗格的 OSC 标题，最后 profile 名。
    ///
    /// shell 常把完整路径写进标题（cmd 的 `C:\Windows\System32\cmd.exe`、
    /// PowerShell 的用户目录等），这里统一压成末级名称，避免标签过长。
    fn tab_display_name(&self, index: usize) -> String {
        let Some(tab) = self.tabs.get(index) else {
            return String::new();
        };
        if tab.custom_title {
            return tab.title.clone();
        }
        tab.tree
            .leaves()
            .into_iter()
            .filter_map(|id| self.panes.get(&id))
            .map(|pane| pane.screen.title.trim().to_string())
            .filter(|title| !title.is_empty())
            .map(|title| shorten_pane_title(&title))
            .find(|title| !title.is_empty())
            .unwrap_or_else(|| tab.title.clone())
    }

    /// 标签的配色（取该标签首个窗格所属 profile 的 `tab_color`）。
    fn tab_color_for(&self, index: usize) -> Option<Color> {
        let tab = self.tabs.get(index)?;
        let profile = self.panes.get(&tab.tree.first_leaf())?.profile.clone();
        self.config.profile(&profile).and_then(|p| p.tab_color)
    }

    /// 把标签从 `from` 移到 `to`（拖动重排），并修正当前激活标签的下标。
    fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = if self.active == from {
            to
        } else if from < self.active && to >= self.active {
            self.active - 1
        } else if from > self.active && to <= self.active {
            self.active + 1
        } else {
            self.active
        };
    }

    /// 鼠标位置的 OSC 8 链接：按当前滚动偏移换算成绝对行号。
    fn link_at_mouse(&self, id: u32, rect: Rect, x: usize, y: usize) -> Option<String> {
        let pane = self.panes.get(&id)?;
        if x < rect.x || x >= rect.right() || y < rect.y || y >= rect.bottom() {
            return None;
        }
        let visible = rect.h.min(pane.screen.rows.max(1));
        let row_in_view = y - rect.y;
        if row_in_view >= visible {
            return None;
        }
        let total = pane.screen.history_len() + pane.screen.rows;
        // 用「实际显示位置」而不是目标位置：平滑滚动途中两者不同，
        // 用目标值会点到相邻行的链接。
        let start = total
            .saturating_sub(visible + pane.scroll_visible)
            .min(pane.screen.history_len().saturating_add(pane.screen.rows));
        let abs_row = start + row_in_view;
        pane.screen
            .link_at_absolute(abs_row, x - rect.x)
            .map(|s| s.to_string())
            .or_else(|| {
                // 没有 OSC 8 链接时退化为扫描普通 http(s) / www 地址。
                let cells = absolute_row_cells(pane, abs_row);
                url_at_row(&cells, x - rect.x)
            })
    }

    /// 把鼠标事件编码成 VT 鼠标上报，发给对应窗格。
    fn mouse_report(
        &mut self,
        pane_id: u32,
        rect: Rect,
        ev: &MouseEvent,
    ) -> Option<(u32, Vec<u8>)> {
        let pane = self.panes.get(&pane_id)?;
        if pane.screen.mouse_mode == 0 {
            return None;
        }
        if ev.x < rect.x || ev.x >= rect.right() || ev.y < rect.y || ev.y >= rect.bottom() {
            return None;
        }
        let mode = pane.screen.mouse_mode;
        let sgr = pane.screen.mouse_sgr;
        let x = ev.x - rect.x + 1;
        let y = ev.y - rect.y + 1;

        let mut release = false;
        let button: u8 = if ev.wheel != 0 {
            if ev.wheel > 0 {
                64
            } else {
                65
            }
        } else if ev.moved {
            if mode == 1003 {
                32 + self.mouse_button
            } else if mode == 1002 && ev.buttons != 0 {
                32 + self.mouse_button
            } else {
                return None;
            }
        } else if ev.buttons == 0 {
            release = true;
            self.mouse_button
        } else {
            let code = if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED != 0 {
                0
            } else if ev.buttons & FROM_LEFT_2ND_BUTTON_PRESSED != 0 {
                1
            } else if ev.buttons & RIGHTMOST_BUTTON_PRESSED != 0 {
                2
            } else {
                3
            };
            self.mouse_button = code;
            code
        };

        let modifiers = u8::from(ev.shift) * 4 + u8::from(ev.alt) * 8 + u8::from(ev.ctrl) * 16;
        let code = button + modifiers;
        let bytes = if sgr {
            format!(
                "\x1b[<{};{};{}{}",
                code,
                x,
                y,
                if release { 'm' } else { 'M' }
            )
            .into_bytes()
        } else {
            let code = if release { 3 + modifiers } else { code };
            if x > 223 || y > 223 {
                return None;
            }
            vec![0x1b, b'[', b'M', 32 + code, 32 + x as u8, 32 + y as u8]
        };
        Some((pane_id, bytes))
    }

    fn spawn_pane(&mut self, profile: &str, cols: u16, rows: u16) -> u32 {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        self.spawn_pane_with_id(profile, id, cols, rows);
        id
    }

    fn spawn_pane_with_id(&mut self, profile: &str, id: u32, cols: u16, rows: u16) {
        self.spawn_pane_state(profile, id, cols, rows);
        let create = msg::CreatePane {
            pane_id: id,
            profile: profile.to_string(),
            cols: cols.max(2),
            rows: rows.max(1),
            cwd: self.starting_cwd.take().unwrap_or_default(),
            run: self.starting_run.take().unwrap_or_default(),
        };
        let _ = self
            .tx
            .send(proto::encode(FrameType::CreatePane, &create.encode()));
    }

    /// 只登记本地窗格状态，不通知服务端（接入已有会话时用）。
    fn spawn_pane_state(&mut self, profile: &str, id: u32, cols: u16, rows: u16) {
        let scheme = self
            .config
            .profile(profile)
            .map(|p| self.config.scheme_for_profile(p))
            .unwrap_or_default();
        let screen = Screen::new(cols.max(2) as usize, rows.max(1) as usize, self.config.scrollback);
        self.panes.insert(
            id,
            PaneState {
                profile: profile.to_string(),
                screen,
                parser: Parser::new(),
                scheme,
                scroll_offset: 0,
                scroll_visible: 0,
                exited: None,
            },
        );
    }

    fn close_pane_state(&mut self, id: u32) {
        if self.selection.map(|s| s.pane == id).unwrap_or(false) {
            self.selection = None;
        }
        self.panes.remove(&id);
        let close = msg::PaneId { pane_id: id };
        let _ = self
            .tx
            .send(proto::encode(FrameType::ClosePane, &close.encode()));
    }

    /// 按当前终端尺寸重新布局，并让每个窗格的网格与子进程尺寸跟上。
    pub fn sync_layout(&mut self) {
        let (panes, _) = self.pane_layout().unwrap_or_default();
        for (id, rect) in panes {
            let Some(pane) = self.panes.get_mut(&id) else {
                continue;
            };
            let old = (pane.screen.cols, pane.screen.rows);
            if old != (rect.w, rect.h) {
                pane.screen.resize(rect.w, rect.h);
                let req = msg::Resize {
                    pane_id: id,
                    cols: rect.w.max(2) as u16,
                    rows: rect.h.max(1) as u16,
                };
                let _ = self
                    .tx
                    .send(proto::encode(FrameType::Resize, &req.encode()));
            }
        }
        self.needs_full = true;
    }

    /// 窗格内容区：顶部标签栏 2 行 + 底部状态栏 1 行；四周留 1 列间距。
    fn content_rect(&self) -> Rect {
        // 专注模式：标签栏与状态栏都隐藏，窗格占满窗口（左右仍留 1 列）。
        if self.focus_mode {
            return Rect::new(1, 0, self.cols.saturating_sub(2).max(1), self.rows.max(1));
        }
        match self.config.gui.tab_position {
            crate::config::TabPosition::Top => Rect::new(
                1,
                TAB_BAR_ROWS,
                self.cols.saturating_sub(2).max(1),
                self.rows.saturating_sub(TAB_BAR_ROWS + 1).max(1),
            ),
            crate::config::TabPosition::Left => {
                let sidebar = TAB_COL_W.min(self.cols.saturating_sub(1));
                // 极窄窗口时起点不能越过最后一列，否则窗格完全不可见。
                let x = (sidebar + 1).min(self.cols.saturating_sub(1));
                Rect::new(
                    x,
                    0,
                    self.cols.saturating_sub(x + 1).max(1),
                    self.rows.saturating_sub(1).max(1),
                )
            }
        }
    }

    /// 标签栏占据的区域（顶部 2 行，或左侧一列）；专注模式下为空。
    fn tab_bar_rect(&self) -> Rect {
        if self.focus_mode {
            return Rect::new(0, 0, 0, 0);
        }
        match self.config.gui.tab_position {
            crate::config::TabPosition::Top => Rect::new(0, 0, self.cols, TAB_BAR_ROWS),
            crate::config::TabPosition::Left => {
                Rect::new(0, 0, TAB_COL_W.min(self.cols), self.rows.saturating_sub(1).max(1))
            }
        }
    }

    /// 单测用的横排标签命中（默认标签栏在顶部）。
    #[cfg(test)]
    fn tab_at(&self, x: usize) -> Option<usize> {
        self.tab_at_point(x, 0)
    }

    #[cfg(test)]
    fn tab_close_at(&self, x: usize) -> Option<usize> {
        self.tab_close_at_point(x, 0)
    }

    /// 「+」按钮的可点击矩形。
    fn tab_plus_rect(&self) -> Option<Rect> {
        match self.config.gui.tab_position {
            crate::config::TabPosition::Top => self
                .tab_bar_plus_x(self.cols)
                .map(|x| Rect::new(x, 0, TAB_PLUS_WIDTH, TAB_BAR_ROWS)),
            crate::config::TabPosition::Left => {
                let area = self.tab_bar_rect();
                let y = area.h.saturating_sub(1);
                (y > 0 || self.tabs.is_empty()).then(|| Rect::new(0, y, TAB_PLUS_WIDTH.min(area.w), 1))
            }
        }
    }

    /// 底部状态栏所在行（提示在左、状态/目录在右）。
    fn status_bar_y(&self) -> usize {
        self.rows.saturating_sub(1)
    }

    /// 当前标签的窗格布局；放大时只有聚焦窗格占满内容区。
    fn pane_layout(&self) -> Option<(Vec<(u32, Rect)>, Vec<Rect>)> {
        let tab = self.tabs.get(self.active)?;
        if tab.zoom {
            Some((vec![(tab.focus, self.content_rect())], Vec::new()))
        } else {
            Some(compute(&tab.tree, self.content_rect()))
        }
    }

    // ---------- 外部事件 ----------

    pub fn on_pane_output(&mut self, pane_id: u32, data: &[u8]) -> Vec<u8> {
        if data.is_empty() {
            return Vec::new();
        }
        // 差分模式下内容走 `apply_screen_diff`，原始字节不应再出现。
        if self.screen_diff {
            crate::platform::logging::debug(&format!(
                "差分模式下收到原始输出（窗格 {pane_id}，{} 字节），已忽略",
                data.len()
            ));
            return Vec::new();
        }
        let Some(pane) = self.panes.get_mut(&pane_id) else {
            return Vec::new();
        };
        let title_before = pane.screen.title.clone();
        pane.parser.feed(data, &mut pane.screen);
        // OSC 52：子进程请求复制到剪贴板。
        if let Some(text) = pane.screen.clipboard.take() {
            let _ = crate::platform::clipboard::set_text(&text);
        }
        let clipboard_read = pane.screen.take_clipboard_read();
        let bell = std::mem::replace(&mut pane.screen.bell, false);
        let notifications: Vec<String> = pane.screen.notifications.drain(..).collect();
        let exit = pane.screen.last_exit;
        let title_changed = pane.screen.title != title_before;
        let title_after = if title_changed {
            pane.screen.title.clone()
        } else {
            String::new()
        };
        let responses = std::mem::take(&mut pane.screen.responses);
        // 标签页上的状态标记：响铃 + 最近一条命令的退出码（OSC 133;D）。
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| t.tree.leaves().contains(&pane_id))
        {
            if tab.last_exit != exit {
                tab.last_exit = exit;
            }
            if bell || !notifications.is_empty() {
                tab.bell = true;
            }
        }
        if let Some(last) = notifications.last() {
            self.set_status(format!("通知：{last}"));
        }
        // 外部插件事件：响铃与标题变化。
        if bell || !notifications.is_empty() {
            let tab = self.tab_title_of(pane_id);
            self.plugins.emit(
                "bell",
                &[
                    ("pane", pane_id.to_string()),
                    ("tab", crate::plugin::json_string(&tab)),
                ],
            );
        }
        if title_before != title_after {
            self.plugins.emit(
                "title",
                &[
                    ("pane", pane_id.to_string()),
                    ("title", crate::plugin::json_string(&title_after)),
                ],
            );
        }
        if let Some(selection) = clipboard_read {
            self.pending_clipboard = Some((pane_id, selection));
        }
        responses
    }

    /// 应用服务端差分：覆盖屏幕行、补回看行，并同步光标与元数据。
    pub fn apply_screen_diff(&mut self, diff: msg::ScreenDiff) {
        let scrollback = self.config.scrollback;
        let Some(pane) = self.panes.get_mut(&diff.pane_id) else {
            return;
        };
        let screen = &mut pane.screen;
        if screen.cols != diff.cols as usize || screen.rows != diff.rows as usize {
            *screen = Screen::new(diff.cols as usize, diff.rows as usize, scrollback);
        }
        for line in diff.scroll_lines.iter() {
            screen.push_history_line(line.clone());
        }
        for (row, cells) in &diff.changed {
            screen.replace_row(*row as usize, cells);
        }
        screen.cursor_x = diff.cursor_x as usize;
        screen.cursor_y = diff.cursor_y as usize;
        screen.cursor_visible = diff.cursor_visible;
        screen.cursor_shape = diff.cursor_shape;
        screen.set_history_pushed(diff.history_pushed);
        if !diff.title.is_empty() {
            screen.title = diff.title.clone();
        }
        if diff.bell {
            screen.bell = true;
        }
        if let Some(code) = diff.last_exit {
            screen.last_exit = Some(code);
        }
        if let Some(progress) = diff.progress {
            screen.progress = Some(progress);
        }
        // 标签标记与剪贴板：与本地解析路径保持一致。
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.tree.leaves().contains(&diff.pane_id))
        {
            if tab.last_exit != diff.last_exit {
                tab.last_exit = diff.last_exit;
            }
            if diff.bell {
                tab.bell = true;
            }
        }
        if !diff.clipboard.is_empty() {
            let _ = crate::platform::clipboard::set_text(&diff.clipboard);
        }
        if !diff.clipboard_read.is_empty() {
            self.pending_clipboard = Some((diff.pane_id, diff.clipboard_read));
        }
    }

    /// 某个窗格所在标签的标题（插件事件用）。
    fn tab_title_of(&self, pane_id: u32) -> String {
        self.tabs
            .iter()
            .find(|tab| tab.tree.leaves().contains(&pane_id))
            .map(|tab| tab.title.clone())
            .unwrap_or_default()
    }

    /// 执行插件回传的动作。
    fn run_plugin_action(&mut self, action: crate::plugin::PluginAction) {
        use crate::plugin::PluginAction;
        match action {
            PluginAction::Send(text) => self.send_plugin_text(&text),
            PluginAction::NewTab(profile) => {
                if profile.is_empty() {
                    self.new_tab();
                } else {
                    self.new_tab_with_profile(&profile);
                }
            }
            PluginAction::CloseTab => self.close_tab(),
            PluginAction::Run(id) => match Action::from_id(&id) {
                Some(action) => self.execute(action),
                None => crate::platform::logging::warn(&format!("插件请求了未知动作「{id}」")),
            },
            PluginAction::Notify(message) => self.set_status(message),
        }
    }

    /// 插件发来的文本：按 UTF-8 原样写入接收窗格（广播时发给全部）。
    fn send_plugin_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        for pane_id in self.input_panes() {
            let data = msg::PaneData {
                pane_id,
                data: text.as_bytes().to_vec(),
            };
            let _ = self.tx.send(proto::encode(FrameType::Input, &data.encode()));
        }
    }

    pub fn on_pane_created(&mut self, pane_id: u32, pid: u32) {
        // 只记日志，不占用标签栏（启动时状态提示会被误认为错误）。
        crate::platform::logging::info(&format!("窗格 {pane_id} 已启动（pid={pid}）"));
    }

    pub fn on_pane_exited(&mut self, pane_id: u32, code: i32) {
        if let Some(pane) = self.panes.get_mut(&pane_id) {
            pane.exited = Some(code);
        }
        let tab = self.tab_title_of(pane_id);
        self.plugins.emit(
            "exit",
            &[
                ("pane", pane_id.to_string()),
                ("code", code.to_string()),
                ("tab", crate::plugin::json_string(&tab)),
            ],
        );
        self.set_status(format!(
            "窗格 {pane_id} 已退出，退出码 {code}（Ctrl+Shift+W 关闭）"
        ));
    }

    /// 当前界面语言（`[gui] language`）。
    pub fn language(&self) -> crate::config::Language {
        self.config.gui.language
    }

    /// 无障碍：聚焦窗格的可见文本（读屏软件通过 `WM_GETTEXT` 取走）。
    ///
    /// 只给屏幕内容，不含回看缓冲：屏幕阅读器逐行朗读时不会被几万行历史卡住。
    pub fn accessible_text(&self) -> String {
        let Some(pane) = self.focused_pane() else {
            return String::new();
        };
        let mut out = String::new();
        for row in 0..pane.screen.rows {
            let Some(cells) = pane.screen.row(row) else {
                continue;
            };
            let line: String = cells
                .iter()
                .filter(|cell| cell.attrs.flags & ATTR_WIDE_TAIL == 0)
                .map(|cell| if cell.ch == '\0' { ' ' } else { cell.ch })
                .collect();
            let line = line.trim_end();
            if line.is_empty() {
                continue;
            }
            out.push_str(line);
            out.push_str("\r\n");
        }
        out
    }

    /// 窗口标题（优先前台进程设置的 OSC 标题）。
    ///
    /// 去重在渲染后端做：这里只给出「当前应该是的标题」。
    pub fn window_title(&self) -> Option<String> {
        if let Some(name) = self.window_name.as_ref().filter(|name| !name.trim().is_empty()) {
            return Some(name.clone());
        }
        let from_pane = self
            .focused_pane()
            .map(|p| p.screen.title.clone())
            .filter(|t| !t.is_empty());
        let title = from_pane
            .or_else(|| self.active_tab().map(|t| t.title.clone()))
            .unwrap_or_default();
        if title.is_empty() {
            None
        } else {
            Some(format!("scterm — {title}"))
        }
    }

    pub fn on_resize(&mut self, cols: usize, rows: usize) {
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.sync_layout();
    }

    pub fn set_status(&mut self, text: String) {
        self.status = Some((text, Instant::now()));
    }

    pub fn tick(&mut self) {
        // 后台注册表集成任务完成：把结果写进状态栏。
        let task_result = match &self.integration_task {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(Some(result)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            },
            None => None,
        };
        if let Some(result) = task_result {
            self.integration_task = None;
            match result {
                Some(Ok(message)) => self.set_status(message),
                Some(Err(e)) => self.set_status(format!("集成失败：{e}")),
                None => self.set_status("集成任务异常结束".to_string()),
            }
        }
        // 平滑滚动：显示位置逐帧逼近目标；一次跳很远（跳提示符/搜索）时直接对齐。
        for pane in self.panes.values_mut() {
            let history = pane.screen.history_len() as isize;
            let target = (pane.scroll_offset as isize).clamp(0, history);
            let visible = (pane.scroll_visible as isize).clamp(0, history);
            if visible == target {
                pane.scroll_visible = target as usize;
                continue;
            }
            let delta = target - visible;
            let step = if delta.abs() > 40 {
                delta
            } else {
                delta.signum() * ((delta.abs() + 1) / 2).clamp(1, 4)
            };
            pane.scroll_visible = (visible + step).clamp(0, history) as usize;
        }
        if let Some((_, at)) = &self.status {
            if at.elapsed().as_secs() >= 4 {
                self.status = None;
            }
        }
        // 覆盖层淡入：记录出现时间；动画期间持续整屏重绘。
        match (self.overlay.is_some(), self.overlay_since) {
            (true, None) => {
                self.overlay_since = Some(Instant::now());
                self.needs_full = true;
            }
            (false, Some(_)) => {
                self.overlay_since = None;
                self.needs_full = true;
            }
            _ => {}
        }
        if self.overlay_animating() {
            self.needs_full = true;
        }
        // 标签悬停淡入（110ms）：只对当前悬停的标签做插值。
        let hovered_tab = self.hover.and_then(|(x, y)| {
            if y < TAB_BAR_ROWS {
                self.tab_at_point(x, y)
            } else {
                None
            }
        });
        if hovered_tab != self.tab_hover_target {
            self.tab_hover_target = hovered_tab;
            self.tab_hover_since = Instant::now();
            self.tab_hover_mix = 0.0;
        }
        if self.tab_hover_target.is_some() {
            let t = (self.tab_hover_since.elapsed().as_millis() as f32 / 110.0).min(1.0);
            if t > self.tab_hover_mix {
                self.tab_hover_mix = t;
                self.needs_full = true;
            }
        } else {
            self.tab_hover_mix = 0.0;
        }
        // 标签栏滚动：140ms 缓出动画（切换标签时自动把目标标签滚进视野）。
        if let Some((from, to, start)) = self.tab_scroll_anim {
            let t = (start.elapsed().as_millis() as f32 / 140.0).min(1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            let value = from as f32 + (to - from) as f32 * eased;
            self.tab_scroll = value.round().max(0.0) as usize;
            if t >= 1.0 {
                self.tab_scroll = to.max(0) as usize;
                self.tab_scroll_anim = None;
            }
            self.clamp_tab_scroll();
        }
        if self.overlay.is_none() {
            if let Some((pane, selection)) = self.pending_clipboard.take() {
                self.overlay = Some(Overlay::ClipboardAsk { selection, pane });
                self.set_status("程序请求读取剪贴板".to_string());
            }
        }
        // 覆盖层打开时鼠标事件不再传给窗格/分隔线：清掉拖拽状态，
        // 否则关闭覆盖层后第一次左键会被当成「继续拖拽」，点了没反应。
        if self.overlay.is_some() {
            self.drag = None;
            self.scrollbar_drag = None;
            self.tab_slider_drag = false;
            self.tab_press = None;
            self.tab_dragging = false;
        }
        // 多键序列：1.2 秒内没接上后续按键就丢弃（否则按键会被永久吞掉）。
        if !self.pending_keys.is_empty() && self.pending_since.elapsed().as_millis() >= 1200 {
            self.pending_keys.clear();
        }
        // 外部插件回传的动作（每帧处理一次）。
        if !self.plugins.is_empty() {
            for action in self.plugins.drain_actions() {
                self.run_plugin_action(action);
            }
        }
        // 每秒钟检查一次配置文件，实现 Windows Terminal 那样的「改完即生效」。
        if self.last_config_check.elapsed().as_millis() >= 1000 {
            self.last_config_check = Instant::now();
            if let Ok(mtime) = std::fs::metadata(&self.config_path).and_then(|m| m.modified()) {
                if Some(mtime) != self.config_mtime {
                    self.config_mtime = Some(mtime);
                    self.reload_config();
                }
            }
        }
    }

    // ---------- 输入 ----------

    /// 处理一次按键；返回值需要写回聚焦窗格的子进程（可能为空）。
    pub fn on_key(&mut self, ev: &KeyEvent) -> Vec<u8> {
        let win32_input = self
            .focused_pane()
            .map(|p| p.screen.win32_input)
            .unwrap_or(false);
        if self.overlay.is_some() {
            if ev.down {
                self.on_overlay_key(ev);
            }
            return Vec::new();
        }
        // 抬起事件只在 win32-input-mode 下有意义（子进程自己判断按住/松开）。
        if !ev.down {
            if win32_input && !self.read_only {
                return self.forward_to_pane(encode_win32_key(ev));
            }
            return Vec::new();
        }
        // 图片查看接管键盘：Esc 关闭、+/- 缩放、0 复位、方向键平移。
        if self.view_image.is_some() && self.on_image_key(ev) {
            return Vec::new();
        }
        // 标记模式接管键盘：方向键移动选区头，Enter/Esc 退出。
        if self.mark_mode {
            if let Some(bytes) = self.mark_mode_key(ev) {
                return bytes;
            }
        }
        // Shift+方向键 / Home / End：键盘扩选（Ctrl+Shift+左右按词）。
        if self.keyboard_selection_key(ev) {
            return Vec::new();
        }
        // Esc 先清掉选区（与 Windows Terminal 一致）。
        if ev.vk == crate::input::VK_ESCAPE && self.selection.is_some() {
            self.selection = None;
            return Vec::new();
        }
        if let Some(chord) = crate::input::chord_of(ev) {
            // 多键序列（配置写法 `ctrl+a,b`）：先看是否接上了前缀。
            if !self.pending_keys.is_empty() {
                self.pending_keys.push(chord);
                match self.registry.resolve_sequence(&self.pending_keys) {
                    SequenceMatch::Action(action) => {
                        self.pending_keys.clear();
                        self.execute(action);
                        return Vec::new();
                    }
                    SequenceMatch::Prefix => return Vec::new(),
                    SequenceMatch::None => self.pending_keys.clear(),
                }
            }
            if let Some(action) = self.registry.resolve(&chord) {
                self.execute(action);
                return Vec::new();
            }
            if self.registry.resolve_sequence(std::slice::from_ref(&chord))
                == SequenceMatch::Prefix
            {
                self.pending_keys.clear();
                self.pending_keys.push(chord);
                self.pending_since = Instant::now();
                return Vec::new();
            }
        }
        // 只读模式：动作、选区、滚动都已经处理完，剩下的原始按键不再送进程序。
        if self.read_only {
            return Vec::new();
        }
        // win32-input-mode：按下与抬起都按 `CSI Vk;Sc;Uc;Kd;Cs;Rc _` 原样转发，
        // Shift+Enter、Ctrl+Shift+字母等 VT 表达不了的组合键因此也能送达。
        if win32_input {
            return self.forward_to_pane(encode_win32_key(ev));
        }
        let app_cursor = self
            .focused_pane()
            .map(|p| p.screen.app_cursor_keys)
            .unwrap_or(false);
        let bytes = encode_key(ev, app_cursor);
        if !bytes.is_empty() {
            // 一按键就回到最新输出并清掉选区（与 Windows Terminal 一致）。
            self.selection = None;
            if let Some(pane) = self.focused_pane_mut() {
                pane.scroll_offset = 0;
            }
        }
        bytes
    }

    /// 回到底部、清掉选区后把字节写回聚焦窗格。
    fn forward_to_pane(&mut self, bytes: Vec<u8>) -> Vec<u8> {
        if !bytes.is_empty() {
            self.selection = None;
            if let Some(pane) = self.focused_pane_mut() {
                pane.scroll_offset = 0;
            }
        }
        bytes
    }

    fn on_overlay_key(&mut self, ev: &KeyEvent) {
        let ch = ev.ch;
        let text_char = match ch {
            Some(c) if !c.is_control() && !ev.ctrl && !ev.alt => Some(c),
            _ => None,
        };

        if matches!(self.overlay, Some(Overlay::Confirm { .. })) {
            if ev.vk == crate::input::VK_ESCAPE || matches!(text_char, Some('n') | Some('N')) {
                self.overlay = None;
                self.set_status("已取消".to_string());
            } else if ev.vk == crate::input::VK_RETURN
                || matches!(text_char, Some('y') | Some('Y'))
            {
                let Some(Overlay::Confirm { action, .. }) = self.overlay.take() else {
                    return;
                };
                match action {
                    ConfirmAction::CloseTab(index) => self.close_tab_now(index),
                    ConfirmAction::Paste { text, bracketed } => self.send_paste(text, bracketed),
                }
            }
            return;
        }

        if matches!(self.overlay, Some(Overlay::ClipboardAsk { .. })) {
            let allow = ev.vk == crate::input::VK_RETURN
                || matches!(text_char, Some('y') | Some('Y'));
            let deny = ev.vk == crate::input::VK_ESCAPE
                || matches!(text_char, Some('n') | Some('N'));
            if allow || deny {
                // 回复必须送回发起请求的窗格（用户可能已经切了标签）。
                let Some(pane) = self.overlay.take().and_then(|overlay| match overlay {
                    Overlay::ClipboardAsk { pane, .. } => Some(pane),
                    _ => None,
                }) else {
                    return;
                };
                // 允许：把系统剪贴板回写给程序；拒绝：回空内容（协议规定的拒绝方式）。
                let text = if allow {
                    crate::platform::clipboard::get_text().unwrap_or_default()
                } else {
                    String::new()
                };
                let encoded = crate::emulation::parser::base64_encode(text.as_bytes());
                let reply = format!("\x1b]52;c;{encoded}\x1b\\");
                self.send_pane_bytes_to(pane, reply.into_bytes());
                self.set_status(
                    if allow {
                        "已允许程序读取剪贴板"
                    } else {
                        "已拒绝剪贴板读取"
                    }
                    .to_string(),
                );
            }
            return;
        }

        if matches!(self.overlay, Some(Overlay::Settings(_))) {
            self.on_settings_key(ev);
            return;
        }

        if matches!(self.overlay, Some(Overlay::BackgroundPath { .. })) {
            self.on_background_path_key(ev);
            return;
        }

        if matches!(self.overlay, Some(Overlay::ImagePath { .. })) {
            self.on_image_path_key(ev);
            return;
        }

        if matches!(self.overlay, Some(Overlay::MainMenu { .. })) {
            self.on_main_menu_key(ev);
            return;
        }

        if matches!(self.overlay, Some(Overlay::About { .. })) {
            self.on_about_key(ev);
            return;
        }

        if matches!(self.overlay, Some(Overlay::DefaultTerminal { .. })) {
            self.on_default_terminal_key(ev);
            return;
        }

        let profile_names = self.profile_names();
        let tab_titles = self.tab_titles();
        match &mut self.overlay {
            Some(Overlay::Palette(state)) => {
                if ev.vk == crate::input::VK_ESCAPE {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_UP {
                    if state.selected > 0 {
                        state.selected -= 1;
                    }
                    return;
                }
                if ev.vk == crate::input::VK_DOWN {
                    let count = palette::filter_with_recent(
                        &self.registry,
                        &state.query,
                        &profile_names,
                        &tab_titles,
                        &self.recent_actions,
                    )
                    .len();
                    if state.selected + 1 < count {
                        state.selected += 1;
                    }
                    return;
                }
                if ev.vk == crate::input::VK_BACK {
                    state.query.pop();
                    state.selected = 0;
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    let items = palette::filter_with_recent(
                        &self.registry,
                        &state.query,
                        &profile_names,
                        &tab_titles,
                        &self.recent_actions,
                    );
                    if let Some(item) = items.get(state.selected) {
                        let action = item.action;
                        let profile = item.profile.clone();
                        let tab = item.tab;
                        self.overlay = None;
                        match (profile, tab) {
                            (Some(profile), _) => self.new_tab_with_profile(&profile),
                            (None, Some(index)) => self.activate_tab(index),
                            (None, None) => self.execute(action),
                        }
                    }
                    return;
                }
                if let Some(c) = text_char {
                    state.query.push(c);
                    state.selected = 0;
                }
            }
            Some(Overlay::ProfilePicker { selected }) => {
                if ev.vk == crate::input::VK_ESCAPE {
                    self.overlay = None;
                    return;
                }
                let count = self.config.profiles.len();
                if count == 0 {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_UP {
                    *selected = settings::cycle_index(count, *selected, -1);
                    return;
                }
                if ev.vk == crate::input::VK_DOWN {
                    *selected = settings::cycle_index(count, *selected, 1);
                    return;
                }
                let index = if ev.vk == crate::input::VK_RETURN {
                    Some(*selected)
                } else {
                    match text_char {
                        Some(c @ '1'..='9') => {
                            let index = c as usize - '1' as usize;
                            (index < count).then_some(index)
                        }
                        _ => None,
                    }
                };
                if let Some(index) = index {
                    // 面板打开期间配置可能热重载、profiles 变少：用 get 防越界。
                    let Some(name) = self.config.profiles.get(index).map(|p| p.name.clone())
                    else {
                        self.overlay = None;
                        return;
                    };
                    self.overlay = None;
                    self.new_tab_with_profile(&name);
                }
            }
            Some(Overlay::Search(state)) => {
                // Alt+C 大小写、Alt+W 整词、Alt+R 正则（与编辑器查找面板一致）。
                if ev.alt {
                    if let Some(c) = ev.ch {
                        match c.to_ascii_lowercase() {
                            'c' => {
                                state.case_sensitive = !state.case_sensitive;
                                self.refresh_search();
                                return;
                            }
                            'w' => {
                                state.whole_word = !state.whole_word;
                                self.refresh_search();
                                return;
                            }
                            'r' => {
                                state.regex = !state.regex;
                                self.refresh_search();
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                if ev.vk == crate::input::VK_ESCAPE {
                    self.overlay = None;
                    for pane in self.panes.values_mut() {
                        pane.scroll_offset = 0;
                    }
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    if ev.shift {
                        state.prev_match();
                    } else {
                        state.next_match();
                    }
                    let hit = state.current_hit();
                    self.focus_search_hit(hit);
                    return;
                }
                if ev.vk == crate::input::VK_UP {
                    state.prev_match();
                    let hit = state.current_hit();
                    self.focus_search_hit(hit);
                    return;
                }
                if ev.vk == crate::input::VK_DOWN {
                    state.next_match();
                    let hit = state.current_hit();
                    self.focus_search_hit(hit);
                    return;
                }
                if ev.vk == crate::input::VK_BACK {
                    state.query.pop();
                    self.refresh_search();
                    return;
                }
                if let Some(c) = text_char {
                    state.query.push(c);
                    self.refresh_search();
                }
            }
            Some(Overlay::Rename { text }) => {
                if ev.vk == crate::input::VK_ESCAPE {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_BACK {
                    text.pop();
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    let new_title = text.clone();
                    self.overlay = None;
                    if let Some(tab) = self.tabs.get_mut(self.active) {
                        if !new_title.trim().is_empty() {
                            tab.title = new_title;
                            tab.custom_title = true;
                        }
                    }
                    return;
                }
                if let Some(c) = text_char {
                    if text.chars().count() < 40 {
                        text.push(c);
                    }
                }
            }
            Some(Overlay::WindowName { text }) => {
                if ev.vk == crate::input::VK_ESCAPE {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_BACK {
                    text.pop();
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    let name = text.trim().to_string();
                    self.overlay = None;
                    self.window_name = if name.is_empty() { None } else { Some(name) };
                    return;
                }
                if let Some(c) = text_char {
                    if text.chars().count() < 40 {
                        text.push(c);
                    }
                }
            }
            Some(Overlay::TabSwitcher { selected }) => {
                let count = self.tabs.len();
                if ev.vk == crate::input::VK_ESCAPE || count == 0 {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_UP {
                    *selected = settings::cycle_index(count, *selected, -1);
                    return;
                }
                if ev.vk == crate::input::VK_DOWN {
                    *selected = settings::cycle_index(count, *selected, 1);
                    return;
                }
                if ev.vk == crate::input::VK_TAB {
                    let step = if ev.shift { -1 } else { 1 };
                    *selected = settings::cycle_index(count, *selected, step);
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    let index = *selected;
                    self.overlay = None;
                    self.activate_tab(index);
                }
            }
            Some(Overlay::TabMenu { index, selected }) => {
                if ev.vk == crate::input::VK_ESCAPE {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_UP {
                    *selected = settings::cycle_index(TAB_MENU_ITEMS.len(), *selected, -1);
                    return;
                }
                if ev.vk == crate::input::VK_DOWN {
                    *selected = settings::cycle_index(TAB_MENU_ITEMS.len(), *selected, 1);
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    let (index, item) = (*index, *selected);
                    self.overlay = None;
                    self.run_tab_menu(index, item);
                }
            }
            Some(Overlay::CommandHistory { selected, commands }) => {
                let count = commands.len();
                if ev.vk == crate::input::VK_ESCAPE || count == 0 {
                    self.overlay = None;
                    return;
                }
                if ev.vk == crate::input::VK_UP {
                    *selected = settings::cycle_index(count, *selected, -1);
                    return;
                }
                if ev.vk == crate::input::VK_DOWN {
                    *selected = settings::cycle_index(count, *selected, 1);
                    return;
                }
                if ev.vk == crate::input::VK_RETURN {
                    let command = commands.get(*selected).cloned();
                    self.overlay = None;
                    if let Some(command) = command {
                        self.run_history_command(&command);
                    }
                }
            }
            Some(Overlay::MainMenu { .. }) => {}
            Some(Overlay::Settings(_))
            | Some(Overlay::Confirm { .. })
            | Some(Overlay::ClipboardAsk { .. })
            | Some(Overlay::About { .. })
            | Some(Overlay::DefaultTerminal { .. }) => {}
            Some(Overlay::BackgroundPath { .. }) | Some(Overlay::ImagePath { .. }) => {}
            None => {}
        }
    }

    /// 背景图片路径输入：Enter 写回配置，Esc 放弃并回到设置面板。
    fn on_background_path_key(&mut self, ev: &KeyEvent) {
        if ev.vk == crate::input::VK_ESCAPE {
            let state = match self.overlay.take() {
                Some(Overlay::BackgroundPath { state, .. }) => state,
                _ => return,
            };
            self.overlay = Some(Overlay::Settings(state));
            return;
        }
        if ev.vk == crate::input::VK_RETURN {
            let value = match &self.overlay {
                Some(Overlay::BackgroundPath { text, .. }) => text.trim().to_string(),
                _ => return,
            };
            let state = match self.overlay.take() {
                Some(Overlay::BackgroundPath { state, .. }) => state,
                _ => return,
            };
            self.config.render.background_image = if value.is_empty() {
                None
            } else {
                Some(value.clone())
            };
            self.background = None;
            if value.is_empty() {
                self.set_status("背景图片：无".to_string());
            } else {
                let path = Config::resolve_background(&value);
                if path.exists() {
                    self.set_status(format!("背景图片：{value}"));
                } else {
                    self.set_status(format!("找不到图片文件：{}", path.display()));
                }
            }
            self.overlay = Some(Overlay::Settings(state));
            return;
        }
        let text_char = match ev.ch {
            Some(c) if !c.is_control() && !ev.ctrl && !ev.alt => Some(c),
            _ => None,
        };
        // Ctrl+V：直接把剪贴板里的路径贴进来（浏览器/资源管理器复制路径常用）。
        if ev.ctrl && ev.vk == 0x56 {
            if let Some(text) = crate::platform::clipboard::get_text() {
                let cleaned = crate::platform::clipboard::normalize_newlines(&text)
                    .trim()
                    .to_string();
                if !cleaned.is_empty() {
                    if let Some(Overlay::BackgroundPath { text, .. }) = self.overlay.as_mut() {
                        *text = cleaned;
                    }
                }
            }
            return;
        }
        if let Some(Overlay::BackgroundPath { text, .. }) = self.overlay.as_mut() {
            if ev.vk == crate::input::VK_BACK {
                text.pop();
                return;
            }
            if let Some(c) = text_char {
                if text.chars().count() < 120 {
                    text.push(c);
                }
            }
        }
    }

    /// 图片路径输入：Enter 打开图片，Esc 取消。
    fn on_image_path_key(&mut self, ev: &KeyEvent) {
        if ev.vk == crate::input::VK_ESCAPE {
            self.overlay = None;
            return;
        }
        if ev.vk == crate::input::VK_RETURN {
            let value = match self.overlay.take() {
                Some(Overlay::ImagePath { text }) => text,
                other => {
                    self.overlay = other;
                    return;
                }
            };
            self.open_image(&value);
            return;
        }
        let text_char = match ev.ch {
            Some(c) if !c.is_control() && !ev.ctrl && !ev.alt => Some(c),
            _ => None,
        };
        if let Some(Overlay::ImagePath { text }) = self.overlay.as_mut() {
            if ev.vk == crate::input::VK_BACK {
                text.pop();
                return;
            }
            if let Some(c) = text_char {
                if text.chars().count() < 200 {
                    text.push(c);
                }
            }
        }
    }

    /// 图形菜单：↑↓ 选择，Enter 执行，Esc 关闭。
    fn on_main_menu_key(&mut self, ev: &KeyEvent) {
        let Some(Overlay::MainMenu { selected }) = &mut self.overlay else {
            return;
        };
        match ev.vk {
            crate::input::VK_ESCAPE => self.overlay = None,
            crate::input::VK_UP => {
                if *selected > 0 {
                    *selected -= 1;
                }
            }
            crate::input::VK_DOWN => {
                if *selected + 1 < MAIN_MENU_ITEMS.len() {
                    *selected += 1;
                }
            }
            crate::input::VK_RETURN => {
                let index = (*selected).min(MAIN_MENU_ITEMS.len() - 1);
                let action = MAIN_MENU_ITEMS[index].1;
                self.overlay = None;
                self.execute(action);
            }
            _ => {}
        }
    }

    /// 关于页：Enter 打开官网，Esc 关闭（从设置进入时返回设置）。
    fn on_about_key(&mut self, ev: &KeyEvent) {
        if ev.vk == crate::input::VK_ESCAPE {
            self.close_about();
            return;
        }
        if ev.vk == crate::input::VK_RETURN {
            if let Some(url) = self.config.gui.homepage.clone() {
                if crate::platform::win32::shell_open(&url) {
                    self.set_status(format!("已打开官网：{url}"));
                } else {
                    self.set_status(format!("无法打开官网：{url}"));
                }
            }
            self.close_about();
        }
    }

    /// 关闭关于页；从设置进入时回到设置面板。
    fn close_about(&mut self) {
        let state = match self.overlay.take() {
            Some(Overlay::About { settings }) => settings,
            other => {
                self.overlay = other;
                return;
            }
        };
        self.overlay = state.map(Overlay::Settings);
    }

    /// 默认终端集成：Enter 应用（右键菜单 + 开始菜单），R 移除，Esc 关闭（从设置进入时返回设置）。
    fn on_default_terminal_key(&mut self, ev: &KeyEvent) {
        if ev.vk == crate::input::VK_ESCAPE {
            let state = match self.overlay.take() {
                Some(Overlay::DefaultTerminal { settings }) => settings,
                other => {
                    self.overlay = other;
                    return;
                }
            };
            self.overlay = state.map(Overlay::Settings);
            return;
        }
        if ev.vk == crate::input::VK_RETURN {
            self.start_integration(true);
            return;
        }
        let text_char = match ev.ch {
            Some(c) if !c.is_control() && !ev.ctrl && !ev.alt => Some(c),
            _ => None,
        };
        if matches!(text_char, Some('r') | Some('R')) {
            self.start_integration(false);
        }
    }

    /// 注册表集成放到后台线程：写注册表、建快捷方式、广播环境变量都可能被
    /// 其他窗口拖慢，不能占着界面线程（否则窗口会短暂「无响应」）。
    fn start_integration(&mut self, apply: bool) {
        if self.integration_task.is_some() {
            self.set_status("集成任务还在执行，请稍候".to_string());
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = if apply {
                crate::platform::integration::apply()
                    .map(|steps| format!("已集成：{}", steps.join("、")))
            } else {
                crate::platform::integration::remove().map(|_| "已移除注册表集成".to_string())
            };
            let _ = tx.send(result);
        });
        self.integration_task = Some(rx);
        self.set_status(
            if apply {
                "正在写入注册表集成…"
            } else {
                "正在移除注册表集成…"
            }
            .to_string(),
        );
    }

    /// 解码并打开图片；路径为空/不存在的处理都只改状态栏。
    fn open_image(&mut self, value: &str) {
        let raw = value.trim().trim_matches('"').to_string();
        if raw.is_empty() {
            self.set_status("图片路径为空".to_string());
            return;
        }
        let mut path = std::path::PathBuf::from(&raw);
        if !path.is_absolute() && !path.exists() {
            // 相对路径：退到配置目录下再试一次（与背景图一致的使用习惯）。
            if let Some(dir) = crate::config::Config::path().parent() {
                let candidate = dir.join(&raw);
                if candidate.exists() {
                    path = candidate;
                }
            }
        }
        match crate::image::load(&path) {
            Ok(image) => {
                let size = (image.width, image.height);
                self.view_image = Some(ImageView {
                    image: Arc::new(image),
                    scale: 1.0,
                    offset: (0, 0),
                });
                self.overlay = None;
                self.needs_full = true;
                self.set_status(format!(
                    "查看图片 {raw}（{}×{}）：滚轮缩放，中键拖动，Esc 关闭",
                    size.0, size.1
                ));
            }
            Err(e) => self.set_status(e),
        }
    }

    /// 图片查看模式下的按键；返回 false 表示交给后续快捷键处理。
    fn on_image_key(&mut self, ev: &KeyEvent) -> bool {
        use crate::input::{
            VK_DOWN, VK_ESCAPE, VK_LEFT, VK_OEM_MINUS, VK_OEM_PLUS, VK_RIGHT, VK_UP,
        };
        let zoom_in = matches!(ev.ch, Some('+') | Some('=')) || ev.vk == VK_OEM_PLUS;
        let zoom_out = matches!(ev.ch, Some('-') | Some('_')) || ev.vk == VK_OEM_MINUS;
        let reset = matches!(ev.ch, Some('0'));
        let pan = match ev.vk {
            VK_LEFT => Some((-16, 0)),
            VK_RIGHT => Some((16, 0)),
            VK_UP => Some((0, -16)),
            VK_DOWN => Some((0, 16)),
            _ => None,
        };
        if ev.vk == VK_ESCAPE {
            self.close_image();
            return true;
        }
        let Some(view) = self.view_image.as_mut() else {
            return false;
        };
        if zoom_in {
            view.scale = (view.scale * 1.25).min(8.0);
        } else if zoom_out {
            view.scale = (view.scale / 1.25).max(0.05);
        } else if reset {
            view.scale = 1.0;
            view.offset = (0, 0);
        } else if let Some((dx, dy)) = pan {
            view.offset = (view.offset.0 + dx, view.offset.1 + dy);
        } else {
            return false;
        }
        true
    }

    fn close_image(&mut self) {
        self.view_image = None;
        self.image_drag = None;
        self.needs_full = true;
        self.set_status("已关闭图片".to_string());
    }

    /// 图片查看下的鼠标：滚轮缩放、中键拖动平移；其余事件不再传给窗格。
    fn image_mouse(&mut self, ev: &MouseEvent) {
        if ev.wheel != 0 {
            if let Some(view) = self.view_image.as_mut() {
                // 一格滚轮（±120）放大/缩小 15%，不按原始增量做指数。
                let factor = if ev.wheel > 0 { 1.15 } else { 1.0 / 1.15 };
                view.scale = (view.scale * factor).clamp(0.05, 8.0);
            }
            return;
        }
        let middle = ev.buttons & FROM_LEFT_2ND_BUTTON_PRESSED != 0;
        if middle {
            if let Some(last) = self.image_drag {
                if let Some(view) = self.view_image.as_mut() {
                    let dx = (ev.x as isize - last.0 as isize) * 8;
                    let dy = (ev.y as isize - last.1 as isize) * 16;
                    view.offset = (view.offset.0 + dx as i32, view.offset.1 + dy as i32);
                }
            }
            self.image_drag = Some((ev.x, ev.y));
        } else {
            self.image_drag = None;
        }
    }

    fn profile_names(&self) -> Vec<String> {
        self.config
            .profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect()
    }

    /// 当前标签页标题（命令面板的标签搜索用）。
    fn tab_titles(&self) -> Vec<String> {
        self.tabs.iter().map(|tab| tab.title.clone()).collect()
    }

    // ---------- 设置面板 ----------

    fn on_settings_key(&mut self, ev: &KeyEvent) {
        let Some(Overlay::Settings(state)) = self.overlay.as_ref() else {
            return;
        };
        let row = settings::ROWS[state.selected.min(settings::ROWS.len() - 1)];
        match ev.vk {
            crate::input::VK_ESCAPE => self.close_settings(true),
            crate::input::VK_RETURN => {
                if row.is_action() {
                    self.run_setting_action(row);
                } else {
                    self.overlay = None;
                    self.save_settings();
                }
            }
            crate::input::VK_UP => self.settings_move(-1),
            crate::input::VK_DOWN => self.settings_move(1),
            crate::input::VK_TAB => self.settings_move(if ev.shift { -1 } else { 1 }),
            crate::input::VK_LEFT => self.adjust_setting(row, -1),
            crate::input::VK_RIGHT => self.adjust_setting(row, 1),
            crate::input::VK_SPACE => {
                if row == Row::BackgroundImage {
                    self.open_background_path();
                }
            }
            _ => {}
        }
    }

    /// 打开背景图片路径输入框；保留设置面板状态，确认/取消后回到设置。
    fn open_background_path(&mut self) {
        let text = self
            .config
            .render
            .background_image
            .clone()
            .unwrap_or_default();
        let Some(Overlay::Settings(state)) = self.overlay.take() else {
            return;
        };
        self.overlay = Some(Overlay::BackgroundPath { text, state });
    }

    fn settings_move(&mut self, delta: i32) {
        if let Some(Overlay::Settings(state)) = self.overlay.as_mut() {
            state.selected = settings::cycle_index(settings::ROWS.len(), state.selected, delta);
        }
    }

    /// 设置面板的鼠标操作：点行任意位置按行类型执行（动作行直接执行、值行切换），滚轮换行。
    fn settings_mouse(&mut self, ev: &MouseEvent) {
        let rect = Self::settings_panel_rect(self.cols, self.rows);
        if ev.x < rect.x || ev.x >= rect.right() || ev.y < rect.y || ev.y >= rect.bottom() {
            return;
        }
        if ev.wheel != 0 {
            self.settings_move(if ev.wheel > 0 { -1 } else { 1 });
            return;
        }
        if ev.buttons & FROM_LEFT_1ST_BUTTON_PRESSED == 0 || ev.moved {
            return;
        }
        if ev.y < rect.y + 2 {
            return;
        }
        let index = ev.y - (rect.y + 2);
        let first = match self.overlay.as_ref() {
            Some(Overlay::Settings(state)) => Self::settings_first_visible(state.selected, rect.h),
            _ => return,
        };
        let index = first + index;
        // 与绘制循环一致：底部要留提示行，放不下的行不可点。
        if index >= settings::ROWS.len() || ev.y + 3 >= rect.bottom() {
            return;
        }
        if let Some(Overlay::Settings(state)) = self.overlay.as_mut() {
            state.selected = index;
        }
        let row = settings::ROWS[index];
        if row == Row::BackgroundImage {
            self.open_background_path();
            return;
        }
        if row.is_action() {
            self.run_setting_action(row);
            return;
        }
        self.adjust_setting(row, 1);
    }

    /// 修改当前行的取值；改完立刻生效（关闭设置并保存时才写文件）。
    fn adjust_setting(&mut self, row: Row, delta: i32) {
        match row {
            Row::Scheme => self.cycle_scheme(delta),
            Row::DefaultProfile => {
                let names: Vec<String> = self
                    .config
                    .profiles
                    .iter()
                    .map(|profile| profile.name.clone())
                    .collect();
                if names.is_empty() {
                    return;
                }
                let current = names
                    .iter()
                    .position(|name| *name == self.config.default_profile)
                    .unwrap_or(0);
                let index = settings::cycle_index(names.len(), current, delta);
                self.config.default_profile = names[index].clone();
                self.set_status(format!("默认 profile：{}", self.config.default_profile));
            }
            Row::Gradient => {
                let index = settings::cycle_index(
                    settings::GRADIENTS.len(),
                    settings::gradient_index(self.config.render.gradient),
                    delta,
                );
                self.config.render.gradient = settings::GRADIENTS[index];
            }
            Row::GradientPalette => {
                let index = settings::cycle_index(
                    settings::PALETTES.len(),
                    settings::palette_index(&self.config),
                    delta,
                );
                let (top, bottom) = settings::palette_colors(index);
                self.config.render.gradient_top = top;
                self.config.render.gradient_bottom = bottom;
                // 选了具体配色却没开渐变时顺手打开，避免「改了没效果」。
                if top.is_some() && self.config.render.gradient.is_none() {
                    self.config.render.gradient = Some(crate::render::GradientDir::Vertical);
                }
            }
            Row::TrueColor => {
                let current = settings::TRUECOLORS
                    .iter()
                    .position(|mode| *mode == self.config.render.truecolor)
                    .unwrap_or(0);
                let index = settings::cycle_index(settings::TRUECOLORS.len(), current, delta);
                self.config.render.truecolor = settings::TRUECOLORS[index];
            }
            Row::FontFace => {
                let index = settings::cycle_index(
                    settings::FONT_FACES.len(),
                    settings::font_face_index(&self.config),
                    delta,
                );
                let (label, face) = settings::FONT_FACES[index];
                self.config.render.font_face = face.map(|name| name.to_string());
                self.apply_active_profile_font();
                if !self.profile_font_enabled {
                    self.set_status(format!("字体：{label}"));
                }
            }
            Row::Mouse => {
                self.config.render.mouse = !self.config.render.mouse;
                crate::platform::console::set_mouse_enabled(self.config.render.mouse);
                self.set_status(format!(
                    "鼠标上报：{}",
                    if self.config.render.mouse { "开" } else { "关" }
                ));
            }
            Row::CopyOnSelect => {
                self.config.behavior.copy_on_select = !self.config.behavior.copy_on_select;
                self.set_status(format!(
                    "选中即复制：{}",
                    if self.config.behavior.copy_on_select {
                        "开"
                    } else {
                        "关"
                    }
                ));
            }
            Row::ConfirmClose => {
                self.config.behavior.confirm_close = !self.config.behavior.confirm_close;
                self.set_status(format!(
                    "关闭标签确认：{}",
                    if self.config.behavior.confirm_close {
                        "开"
                    } else {
                        "关"
                    }
                ));
            }
            Row::ConfirmPaste => {
                self.config.behavior.confirm_multiline_paste =
                    !self.config.behavior.confirm_multiline_paste;
                self.set_status(format!(
                    "多行粘贴确认：{}",
                    if self.config.behavior.confirm_multiline_paste {
                        "开"
                    } else {
                        "关"
                    }
                ));
            }
            Row::FontSize => {
                let current = self.config.render.font_size.unwrap_or(16);
                let index = settings::cycle_index(
                    settings::FONT_SIZES.len(),
                    settings::nearest_index(&settings::FONT_SIZES, current),
                    delta,
                );
                let size = settings::FONT_SIZES[index];
                self.config.render.font_size = Some(size);
                self.apply_active_profile_font();
                if !self.profile_font_enabled {
                    self.set_status(format!("字号：{size}"));
                }
            }
            Row::ProfileFont => {
                let Some(profile_name) = self.current_profile().map(|p| p.name.clone()) else {
                    self.set_status("没有活动 profile".to_string());
                    return;
                };
                let current = self
                    .current_profile()
                    .and_then(|profile| profile.font_face.clone())
                    .map(|face| {
                        settings::FONT_FACES
                            .iter()
                            .position(|(_, preset)| {
                                preset.map(|preset| preset == face.as_str()).unwrap_or(false)
                            })
                            .unwrap_or(0)
                    })
                    .unwrap_or(0);
                let index = settings::cycle_index(settings::FONT_FACES.len(), current, delta);
                let face = settings::FONT_FACES
                    .get(index)
                    .and_then(|(_, face)| *face)
                    .map(|face| face.to_string());
                if let Some(profile) = self.current_profile_mut() {
                    profile.font_face = face;
                }
                self.apply_active_profile_font();
                self.set_status(format!("profile「{profile_name}」字体已更新"));
            }
            Row::ProfileFontSize => {
                let Some(profile_name) = self.current_profile().map(|p| p.name.clone()) else {
                    self.set_status("没有活动 profile".to_string());
                    return;
                };
                let current = self.current_profile().and_then(|profile| profile.font_size);
                let current = current
                    .map(|size| settings::nearest_index(&settings::FONT_SIZES, size) + 1)
                    .unwrap_or(0);
                let index =
                    settings::cycle_index(settings::FONT_SIZES.len() + 1, current, delta);
                let size = index
                    .checked_sub(1)
                    .and_then(|index| settings::FONT_SIZES.get(index))
                    .copied();
                if let Some(profile) = self.current_profile_mut() {
                    profile.font_size = size;
                }
                self.apply_active_profile_font();
                self.set_status(format!("profile「{profile_name}」字号已更新"));
            }
            Row::ProfileGradient => {
                let current = self
                    .current_profile()
                    .map(|profile| profile.gradient)
                    .unwrap_or_default();
                let index = settings::cycle_index(
                    settings::PROFILE_GRADIENTS.len(),
                    settings::profile_gradient_index(current),
                    delta,
                );
                let value = settings::PROFILE_GRADIENTS[index];
                if let Some(profile) = self.current_profile_mut() {
                    profile.gradient = value;
                }
                self.set_status(format!(
                    "profile 渐变：{}",
                    settings::profile_gradient_name(value)
                ));
            }
            Row::ProfileGradientPalette => {
                let current = self
                    .current_profile()
                    .and_then(|profile| settings::profile_palette_index(profile))
                    .unwrap_or(0);
                let index = settings::cycle_index(settings::PALETTES.len(), current, delta);
                let (top, bottom) = settings::profile_palette_colors(index);
                if let Some(profile) = self.current_profile_mut() {
                    profile.gradient_top = top;
                    profile.gradient_bottom = bottom;
                }
                self.set_status(format!("profile 渐变配色：{}", settings::PALETTES[index].0));
            }
            Row::ProfileTabColor => {
                let current = self
                    .current_profile()
                    .and_then(|profile| profile.tab_color);
                let index = settings::cycle_index(
                    settings::TAB_COLORS.len() + 1,
                    settings::tab_color_index(current),
                    delta,
                );
                let color = settings::tab_color_at(index);
                if let Some(profile) = self.current_profile_mut() {
                    profile.tab_color = color;
                }
                self.set_status(format!(
                    "profile 标签色：{}",
                    settings::tab_color_name(color)
                ));
            }
            Row::Scrollback => {
                let index = settings::cycle_index(
                    settings::SCROLLBACKS.len(),
                    settings::nearest_index(&settings::SCROLLBACKS, self.config.scrollback),
                    delta,
                );
                let rows = settings::SCROLLBACKS[index];
                self.config.scrollback = rows;
                for pane in self.panes.values_mut() {
                    pane.screen.set_history_limit(rows);
                    pane.scroll_offset = pane.scroll_offset.min(pane.screen.history_len());
                }
                self.set_status(format!("回看行数：{rows}"));
            }
            Row::BackgroundImage => {
                // 选项 = 「无」+ backgrounds 文件夹里的图片；手输的路径若不在
                // 列表里，先插到「无」后面，避免循环时丢掉当前值。
                let current = self.config.render.background_image.clone();
                let files = Config::background_files();
                let mut options: Vec<Option<String>> = vec![None];
                if let Some(name) = current.as_ref() {
                    if !files.iter().any(|file| file == name) {
                        options.push(Some(name.clone()));
                    }
                }
                options.extend(files.into_iter().map(Some));
                let index = options
                    .iter()
                    .position(|option| *option == current)
                    .unwrap_or(0);
                let index = settings::cycle_index(options.len(), index, delta);
                let choice = options[index].clone();
                self.config.render.background_image = choice.clone();
                self.background = None;
                match choice {
                    Some(name) => self.set_status(format!("背景图片：{name}")),
                    None => self.set_status("背景图片：无".to_string()),
                }
            }
            Row::BackgroundFit => {
                const FITS: [crate::image::Fit; 4] = [
                    crate::image::Fit::Cover,
                    crate::image::Fit::Contain,
                    crate::image::Fit::Stretch,
                    crate::image::Fit::Tile,
                ];
                let current = self.config.render.background_fit;
                let index = FITS.iter().position(|fit| *fit == current).unwrap_or(0);
                let next = FITS[settings::cycle_index(FITS.len(), index, delta)];
                self.config.render.background_fit = next;
                self.set_status(format!("图片适配方式：{}（{}）", next.label(), next.name()));
            }
            Row::BackgroundDim => {
                let current = self.config.render.background_dim as i32;
                let next = (current + delta * 5).clamp(0, 100) as u8;
                self.config.render.background_dim = next;
                self.set_status(format!("图片压暗：{next}%"));
            }
            Row::BackgroundBlur => {
                let current = self.config.render.background_blur as i32;
                let next = (current + delta).clamp(0, 20) as u8;
                self.config.render.background_blur = next;
                self.background = None;
                self.set_status(format!(
                    "背景模糊：{}",
                    if next == 0 {
                        "关".to_string()
                    } else {
                        format!("{next}")
                    }
                ));
            }
            Row::BackgroundOpacity => {
                let current = self.config.render.background_image_opacity as i32;
                let next = (current + delta * 5).clamp(0, 100) as u8;
                self.config.render.background_image_opacity = next;
                self.set_status(format!("图片不透明度：{next}%"));
            }
            Row::WindowOpacity => {
                let current = self.config.gui.opacity as i32;
                let next = (current + delta * 5).clamp(30, 100) as u8;
                self.config.gui.opacity = next;
                // GUI 在 Frame.full 时应用不透明度；置位后下一帧生效。
                self.needs_full = true;
                self.set_status(format!("窗口不透明度：{next}%"));
            }
            Row::Backdrop => {
                const MODES: [crate::config::Backdrop; 3] = [
                    crate::config::Backdrop::None,
                    crate::config::Backdrop::Mica,
                    crate::config::Backdrop::Acrylic,
                ];
                let current = self.config.gui.backdrop;
                let index = MODES.iter().position(|mode| *mode == current).unwrap_or(0);
                let next = MODES[settings::cycle_index(MODES.len(), index, delta)];
                self.config.gui.backdrop = next;
                self.needs_full = true;
                self.set_status(format!("背景板：{}", next.name()));
            }
            Row::Language => {
                let current = match self.config.gui.language {
                    crate::config::Language::Zh => 0,
                    crate::config::Language::En => 1,
                };
                let index = settings::cycle_index(2, current, delta);
                self.config.gui.language = if index == 0 {
                    crate::config::Language::Zh
                } else {
                    crate::config::Language::En
                };
                self.needs_full = true;
            }
            Row::TabPosition => {
                const POSITIONS: [crate::config::TabPosition; 2] = [
                    crate::config::TabPosition::Top,
                    crate::config::TabPosition::Left,
                ];
                let current = self.config.gui.tab_position;
                let index = POSITIONS
                    .iter()
                    .position(|position| *position == current)
                    .unwrap_or(0);
                let next = POSITIONS[settings::cycle_index(POSITIONS.len(), index, delta)];
                self.config.gui.tab_position = next;
                self.needs_full = true;
                self.sync_layout();
                self.set_status(format!(
                    "标签栏位置：{}",
                    if next == crate::config::TabPosition::Top {
                        "顶部"
                    } else {
                        "左侧"
                    }
                ));
            }
            Row::TabWidthMode => {
                const MODES: [crate::config::TabWidthMode; 3] = [
                    crate::config::TabWidthMode::Compact,
                    crate::config::TabWidthMode::Equal,
                    crate::config::TabWidthMode::Title,
                ];
                let current = self.config.gui.tab_width_mode;
                let index = MODES.iter().position(|mode| *mode == current).unwrap_or(0);
                let next = MODES[settings::cycle_index(MODES.len(), index, delta)];
                self.config.gui.tab_width_mode = next;
                self.needs_full = true;
                self.set_status(format!(
                    "标签宽度：{}",
                    match next {
                        crate::config::TabWidthMode::Compact => "按标题收缩",
                        crate::config::TabWidthMode::Equal => "等宽",
                        crate::config::TabWidthMode::Title => "固定窄宽",
                    }
                ));
            }
            Row::CursorBlink => {
                self.config.render.cursor_blink = !self.config.render.cursor_blink;
                self.set_status(format!(
                    "光标闪烁：{}",
                    if self.config.render.cursor_blink {
                        "开"
                    } else {
                        "关"
                    }
                ));
            }
            Row::LineHeight => {
                let presets = [100u16, 110, 120, 130, 140, 150, 160, 180];
                let current = presets
                    .iter()
                    .position(|value| *value == self.config.render.line_height)
                    .unwrap_or(2);
                let next = presets[settings::cycle_index(presets.len(), current, delta)];
                self.config.render.line_height = next;
                self.needs_full = true;
                self.set_status(format!("行高：{next}%"));
            }
            Row::CursorBlinkMs => {
                let presets = [300u16, 530, 800, 1200, 2000];
                let current = presets
                    .iter()
                    .position(|value| *value == self.config.render.cursor_blink_ms)
                    .unwrap_or(1);
                let next = presets[settings::cycle_index(presets.len(), current, delta)];
                self.config.render.cursor_blink_ms = next;
                self.set_status(format!("光标闪烁间隔：{next} ms"));
            }
            Row::TrimPaste => {
                self.config.behavior.trim_paste = !self.config.behavior.trim_paste;
                self.set_status(format!(
                    "粘贴去掉尾换行：{}",
                    if self.config.behavior.trim_paste {
                        "开"
                    } else {
                        "关"
                    }
                ));
            }
            Row::StartupMode => {
                self.config.behavior.startup_mode = match self.config.behavior.startup_mode {
                    StartupMode::Default => StartupMode::Maximized,
                    StartupMode::Maximized => StartupMode::Fullscreen,
                    StartupMode::Fullscreen => StartupMode::Focus,
                    StartupMode::Focus => StartupMode::Default,
                };
                self.set_status(format!(
                    "启动模式：{}",
                    match self.config.behavior.startup_mode {
                        StartupMode::Default => "普通窗口",
                        StartupMode::Maximized => "最大化",
                        StartupMode::Fullscreen => "全屏",
                        StartupMode::Focus => "专注模式",
                    }
                ));
            }
            // 动作行（Enter 执行）：左右键不改值。
            Row::ConfigFile
            | Row::FocusMode
            | Row::ExportTheme
            | Row::ThemesFolder
            | Row::ReloadThemes
            | Row::DefaultTerminal
            | Row::About => {}
        }
    }

    /// 设置面板里的「按 Enter 执行」动作。
    fn run_setting_action(&mut self, row: Row) {
        match row {
            Row::ConfigFile => {
                self.save_settings();
                self.overlay = None;
                self.open_config_file();
            }
            Row::StartupMode => {}
            Row::FocusMode => {
                self.overlay = None;
                self.save_settings();
                self.toggle_focus_mode();
            }
            Row::ExportTheme => {
                let name = self.current_scheme_name();
                let scheme = self.config.scheme(&name).cloned();
                match scheme {
                    Some(scheme) => match crate::config::export_theme(&scheme) {
                        Ok(path) => self.set_status(format!(
                            "已导出配色「{name}」：{}",
                            path.display()
                        )),
                        Err(e) => self.set_status(format!("导出配色失败：{e}")),
                    },
                    None => self.set_status(format!("找不到当前配色「{name}」")),
                }
            }
            Row::ThemesFolder => {
                let dir = crate::config::Config::themes_dir();
                let _ = std::fs::create_dir_all(&dir);
                let path = dir.display().to_string();
                if crate::platform::win32::shell_open(&path) {
                    self.set_status(format!("已打开主题目录：{path}"));
                } else {
                    self.set_status(format!("无法打开主题目录，请手动访问：{path}"));
                }
            }
            Row::ReloadThemes => {
                // 先落盘当前改动，重载后再刷新快照，Esc 不会回滚到重载前的主题列表。
                self.save_settings();
                self.reload_config();
                if let Some(Overlay::Settings(state)) = self.overlay.as_mut() {
                    state.snapshot = settings::Snapshot::capture(&self.config);
                }
                self.set_status("主题已重新加载".to_string());
            }
            Row::DefaultTerminal => {
                let Some(Overlay::Settings(state)) = self.overlay.take() else {
                    return;
                };
                self.overlay = Some(Overlay::DefaultTerminal {
                    settings: Some(state),
                });
            }
            Row::About => {
                let Some(Overlay::Settings(state)) = self.overlay.take() else {
                    return;
                };
                self.overlay = Some(Overlay::About {
                    settings: Some(state),
                });
            }
            _ => {}
        }
    }

    /// 用系统默认程序打开配置文件（快捷键绑定写在 `[[actions]]`）。
    fn open_config_file(&mut self) {
        let path = self.config_path.display().to_string();
        if crate::platform::win32::shell_open(&path) {
            self.set_status(format!("已打开配置：{path}"));
        } else {
            self.set_status(format!("无法自动打开配置，请手动编辑：{path}"));
        }
    }

    fn current_scheme_name(&self) -> String {
        self.focused_pane()
            .map(|pane| pane.scheme.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Campbell".to_string())
    }

    fn cycle_scheme(&mut self, delta: i32) {
        let names: Vec<String> = self
            .config
            .color_schemes
            .iter()
            .map(|scheme| scheme.name.clone())
            .collect();
        if names.is_empty() {
            return;
        }
        let current = names
            .iter()
            .position(|name| *name == self.current_scheme_name())
            .unwrap_or(0);
        let index = settings::cycle_index(names.len(), current, delta);
        let name = names[index].clone();
        for profile in &mut self.config.profiles {
            profile.color_scheme = Some(name.clone());
        }
        self.reapply_schemes();
        self.set_status(format!("配色方案：{name}"));
    }

    /// 按配置重建每个窗格的配色（切主题、取消设置时用）。
    fn reapply_schemes(&mut self) {
        let config = self.config.clone();
        for pane in self.panes.values_mut() {
            if let Some(profile) = config.profile(&pane.profile) {
                pane.scheme = config.scheme_for_profile(profile);
            }
        }
        self.needs_full = true;
    }

    /// 关闭设置；`revert` 为真时按快照回滚（Esc）。
    fn close_settings(&mut self, revert: bool) {
        let Some(Overlay::Settings(state)) = self.overlay.take() else {
            return;
        };
        if revert {
            state.snapshot.restore(&mut self.config);
            self.reapply_schemes();
            self.apply_active_profile_font();
            crate::platform::console::set_mouse_enabled(self.config.render.mouse);
            let scrollback = self.config.scrollback;
            for pane in self.panes.values_mut() {
                pane.screen.set_history_limit(scrollback);
            }
            self.background = None;
            // 标签栏位置 / 语言等可能已改过，回滚后重排窗格。
            self.sync_layout();
            self.needs_full = true;
            self.set_status("设置已取消".to_string());
        }
    }

    /// 把设置写回配置文件（只改相关键，保留注释与自定义内容）。
    fn save_settings(&mut self) {
        let mut edits: Vec<ConfigEdit> = Vec::new();
        for profile in &self.config.profiles {
            let name = profile.name.clone();
            if let Some(scheme) = &profile.color_scheme {
                edits.push(ConfigEdit::ProfileScheme(name.clone(), scheme.clone()));
            }
            match &profile.font_face {
                Some(face) => {
                    edits.push(ConfigEdit::ProfileRender(
                        name.clone(),
                        "font_face",
                        quote_toml(face),
                    ));
                }
                None => edits.push(ConfigEdit::RemoveProfileRender(name.clone(), "font_face")),
            }
            match profile.font_size {
                Some(size) => edits.push(ConfigEdit::ProfileRender(
                    name.clone(),
                    "font_size",
                    size.to_string(),
                )),
                None => edits.push(ConfigEdit::RemoveProfileRender(name.clone(), "font_size")),
            }
            match profile.gradient {
                GradientOverride::Inherit => {
                    edits.push(ConfigEdit::RemoveProfileRender(name.clone(), "gradient"))
                }
                GradientOverride::Off => edits.push(ConfigEdit::ProfileRender(
                    name.clone(),
                    "gradient",
                    "\"off\"".to_string(),
                )),
                GradientOverride::Dir(dir) => {
                    let value = match dir {
                        crate::render::GradientDir::Vertical => "vertical",
                        crate::render::GradientDir::Horizontal => "horizontal",
                        crate::render::GradientDir::Diagonal => "diagonal",
                    };
                    edits.push(ConfigEdit::ProfileRender(
                        name.clone(),
                        "gradient",
                        format!("\"{value}\""),
                    ));
                }
            }
            for (key, value) in [
                ("gradient_top", profile.gradient_top),
                ("gradient_bottom", profile.gradient_bottom),
                ("tab_color", profile.tab_color),
            ] {
                match value {
                    Some(Color::Rgb(r, g, b)) => edits.push(ConfigEdit::ProfileRender(
                        name.clone(),
                        key,
                        format!("\"#{r:02X}{g:02X}{b:02X}\""),
                    )),
                    _ => edits.push(ConfigEdit::RemoveProfileRender(name.clone(), key)),
                }
            }
        }
        edits.push(ConfigEdit::Root(
            "default_profile",
            format!("\"{}\"", self.config.default_profile),
        ));
        edits.push(ConfigEdit::Root(
            "scrollback",
            self.config.scrollback.to_string(),
        ));
        edits.push(ConfigEdit::Behavior(
            "copy_on_select",
            self.config.behavior.copy_on_select.to_string(),
        ));
        edits.push(ConfigEdit::Behavior(
            "confirm_close",
            self.config.behavior.confirm_close.to_string(),
        ));
        edits.push(ConfigEdit::Behavior(
            "confirm_multiline_paste",
            self.config.behavior.confirm_multiline_paste.to_string(),
        ));
        edits.push(ConfigEdit::Gui(
            "opacity",
            self.config.gui.opacity.to_string(),
        ));
        edits.push(ConfigEdit::Gui(
            "backdrop",
            format!("\"{}\"", self.config.gui.backdrop.name()),
        ));
        edits.push(ConfigEdit::Gui(
            "language",
            format!(
                "\"{}\"",
                match self.config.gui.language {
                    crate::config::Language::Zh => "zh",
                    crate::config::Language::En => "en",
                }
            ),
        ));
        edits.push(ConfigEdit::Gui(
            "tab_position",
            format!(
                "\"{}\"",
                match self.config.gui.tab_position {
                    crate::config::TabPosition::Top => "top",
                    crate::config::TabPosition::Left => "left",
                }
            ),
        ));
        edits.push(ConfigEdit::Gui(
            "tab_width_mode",
            format!(
                "\"{}\"",
                match self.config.gui.tab_width_mode {
                    crate::config::TabWidthMode::Compact => "compact",
                    crate::config::TabWidthMode::Equal => "equal",
                    crate::config::TabWidthMode::Title => "title",
                }
            ),
        ));
        edits.push(ConfigEdit::Render(
            "cursor_blink",
            self.config.render.cursor_blink.to_string(),
        ));
        edits.push(ConfigEdit::Render(
            "line_height",
            self.config.render.line_height.to_string(),
        ));
        edits.push(ConfigEdit::Render(
            "cursor_blink_ms",
            self.config.render.cursor_blink_ms.to_string(),
        ));
        edits.push(ConfigEdit::Behavior(
            "trim_paste",
            self.config.behavior.trim_paste.to_string(),
        ));
        edits.push(ConfigEdit::Behavior(
            "startup_mode",
            format!(
                "\"{}\"",
                match self.config.behavior.startup_mode {
                    StartupMode::Default => "default",
                    StartupMode::Maximized => "maximized",
                    StartupMode::Fullscreen => "fullscreen",
                    StartupMode::Focus => "focus",
                }
            ),
        ));
        edits.push(ConfigEdit::Render(
            "mouse",
            self.config.render.mouse.to_string(),
        ));
        match &self.config.render.font_face {
            Some(face) => edits.push(ConfigEdit::Render("font_face", format!("\"{face}\""))),
            None => edits.push(ConfigEdit::RemoveRender("font_face")),
        }
        let truecolor = match self.config.render.truecolor {
            TrueColorMode::Auto => "auto",
            TrueColorMode::Always => "always",
            TrueColorMode::Never => "never",
        };
        edits.push(ConfigEdit::Render("truecolor", format!("\"{truecolor}\"")));
        let gradient = match self.config.render.gradient {
            None => "off",
            Some(crate::render::GradientDir::Vertical) => "vertical",
            Some(crate::render::GradientDir::Horizontal) => "horizontal",
            Some(crate::render::GradientDir::Diagonal) => "diagonal",
        };
        edits.push(ConfigEdit::Render("gradient", format!("\"{gradient}\"")));
        for (key, value) in [
            ("gradient_top", self.config.render.gradient_top),
            ("gradient_bottom", self.config.render.gradient_bottom),
        ] {
            match value {
                Some(Color::Rgb(r, g, b)) => {
                    edits.push(ConfigEdit::Render(key, format!("\"#{r:02X}{g:02X}{b:02X}\"")))
                }
                _ => edits.push(ConfigEdit::RemoveRender(key)),
            }
        }
        if let Some(size) = self.config.render.font_size {
            edits.push(ConfigEdit::Render("font_size", size.to_string()));
        }
        match &self.config.render.background_image {
            Some(name) => edits.push(ConfigEdit::Render("background_image", quote_toml(name))),
            None => {
                edits.push(ConfigEdit::RemoveRender("background_image"));
                edits.push(ConfigEdit::RemoveRender("background_fit"));
                edits.push(ConfigEdit::RemoveRender("background_dim"));
                edits.push(ConfigEdit::RemoveRender("background_image_opacity"));
            }
        }
        if self.config.render.background_image.is_some() {
            edits.push(ConfigEdit::Render(
                "background_fit",
                format!("\"{}\"", self.config.render.background_fit.name()),
            ));
            edits.push(ConfigEdit::Render(
                "background_dim",
                self.config.render.background_dim.to_string(),
            ));
            edits.push(ConfigEdit::Render(
                "background_blur",
                self.config.render.background_blur.to_string(),
            ));
            edits.push(ConfigEdit::Render(
                "background_image_opacity",
                self.config.render.background_image_opacity.to_string(),
            ));
        }
        match self.config.save_edits(&self.config_path, &edits) {
            Ok(()) => {
                // 刚写过的文件不需要再热重载
                self.config_mtime = std::fs::metadata(&self.config_path)
                    .and_then(|m| m.modified())
                    .ok();
                self.set_status(format!("设置已保存：{}", self.config_path.display()));
            }
            Err(e) => self.set_status(format!("保存设置失败：{e}")),
        }
    }

    fn setting_value(&self, row: Row) -> String {
        match row {
            Row::Scheme => self.current_scheme_name(),
            Row::DefaultProfile => self.config.default_profile.clone(),
            Row::Gradient => settings::gradient_name(self.config.render.gradient).to_string(),
            Row::GradientPalette => {
                settings::PALETTES[settings::palette_index(&self.config)].0.to_string()
            }
            Row::TrueColor => settings::truecolor_name(self.config.render.truecolor).to_string(),
            Row::FontFace => {
                settings::FONT_FACES[settings::font_face_index(&self.config)].0.to_string()
            }
            Row::FontSize => self
                .config
                .render
                .font_size
                .map(|size| size.to_string())
                .unwrap_or_else(|| "默认".to_string()),
            Row::ProfileFont => match self.current_profile().and_then(|p| p.font_face.clone()) {
                None => "继承".to_string(),
                Some(face) => settings::FONT_FACES
                    .iter()
                    .find(|(_, preset)| preset.map(|preset| preset == face.as_str()).unwrap_or(false))
                    .map(|(label, _)| label.to_string())
                    .unwrap_or(face),
            },
            Row::ProfileFontSize => self
                .current_profile()
                .and_then(|profile| profile.font_size)
                .map(|size| size.to_string())
                .unwrap_or_else(|| "继承".to_string()),
            Row::ProfileGradient => {
                let value = self
                    .current_profile()
                    .map(|profile| profile.gradient)
                    .unwrap_or_default();
                settings::profile_gradient_name(value).to_string()
            }
            Row::ProfileGradientPalette => match self
                .current_profile()
                .and_then(|profile| settings::profile_palette_index(profile))
            {
                Some(0) => "继承".to_string(),
                Some(index) => settings::PALETTES[index].0.to_string(),
                None => "自定义".to_string(),
            },
            Row::ProfileTabColor => settings::tab_color_name(
                self.current_profile().and_then(|profile| profile.tab_color),
            ),
            Row::Scrollback => self.config.scrollback.to_string(),
            Row::Mouse => if self.config.render.mouse { "开" } else { "关" }.to_string(),
            Row::CopyOnSelect => if self.config.behavior.copy_on_select {
                "开"
            } else {
                "关"
            }
            .to_string(),
            Row::ConfirmClose => if self.config.behavior.confirm_close {
                "开"
            } else {
                "关"
            }
            .to_string(),
            Row::ConfirmPaste => if self.config.behavior.confirm_multiline_paste {
                "开"
            } else {
                "关"
            }
            .to_string(),
            Row::BackgroundImage => match &self.config.render.background_image {
                None => "无".to_string(),
                Some(name) => {
                    let short = std::path::Path::new(name)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| name.clone());
                    // 尺寸直接用已解码的缓存，避免每帧重新读盘。
                    let size = self
                        .background
                        .as_ref()
                        .filter(|state| state.name == *name)
                        .and_then(|state| state.image.as_ref())
                        .map(|image| (image.width, image.height));
                    match size {
                        Some((width, height)) => format!("{short}（{width}×{height}）"),
                        None if Config::resolve_background(name).exists() => short,
                        None => format!("{short}（未找到）"),
                    }
                }
            },
            Row::BackgroundFit => self.config.render.background_fit.label().to_string(),
            Row::BackgroundDim => format!("{}%", self.config.render.background_dim),
            Row::BackgroundBlur => {
                if self.config.render.background_blur == 0 {
                    "关".to_string()
                } else {
                    self.config.render.background_blur.to_string()
                }
            }
            Row::BackgroundOpacity => {
                format!("{}%", self.config.render.background_image_opacity)
            }
            Row::WindowOpacity => format!("{}%", self.config.gui.opacity),
            Row::Backdrop => match self.config.gui.backdrop {
                crate::config::Backdrop::None => "无".to_string(),
                crate::config::Backdrop::Mica => "Mica".to_string(),
                crate::config::Backdrop::Acrylic => "亚克力".to_string(),
            },
            Row::ConfigFile => "Enter 打开".to_string(),
            Row::Language => match self.config.gui.language {
                crate::config::Language::Zh => "中文".to_string(),
                crate::config::Language::En => "English".to_string(),
            },
            Row::TabPosition => match self.config.gui.tab_position {
                crate::config::TabPosition::Top => "顶部".to_string(),
                crate::config::TabPosition::Left => "左侧".to_string(),
            },
            Row::TabWidthMode => match self.config.gui.tab_width_mode {
                crate::config::TabWidthMode::Compact => "按标题收缩".to_string(),
                crate::config::TabWidthMode::Equal => "等宽".to_string(),
                crate::config::TabWidthMode::Title => "固定窄宽".to_string(),
            },
            Row::CursorBlink => if self.config.render.cursor_blink {
                "开"
            } else {
                "关"
            }
            .to_string(),
            Row::LineHeight => format!("{}%", self.config.render.line_height),
            Row::CursorBlinkMs => format!("{} ms", self.config.render.cursor_blink_ms),
            Row::TrimPaste => if self.config.behavior.trim_paste {
                "开"
            } else {
                "关"
            }
            .to_string(),
            Row::StartupMode => match self.config.behavior.startup_mode {
                StartupMode::Default => "普通窗口".to_string(),
                StartupMode::Maximized => "最大化".to_string(),
                StartupMode::Fullscreen => "全屏".to_string(),
                StartupMode::Focus => "专注模式".to_string(),
            },
            Row::FocusMode => if self.focus_mode {
                "已开启（Enter 退出）"
            } else {
                "Enter 进入"
            }
            .to_string(),
            Row::ExportTheme | Row::ThemesFolder | Row::ReloadThemes => "Enter 执行".to_string(),
            Row::DefaultTerminal => {
                let current = crate::platform::integration::current_default_terminal().label();
                let state = if crate::platform::integration::integrated() {
                    "已集成"
                } else {
                    "未集成"
                };
                format!("{current} · scterm {state}")
            }
            Row::About => format!("v{}", env!("CARGO_PKG_VERSION")),
        }
    }

    fn refresh_search(&mut self) {
        let Some(Overlay::Search(state)) = &self.overlay else {
            return;
        };
        let query = state.query.clone();
        let options = state.options();
        let rows = match self.focused_pane() {
            Some(pane) => collect_rows(pane),
            None => return,
        };
        let (matches, error) = match search::find_matches_ex(&rows, &query, options) {
            Ok(matches) => (matches, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let mut previews = vec![String::new(); matches.len()];
        for (i, hit) in matches.iter().enumerate().take(search::PREVIEW_LIMIT) {
            if let Some(row) = rows.get(hit.row) {
                previews[i] = row.iter().collect::<String>().trim_end().to_string();
            }
        }
        if let Some(Overlay::Search(state)) = &mut self.overlay {
            state.matches = matches;
            state.previews = previews;
            state.error = error;
            state.current = 0;
        }
        let hit = match &self.overlay {
            Some(Overlay::Search(s)) => s.current_hit(),
            _ => None,
        };
        self.focus_search_hit(hit);
    }

    fn focus_search_hit(&mut self, hit: Option<search::MatchHit>) {
        let Some(hit) = hit else {
            return;
        };
        if let Some(pane) = self.focused_pane_mut() {
            let visible = pane.screen.rows.max(1);
            let total = pane.screen.history_len() + pane.screen.rows;
            let offset = total.saturating_sub(visible + hit.row);
            pane.scroll_offset = offset.min(pane.screen.history_len());
        }
    }

    // ---------- 动作 ----------

    /// 记录最近动作（命令面板置顶排序用；忽略面板自身与退出）。
    fn record_recent(&mut self, action: Action) {
        if matches!(
            action,
            Action::CommandPalette | Action::Search | Action::Quit
        ) {
            return;
        }
        self.recent_actions.retain(|item| *item != action);
        self.recent_actions.insert(0, action);
        self.recent_actions.truncate(8);
    }

    pub fn execute(&mut self, action: Action) {
        self.record_recent(action);
        match action {
            Action::NewTab => self.new_tab(),
            Action::NewTabWithProfile => {
                if !self.config.profiles.is_empty() {
                    self.overlay = Some(Overlay::ProfilePicker { selected: 0 });
                }
            }
            Action::CloseTab => self.close_tab(),
            Action::NextTab => self.next_tab(),
            Action::PrevTab => self.prev_tab(),
            Action::SelectTab(index) => {
                if index < self.tabs.len() {
                    self.activate_tab(index);
                }
            }
            Action::LastTab => {
                if !self.tabs.is_empty() {
                    self.activate_tab(self.tabs.len() - 1);
                }
            }
            Action::RenameTab => {
                let current = self
                    .active_tab()
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                self.overlay = Some(Overlay::Rename { text: current });
            }
            Action::RenameWindow => {
                let current = self
                    .window_name
                    .clone()
                    .unwrap_or_else(|| "scterm".to_string());
                self.overlay = Some(Overlay::WindowName { text: current });
            }
            Action::DuplicateTab => self.duplicate_tab(),
            Action::MoveTabLeft => self.shift_tab(-1),
            Action::MoveTabRight => self.shift_tab(1),
            Action::CloseOtherTabs => self.close_other_tabs(),
            Action::CloseTabsToRight => self.close_tabs_to_right(),
            Action::CommandHistory => self.open_command_history(),
            Action::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                self.needs_full = true;
                self.set_status(if self.fullscreen {
                    "全屏模式（F11 退出）"
                } else {
                    "已退出全屏"
                }.to_string());
            }
            Action::NewWindow => self.spawn_new_window(),
            Action::ToggleFocusMode => self.toggle_focus_mode(),
            Action::SplitPane(axis) => self.split_focused(axis),
            Action::ClosePane => self.close_focused_pane(),
            Action::FocusPane(dir) => self.focus_direction(dir),
            Action::TogglePaneZoom => self.toggle_pane_zoom(),
            Action::ToggleBroadcast => {
                let message = self
                    .tabs
                    .get_mut(self.active)
                    .map(|tab| {
                        tab.broadcast = !tab.broadcast;
                        if tab.broadcast {
                            "广播输入已开启：键盘输入会发给本标签所有窗格".to_string()
                        } else {
                            "广播输入已关闭".to_string()
                        }
                    });
                if let Some(message) = message {
                    self.set_status(message);
                }
            }
            Action::ToggleReadOnly => {
                self.read_only = !self.read_only;
                self.set_status(
                    if self.read_only {
                        "只读模式：输入不会送到程序（仍可选择/复制）"
                    } else {
                        "只读模式已关闭"
                    }
                    .to_string(),
                );
            }
            Action::ToggleAlwaysOnTop => {
                self.always_on_top = !self.always_on_top;
                self.set_status(
                    if self.always_on_top {
                        "窗口已置顶"
                    } else {
                        "窗口已取消置顶"
                    }
                    .to_string(),
                );
            }
            Action::SwapPane(dir) => self.swap_focused_pane(dir),
            Action::MovePaneToNewTab => self.move_focused_pane_to_new_tab(),
            Action::TearOffTab => self.tear_off_tab(self.active),
            Action::ResizePane(dir) => self.resize_focused_pane(dir),
            Action::CommandPalette => {
                self.overlay = Some(Overlay::Palette(PaletteState::new()));
            }
            Action::Settings => {
                self.overlay = Some(Overlay::Settings(SettingsState::new(&self.config)));
            }
            Action::Search => {
                self.overlay = Some(Overlay::Search(SearchState::new()));
            }
            Action::MarkMode => self.toggle_mark_mode(),
            Action::SelectAll => self.select_all(),
            Action::ToggleBlockSelection => {
                self.block_select_mode = !self.block_select_mode;
                self.set_status(
                    if self.block_select_mode {
                        "矩形选择模式：拖动按矩形选区"
                    } else {
                        "矩形选择模式已关闭"
                    }
                    .to_string(),
                );
            }
            Action::ExportBuffer => self.export_buffer(),
            Action::ViewImage => {
                if self.view_image.is_some() {
                    self.close_image();
                } else {
                    self.overlay = Some(Overlay::ImagePath { text: String::new() });
                }
            }
            Action::ScrollUp => self.scroll_focused(1),
            Action::ScrollDown => self.scroll_focused(-1),
            Action::ScrollPageUp => {
                let step = self.content_rect().h.saturating_sub(2).max(1) as isize;
                self.scroll_focused(step);
            }
            Action::ScrollPageDown => {
                let step = self.content_rect().h.saturating_sub(2).max(1) as isize;
                self.scroll_focused(-step);
            }
            Action::ScrollBottom => self.scroll_to_bottom(),
            Action::PromptUp => self.jump_prompt(true),
            Action::PromptDown => self.jump_prompt(false),
            Action::PromptFirst => self.jump_prompt_edge(true),
            Action::PromptLast => self.jump_prompt_edge(false),
            Action::Copy => self.copy_selection(),
            Action::Paste => self.paste_clipboard(),
            Action::IncreaseFontSize => self.zoom_font(1),
            Action::DecreaseFontSize => self.zoom_font(-1),
            Action::ResetFontSize => self.zoom_font(0),
            Action::TabSwitcher => {
                self.overlay = Some(Overlay::TabSwitcher {
                    selected: self.active,
                })
            }
            Action::MarkScreen => self.toggle_mark_screen(),
            Action::NextMark => self.jump_mark(1),
            Action::PrevMark => self.jump_mark(-1),
            Action::ReloadConfig => self.reload_config(),
            Action::About => {
                self.overlay = Some(Overlay::About { settings: None });
            }
            Action::DefaultTerminal => {
                self.overlay = Some(Overlay::DefaultTerminal { settings: None });
            }
            Action::Quit => self.quit = true,
        }
    }

    /// Ctrl+Shift+V：把剪贴板文本发给聚焦窗格（应用开启括号粘贴时自动包裹）。
    ///
    /// 含换行的内容先弹确认（`behavior.confirm_multiline_paste`），避免误执行多行命令。
    fn paste_clipboard(&mut self) {
        let Some(text) = crate::platform::clipboard::get_text() else {
            self.set_status("剪贴板中没有文本".to_string());
            return;
        };
        let normalized = crate::platform::clipboard::normalize_newlines(&text);
        // trimPaste：去掉结尾换行，避免粘贴后立刻执行上一条命令。
        let normalized = if self.config.behavior.trim_paste {
            trim_trailing_newlines(&normalized).to_string()
        } else {
            normalized
        };
        if normalized.is_empty() {
            self.set_status("剪贴板内容为空白".to_string());
            return;
        }
        let bracketed = self
            .focused_pane()
            .map(|pane| pane.screen.bracketed_paste)
            .unwrap_or(false);
        if self.config.behavior.confirm_multiline_paste && normalized.contains('\n') {
            let lines = normalized.lines().count().max(1);
            let preview: String = normalized
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(48)
                .collect();
            self.overlay = Some(Overlay::Confirm {
                prompt: format!("粘贴 {lines} 行？首行：{preview}"),
                action: ConfirmAction::Paste {
                    text: normalized,
                    bracketed,
                },
            });
            return;
        }
        self.send_paste(normalized, bracketed);
    }

    fn send_paste(&mut self, normalized: String, bracketed: bool) {
        let mut bytes = Vec::new();
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(normalized.as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        let pane_id = self.focused_pane_id();
        if let Some(pane) = self.focused_pane_mut() {
            pane.scroll_offset = 0;
        }
        let data = msg::PaneData {
            pane_id,
            data: bytes,
        };
        let _ = self.tx.send(proto::encode(FrameType::Input, &data.encode()));
        self.set_status(format!("已粘贴 {} 个字符", normalized.chars().count()));
    }

    /// 把字节送到指定窗格（剪贴板回复等非聚焦场景用）。
    fn send_pane_bytes_to(&mut self, pane_id: u32, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let data = msg::PaneData {
            pane_id,
            data: bytes,
        };
        let _ = self.tx.send(proto::encode(FrameType::Input, &data.encode()));
    }

    pub fn reload_config(&mut self) {
        let config = Config::load();
        let (registry, mut warnings) = Registry::from_config(&config.action_bindings);
        warnings.extend(config.warnings.clone());
        for pane in self.panes.values_mut() {
            pane.scheme = config
                .profile(&pane.profile)
                .map(|p| config.scheme_for_profile(p))
                .unwrap_or_default();
            pane.screen.set_history_limit(config.scrollback);
            pane.scroll_offset = pane.scroll_offset.min(pane.screen.history_len());
        }
        self.config = config;
        self.registry = registry;
        self.warnings = warnings;
        self.background = None;
        self.config_mtime = std::fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();
        self.needs_full = true;
        self.set_status("配置已重载".to_string());
        self.apply_active_profile_font();
    }

    // ---------- 绘制 ----------

    /// 合成一帧画布，与宿主终端的表现形式无关。
    pub fn compose(&mut self) -> Frame {
        self.tick();
        let cols = self.cols.max(1);
        let rows = self.rows.max(1);
        let mut canvas = vec![Cell::default(); cols * rows];

        self.draw_tab_bar(&mut canvas, cols);
        self.draw_panes(&mut canvas, cols, rows);
        self.draw_status_bar(&mut canvas, cols);
        let (overlay_caret, overlay_panel) = self.draw_overlay(&mut canvas, cols, rows);
        let cursor = self.cursor_position(cols, rows);
        // 记录哪些格子用的是默认背景：GUI 需要跳过它们的填色，露出背景图。
        let default_bg: Vec<bool> = canvas
            .iter()
            .map(|cell| cell.attrs.bg == Color::Default)
            .collect();

        let mut scheme = self
            .focused_pane()
            .map(|p| p.scheme.clone())
            .unwrap_or_default();
        // 未聚焦外观：窗口失去焦点时按 profile 的 `unfocused_scheme` 换配色。
        if !self.window_focused {
            if let Some(name) = self.current_profile().and_then(|p| p.unfocused_scheme.clone()) {
                if let Some(unfocused) = self.config.scheme(&name) {
                    scheme = unfocused.clone();
                }
            }
        }
        // OSC 4/10/11/12 覆盖：程序显式指定调色板或默认前景/背景/光标色时优先。
        let (foreground, background, palette, cursor_color) = self
            .focused_pane()
            .map(|pane| {
                let mut foreground = scheme.foreground;
                let mut background = scheme.background;
                if let Some(color) = pane.screen.default_fg {
                    foreground = Some(color);
                }
                if let Some(color) = pane.screen.default_bg {
                    background = Some(color);
                }
                let mut palette = scheme.ansi;
                if !pane.screen.palette_overrides.is_empty() {
                    let mut table = palette.unwrap_or_default();
                    for (index, color) in &pane.screen.palette_overrides {
                        if let Some(slot) = table.get_mut(*index as usize) {
                            *slot = *color;
                        }
                    }
                    palette = Some(table);
                }
                (
                    foreground,
                    background,
                    palette,
                    pane.screen.cursor_color.or(scheme.cursor),
                )
            })
            .unwrap_or((
                scheme.foreground,
                scheme.background,
                scheme.ansi,
                scheme.cursor,
            ));
        let base = match background {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => (0x0C, 0x0C, 0x0C),
        };
        let style = FrameStyle {
            foreground,
            background,
            palette,
            truecolor: self.truecolor_enabled(),
            gradient: self.background_gradient(self.current_profile(), &scheme),
            base,
            cursor: cursor_color,
        };
        // 渐变背景：把默认背景换成按位置取色的背景。必须写进画布，
        // 否则空白单元格与上一帧相同、不会被重画，渐变就只剩有文字的地方。
        let gradient = style.gradient;
        self.refresh_background(cols, rows);
        let (_, _, opacity, dim, _) = self.effective_background();
        let image = self
            .background
            .as_ref()
            .filter(|state| !state.sampled.is_empty())
            .map(|state| (state.sampled.as_slice(), opacity, dim));
        if gradient.is_some() || image.is_some() {
            apply_background(&mut canvas, cols, rows, gradient.as_ref(), base, image);
        }
        let background = self.background.as_ref().and_then(|state| {
            state.image.as_ref().map(|image| {
                crate::render::frame::BackgroundLayer {
                    image: image.clone(),
                    opacity,
                    dim,
                    fit: state.fit,
                }
            })
        });

        let shape = self
            .focused_pane()
            .map(|p| p.screen.cursor_shape)
            .unwrap_or(0);
        let full = std::mem::replace(&mut self.needs_full, false);
        let image = self.view_image.as_ref().map(|view| crate::render::frame::ImageLayer {
            image: view.image.clone(),
            offset: view.offset,
            scale: view.scale,
        });
        let terminal_images = self.visible_terminal_images();
        let tab_bar = self.tab_bar_layer();
        let overlay = overlay_panel.map(|rect| crate::render::frame::OverlayLayer {
            rect: (rect.x, rect.y, rect.w, rect.h),
            dim: self.overlay_dim(),
        });
        let scrollbars = self.scrollbar_layers();
        Frame {
            cells: canvas,
            cols,
            rows,
            cursor,
            // 覆盖层里的文本框优先：输入法组字条与候选窗要贴着它。
            ime_anchor: overlay_caret.or(cursor),
            cursor_shape: shape,
            full,
            title: self.window_title(),
            style,
            image,
            background,
            default_bg,
            terminal_images,
            tab_bar,
            overlay,
            scrollbars,
            cursor_hollow: !self.window_focused,
        }
    }

    /// 当前标签页里可见的 Sixel 内嵌图片，换算成整帧的单元格坐标。
    fn visible_terminal_images(&self) -> Vec<crate::render::frame::TerminalImageLayer> {
        let Some((panes, _)) = self.pane_layout() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, rect) in &panes {
            let Some(pane) = self.panes.get(id) else {
                continue;
            };
            if pane.screen.images.is_empty() || rect.w == 0 || rect.h == 0 {
                continue;
            }
            let start = pane_start_row(pane, *rect);
            let clip = (rect.x as i32, rect.y as i32, rect.w as i32, rect.h as i32);
            // z 序：z 小的先画，后画的盖在上面。
            for image in pane.screen.images_in_z_order() {
                let y_cell = rect.y as isize + image.row as isize - start as isize;
                // 锚点已经滚出可视区就跳过（高度按图片像素算不出字符行，用 1 行粗筛）。
                if y_cell + 1 <= rect.y as isize || y_cell >= rect.bottom() as isize {
                    continue;
                }
                // Kitty 动画：按时间取当前帧。
                let frame = pane.screen.image_at(image);
                out.push(crate::render::frame::TerminalImageLayer {
                    image: frame.clone(),
                    x_cell: rect.x as i32 + image.col as i32,
                    y_cell: y_cell as i32,
                    target_cells: match (image.cols, image.rows) {
                        (None, None) => None,
                        (Some(cols), Some(rows)) => Some((cols, rows)),
                        (Some(cols), None) => Some((
                            cols,
                            crate::image::rows_for_columns(&frame, cols).max(1),
                        )),
                        (None, Some(rows)) => {
                            let width = frame.width.max(1) as f64;
                            let height = frame.height.max(1) as f64;
                            let cols = (rows as f64 * width / height * 2.0).round() as usize;
                            Some((cols.max(1), rows))
                        }
                    },
                    clip,
                });
            }
        }
        out
    }

    /// 差分成 VT 字节（单测与 conhost 后端兼容用；每次调用都是一次整屏重绘）。
    #[allow(dead_code)]
    pub fn paint(&mut self) -> Vec<u8> {
        let frame = self.compose();
        let mut renderer = Renderer::new();
        renderer.set_scheme(
            frame.style.foreground,
            frame.style.background,
            frame.style.palette,
        );
        renderer.set_truecolor(frame.style.truecolor);
        renderer.paint(
            &frame.cells,
            frame.cols,
            frame.rows,
            frame.cursor,
            frame.cursor_shape,
        )
    }

    pub fn truecolor_enabled(&self) -> bool {
        use crate::config::TrueColorMode;
        match self.config.render.truecolor {
            TrueColorMode::Always => true,
            TrueColorMode::Never => false,
            TrueColorMode::Auto => true,
        }
    }

    /// 由配置、profile 覆盖与配色方案生成本次的背景渐变。
    ///
    /// 控制台只能给单元格上色，所以是逐行（或逐列）的阶梯式平滑渐变；
    /// profile 未写的键沿用全局 `[render]`，默认从配色背景「顶部微亮」过渡到「底部更深」。
    fn background_gradient(
        &self,
        profile: Option<&Profile>,
        scheme: &crate::config::ColorScheme,
    ) -> Option<Gradient> {
        let dir = match profile.map(|profile| profile.gradient) {
            Some(GradientOverride::Off) => None,
            Some(GradientOverride::Dir(dir)) => Some(dir),
            Some(GradientOverride::Inherit) | None => self.config.render.gradient,
        };
        let dir = dir?;
        let base = match scheme.background {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => (0x0C, 0x0C, 0x0C),
        };
        let profile_top = profile.and_then(|profile| profile.gradient_top);
        let profile_bottom = profile.and_then(|profile| profile.gradient_bottom);
        let from = match profile_top.or(self.config.render.gradient_top) {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => tint(base, 255, 0.14),
        };
        let to = match profile_bottom.or(self.config.render.gradient_bottom) {
            Some(Color::Rgb(r, g, b)) => (r, g, b),
            _ => tint(base, 0, 0.30),
        };
        Some(Gradient::new(from, to, dir))
    }

    /// 背景图片缓存：路径、网格尺寸或适配方式变化时才重新解码 / 采样。
    fn refresh_background(&mut self, cols: usize, rows: usize) {
        let (name, fit, _, _, blur) = self.effective_background();
        let Some(name) = name else {
            self.background = None;
            return;
        };
        let needs = match &self.background {
            Some(state) => {
                state.name != name
                    || state.cols != cols
                    || state.rows != rows
                    || state.fit != fit
                    || state.blur != blur
            }
            None => true,
        };
        if !needs {
            return;
        }
        let (mut image, fresh) = match self.background.take() {
            Some(state) if state.name == name && state.blur == blur => (state.image, false),
            _ => {
                let path = Config::resolve_background(&name);
                (crate::image::load(&path).ok().map(Arc::new), true)
            }
        };
        if blur > 0 {
            if let Some(source) = image.as_ref() {
                image = Some(Arc::new(crate::image::blur(source, blur as usize)));
            }
        }
        if fresh && image.is_none() {
            let reason = if crate::platform::gdiplus::available() {
                "文件不存在或格式不支持"
            } else {
                "此系统缺少 gdiplus.dll"
            };
            self.set_status(format!("背景图片无法加载（{reason}）：{name}"));
        }
        let sampled = image
            .as_ref()
            .map(|img| crate::image::sample_cells(img, cols, rows, fit))
            .unwrap_or_default();
        self.background = Some(BackgroundState {
            name,
            image,
            sampled,
            cols,
            rows,
            fit,
            blur,
        });
    }

    fn draw_tab_bar(&mut self, canvas: &mut [Cell], cols: usize) {
        if self.focus_mode {
            return;
        }
        self.ensure_active_tab_visible();
        match self.config.gui.tab_position {
            crate::config::TabPosition::Top => self.draw_tab_bar_top(canvas, cols),
            crate::config::TabPosition::Left => self.draw_tab_bar_left(canvas, cols),
        }
    }

    /// 左侧竖排标签栏：一行一个标签，底部是「+」按钮。
    fn draw_tab_bar_left(&mut self, canvas: &mut [Cell], cols: usize) {
        let bar = self.tab_bar_rect();
        let attrs = Attrs {
            fg: UI_BAR_FG,
            bg: UI_BAR_BG,
            flags: 0,
        };
        let active_attrs = Attrs {
            fg: Color::Rgb(0xFF, 0xFF, 0xFF),
            bg: TAB_ACTIVE_BG,
            flags: ATTR_BOLD,
        };
        let hovered = self.hover.and_then(|(x, y)| {
            let bar = self.tab_bar_rect();
            if x >= bar.x && x < bar.right() && y >= bar.y && y < bar.bottom() {
                self.tab_at_point(x, y)
            } else {
                None
            }
        });
        for y in bar.y..bar.bottom() {
            for x in bar.x..bar.right() {
                put(canvas, cols, x, y, ' ', attrs);
            }
        }
        for (index, rect) in self.tab_rects().into_iter().enumerate() {
            let label = tab_label(index, &self.tabs[index], &self.tab_display_name(index));
            let color = self.tab_color_for(index);
            let base = if index == self.active {
                active_attrs
            } else if Some(index) == hovered {
                Attrs {
                    fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                    bg: UI_HOVER_BG,
                    flags: 0,
                }
            } else {
                attrs
            };
            let style = match color {
                Some(bg) => Attrs {
                    fg: contrast_color(bg),
                    bg,
                    flags: if index == self.active { ATTR_BOLD } else { 0 },
                },
                None => base,
            };
            let inner = rect.w.saturating_sub(TAB_CLOSE_WIDTH);
            let text = truncate_right(&label, inner);
            for x in rect.x..rect.right() {
                put(canvas, cols, x, rect.y, ' ', style);
            }
            let mut x = rect.x;
            for ch in text.chars() {
                let w = char_width(ch).max(1);
                if x + w > rect.x + inner {
                    break;
                }
                put(canvas, cols, x, rect.y, ch, style);
                x += w;
            }
            let close_fg = if index == self.active && color.is_none() {
                Color::Rgb(0xFF, 0xA0, 0xA0)
            } else {
                UI_BAR_FG
            };
            let close_style = Attrs {
                fg: close_fg,
                bg: style.bg,
                flags: 0,
            };
            let close_x = rect.right().saturating_sub(TAB_CLOSE_WIDTH);
            for offset in 0..TAB_CLOSE_WIDTH {
                let column = close_x + offset;
                if column >= rect.right() {
                    break;
                }
                if offset == TAB_CLOSE_WIDTH / 2 {
                    put(canvas, cols, column, rect.y, '×', close_style);
                } else {
                    put(canvas, cols, column, rect.y, ' ', style);
                }
            }
        }
        if let Some(rect) = self.tab_plus_rect() {
            let plus_attrs = Attrs {
                fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                bg: UI_ACCENT,
                flags: ATTR_BOLD,
            };
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    put(canvas, cols, x, y, ' ', plus_attrs);
                }
            }
            put(canvas, cols, rect.x + 1, rect.y, '+', plus_attrs);
        }
    }

    fn draw_tab_bar_top(&mut self, canvas: &mut [Cell], cols: usize) {
        let attrs = Attrs {
            fg: UI_BAR_FG,
            bg: UI_BAR_BG,
            flags: 0,
        };
        // Windows Terminal 风格：活动标签用终端底色，悬停只提亮背景。
        let active_attrs = Attrs {
            fg: Color::Rgb(0xFF, 0xFF, 0xFF),
            bg: TAB_ACTIVE_BG,
            flags: ATTR_BOLD,
        };
        let hover_attrs = Attrs {
            fg: Color::Rgb(0xFF, 0xFF, 0xFF),
            bg: UI_HOVER_BG,
            flags: 0,
        };
        let hovered = self.hover.and_then(|(x, y)| {
            if y < TAB_BAR_ROWS {
                self.tab_at_point(x, y)
            } else {
                None
            }
        });
        for y in 0..TAB_BAR_ROWS {
            for x in 0..cols {
                canvas[y * cols + x] = Cell {
                    ch: ' ',
                    attrs,
                    link: 0,
                    combining: 0,
                };
            }
        }
        self.clamp_tab_scroll();
        let layout = self.tab_bar_layout(cols);
        for (index, (start, width)) in self.tab_segments().into_iter().enumerate() {
            let label = tab_label(index, &self.tabs[index], &self.tab_display_name(index));
            let base = if index == self.active {
                active_attrs
            } else if Some(index) == hovered {
                hover_attrs
            } else {
                attrs
            };
            // 配了 tab_color 的 profile：整段用该颜色当底色，并选对比色前景。
            let color = self.tab_color_for(index);
            let style = match color {
                Some(bg) => Attrs {
                    fg: contrast_color(bg),
                    bg,
                    flags: if index == self.active { ATTR_BOLD } else { 0 },
                },
                None => base,
            };
            let x0 = start as isize - layout.scroll as isize;
            let area_w = layout.area.w as isize;
            let inner = width.saturating_sub(TAB_CLOSE_WIDTH);
            // 背景（只画可见部分，滚出左边界也不越界）。
            let bg_start = x0.max(0) as usize;
            let bg_end = (x0 + width as isize).clamp(0, area_w) as usize;
            for y in 0..TAB_BAR_ROWS {
                for x in bg_start..bg_end {
                    put(canvas, cols, x, y, ' ', style);
                }
            }
            // 文本：截断到标签宽度，滚动后按可见列裁剪。
            let text = truncate_right(&label, inner);
            let mut cursor = x0;
            for ch in text.chars() {
                let w = char_width(ch).max(1) as isize;
                if cursor >= area_w {
                    break;
                }
                if cursor >= 0 && cursor + w <= area_w {
                    put(canvas, cols, cursor as usize, 0, ch, style);
                }
                cursor += w;
            }
            // 关闭按钮：独立的 3 列区域，整块可点，中间画「×」。
            let close_fg = if index == self.active && color.is_none() {
                Color::Rgb(0xFF, 0xA0, 0xA0)
            } else {
                UI_BAR_FG
            };
            let close_style = Attrs {
                fg: close_fg,
                bg: style.bg,
                flags: 0,
            };
            let close_start = x0 + inner as isize;
            let show_close = index == self.active || Some(index) == hovered;
            for offset in 0..TAB_CLOSE_WIDTH as isize {
                let column = close_start + offset;
                if column < 0 || column >= area_w {
                    continue;
                }
                if offset == (TAB_CLOSE_WIDTH as isize) / 2 && show_close {
                    put(canvas, cols, column as usize, 0, '×', close_style);
                } else {
                    put(canvas, cols, column as usize, 0, ' ', style);
                }
            }
        }
        if let Some(rect) = layout.plus {
            // 「+」做成强调色按钮，和标签明显分开。
            let plus_attrs = Attrs {
                fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                bg: UI_ACCENT,
                flags: ATTR_BOLD,
            };
            for offset in 0..TAB_PLUS_WIDTH {
                let column = rect.x + offset;
                if column >= cols {
                    break;
                }
                for y in 0..TAB_BAR_ROWS {
                    put(canvas, cols, column, y, ' ', plus_attrs);
                }
                if offset == TAB_PLUS_WIDTH / 2 {
                    put(canvas, cols, column, 0, '+', plus_attrs);
                }
            }
        }
        if let Some(rect) = layout.dropdown {
            // 「+」左侧的下拉箭头：点击后按 profile 新建标签。
            let attrs = Attrs {
                fg: UI_BAR_FG,
                bg: UI_BAR_BG,
                flags: 0,
            };
            put(canvas, cols, rect.x + rect.w.saturating_sub(1), 0, '▾', attrs);
        }
        if let Some(rect) = layout.menu {
            // 「⋯」：图形菜单（设置 / 关于 / 默认终端等入口）。
            let attrs = Attrs {
                fg: UI_BAR_FG,
                bg: UI_BAR_BG,
                flags: 0,
            };
            put(canvas, cols, rect.x + rect.w / 2, 0, '⋯', attrs);
        }
        if let Some(rect) = layout.slider {
            self.draw_tab_slider(canvas, cols, &layout, rect);
        }
        // 自绘标题栏右侧窗口按钮（最小化 / 最大化 / 关闭）。
        if self.config.gui.tab_position == crate::config::TabPosition::Top
            && cols >= CAPTION_WIDTH + 6
        {
            let start = cols - CAPTION_WIDTH;
            let hovered = self
                .hover
                .and_then(|(x, y)| if y == 0 { self.caption_hit(x, y) } else { None });
            let buttons = [
                (CaptionButton::Minimize, '─'),
                (CaptionButton::Maximize, '□'),
                (CaptionButton::Close, '✕'),
            ];
            for (index, (button, glyph)) in buttons.into_iter().enumerate() {
                let hover = hovered == Some(button);
                let attrs = if hover && button == CaptionButton::Close {
                    Attrs {
                        fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                        bg: Color::Rgb(0xC4, 0x2B, 0x1C),
                        flags: 0,
                    }
                } else if hover {
                    Attrs {
                        fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                        bg: UI_HOVER_BG,
                        flags: 0,
                    }
                } else {
                    Attrs {
                        fg: UI_BAR_FG,
                        bg: UI_BAR_BG,
                        flags: 0,
                    }
                };
                let base = start + index * CAPTION_BUTTON_W;
                for offset in 0..CAPTION_BUTTON_W {
                    let x = base + offset;
                    for y in 0..TAB_BAR_ROWS {
                        let ch = if offset == CAPTION_BUTTON_W / 2 && y == TAB_BAR_ROWS - 1 {
                            glyph
                        } else {
                            ' '
                        };
                        put(canvas, cols, x, y, ch, attrs);
                    }
                }
            }
        }
    }

    /// 标签栏溢出滑块：`‹ [轨道 + 拇指] ›`，拖动或用箭头横向滚动。
    fn draw_tab_slider(
        &self,
        canvas: &mut [Cell],
        cols: usize,
        layout: &TabBarLayout,
        rect: Rect,
    ) {
        let track = Attrs {
            fg: UI_TRACK,
            bg: UI_BAR_BG,
            flags: 0,
        };
        let arrow = Attrs {
            fg: UI_BAR_FG,
            bg: UI_BAR_BG,
            flags: 0,
        };
        let thumb = Attrs {
            fg: UI_THUMB,
            bg: UI_BAR_BG,
            flags: 0,
        };
        for x in rect.x..rect.right() {
            put(canvas, cols, x, TAB_BAR_ROWS - 1, ' ', track);
        }
        put(canvas, cols, rect.x, TAB_BAR_ROWS - 1, '‹', arrow);
        put(canvas, cols, rect.right() - 1, TAB_BAR_ROWS - 1, '›', arrow);
        let track_w = rect.w.saturating_sub(2);
        if track_w == 0 {
            return;
        }
        let total: usize = self.tab_segments().iter().map(|(_, width)| *width).sum();
        let max_scroll = total.saturating_sub(layout.area.w);
        let thumb_w = (track_w * layout.area.w / total.max(1)).clamp(1, track_w);
        let thumb_x = if max_scroll == 0 {
            0
        } else {
            layout.scroll * (track_w - thumb_w) / max_scroll
        };
        for i in 0..track_w {
            let ch = if i >= thumb_x && i < thumb_x + thumb_w {
                '█'
            } else {
                '─'
            };
            let style = if ch == '█' { thumb } else { track };
            put(canvas, cols, rect.x + 1 + i, TAB_BAR_ROWS - 1, ch, style);
        }
    }

    /// 底部状态栏：左侧常驻快捷键提示，右侧临时状态/回看偏移/当前目录。
    fn draw_status_bar(&mut self, canvas: &mut [Cell], cols: usize) {
        if self.focus_mode {
            return;
        }
        let rows = self.rows.max(1);
        let y = self.status_bar_y();
        let attrs = Attrs {
            fg: UI_BAR_FG,
            bg: UI_BAR_BG,
            flags: 0,
        };
        for x in 0..cols {
            put(canvas, cols, x, y, ' ', attrs);
        }

        // 左侧 profile 徽标（强调色小块，类似 ELYTerminal 的顶栏标识）。
        let profile = self
            .current_profile()
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| "scterm".to_string());
        let chip = format!(" {} ", truncate_right(&profile, 16));
        let chip_width = cells_width(&chip).min(cols);
        if chip_width > 0 {
            let chip_attrs = Attrs {
                fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                bg: UI_ACCENT,
                flags: ATTR_BOLD,
            };
            put_str(canvas, cols, rows, 0, y, &chip, chip_attrs, chip_width);
        }
        // 只读模式徽标（红底），紧跟在 profile 之后。
        let mut left_end = chip_width;
        if self.read_only && left_end < cols {
            let badge = " 只读 ";
            let badge_width = cells_width(badge).min(cols - left_end);
            let badge_attrs = Attrs {
                fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                bg: Color::Rgb(0xC4, 0x2B, 0x1C),
                flags: ATTR_BOLD,
            };
            put_str(canvas, cols, rows, left_end, y, badge, badge_attrs, badge_width);
            left_end = (left_end + badge_width).min(cols);
        }

        // 右侧状态：空间不够时从左侧截断，保证结尾（目录/状态）可见。
        let right_room = cols.saturating_sub(left_end.saturating_add(1));
        let mut right = self.status_text(cols);
        if cells_width(&right) > right_room {
            right = if right_room >= 2 {
                truncate_left(&right, right_room)
            } else {
                String::new()
            };
        }
        if !right.is_empty() {
            let width: usize = right.chars().map(|c| char_width(c).max(1)).sum();
            let start = cols.saturating_sub(width);
            let attrs = Attrs {
                fg: UI_DIM_FG,
                bg: UI_BAR_BG,
                flags: 0,
            };
            let mut offset = 0usize;
            for ch in right.chars() {
                let w = char_width(ch).max(1);
                if start + offset + w > cols {
                    break;
                }
                put(canvas, cols, start + offset, y, ch, attrs);
                offset += w;
            }
        }
    }

    fn draw_panes(&mut self, canvas: &mut [Cell], cols: usize, rows: usize) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let focus = tab.focus;
        let Some((panes, seps)) = self.pane_layout() else {
            return;
        };
        let _ = rows;

        let search_matches = match &self.overlay {
            Some(Overlay::Search(state)) => Some((state.matches.clone(), state.current)),
            _ => None,
        };

        for (id, rect) in &panes {
            let Some(pane) = self.panes.get(id) else {
                continue;
            };
            let is_focus = *id == focus;
            let selection = self.selection.filter(|sel| sel.pane == *id);
            self.draw_pane_cells(
                canvas,
                cols,
                *rect,
                pane,
                is_focus,
                search_matches.as_ref(),
                selection,
            );
            self.draw_scrollbar(canvas, cols, *id, *rect, pane);
        }

        // 分隔线：与聚焦窗格相邻的用高亮色
        let accent = Attrs {
            fg: Color::Indexed(12),
            bg: Color::Default,
            flags: 0,
        };
        let dim = Attrs {
            fg: Color::Indexed(8),
            bg: Color::Default,
            flags: 0,
        };
        for sep in seps {
            let near_focus = panes
                .iter()
                .any(|(id, r)| *id == focus && adjacent(r, &sep));
            let attrs = if near_focus { accent } else { dim };
            if sep.w == 1 {
                for y in sep.y..sep.bottom() {
                    put(canvas, cols, sep.x, y, '│', attrs);
                }
            } else {
                for x in sep.x..sep.right() {
                    put(canvas, cols, x, sep.y, '─', attrs);
                }
            }
        }
    }

    fn draw_pane_cells(
        &self,
        canvas: &mut [Cell],
        cols: usize,
        rect: Rect,
        pane: &PaneState,
        focused: bool,
        search_matches: Option<&(Vec<search::MatchHit>, usize)>,
        selection: Option<Selection>,
    ) {
        let visible = rect.h.min(pane.screen.rows.max(1));
        let start = pane_start_row(pane, rect);

        for y in 0..visible {
            let abs_row = start + y;
            let source: Vec<Cell> = if abs_row < pane.screen.history_len() {
                pane.screen.history_row(abs_row).unwrap_or_default()
            } else {
                let screen_row = abs_row - pane.screen.history_len();
                pane.screen.row(screen_row).unwrap_or(&[]).to_vec()
            };
            for x in 0..rect.w {
                let mut cell = source.get(x).copied().unwrap_or_default();
                if let Some((hits, current)) = search_matches {
                    for (index, hit) in hits.iter().enumerate() {
                        if hit.row == abs_row
                            && x >= hit.col
                            && x < hit.col + hit.len
                        {
                            cell.attrs.flags |= ATTR_REVERSE;
                            if index == *current {
                                cell.attrs.flags |= ATTR_BOLD;
                            }
                        }
                    }
                }
                if let Some(selection) = selection {
                    if selection_contains(&selection, abs_row, x) {
                        // WT 风格：选区色以 55% 混到单元格底色上，保持半透明观感。
                        let highlight =
                            color_rgb(pane.scheme.selection.unwrap_or(SELECTION_BG), &pane.scheme)
                                .unwrap_or((0x26, 0x4F, 0x78));
                        let under = if cell.attrs.bg == Color::Default {
                            pane.scheme
                                .background
                                .and_then(|color| color_rgb(color, &pane.scheme))
                                .unwrap_or((0x0C, 0x0C, 0x0C))
                        } else {
                            color_rgb(cell.attrs.bg, &pane.scheme).unwrap_or((0x0C, 0x0C, 0x0C))
                        };
                        let (r, g, b) = blend_rgb(highlight, under, 0.55);
                        cell.attrs.bg = Color::Rgb(r, g, b);
                    }
                }
                // OSC 8 链接：下划线提示可点击（Ctrl+点击打开）。
                if cell.link != 0 {
                    cell.attrs.flags |= ATTR_UNDERLINE;
                }
                put(canvas, cols, rect.x + x, rect.y + y, cell.ch, cell.attrs);
            }
        }
        if let Some(code) = pane.exited {
            let text = format!(" [进程已退出，退出码 {code}] ");
            let y = rect.bottom().saturating_sub(1);
            let attrs = Attrs {
                fg: Color::Indexed(15),
                bg: Color::Indexed(4),
                flags: 0,
            };
            for (i, ch) in text.chars().enumerate() {
                let x = rect.x + i;
                if x < rect.right() && i < rect.w {
                    put(canvas, cols, x, y, ch, attrs);
                }
            }
        }
        let _ = focused;
    }

    /// 窗格右边缘的滚动条：淡色轨道 + 高亮拇指，表示回看在整段历史里的位置。
    fn draw_scrollbar(
        &self,
        canvas: &mut [Cell],
        cols: usize,
        id: u32,
        rect: Rect,
        pane: &PaneState,
    ) {
        if self.pixel_ui || !self.scrollbar_visible(id, rect, pane) {
            return;
        }
        let (thumb_h, shift) =
            scrollbar_geometry(rect.h, pane.screen.history_len(), pane.scroll_visible);
        let hovered = self
            .hover
            .map(|(x, y)| x + 1 == rect.right() && y >= rect.y && y < rect.bottom())
            .unwrap_or(false);
        let dragging = self
            .scrollbar_drag
            .map(|(dragged, _)| dragged == id)
            .unwrap_or(false);
        let active = hovered || dragging;
        let track = Attrs {
            fg: if active {
                Color::Rgb(0x4A, 0x4A, 0x4A)
            } else {
                UI_TRACK
            },
            bg: Color::Default,
            flags: 0,
        };
        let thumb = Attrs {
            fg: if active {
                Color::Rgb(0x8A, 0x8A, 0x8A)
            } else {
                UI_THUMB
            },
            bg: Color::Default,
            flags: 0,
        };
        let x = rect.right() - 1;
        for row in 0..rect.h {
            let in_thumb = row >= shift && row < shift + thumb_h;
            // 右半格方块：贴右边缘的细滚动条，比整格 '█' 轻很多。
            let (ch, attrs) = if in_thumb {
                ('▐', thumb)
            } else {
                ('▕', track)
            };
            put(canvas, cols, x, rect.y + row, ch, attrs);
        }
        // 滚动条标记：黄色小方块覆盖在轨道上，跳转时按绝对行定位。
        if let Some(list) = self.marks.get(&id) {
            let visible = rect.h.min(pane.screen.rows.max(1));
            let start = pane_start_row(pane, rect);
            let mark_attrs = Attrs {
                fg: Color::Indexed(11),
                bg: Color::Default,
                flags: ATTR_BOLD,
            };
            for mark in list {
                if *mark < start || *mark >= start + visible {
                    continue;
                }
                put(canvas, cols, x, rect.y + (*mark - start), '▪', mark_attrs);
            }
        }
    }

    /// GUI 像素级滚动条：位置、拇指区间与悬停状态。
    fn scrollbar_layers(&self) -> Vec<crate::render::frame::ScrollbarLayer> {
        use crate::render::frame::ScrollbarLayer;
        if !self.pixel_ui {
            return Vec::new();
        }
        let Some((panes, _)) = self.pane_layout() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, rect) in panes {
            let Some(pane) = self.panes.get(&id) else {
                continue;
            };
            if !self.scrollbar_visible(id, rect, pane) {
                continue;
            }
            let (thumb_h, shift) =
                scrollbar_geometry(rect.h, pane.screen.history_len(), pane.scroll_visible);
            let hovered = self
                .hover
                .map(|(x, y)| x + 1 == rect.right() && y >= rect.y && y < rect.bottom())
                .unwrap_or(false);
            let dragging = self
                .scrollbar_drag
                .map(|(dragged, _)| dragged == id)
                .unwrap_or(false);
            out.push(ScrollbarLayer {
                x_cell: rect.right() - 1,
                y_cell: rect.y,
                height: rect.h,
                thumb_start: shift as f32,
                thumb_len: thumb_h as f32,
                active: hovered || dragging,
            });
        }
        out
    }

    /// 画覆盖层，返回可编辑文本框的光标单元格（输入法定位用；没有则为 `None`）
    /// 与覆盖层面板矩形（GUI 用来做背景遮罩、避开面板）。
    fn draw_overlay(
        &mut self,
        canvas: &mut [Cell],
        cols: usize,
        rows: usize,
    ) -> (Option<(usize, usize)>, Option<Rect>) {
        let border = Attrs {
            fg: OVERLAY_BORDER,
            bg: OVERLAY_BG,
            flags: 0,
        };
        let text_attrs = Attrs {
            fg: OVERLAY_FG,
            bg: OVERLAY_BG,
            flags: 0,
        };
        let dim_attrs = Attrs {
            fg: OVERLAY_DIM,
            bg: OVERLAY_BG,
            flags: 0,
        };
        let accent = Attrs {
            fg: UI_ACCENT,
            bg: OVERLAY_BG,
            flags: ATTR_BOLD,
        };
        let mut caret: Option<(usize, usize)> = None;
        let mut panel: Option<Rect> = None;
        // 可点击区域随绘制一起记录，保证鼠标命中的就是屏幕上看到的位置。
        let mut hits: Vec<(Rect, OverlayClick)> = Vec::new();

        match &self.overlay {
            Some(Overlay::Palette(state)) => {
                let items = palette::filter_with_recent(
                    &self.registry,
                    &state.query,
                    &self.profile_names(),
                    &self.tab_titles(),
                    &self.recent_actions,
                );
                let width = 64.min(cols.saturating_sub(2)).max(20);
                let height = (items.len().min(12) + 4).min(rows.saturating_sub(2)).max(4);
                let x = (cols.saturating_sub(width)) / 2;
                let y = 2.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 命令面板 ",
                    dim_attrs,
                    width.saturating_sub(4),
                );
                // 输入行：整行铺一层更亮的底色，和下面的结果列表分层。
                let row_bg = Attrs {
                    fg: OVERLAY_FG,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                for cx in x + 1..x + width - 1 {
                    put(canvas, cols, cx, y + 1, ' ', row_bg);
                }
                put_str(canvas, cols, rows, x + 2, y + 1, "› ", accent, 2);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 4,
                    y + 1,
                    &state.query,
                    row_bg,
                    width.saturating_sub(6),
                );
                let column = x + 4 + cells_width(&state.query);
                caret = Some((column.min(x + width.saturating_sub(4)), y + 1));
                // 输入行与结果之间加一条暗色分隔线，视觉上把「搜索」和「结果」分层。
                let rule = "─".repeat(width.saturating_sub(4));
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + 2,
                    &rule,
                    dim_attrs,
                    width.saturating_sub(4),
                );
                for (i, item) in items.iter().take(height.saturating_sub(4)).enumerate() {
                    let line = match (&item.profile, item.tab) {
                        (Some(profile), _) => format!(" {}. 新建标签页：{profile}", i + 1),
                        (None, Some(index)) => format!(
                            " {}. 切换到标签页 {}：{}",
                            i + 1,
                            index + 1,
                            self.tabs
                                .get(index)
                                .map(|tab| tab.title.as_str())
                                .unwrap_or("")
                        ),
                        (None, None) => format!(" {}. {}", i + 1, item.action.name()),
                    };
                    let selected = i == state.selected;
                    let keys = item.keys.as_ref().map(|keys| format!("[{keys}]"));
                    let key_w = keys.as_ref().map(|keys| cells_width(keys)).unwrap_or(0);
                    // 预留右侧快捷键区域，避免文字与快捷键重叠。
                    let text_room = width
                        .saturating_sub(3)
                        .saturating_sub(if key_w > 0 { key_w + 2 } else { 0 });
                    let line = truncate_right(&line, text_room);
                    put_overlay_row(
                        canvas,
                        cols,
                        rows,
                        x + 1,
                        y + 3 + i,
                        width.saturating_sub(2),
                        &line,
                        selected,
                    );
                    if let Some(keys) = keys {
                        if key_w + 2 < width {
                            let style = if selected {
                                Attrs {
                                    fg: Color::Rgb(0xBB, 0xD3, 0xEA),
                                    bg: OVERLAY_SEL_BG,
                                    flags: 0,
                                }
                            } else {
                                dim_attrs
                            };
                            let key_x = x + width - 2 - key_w;
                            put_str(
                                canvas,
                                cols,
                                rows,
                                key_x,
                                y + 3 + i,
                                &keys,
                                style,
                                key_w,
                            );
                        }
                    }
                    hits.push((
                        Rect::new(x + 1, y + 3 + i, width.saturating_sub(2), 1),
                        OverlayClick::Palette {
                            index: i,
                            action: item.action,
                            profile: item.profile.clone(),
                            tab: item.tab,
                        },
                    ));
                }
            }
            Some(Overlay::Search(state)) => {
                let total = state.matches.len();
                let current = if total == 0 { 0 } else { state.current + 1 };
                let y = rows.saturating_sub(1);
                let bar_bg = Attrs {
                    fg: OVERLAY_FG,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                let bar_dim = Attrs {
                    fg: OVERLAY_DIM,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                let bar_warn = Attrs {
                    fg: OVERLAY_WARN,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                let on_accent = Attrs {
                    fg: UI_ACCENT,
                    bg: OVERLAY_HEADER_BG,
                    flags: ATTR_BOLD,
                };
                for x in 0..cols {
                    put(canvas, cols, x, y, ' ', bar_bg);
                }
                // 分段绘制：标题强调色、开关开启时强调色、其余用正文/暗色。
                {
                    let mut cx = 0usize;
                    let mut put_bar = |text: &str, attrs: Attrs| {
                        put_str(
                            canvas,
                            cols,
                            rows,
                            cx,
                            y,
                            text,
                            attrs,
                            cols.saturating_sub(cx),
                        );
                        cx += cells_width(text);
                    };
                    put_bar(" 搜索", accent);
                    let toggles = [
                        (state.case_sensitive, "[Aa]", " Aa "),
                        (state.whole_word, "[W] ", " W  "),
                        (state.regex, "[.*]", " .* "),
                    ];
                    for (on, on_text, off_text) in toggles {
                        let (text, attrs) = if on {
                            (on_text, on_accent)
                        } else {
                            (off_text, bar_dim)
                        };
                        put_bar(text, attrs);
                    }
                    put_bar(": ", bar_dim);
                    put_bar(&state.query, bar_bg);
                    if let Some(err) = &state.error {
                        put_bar("    ", bar_bg);
                        put_bar(err, bar_warn);
                        put_bar("    [Esc 退出]", bar_dim);
                    } else {
                        let rest = format!(
                            "    {current}/{total}   [Enter/Shift+Enter 切换  Alt+C/W/R 模式  Esc 退出]"
                        );
                        put_bar(&rest, bar_dim);
                    }
                }
                // 有错误时省略三个开关（少 12 列），光标列随之左移。
                let prefix_width = if state.error.is_some() { 5 } else { 17 };
                let column = prefix_width + cells_width(&state.query);
                caret = Some((column.min(cols.saturating_sub(1)), y));
                // 命中列表：固定 6 行高度（无结果时显示空态），避免输入时面板高度跳动。
                if rows > 6 {
                    let shown = 6usize;
                    let row_bg = Attrs {
                        fg: OVERLAY_FG,
                        bg: OVERLAY_BG,
                        flags: 0,
                    };
                    let count = total.min(shown);
                    for i in 0..shown {
                        let line_y = rows.saturating_sub(2 + (shown - 1 - i));
                        if total > 0 && i < count {
                            let first = state
                                .current
                                .saturating_sub(count - 1)
                                .min(total - count);
                            let index = first + i;
                            let text = state.previews.get(index).map(String::as_str).unwrap_or("");
                            let listing =
                                truncate_left(&format!("{:>5} | {text}", index + 1), cols);
                            put_overlay_row(
                                canvas,
                                cols,
                                rows,
                                0,
                                line_y,
                                cols,
                                &listing,
                                index == state.current,
                            );
                        } else {
                            for cx in 0..cols {
                                put(canvas, cols, cx, line_y, ' ', row_bg);
                            }
                        }
                    }
                    if total == 0 && state.error.is_none() {
                        let empty = if state.query.is_empty() {
                            " 输入关键字开始搜索"
                        } else {
                            " 没有匹配结果"
                        };
                        let empty_attrs = Attrs {
                            fg: OVERLAY_DIM,
                            bg: OVERLAY_BG,
                            flags: 0,
                        };
                        put_str(
                            canvas,
                            cols,
                            rows,
                            1,
                            rows - 2,
                            empty,
                            empty_attrs,
                            cols.saturating_sub(1),
                        );
                    }
                    panel = Some(Rect::new(0, rows - (shown + 1), cols, shown + 1));
                } else {
                    panel = Some(Rect::new(0, y, cols, 1));
                }
            }
            Some(Overlay::Rename { text }) => {
                let row_bg = Attrs {
                    fg: OVERLAY_FG,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                for x in 0..cols {
                    put(canvas, cols, x, 0, ' ', row_bg);
                }
                put_str(canvas, cols, rows, 0, 0, " 重命名标签: ", accent, cols);
                let label = cells_width(" 重命名标签: ");
                put_str(canvas, cols, rows, label, 0, &format!("{text}_"), row_bg, cols.saturating_sub(label));
                put_str(
                    canvas,
                    cols,
                    rows,
                    label + cells_width(text) + 3,
                    0,
                    "[Enter 确认 · Esc 取消]",
                    dim_attrs,
                    cols,
                );
                let column = label + cells_width(text);
                caret = Some((column.min(cols.saturating_sub(1)), 0));
                panel = Some(Rect::new(0, 0, cols, 1));
            }
            Some(Overlay::WindowName { text }) => {
                let row_bg = Attrs {
                    fg: OVERLAY_FG,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                for x in 0..cols {
                    put(canvas, cols, x, 0, ' ', row_bg);
                }
                put_str(canvas, cols, rows, 0, 0, " 重命名窗口: ", accent, cols);
                let label = cells_width(" 重命名窗口: ");
                put_str(canvas, cols, rows, label, 0, &format!("{text}_"), row_bg, cols.saturating_sub(label));
                put_str(
                    canvas,
                    cols,
                    rows,
                    label + cells_width(text) + 3,
                    0,
                    "[Enter 确认 · Esc 取消]",
                    dim_attrs,
                    cols,
                );
                let column = label + cells_width(text);
                caret = Some((column.min(cols.saturating_sub(1)), 0));
                panel = Some(Rect::new(0, 0, cols, 1));
            }
            Some(Overlay::BackgroundPath { text, .. }) => {
                let row_bg = Attrs {
                    fg: OVERLAY_FG,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                for x in 0..cols {
                    put(canvas, cols, x, 0, ' ', row_bg);
                }
                put_str(canvas, cols, rows, 0, 0, " 背景图片路径: ", accent, cols);
                let label = cells_width(" 背景图片路径: ");
                let line = truncate_left(&format!("{text}_"), cols.saturating_sub(label));
                put_str(canvas, cols, rows, label, 0, &line, row_bg, cols.saturating_sub(label));
                caret = Some((input_caret(" 背景图片路径: ", text, cols), 0));
                if rows > 3 {
                    let dir = Config::backgrounds_dir();
                    let hint = format!(
                        " Enter 确认 · Esc 返回设置 · 相对路径优先在 {} 里找（png/jpg/jpeg/bmp/gif）",
                        dir.display()
                    );
                    let hint = truncate_left(&hint, cols);
                    put_str(canvas, cols, rows, 0, 2, &hint, dim_attrs, cols);
                }
                panel = Some(Rect::new(0, 0, cols, 3.min(rows)));
            }
            Some(Overlay::ImagePath { text }) => {
                let row_bg = Attrs {
                    fg: OVERLAY_FG,
                    bg: OVERLAY_HEADER_BG,
                    flags: 0,
                };
                for x in 0..cols {
                    put(canvas, cols, x, 0, ' ', row_bg);
                }
                put_str(canvas, cols, rows, 0, 0, " 查看图片: ", accent, cols);
                let label = cells_width(" 查看图片: ");
                let line = truncate_left(&format!("{text}_"), cols.saturating_sub(label));
                put_str(canvas, cols, rows, label, 0, &line, row_bg, cols.saturating_sub(label));
                caret = Some((input_caret(" 查看图片: ", text, cols), 0));
                if rows > 3 {
                    let hint = " Enter 打开 · Esc 取消 · 支持 png/jpg/gif/bmp（相对路径按当前目录与配置目录查找）";
                    let hint = truncate_left(hint, cols);
                    put_str(canvas, cols, rows, 0, 2, &hint, dim_attrs, cols);
                }
                panel = Some(Rect::new(0, 0, cols, 3.min(rows)));
            }
            Some(Overlay::Settings(state)) => {
                panel = Some(Self::settings_panel_rect(cols, rows));
                self.draw_settings_panel(canvas, cols, rows, state);
            }
            Some(Overlay::ProfilePicker { selected }) => {
                let names = &self.config.profiles;
                let width = 54.min(cols.saturating_sub(2)).max(24);
                let height = (names.len() + 4).min(rows.saturating_sub(2)).max(5);
                let x = cols.saturating_sub(width) / 2;
                let y = 2.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 新建标签页：选择 profile ",
                    dim_attrs,
                    width.saturating_sub(4),
                );
                for (index, profile) in names.iter().take(height.saturating_sub(4)).enumerate() {
                    let default = if profile.name == self.config.default_profile {
                        "（默认）"
                    } else {
                        ""
                    };
                    let line = format!(" {}. {}{default}", index + 1, profile.name);
                    put_overlay_row(
                        canvas,
                        cols,
                        rows,
                        x + 1,
                        y + 1 + index,
                        width.saturating_sub(2),
                        &line,
                        index == *selected,
                    );
                    hits.push((
                        Rect::new(x + 1, y + 1 + index, width.saturating_sub(2), 1),
                        OverlayClick::Select(index),
                    ));
                }
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + height - 2,
                    "↑↓ 选择 · 数字直达 · Enter 新建 · Esc 取消",
                    dim_attrs,
                    width.saturating_sub(4),
                );
            }
            Some(Overlay::TabSwitcher { selected }) => {
                let count = self.tabs.len();
                let width = 60.min(cols.saturating_sub(2)).max(24);
                let height = (count + 4).min(rows.saturating_sub(2)).max(5);
                let x = cols.saturating_sub(width) / 2;
                let y = 2.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 切换标签页 ",
                    dim_attrs,
                    width.saturating_sub(4),
                );
                let visible = height.saturating_sub(4);
                let first = if *selected >= visible {
                    *selected + 1 - visible
                } else {
                    0
                };
                for (offset, index) in (first..count.min(first + visible)).enumerate() {
                    let line = format!(
                        " {}. {}",
                        index + 1,
                        shorten_pane_title(&self.tab_display_name(index))
                    );
                    put_overlay_row(
                        canvas,
                        cols,
                        rows,
                        x + 1,
                        y + 1 + offset,
                        width.saturating_sub(2),
                        &line,
                        index == *selected,
                    );
                    hits.push((
                        Rect::new(x + 1, y + 1 + offset, width.saturating_sub(2), 1),
                        OverlayClick::Select(index),
                    ));
                }
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + height - 2,
                    "↑↓ / Tab 选择 · Enter 切换 · Esc 取消",
                    dim_attrs,
                    width.saturating_sub(4),
                );
            }
            Some(Overlay::CommandHistory { selected, commands }) => {
                let width = 76.min(cols.saturating_sub(2)).max(28);
                let height = (commands.len() + 4).min(rows.saturating_sub(2)).max(5);
                let x = cols.saturating_sub(width) / 2;
                let y = 2.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 命令历史 ",
                    dim_attrs,
                    width.saturating_sub(4),
                );
                let visible = height.saturating_sub(4);
                let first = if *selected >= visible {
                    *selected + 1 - visible
                } else {
                    0
                };
                for (offset, index) in (first..commands.len().min(first + visible)).enumerate() {
                    let line = format!(" {}", commands[index]);
                    put_overlay_row(
                        canvas,
                        cols,
                        rows,
                        x + 1,
                        y + 1 + offset,
                        width.saturating_sub(2),
                        &line,
                        index == *selected,
                    );
                    hits.push((
                        Rect::new(x + 1, y + 1 + offset, width.saturating_sub(2), 1),
                        OverlayClick::Select(index),
                    ));
                }
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + height - 2,
                    "↑↓ 选择 · Enter 执行 · Esc 取消",
                    dim_attrs,
                    width.saturating_sub(4),
                );
            }
            Some(Overlay::TabMenu { index, selected }) => {
                let width = 22.min(cols.saturating_sub(2)).max(12);
                let height = (TAB_MENU_ITEMS.len() + 2).min(rows.saturating_sub(1)).max(3);
                let anchor = self.tab_rects().get(*index).copied();
                let x = anchor
                    .map(|rect| rect.x.min(cols.saturating_sub(width)))
                    .unwrap_or(1);
                let y = 1.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                for (offset, item) in TAB_MENU_ITEMS.iter().enumerate() {
                    if offset + 1 >= height {
                        break;
                    }
                    let line = format!(" {item}");
                    put_overlay_row(
                        canvas,
                        cols,
                        rows,
                        x + 1,
                        y + 1 + offset,
                        width.saturating_sub(2),
                        &line,
                        offset == *selected,
                    );
                    hits.push((
                        Rect::new(x + 1, y + 1 + offset, width.saturating_sub(2), 1),
                        OverlayClick::Select(offset),
                    ));
                }
            }
            Some(Overlay::Confirm { prompt, .. }) => {
                let width = 62.min(cols.saturating_sub(2)).max(24);
                let height = 5.min(rows.saturating_sub(1)).max(3);
                let x = cols.saturating_sub(width) / 2;
                let y = rows.saturating_sub(height) / 2;
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 确认 ",
                    accent,
                    width.saturating_sub(4),
                );
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + 1,
                    prompt,
                    text_attrs,
                    width.saturating_sub(4),
                );
                let yes = "[ Enter / Y 确认 ]";
                let no = "[ Esc / N 取消 ]";
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + 2,
                    yes,
                    accent,
                    width.saturating_sub(4),
                );
                let no_x = x + 2 + cells_width(yes) + 2;
                put_str(
                    canvas,
                    cols,
                    rows,
                    no_x,
                    y + 2,
                    no,
                    dim_attrs,
                    width.saturating_sub(no_x - x),
                );
                hits.push((
                    Rect::new(x + 2, y + 2, cells_width(yes), 1),
                    OverlayClick::ConfirmYes,
                ));
                hits.push((
                    Rect::new(no_x, y + 2, cells_width(no), 1),
                    OverlayClick::ConfirmNo,
                ));
            }
            Some(Overlay::ClipboardAsk { selection, .. }) => {
                let width = 62.min(cols.saturating_sub(2)).max(24);
                let height = 5.min(rows.saturating_sub(1)).max(3);
                let x = cols.saturating_sub(width) / 2;
                let y = rows.saturating_sub(height) / 2;
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 剪贴板读取 ",
                    accent,
                    width.saturating_sub(4),
                );
                let target = match selection.as_str() {
                    "c" | "" => "系统剪贴板".to_string(),
                    other => format!("剪贴板选区 {other}"),
                };
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + 1,
                    &format!("程序请求读取{target}，允许吗？"),
                    text_attrs,
                    width.saturating_sub(4),
                );
                let yes = "[ Y / Enter 允许 ]";
                let no = "[ N / Esc 拒绝 ]";
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + 2,
                    yes,
                    accent,
                    width.saturating_sub(4),
                );
                let no_x = x + 2 + cells_width(yes) + 2;
                put_str(
                    canvas,
                    cols,
                    rows,
                    no_x,
                    y + 2,
                    no,
                    dim_attrs,
                    width.saturating_sub(no_x - x),
                );
                let note_x = no_x + cells_width(no) + 2;
                if note_x < x + width.saturating_sub(2) {
                    put_str(
                        canvas,
                        cols,
                        rows,
                        note_x,
                        y + 2,
                        "拒绝时程序会收到空内容",
                        dim_attrs,
                        width.saturating_sub(note_x - x),
                    );
                }
                hits.push((
                    Rect::new(x + 2, y + 2, cells_width(yes), 1),
                    OverlayClick::ConfirmYes,
                ));
                hits.push((
                    Rect::new(no_x, y + 2, cells_width(no), 1),
                    OverlayClick::ConfirmNo,
                ));
            }
            Some(Overlay::MainMenu { selected }) => {
                let width = 26.min(cols.saturating_sub(2)).max(14);
                let height = (MAIN_MENU_ITEMS.len() + 2).min(rows.saturating_sub(1)).max(3);
                let anchor = self.tab_bar_layout(cols).menu;
                let x = anchor
                    .map(|rect| rect.x.min(cols.saturating_sub(width)))
                    .unwrap_or(1);
                let y = 1.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 菜单 ",
                    dim_attrs,
                    width.saturating_sub(4),
                );
                for (offset, (label, _)) in MAIN_MENU_ITEMS.iter().enumerate() {
                    if offset + 1 >= height {
                        break;
                    }
                    put_overlay_row(
                        canvas,
                        cols,
                        rows,
                        x + 1,
                        y + 1 + offset,
                        width.saturating_sub(2),
                        &format!(" {label}"),
                        offset == *selected,
                    );
                    hits.push((
                        Rect::new(x + 1, y + 1 + offset, width.saturating_sub(2), 1),
                        OverlayClick::Select(offset),
                    ));
                }
            }
            Some(Overlay::About { .. }) => {
                let width = 76.min(cols.saturating_sub(2)).max(40);
                let height = 12.min(rows.saturating_sub(2)).max(9);
                let x = cols.saturating_sub(width) / 2;
                let y = 3.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 关于 scterm ",
                    accent,
                    width.saturating_sub(4),
                );
                let bold = Attrs {
                    fg: Color::Rgb(0xFF, 0xFF, 0xFF),
                    bg: OVERLAY_BG,
                    flags: ATTR_BOLD,
                };
                // 键值两列对齐：标签固定 8 列宽（中文按 2 列计算）。
                let meta = [
                    (
                        "官网",
                        self.config
                            .gui
                            .homepage
                            .clone()
                            .unwrap_or_else(|| "未配置".to_string()),
                    ),
                    ("配置", Config::path().display().to_string()),
                    (
                        "日志",
                        crate::platform::logging::log_dir().display().to_string(),
                    ),
                ];
                let mut rows_text: Vec<(String, Attrs)> = vec![
                    (format!("scterm v{}", env!("CARGO_PKG_VERSION")), bold),
                    (
                        "Windows Server Core 终端多路复用工具".to_string(),
                        dim_attrs,
                    ),
                ];
                for (label, value) in meta {
                    let pad = " ".repeat(8usize.saturating_sub(cells_width(label)));
                    let attrs = if label == "日志" {
                        dim_attrs
                    } else {
                        text_attrs
                    };
                    rows_text.push((format!("{label}{pad}{value}"), attrs));
                }
                for (index, (text, attrs)) in rows_text.iter().enumerate() {
                    let line = truncate_right(text, width.saturating_sub(4));
                    put_str(
                        canvas,
                        cols,
                        rows,
                        x + 2,
                        y + 2 + index,
                        &line,
                        *attrs,
                        width.saturating_sub(4),
                    );
                }
                let close = "[ Esc 关闭 ]";
                let mut close_x = x + 2;
                if self.config.gui.homepage.is_some() {
                    let open = "[ Enter 打开官网 ]";
                    put_str(
                        canvas,
                        cols,
                        rows,
                        x + 2,
                        y + height - 2,
                        open,
                        accent,
                        width.saturating_sub(4),
                    );
                    close_x = x + 2 + cells_width(open) + 2;
                    hits.push((
                        Rect::new(x + 2, y + height - 2, cells_width(open), 1),
                        OverlayClick::Homepage,
                    ));
                }
                put_str(
                    canvas,
                    cols,
                    rows,
                    close_x,
                    y + height - 2,
                    close,
                    dim_attrs,
                    width.saturating_sub(close_x - x),
                );
                hits.push((
                    Rect::new(close_x, y + height - 2, cells_width(close), 1),
                    OverlayClick::Close,
                ));
            }
            Some(Overlay::DefaultTerminal { .. }) => {
                use crate::platform::integration;
                let width = 78.min(cols.saturating_sub(2)).max(40);
                let height = 9.min(rows.saturating_sub(2)).max(8);
                let x = cols.saturating_sub(width) / 2;
                let y = 2.min(rows.saturating_sub(height));
                let rect = Rect::new(x, y, width, height);
                draw_box(canvas, cols, rows, rect, border);
                panel = Some(rect);
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y,
                    " 默认终端 ",
                    accent,
                    width.saturating_sub(4),
                );
                let current = integration::current_default_terminal();
                let state = if integration::integrated() {
                    "已集成"
                } else {
                    "未集成"
                };
                let lines = [
                    (format!("当前默认：{}", current.label()), text_attrs),
                    (format!("scterm 集成：{state}"), text_attrs),
                ];
                for (index, (text, attrs)) in lines.iter().enumerate() {
                    let line = truncate_right(text, width.saturating_sub(4));
                    put_str(
                        canvas,
                        cols,
                        rows,
                        x + 2,
                        y + 2 + index,
                        &line,
                        *attrs,
                        width.saturating_sub(4),
                    );
                }
                let apply = "[ Enter 应用 ]";
                let remove = "[ R 移除 ]";
                let close = "[ Esc 关闭 ]";
                put_str(
                    canvas,
                    cols,
                    rows,
                    x + 2,
                    y + height - 2,
                    apply,
                    accent,
                    width.saturating_sub(4),
                );
                let remove_x = x + 2 + cells_width(apply) + 2;
                put_str(
                    canvas,
                    cols,
                    rows,
                    remove_x,
                    y + height - 2,
                    remove,
                    dim_attrs,
                    width.saturating_sub(remove_x - x),
                );
                let close_x = remove_x + cells_width(remove) + 2;
                put_str(
                    canvas,
                    cols,
                    rows,
                    close_x,
                    y + height - 2,
                    close,
                    dim_attrs,
                    width.saturating_sub(close_x - x),
                );
                hits.push((
                    Rect::new(x + 2, y + height - 2, cells_width(apply), 1),
                    OverlayClick::IntegrationApply,
                ));
                hits.push((
                    Rect::new(remove_x, y + height - 2, cells_width(remove), 1),
                    OverlayClick::IntegrationRemove,
                ));
                hits.push((
                    Rect::new(close_x, y + height - 2, cells_width(close), 1),
                    OverlayClick::Close,
                ));
            }
            None => {}
        }
        self.overlay_hits = hits;
        (caret, panel)
    }

    /// 设置面板的几何：绘制与鼠标命中共用。
    fn settings_panel_rect(cols: usize, rows: usize) -> Rect {
        let width = 76.min(cols.saturating_sub(2)).max(36);
        let height = (settings::ROWS.len() + 6).min(rows.saturating_sub(2)).max(8);
        let x = cols.saturating_sub(width) / 2;
        let y = 2.min(rows.saturating_sub(height));
        Rect::new(x, y, width, height)
    }

    /// 设置面板能显示的行数（底部留提示行）。
    fn settings_visible_rows(height: usize) -> usize {
        height.saturating_sub(5).max(1)
    }

    /// 让选中行始终可见的首行下标。
    fn settings_first_visible(selected: usize, height: usize) -> usize {
        let visible = Self::settings_visible_rows(height);
        let max_first = settings::ROWS.len().saturating_sub(visible);
        selected
            .saturating_sub(visible.saturating_sub(1))
            .min(max_first)
    }

    /// 设置面板：左列名称，右侧取值，选中行反色。
    fn draw_settings_panel(
        &self,
        canvas: &mut [Cell],
        cols: usize,
        rows: usize,
        state: &SettingsState,
    ) {
        let border = Attrs {
            fg: OVERLAY_BORDER,
            bg: OVERLAY_BG,
            flags: 0,
        };
        let text = Attrs {
            fg: OVERLAY_FG,
            bg: OVERLAY_BG,
            flags: 0,
        };
        let dim = Attrs {
            fg: OVERLAY_DIM,
            bg: OVERLAY_BG,
            flags: 0,
        };
        let highlight = Attrs {
            fg: Color::Rgb(0xFF, 0xFF, 0xFF),
            bg: OVERLAY_SEL_BG,
            flags: ATTR_BOLD,
        };
        let accent = Attrs {
            fg: UI_ACCENT,
            bg: OVERLAY_BG,
            flags: 0,
        };

        let rect = Self::settings_panel_rect(cols, rows);
        let (x, y, width, height) = (rect.x, rect.y, rect.w, rect.h);
        draw_box(canvas, cols, rows, rect, border);
        let lang = self.language();
        let title = format!(
            "{}{} ",
            crate::ui::i18n::t(lang, " 设置 · ", " Settings · "),
            self.current_profile_name()
        );
        put_str(
            canvas,
            cols,
            rows,
            x + 2,
            y,
            &title,
            dim,
            width.saturating_sub(4),
        );

        let visible = Self::settings_visible_rows(height);
        let first = Self::settings_first_visible(state.selected, height);
        for (index, row) in settings::ROWS
            .iter()
            .enumerate()
            .skip(first)
            .take(visible)
        {
            let ry = y + 2 + (index - first);
            if ry + 3 >= y + height {
                break;
            }
            let selected = index == state.selected;
            let style = if selected { highlight } else { text };
            // 分组观感：profile 覆盖行用暗色标签，动作行的值用强调色。
            let profile_row = matches!(
                row,
                Row::ProfileFont
                    | Row::ProfileFontSize
                    | Row::ProfileGradient
                    | Row::ProfileGradientPalette
                    | Row::ProfileTabColor
            );
            let label_style = if selected {
                style
            } else if profile_row {
                dim
            } else {
                text
            };
            let value_style = if selected {
                style
            } else if row.is_action() {
                accent
            } else {
                text
            };
            if selected {
                for cx in (x + 1)..(x + width - 1) {
                    put(canvas, cols, cx, ry, ' ', style);
                }
            }
            put_str(
                canvas,
                cols,
                rows,
                x + 3,
                ry,
                row.label(self.language()),
                label_style,
                width.saturating_sub(6),
            );
            let value = self.setting_value(*row);
            put_str(
                canvas,
                cols,
                rows,
                x + width.saturating_sub(30),
                ry,
                &value,
                value_style,
                26,
            );
            put_str(canvas, cols, rows, x + width - 4, ry, "‹ ›", value_style, 3);
        }

        let hint = settings::ROWS[state.selected.min(settings::ROWS.len() - 1)]
            .hint(self.language());
        put_str(
            canvas,
            cols,
            rows,
            x + 2,
            y + height - 2,
            hint,
            dim,
            width.saturating_sub(4),
        );
    }

    fn cursor_position(&self, cols: usize, rows: usize) -> Option<(usize, usize)> {
        if self.overlay.is_some() {
            return None;
        }
        let tab = self.active_tab()?;
        let pane = self.panes.get(&tab.focus)?;
        if pane.scroll_visible > 0 || !pane.screen.cursor_visible {
            return None;
        }
        // 用 pane_layout 而不是 compute：放大模式下布局是「聚焦窗格占满内容区」，
        // 否则光标/输入法候选窗会画到原来的分割位置。
        let (panes, _) = self.pane_layout()?;
        let rect = panes.iter().find(|(id, _)| *id == tab.focus)?.1;
        let x = rect.x + pane.screen.cursor_x;
        let y = rect.y + pane.screen.cursor_y;
        if x < cols && y < rows {
            Some((x, y))
        } else {
            None
        }
    }

}

/// 取某个绝对行（回看缓冲 + 屏幕）的单元格。
fn absolute_row_cells(pane: &PaneState, row: usize) -> Vec<Cell> {
    let history = pane.screen.history_len();
    if row < history {
        pane.screen
            .history_row(row)
            .map(|cells| cells.to_vec())
            .unwrap_or_default()
    } else {
        pane.screen
            .row(row - history)
            .map(|cells| cells.to_vec())
            .unwrap_or_default()
    }
}

fn is_word_char(ch: char, delimiters: &str) -> bool {
    ch != '\0' && !ch.is_whitespace() && !delimiters.contains(ch)
}

/// 去掉文本结尾的换行（`trimPaste`）。
fn trim_trailing_newlines(text: &str) -> &str {
    text.trim_end_matches(['\r', '\n'])
}

/// 在整行单元格里找鼠标所在列上的 URL（无 OSC 8 链接时的兜底）。
fn url_at_row(cells: &[Cell], column: usize) -> Option<String> {
    let text: String = cells.iter().map(|cell| cell.ch).collect();
    let text = text.trim_end();
    let mut start_byte = 0usize;
    let mut start_cell = 0usize;
    let mut cell = 0usize;
    for (byte, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if column >= start_cell && column < cell {
                return url_from_token(&text[start_byte..byte]);
            }
            cell += 1;
            start_byte = byte + ch.len_utf8();
            start_cell = cell;
        } else {
            cell += crate::emulation::screen::char_width(ch).max(1);
        }
    }
    if column >= start_cell {
        url_from_token(&text[start_byte..])
    } else {
        None
    }
}

/// 把 token 识别成 URL；去掉包裹的引号/括号与结尾标点。
fn url_from_token(token: &str) -> Option<String> {
    let candidate = token.trim_matches(|ch: char| "\"'()[]{}<>,".contains(ch));
    let lower = candidate.to_ascii_lowercase();
    let url = if lower.starts_with("http://") || lower.starts_with("https://") {
        candidate.to_string()
    } else if lower.starts_with("www.") {
        format!("http://{candidate}")
    } else {
        return None;
    };
    let url = url.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '"', '\'']);
    (!url.is_empty()).then(|| url.to_string())
}

/// 判断 (行, 列) 是否落在选区内。
fn selection_contains(selection: &Selection, row: usize, column: usize) -> bool {
    if selection.block {
        let (left, top, right, bottom) = selection.block_bounds();
        return row >= top && row <= bottom && column >= left && column <= right;
    }
    let (start, end) = selection.ordered();
    if row < start.1 || row > end.1 {
        return false;
    }
    if row == start.1 && column < start.0 {
        return false;
    }
    if row == end.1 && column > end.0 {
        return false;
    }
    true
}

/// 默认 GUI 字体：优先 Cascadia Mono，缺字体回退 Consolas（结果缓存）。
fn default_gui_font() -> String {
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            for face in ["Cascadia Mono", "Cascadia Code", "Consolas"] {
                if crate::platform::win32::font_exists(face) {
                    return face.to_string();
                }
            }
            "Consolas".to_string()
        })
        .clone()
}

fn collect_rows(pane: &PaneState) -> Vec<Vec<char>> {
    let mut rows = Vec::with_capacity(pane.screen.history_len() + pane.screen.rows);
    for i in 0..pane.screen.history_len() {
        if let Some(row) = pane.screen.history_row(i) {
            rows.push(row.iter().map(|c| c.ch).collect());
        }
    }
    for y in 0..pane.screen.rows {
        if let Some(row) = pane.screen.row(y) {
            rows.push(row.iter().map(|c| c.ch).collect());
        }
    }
    rows
}

/// 向左找一个词的边界（分隔符按 `delimiters`，空白始终算分隔）。
fn word_left(text: &[char], col: usize, delimiters: &str) -> usize {
    let mut index = col.min(text.len());
    while index > 0 && !is_word_char(text[index - 1], delimiters) {
        index -= 1;
    }
    while index > 0 && is_word_char(text[index - 1], delimiters) {
        index -= 1;
    }
    index
}

/// 向右找一个词的边界。
fn word_right(text: &[char], col: usize, delimiters: &str) -> usize {
    let mut index = col.min(text.len());
    while index < text.len() && !is_word_char(text[index], delimiters) {
        index += 1;
    }
    while index < text.len() && is_word_char(text[index], delimiters) {
        index += 1;
    }
    index
}

/// 绝对行的可视区起点（含回看缓冲时的起始行号）。
fn pane_start_row(pane: &PaneState, rect: Rect) -> usize {
    let visible = rect.h.min(pane.screen.rows.max(1));
    let total = pane.screen.history_len() + pane.screen.rows;
    total.saturating_sub(visible + pane.scroll_visible)
}

fn adjacent(pane: &Rect, sep: &Rect) -> bool {
    if sep.w == 1 {
        let vertical_overlap = pane.y < sep.bottom() && sep.y < pane.bottom();
        vertical_overlap && (pane.right() == sep.x || pane.x == sep.x + 1)
    } else {
        let horizontal_overlap = pane.x < sep.right() && sep.x < pane.right();
        horizontal_overlap && (pane.bottom() == sep.y || pane.y == sep.y + 1)
    }
}

/// 命中坐标所在的窗格。
fn pane_at(panes: &[(u32, Rect)], x: usize, y: usize) -> Option<(u32, Rect)> {
    panes
        .iter()
        .find(|(_, rect)| x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom())
        .copied()
}

/// 写一个字符到画布；宽字符会同时标记右半格，保证渲染器与终端列宽一致。
fn put(canvas: &mut [Cell], cols: usize, x: usize, y: usize, ch: char, attrs: Attrs) {
    let rows = canvas.len() / cols.max(1);
    if x >= cols || y >= rows {
        return;
    }
    let base = y * cols + x;
    let width = char_width(ch);
    if width == 2 && x + 1 >= cols {
        // 宽字符放不下：退化成空格，避免把行尾撑爆。
        canvas[base] = Cell {
            ch: ' ',
            attrs,
            link: 0,
            combining: 0,
        };
        return;
    }
    canvas[base] = Cell {
        ch,
        attrs,
        link: 0,
        combining: 0,
    };
    if width == 2 {
        let mut tail = attrs;
        tail.flags |= ATTR_WIDE_TAIL;
        canvas[base + 1] = Cell {
            ch: ' ',
            attrs: tail,
            link: 0,
            combining: 0,
        };
    }
}

fn put_str(
    canvas: &mut [Cell],
    cols: usize,
    rows: usize,
    x: usize,
    y: usize,
    text: &str,
    attrs: Attrs,
    max_width: usize,
) {
    if y >= rows {
        return;
    }
    let mut offset = 0usize;
    for ch in text.chars() {
        let width = char_width(ch).max(1);
        if offset + width > max_width {
            break;
        }
        put(canvas, cols, x + offset, y, ch, attrs);
        offset += width;
    }
}

/// 把 `Color` 解析成 RGB（选区混合用；无法解析时返回 `None`）。
fn color_rgb(color: Color, scheme: &ColorScheme) -> Option<(u8, u8, u8)> {
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(index) => scheme
            .ansi
            .and_then(|palette| palette.get(index as usize).copied())
            .and_then(|color| match color {
                Color::Rgb(r, g, b) => Some((r, g, b)),
                _ => None,
            }),
        Color::Default => None,
    }
}

/// 多段混色：`alpha` 是上层颜色的占比（0–1）。
fn blend_rgb(top: (u8, u8, u8), bottom: (u8, u8, u8), alpha: f32) -> (u8, u8, u8) {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |t: u8, b: u8| ((t as f32) * a + (b as f32) * (1.0 - a)).round() as u8;
    (
        mix(top.0, bottom.0),
        mix(top.1, bottom.1),
        mix(top.2, bottom.2),
    )
}

/// 覆盖层列表行：选中行铺底色。
fn put_overlay_row(
    canvas: &mut [Cell],
    cols: usize,
    rows: usize,
    x: usize,
    y: usize,
    width: usize,
    line: &str,
    selected: bool,
) {
    let attrs = if selected {
        Attrs {
            fg: Color::Rgb(0xFF, 0xFF, 0xFF),
            bg: OVERLAY_SEL_BG,
            flags: ATTR_BOLD,
        }
    } else {
        Attrs {
            fg: OVERLAY_FG,
            bg: OVERLAY_BG,
            flags: 0,
        }
    };
    for cx in x..x.saturating_add(width).min(cols) {
        put(canvas, cols, cx, y, ' ', attrs);
    }
    put_str(canvas, cols, rows, x + 1, y, line, attrs, width.saturating_sub(1));
}

/// 竖排标签栏的宽度（列）。
const TAB_COL_W: usize = 22;
/// 标签栏溢出时右侧滑块区宽度（含左右箭头）。
const TAB_SLIDER_W: usize = 11;
/// 标签末尾关闭按钮占用的列数（中间是「×」，两侧留白方便点击）。
const TAB_CLOSE_WIDTH: usize = 3;
/// 「+」新建按钮占用的列数（中间是「+」）。
const TAB_PLUS_WIDTH: usize = 3;
/// 「⋯」图形菜单按钮占用的列数。
const TAB_MENU_WIDTH: usize = 3;
/// 自绘标题栏右侧按钮宽度（每个按钮 2 列，共 最小化/最大化/关闭 三个）。
const CAPTION_BUTTON_W: usize = 2;
pub const CAPTION_WIDTH: usize = CAPTION_BUTTON_W * 3;
/// 顶部标签栏占用的字符行数（GUI 会在像素层重绘卡片与按钮）。
pub const TAB_BAR_ROWS: usize = 1;

/// 自绘标题栏右侧的窗口按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionButton {
    Minimize,
    Maximize,
    Close,
}

/// 标签右键菜单项（顺序与 `run_tab_menu` 一致）。
const TAB_MENU_ITEMS: [&str; 6] = [
    "新建标签页",
    "复制标签页",
    "重命名…",
    "关闭标签页",
    "关闭其他标签页",
    "关闭右侧标签页",
];

/// 图形菜单项：设置 / 关于 / 默认终端等图形化入口（顺序即显示顺序）。
const MAIN_MENU_ITEMS: [(&str, Action); 6] = [
    ("命令面板", Action::CommandPalette),
    ("设置", Action::Settings),
    ("搜索回看", Action::Search),
    ("标签页切换器", Action::TabSwitcher),
    ("默认终端", Action::DefaultTerminal),
    ("关于 scterm", Action::About),
];

/// 把 shell 写入标题栏的文本压短：去掉管理员前缀，完整路径只保留末级名称。
///
/// cmd 默认标题是 `C:\Windows\System32\cmd.exe`，PowerShell 常写当前目录，
/// 直接放进标签会占满一整条标签栏，所以这里做统一收敛。
fn shorten_pane_title(title: &str) -> String {
    let mut text = title.trim();
    for prefix in ["Administrator: ", "Administrator:", "管理员: ", "管理员："] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim();
        }
    }
    // 形如 `C:\dir`、`\\server\share`、`/usr/bin` 的标题只保留最后一段。
    let looks_like_path = text.contains(":\\")
        || text.starts_with("\\\\")
        || (text.starts_with('/') && !text.contains(' '));
    if looks_like_path {
        if let Some(name) = text.rsplit(['\\', '/']).find(|part| !part.is_empty()) {
            return name.to_string();
        }
    }
    text.to_string()
}

/// 标签页标题：`序号:名称`，后台标签追加状态标记（`!` 响铃、`✗码` 失败；成功不标记）。
/// `pane_title` 是窗格自己用 OSC 0/2 设置的标题：没手动重命名时优先显示它，
/// 这样 `ssh` / `vim` 之类的程序能把自己的名字放进标签栏。
fn tab_label(index: usize, tab: &Tab, pane_title: &str) -> String {
    let mut mark = String::new();
    if tab.bell {
        mark.push_str(" !");
    } else if let Some(code) = tab.last_exit {
        if code != 0 {
            mark.push_str(&format!(" ✗{code}"));
        }
    }
    let name = if tab.custom_title || pane_title.trim().is_empty() {
        tab.title.as_str()
    } else {
        pane_title.trim()
    };
    format!(" {}:{}{} ", index + 1, name, mark)
}

/// 选一个在给定底色上清晰可读的前景色（深底用亮字，浅底用黑字）。
fn contrast_color(bg: Color) -> Color {
    let light = match bg {
        Color::Default => false,
        Color::Indexed(index) => index >= 8,
        Color::Rgb(r, g, b) => {
            0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32 > 140.0
        }
    };
    if light {
        Color::Indexed(0)
    } else {
        Color::Indexed(15)
    }
}

/// 把字符串包成 TOML 双引号值：转义反斜杠与引号，Windows 路径才能原样读回。
fn quote_toml(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// 背景合成：渐变（或纯色）打底，再按不透明度把图片采样叠上去。
///
/// 只处理 `bg == Color::Default` 的单元格，程序显式设置的底色（标签栏、
/// 命令面板、提示条）保持原样。图片采样先按 `dim` 压暗，再按 `opacity` 混合。
fn apply_background(
    canvas: &mut [Cell],
    cols: usize,
    rows: usize,
    gradient: Option<&Gradient>,
    base: (u8, u8, u8),
    image: Option<(&[Option<(u8, u8, u8)>], u8, u8)>,
) {
    if cols == 0 || rows == 0 {
        return;
    }
    for y in 0..rows {
        for x in 0..cols {
            let index = y * cols + x;
            let Some(cell) = canvas.get_mut(index) else {
                return;
            };
            if cell.attrs.bg != Color::Default {
                continue;
            }
            let mut color = match gradient.map(|g| g.at(x, y, cols, rows)) {
                Some(Color::Rgb(r, g, b)) => (r, g, b),
                _ => base,
            };
            if let Some((samples, opacity, dim)) = image {
                if let Some(Some((r, g, b))) = samples.get(index) {
                    let dimmed = dim_color((*r, *g, *b), dim);
                    color = blend(color, dimmed, opacity);
                }
            }
            cell.attrs.bg = Color::Rgb(color.0, color.1, color.2);
        }
    }
}

/// 按百分比压暗颜色（`dim = 100` 时全黑）。
fn dim_color(color: (u8, u8, u8), dim: u8) -> (u8, u8, u8) {
    let keep = 100u32.saturating_sub(dim.min(100) as u32);
    let scale = |v: u8| ((v as u32 * keep) / 100) as u8;
    (scale(color.0), scale(color.1), scale(color.2))
}

/// 按百分比把 `top` 叠到 `bottom` 上（0 = 全 bottom，100 = 全 top）。
fn blend(bottom: (u8, u8, u8), top: (u8, u8, u8), percent: u8) -> (u8, u8, u8) {
    let p = percent.min(100) as u32;
    let mix = |a: u8, b: u8| ((a as u32 * (100 - p) + b as u32 * p) / 100) as u8;
    (mix(bottom.0, top.0), mix(bottom.1, top.1), mix(bottom.2, top.2))
}

/// 滚动条几何：返回 (拇指高度, 拇指距轨道顶部的行数)。
///
/// `offset` 为回看行数（0 = 最新输出，`history` = 最早），拇指随之从底部移到顶部。
fn scrollbar_geometry(visible: usize, history: usize, offset: usize) -> (usize, usize) {
    let visible = visible.max(1);
    let total = visible + history;
    let thumb_h = (visible * visible / total.max(1)).clamp(1, visible);
    let avail = visible - thumb_h;
    if history == 0 || avail == 0 {
        return (thumb_h, 0);
    }
    let shift = avail - (avail * offset.min(history) / history);
    (thumb_h, shift)
}

/// 保留开头的 `max_cells` 列（常驻提示被挤窄时用）。
fn truncate_right(text: &str, max_cells: usize) -> String {
    let mut out = String::new();
    let mut width = 0usize;
    for ch in text.chars() {
        let w = char_width(ch).max(1);
        if width + w > max_cells {
            break;
        }
        width += w;
        out.push(ch);
    }
    out
}

/// 截到 `max_cells` 列以内，超出时保留末尾（路径尾部更有信息量）并加 `…`。
fn truncate_left(text: &str, max_cells: usize) -> String {
    if cells_width(text) <= max_cells {
        return text.to_string();
    }
    let mut tail: Vec<char> = Vec::new();
    let mut width = 0usize;
    for ch in text.chars().rev() {
        let w = char_width(ch).max(1);
        if width + w + 1 > max_cells {
            break;
        }
        width += w;
        tail.push(ch);
    }
    tail.reverse();
    format!("…{}", tail.into_iter().collect::<String>())
}

/// 字符串在终端里占用的列数（CJK 占 2 列）。
fn cells_width(text: &str) -> usize {
    text.chars().map(|c| char_width(c).max(1)).sum()
}

/// 单行输入框里光标所在的列：正常在文本末尾；被 `truncate_left` 截断时贴最右边。
fn input_caret(prefix: &str, text: &str, cols: usize) -> usize {
    let used = cells_width(prefix) + cells_width(text) + 1; // +1 是结尾的 `_` 光标
    let column = if used <= cols {
        used - 1
    } else {
        cols.saturating_sub(2)
    };
    column.min(cols.saturating_sub(1))
}

/// 单元格在 HTML 里的内联样式（前景色 + 非默认时的背景色 + 粗体）。
fn html_style(cell: &Cell, scheme: &ColorScheme) -> String {
    let fg = html_color(cell.attrs.fg, scheme, (0xCC, 0xCC, 0xCC));
    let mut style = format!("color:#{fg}");
    if !matches!(cell.attrs.bg, Color::Default) {
        let bg = html_color(cell.attrs.bg, scheme, (0x0C, 0x0C, 0x0C));
        style.push_str(&format!(";background-color:#{bg}"));
    }
    if cell.attrs.flags & ATTR_BOLD != 0 {
        style.push_str(";font-weight:bold");
    }
    style
}

/// 颜色转 `RRGGBB`；`Color::Default` 用调用方给的兜底色。
fn html_color(color: Color, scheme: &ColorScheme, fallback: (u8, u8, u8)) -> String {
    let rgb = match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(index) => scheme
            .ansi
            .and_then(|palette| palette.get(index as usize).copied())
            .and_then(|color| match color {
                Color::Rgb(r, g, b) => Some((r, g, b)),
                _ => None,
            }),
        Color::Default => None,
    }
    .unwrap_or(fallback);
    format!("{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
}

/// HTML 转义（只处理会在 `<pre>` 里破坏结构的三个字符）。
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn draw_box(canvas: &mut [Cell], cols: usize, rows: usize, rect: Rect, attrs: Attrs) {
    if rect.w < 2 || rect.h < 2 {
        return;
    }
    for x in rect.x..rect.right() {
        put(canvas, cols, x, rect.y, '─', attrs);
        put(canvas, cols, x, rect.bottom() - 1, '─', attrs);
    }
    for y in rect.y..rect.bottom() {
        put(canvas, cols, rect.x, y, '│', attrs);
        put(canvas, cols, rect.right() - 1, y, '│', attrs);
    }
    // 圆角边框：Cascadia Mono / Consolas 都带 U+256D..U+2570，观感比直角柔和。
    put(canvas, cols, rect.x, rect.y, '╭', attrs);
    put(canvas, cols, rect.right() - 1, rect.y, '╮', attrs);
    put(canvas, cols, rect.x, rect.bottom() - 1, '╰', attrs);
    put(canvas, cols, rect.right() - 1, rect.bottom() - 1, '╯', attrs);
    for y in rect.y + 1..rect.bottom() - 1 {
        for x in rect.x + 1..rect.right() - 1 {
            put(canvas, cols, x, y, ' ', attrs);
        }
    }
    let _ = rows;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{Chord, SplitAxis};
    use crate::config::Config;
    use crate::input::KeyEvent;
    use std::sync::mpsc;
    use std::sync::mpsc::Receiver;

    fn make_app() -> (App, Receiver<Vec<u8>>) {
        let (tx, rx) = mpsc::channel();
        let mut config = Config::default();
        // 多数测试关心关闭动作本身；确认框另有专门用例。
        config.behavior.confirm_close = false;
        config.behavior.confirm_multiline_paste = false;
        (App::new(config, 80, 24, tx), rx)
    }

    fn frames(rx: &Receiver<Vec<u8>>) -> Vec<(FrameType, Vec<u8>)> {
        let mut out = Vec::new();
        while let Ok(raw) = rx.try_recv() {
            let (ty, _len) = proto::decode_header(&raw[..12]).unwrap();
            out.push((ty, raw[12..].to_vec()));
        }
        out
    }

    #[test]
    fn tab_bar_layer_is_single_row_with_rounded_caption_buttons() {
        let (mut app, _rx) = make_app();
        let frame = app.compose();
        let layer = frame.tab_bar.expect("顶部标签栏应提供像素级图层");
        assert_eq!(layer.rows, 1);
        assert_eq!(layer.captions.len(), 3, "最小化/最大化/关闭三个按钮");
        assert!(layer.items.iter().any(|item| item.active), "应有活动标签");
        assert!(layer.plus.is_some());
        assert_eq!(app.tab_at_point(2, 0), Some(0));
        assert_eq!(
            app.tab_at_point(2, 1),
            None,
            "单行标签栏下方是内容区，不再命中标签"
        );
        assert_eq!(app.caption_hit(app.cols - 1, 0), Some(CaptionButton::Close));
    }

    #[test]
    fn overlay_layer_dims_background_and_fades_in() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::Palette(PaletteState::new()));
        let frame = app.compose();
        let layer = frame.overlay.expect("覆盖层应提供遮罩矩形");
        assert!(layer.rect.2 > 0 && layer.rect.3 > 0);
        assert!(
            layer.dim < app.config.render.overlay_dim,
            "第一帧应处于淡入过程中：{}",
            layer.dim
        );
        // 淡入结束后达到配置强度。
        app.overlay_since = Some(Instant::now() - std::time::Duration::from_millis(200));
        let frame = app.compose();
        assert_eq!(
            frame.overlay.map(|layer| layer.dim),
            Some(app.config.render.overlay_dim)
        );
        assert!(!app.overlay_animating(), "淡入结束后不再持续出帧");
    }

    #[test]
    fn unfocused_window_uses_hollow_cursor() {
        let (mut app, _rx) = make_app();
        assert!(!app.compose().cursor_hollow);
        app.window_focused = false;
        assert!(app.compose().cursor_hollow);
    }

    #[test]
    fn dragged_tab_gets_accent_outline() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        app.tab_dragging = true;
        app.tab_press = Some((0, 0));
        let layer = app.compose().tab_bar.expect("应有像素级标签栏");
        assert!(layer.items[0].dragging, "被拖动的标签应带描边标记");
        assert!(!layer.items[1].dragging);
        app.tab_dragging = false;
        let layer = app.compose().tab_bar.unwrap();
        assert!(layer.items.iter().all(|item| !item.dragging));
    }

    #[test]
    fn focus_mode_hides_tab_bar_and_status_bar() {
        let (mut app, _rx) = make_app();
        let (content, bar) = app.focus_mode_rects();
        assert_eq!((content.x, content.y, content.w, content.h), (1, 1, 78, 22));
        assert_eq!(bar.h, TAB_BAR_ROWS);

        app.toggle_focus_mode();
        let (content, bar) = app.focus_mode_rects();
        assert_eq!((content.x, content.y, content.w, content.h), (1, 0, 78, 24));
        assert_eq!((bar.w, bar.h), (0, 0), "标签栏应完全隐藏");
        assert!(app.tab_at(0).is_none(), "隐藏后不应再命中标签");

        app.toggle_focus_mode();
        assert_eq!(app.focus_mode_rects().1.h, TAB_BAR_ROWS);
    }

    #[test]
    fn window_commands_open_tabs_and_panes() {
        let (mut app, _rx) = make_app();
        app.run_window_command("new-tab\tprofile=cmd").unwrap();
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[1].title, "cmd");

        app.run_window_command("split-v\tprofile=cmd").unwrap();
        assert_eq!(app.active_tab().unwrap().tree.leaves().len(), 2);

        app.run_window_command("focus-tab\t1").unwrap();
        assert_eq!(app.active, 0);

        assert!(app.run_window_command("focus-tab\t9").is_err());
        assert!(app.run_window_command("bogus").is_err());
        assert!(app.run_window_command("new-tab\tprofile=missing").is_err());
    }

    #[test]
    fn ime_anchor_follows_overlay_text_box() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::Rename {
            text: "abc".to_string(),
        });
        let frame = app.compose();
        assert_eq!(frame.cursor, None, "覆盖层下终端光标应隐藏");
        let column = cells_width(" 重命名标签: ") + 3;
        assert_eq!(frame.ime_anchor, Some((column, 0)));
    }

    #[test]
    fn ime_anchor_falls_back_to_terminal_cursor() {
        let (mut app, _rx) = make_app();
        let frame = app.compose();
        assert_eq!(frame.ime_anchor, frame.cursor);
    }

    #[test]
    fn input_caret_clamps_when_line_is_truncated() {
        // 正常情况：光标停在文本末尾（前缀 5 列 + 文本 2 列）。
        assert_eq!(input_caret(" ab: ", "xy", 40), 7);
        // 被 truncate_left 截断：贴到最右边倒数第二列（最后一列是 `_`）。
        assert_eq!(input_caret(" ab: ", &"x".repeat(30), 10), 8);
    }

    #[test]
    fn screen_diff_matches_local_parsing() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let (cols, rows) = (app.panes[&id].screen.cols, app.panes[&id].screen.rows);
        let mut reference = Screen::new(cols, rows, 10000);
        let mut parser = Parser::new();
        let mut remote = crate::ipc::screen_sync::RemoteScreen::new(
            cols as u16, rows as u16, 10000,
        );
        app.set_screen_diff(true);
        let chunks: [&[u8]; 4] = [
            b"one\r\n",
            b"two \xe4\xb8\xad\xe6\x96\x87\r\n",
            b"\x1b[31mred\x1b[0m\r\n",
            b"\x1b[2J\x1b[Hclear\r\n",
        ];
        for chunk in chunks {
            parser.feed(chunk, &mut reference);
            let payload = remote.feed(id, chunk);
            let diff = msg::ScreenDiff::decode(&payload).expect("解码差分");
            app.apply_screen_diff(diff);
        }
        let screen = &app.panes[&id].screen;
        for y in 0..rows {
            assert_eq!(
                screen.row(y),
                reference.row(y),
                "第 {y} 行应与本地解析一致"
            );
        }
        assert_eq!(screen.cursor_x, reference.cursor_x);
        assert_eq!(screen.cursor_y, reference.cursor_y);
        assert_eq!(screen.history_len(), reference.history_len());
    }

    #[test]
    fn settings_panel_uses_configured_language() {
        let (tx, _rx) = mpsc::channel();
        let mut config = Config::default();
        config.gui.language = crate::config::Language::En;
        let mut app = App::new(config, 100, 30, tx);
        app.execute(Action::Settings);
        let frame = app.compose();
        let text: String = frame.cells.iter().map(|cell| cell.ch).collect();
        assert!(text.contains("Color scheme"), "英文设置面板应显示英文行名");
        assert!(text.contains("Settings"), "面板标题应为英文");
    }

    #[test]
    fn accessible_text_reads_visible_screen() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"first line\r\nsecond \xe4\xb8\xad\xe6\x96\x87\r\n");
        let text = app.accessible_text();
        assert!(text.contains("first line"), "{text}");
        assert!(text.contains("second 中文"), "{text}");
        assert!(text.ends_with("\r\n"));
    }

    #[test]
    fn selection_html_keeps_colors_and_escapes_markup() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        // 红色文字 + 尖括号，验证样式与转义。
        app.on_pane_output(id, b"\x1b[31ma<b>&c\x1b[0m\r\n");
        let history = app.panes[&id].screen.history_len();
        let selection = Selection {
            pane: id,
            anchor: (0, history),
            head: (5, history),
            dragging: false,
            block: false,
        };
        let html = app.selection_html(selection).expect("应生成 HTML");
        assert!(html.contains("color:#"), "应带前景色：{html}");
        assert!(html.contains("&lt;b&gt;&amp;c"), "尖括号与 & 应转义：{html}");
        assert!(html.starts_with("<pre"));
    }

    #[test]
    fn chord_sequence_needs_both_keys() {
        let (tx, _rx) = mpsc::channel();
        let mut config = Config::default();
        config.action_bindings.push(crate::config::ActionBinding {
            command: "newTab".to_string(),
            keys: "ctrl+a,b".to_string(),
        });
        let mut app = App::new(config, 80, 24, tx);
        let before = app.tabs.len();
        app.on_key(&KeyEvent::simple(0x41, Some('a'), true, false, false));
        assert_eq!(app.tabs.len(), before, "第一个键只进入待匹配状态");
        app.on_key(&KeyEvent::simple(0x42, Some('b'), false, false, false));
        assert_eq!(app.tabs.len(), before + 1, "第二个键应触发新建标签");
    }

    #[test]
    fn attach_tab_binds_existing_pane_ids_without_create_frames() {
        let (tx, rx) = mpsc::channel();
        let mut app = App::new_empty(Config::default(), 80, 24, tx);
        let layout = LayoutNode::parse("h(powershell,cmd)").unwrap();
        assert!(app.attach_tab(&layout, &[7, 9], 42));
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].tree.leaves(), vec![7, 9]);
        assert!(app.panes.contains_key(&7) && app.panes.contains_key(&9));
        assert_eq!(app.session_id, 42);
        assert_eq!(app.next_pane_id, 10, "新窗格 ID 要避开已接入的 ID");
        let sent = frames(&rx);
        assert!(
            !sent.iter().any(|(ty, _)| *ty == FrameType::CreatePane),
            "接入已有会话不应再创建进程"
        );
    }

    #[test]
    fn tear_off_tab_requests_move_and_waits_for_confirmation() {
        let (mut app, rx) = make_app();
        app.new_tab();
        let _ = frames(&rx);
        let leaves = app.tabs[0].tree.leaves();
        app.tear_off_tab(0);
        let sent = frames(&rx);
        let move_frame = sent
            .iter()
            .find(|(ty, _)| *ty == FrameType::MovePanes)
            .expect("应发出 MovePanes");
        let req = msg::MovePanes::decode(&move_frame.1).unwrap();
        assert_eq!(req.pane_ids, leaves);
        assert_eq!(app.tabs.len(), 2, "服务端确认前不动本地标签");
        assert!(app.pending_tear_off.is_some());
    }

    #[test]
    fn starts_with_one_tab_and_one_pane() {
        let (app, rx) = make_app();
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.panes.len(), 1);
        let sent = frames(&rx);
        assert!(sent.iter().any(|(ty, _)| *ty == FrameType::CreatePane));
    }

    #[test]
    fn split_creates_second_pane_and_moves_focus() {
        let (mut app, rx) = make_app();
        let _ = frames(&rx);
        app.split_focused(SplitAxis::Horizontal);
        assert_eq!(app.panes.len(), 2);
        let tab = app.active_tab().unwrap();
        assert_eq!(tab.tree.leaves().len(), 2);
        assert_eq!(tab.focus, 2, "新窗格应获得焦点");
        let sent = frames(&rx);
        assert!(sent.iter().any(|(ty, _)| *ty == FrameType::CreatePane));
        assert!(sent.iter().any(|(ty, _)| *ty == FrameType::Resize));
    }

    #[test]
    fn closing_last_pane_closes_tab() {
        let (mut app, _rx) = make_app();
        app.close_focused_pane();
        assert!(app.tabs.is_empty());
        assert!(app.quit, "最后一个标签页关闭后应退出");
    }

    #[test]
    fn closing_split_pane_restores_full_rect() {
        let (mut app, _rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        app.close_focused_pane();
        assert_eq!(app.panes.len(), 1);
        let tab = app.active_tab().unwrap();
        let (panes, seps) = compute(&tab.tree, app.content_rect());
        assert_eq!(panes.len(), 1);
        assert!(seps.is_empty());
    }

    #[test]
    fn zoom_hides_other_panes_and_blocks_focus_moves() {
        let (mut app, _rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        assert_eq!(app.pane_layout().unwrap().0.len(), 2);
        app.toggle_pane_zoom();
        assert!(app.active_tab().unwrap().zoom);
        let (panes, seps) = app.pane_layout().unwrap();
        assert_eq!(panes.len(), 1, "放大时只显示聚焦窗格");
        assert_eq!(panes[0], (app.focused_pane_id(), app.content_rect()));
        assert!(seps.is_empty());
        // 放大期间焦点不随方向键移动
        let focus = app.focused_pane_id();
        app.focus_direction(Direction::Left);
        assert_eq!(app.focused_pane_id(), focus);
        // 还原后两个窗格回来
        app.toggle_pane_zoom();
        assert_eq!(app.pane_layout().unwrap().0.len(), 2);
    }

    #[test]
    fn single_pane_does_not_zoom() {
        let (mut app, _rx) = make_app();
        app.toggle_pane_zoom();
        assert!(!app.active_tab().unwrap().zoom);
    }

    #[test]
    fn swapping_pane_moves_it_and_keeps_focus() {
        let (mut app, _rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        let (before, _) = compute(&app.active_tab().unwrap().tree, app.content_rect());
        assert_eq!(before[0].0, 1, "窗格 1 在左侧");
        let focus = app.focused_pane_id();
        assert_eq!(focus, 2);
        app.swap_focused_pane(Direction::Left);
        assert_eq!(app.active_tab().unwrap().tree.leaves(), vec![2, 1]);
        assert_eq!(app.focused_pane_id(), focus, "焦点应跟随原窗格内容");
    }

    #[test]
    fn moving_pane_to_new_tab_keeps_it_alive() {
        let (mut app, rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        let _ = frames(&rx);
        let moved = app.focused_pane_id();
        app.move_focused_pane_to_new_tab();
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 1);
        assert_eq!(app.panes.len(), 2, "移走窗格不应关闭进程");
        assert_eq!(app.tabs[0].tree.leaves(), vec![1]);
        assert_eq!(app.tabs[0].focus, 1);
        assert_eq!(app.tabs[1].tree.leaves(), vec![moved]);
        assert_eq!(app.tabs[1].focus, moved);
        let sent = frames(&rx);
        assert!(
            !sent.iter().any(|(ty, _)| *ty == FrameType::ClosePane),
            "移动不是关闭"
        );
    }

    #[test]
    fn resizing_pane_changes_split_ratio() {
        let (mut app, _rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        let (before, _) = compute(&app.active_tab().unwrap().tree, app.content_rect());
        let left = before[0].1.w;
        app.resize_focused_pane(Direction::Left);
        let (after, _) = compute(&app.active_tab().unwrap().tree, app.content_rect());
        assert!(after[0].1.w < left, "向左调整应让左窗格变窄");
        app.resize_focused_pane(Direction::Right);
        let (back, _) = compute(&app.active_tab().unwrap().tree, app.content_rect());
        assert_eq!(back[0].1.w, left, "反向调整应恢复原比例");
    }

    #[test]
    fn split_clears_zoom() {
        let (mut app, _rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        app.toggle_pane_zoom();
        app.split_focused(SplitAxis::Vertical);
        assert!(!app.active_tab().unwrap().zoom);
        assert_eq!(app.pane_layout().unwrap().0.len(), 3);
    }

    #[test]
    fn tab_navigation_wraps() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 1);
        app.next_tab();
        assert_eq!(app.active, 0);
        app.prev_tab();
        assert_eq!(app.active, 1);
    }

    #[test]
    fn closing_tab_keeps_other_tabs_alive() {
        let (mut app, rx) = make_app();
        app.new_tab();
        let _ = frames(&rx);
        app.close_tab();
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.quit);
        let sent = frames(&rx);
        assert!(sent.iter().any(|(ty, _)| *ty == FrameType::ClosePane));
    }

    #[test]
    fn shortcut_dispatches_action_instead_of_forwarding() {
        let (mut app, _rx) = make_app();
        let ctrl_b = KeyEvent::simple(0x42, Some('b'), true, false, false);
        let bytes = app.on_key(&ctrl_b);
        assert!(bytes.is_empty(), "快捷键不应转发给子进程");
        assert_eq!(app.tabs.len(), 2, "Ctrl+B 应新建标签页");

        let plain = KeyEvent::simple(0x41, Some('a'), false, false, false);
        assert_eq!(app.on_key(&plain), b"a", "普通字符应转发");
    }

    #[test]
    fn tab_marks_exit_status_and_bell() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        // 命令开始：清除上一条状态
        app.on_pane_output(id, b"\x1b]133;D;3\x07");
        assert_eq!(app.tabs[0].last_exit, Some(3));
        assert!(tab_label(0, &app.tabs[0], &app.tab_display_name(0)).contains("✗3"));
        app.on_pane_output(id, b"\x1b]133;C\x07");
        assert_eq!(app.tabs[0].last_exit, None);
        app.on_pane_output(id, b"\x1b]133;D;0\x07");
        assert!(
            !tab_label(0, &app.tabs[0], &app.tab_display_name(0)).contains('✓'),
            "成功退出不应在标签上加标记"
        );

        // 响铃 → 标签标记；切回该标签后清除
        app.on_pane_output(id, b"\x07");
        assert!(app.tabs[0].bell);
        assert!(tab_label(0, &app.tabs[0], &app.tab_display_name(0)).contains('!'));
        app.new_tab();
        app.prev_tab();
        assert!(!app.tabs[0].bell);
    }

    #[test]
    fn tab_click_hit_test_uses_cell_width() {
        let (mut app, _rx) = make_app();
        app.tabs[0].title = "中文标题".to_string();
        // "1:中文标题" 每个汉字占两列，点击第二个标签的最左一列必须命中它
        app.new_tab();
        let second = app.tab_segments()[1].0;
        assert_eq!(app.tab_at(second), Some(1));
    }

    fn mouse(x: usize, y: usize, buttons: u32, wheel: i16) -> MouseEvent {
        MouseEvent {
            x,
            y,
            buttons,
            wheel,
            ..Default::default()
        }
    }

    #[test]
    fn overlay_mouse_clicks_menu_items_and_closes() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::MainMenu { selected: 0 });
        let _ = app.compose();
        // 第一项是「命令面板」，点击应直接打开它。
        let first = app.overlay_hits[0].0;
        app.on_mouse(&mouse(
            first.x + 2,
            first.y,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(matches!(app.overlay, Some(Overlay::Palette(_))));

        // 输入「关于」后点结果项，应直接打开关于页。
        if let Some(Overlay::Palette(state)) = app.overlay.as_mut() {
            state.query = "关于".to_string();
        }
        let _ = app.compose();
        let about = app
            .overlay_hits
            .iter()
            .find_map(|(rect, click)| match click {
                OverlayClick::Palette {
                    action: Action::About,
                    ..
                } => Some(*rect),
                _ => None,
            })
            .expect("命令面板里应有关于项");
        app.on_mouse(&mouse(
            about.x + 1,
            about.y,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(matches!(app.overlay, Some(Overlay::About { .. })));

        // 点面板外应关闭（与 Esc 同义）。
        let _ = app.compose();
        let outside = app.overlay_hits[0].0;
        app.on_mouse(&mouse(
            outside.x.saturating_sub(2),
            0,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(app.overlay.is_none(), "点面板外应关闭关于页");
    }

    #[test]
    fn overlay_mouse_tab_menu_and_confirm_buttons() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::TabMenu {
            index: 0,
            selected: 0,
        });
        let _ = app.compose();
        // 第三项是「重命名…」。
        let rename = app.overlay_hits[2].0;
        app.on_mouse(&mouse(
            rename.x + 2,
            rename.y,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(matches!(app.overlay, Some(Overlay::Rename { .. })));

        app.overlay = Some(Overlay::Confirm {
            prompt: "关闭标签页？".to_string(),
            action: ConfirmAction::CloseTab(0),
        });
        let _ = app.compose();
        let cancel = app
            .overlay_hits
            .iter()
            .find_map(|(rect, click)| match click {
                OverlayClick::ConfirmNo => Some(*rect),
                _ => None,
            })
            .expect("确认框应有取消按钮");
        app.on_mouse(&mouse(
            cancel.x + 1,
            cancel.y,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(app.overlay.is_none(), "点取消应关闭确认框");
        assert_eq!(app.tabs.len(), 1, "取消后不应关闭标签页");
    }

    #[test]
    fn settings_panel_mouse_selects_and_adjusts() {
        use crate::render::GradientDir;
        let (mut app, _rx) = make_app();
        app.execute(Action::Settings);
        let rect = App::settings_panel_rect(app.cols, app.rows);
        let selected = |app: &App| match &app.overlay {
            Some(Overlay::Settings(state)) => state.selected,
            _ => panic!("设置面板应打开"),
        };
        let row_y = |index: usize| rect.y + 2 + index;

        // 点「渐变配色」行首：整行可点，选中并取值 +1（并顺手打开渐变）。
        app.on_mouse(&mouse(
            rect.x + 2,
            row_y(3),
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert_eq!(selected(&app), 3);
        assert_eq!(settings::palette_index(&app.config), 1);
        assert_eq!(app.config.render.gradient, Some(GradientDir::Vertical));

        // 点该行最右侧同样生效：再 +1。
        app.on_mouse(&mouse(
            rect.right() - 1,
            row_y(3),
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert_eq!(settings::palette_index(&app.config), 2);

        // 滚轮向上回到上一行。
        app.on_mouse(&mouse(rect.x + 2, row_y(3), 0, 1));
        assert_eq!(selected(&app), 2);

        // 面板外点击不改变选中。
        app.on_mouse(&mouse(
            rect.x + 2,
            app.rows - 1,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert_eq!(selected(&app), 2);
    }

    #[test]
    fn tab_bar_plus_click_opens_tab() {
        let (mut app, _rx) = make_app();
        let x = app.tab_bar_plus_x(app.cols).expect("宽屏应显示「+」");
        // 「+」是 3 列宽按钮，点在中间也应该新建标签。
        app.on_mouse(&mouse(x + TAB_PLUS_WIDTH / 2, 0, FROM_LEFT_1ST_BUTTON_PRESSED, 0));
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 1, "新建的标签应获得焦点");
    }

    #[test]
    fn tab_bar_middle_click_closes_tab() {
        let (mut app, rx) = make_app();
        app.new_tab();
        app.activate_tab(0);
        let _ = frames(&rx);
        let second = app.tab_segments()[1].0;
        app.on_mouse(&mouse(second, 0, FROM_LEFT_2ND_BUTTON_PRESSED, 0));
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.active, 0);
        assert!(!app.quit);
        let sent = frames(&rx);
        assert!(sent.iter().any(|(ty, _)| *ty == FrameType::ClosePane));

        // 关闭当前标签之前的标签时，active 随之下移。
        app.new_tab();
        assert_eq!(app.active, 1);
        app.on_mouse(&mouse(0, 0, FROM_LEFT_2ND_BUTTON_PRESSED, 0));
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.active, 0);
    }

    #[test]
    fn tab_bar_close_button_closes_tab() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        let (start, width) = app.tab_segments()[1];
        let close = start + width - 1;
        assert_eq!(app.tab_close_at(close), Some(1), "标签末列应是关闭按钮");
        assert_eq!(
            app.tab_close_at(start + width - TAB_CLOSE_WIDTH),
            Some(1),
            "关闭按钮占 3 列，整块都可点"
        );
        assert_eq!(app.tab_close_at(start), None, "标签开头不是关闭按钮");
        app.on_mouse(&mouse(close, 0, FROM_LEFT_1ST_BUTTON_PRESSED, 0));
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.active, 0);
    }

    #[test]
    fn dragging_tab_reorders_and_keeps_active_tab() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        app.new_tab();
        let ids: Vec<u32> = app.tabs.iter().map(|t| t.focus).collect();
        assert_eq!(app.active, 2, "最后新建的标签获得焦点");
        let (start, _) = app.tab_segments()[0];
        app.tab_press = Some((0, start));
        let (target, _) = app.tab_segments()[2];
        let mut ev = mouse(target, 0, FROM_LEFT_1ST_BUTTON_PRESSED, 0);
        ev.moved = true;
        app.on_mouse(&ev);
        assert_eq!(app.tabs[0].focus, ids[1]);
        assert_eq!(app.tabs[1].focus, ids[2]);
        assert_eq!(app.tabs[2].focus, ids[0]);
        assert_eq!(
            app.active_tab().unwrap().focus,
            ids[2],
            "激活标签应跟随原标签移动"
        );
    }

    #[test]
    fn tab_color_comes_from_profile() {
        let (mut app, _rx) = make_app();
        // 第一个标签用的是默认 profile，不一定是 profiles[0]。
        let index = app
            .config
            .profiles
            .iter()
            .position(|p| p.name == app.config.default_profile)
            .expect("默认 profile 应存在");
        app.config.profiles[index].tab_color = Some(Color::Rgb(0x20, 0x40, 0x80));
        assert_eq!(app.tab_color_for(0), Some(Color::Rgb(0x20, 0x40, 0x80)));
        app.config.profiles[index].tab_color = None;
        assert_eq!(app.tab_color_for(0), None);
    }

    #[test]
    fn profile_gradient_overrides_and_inherits() {
        use crate::render::GradientDir;
        let (app, _rx) = make_app();
        let scheme = app.config.scheme("Campbell").cloned().expect("内置 Campbell");
        let mut profile = app.config.profiles[0].clone();
        profile.gradient = GradientOverride::Dir(GradientDir::Horizontal);
        profile.gradient_top = Some(Color::Rgb(1, 2, 3));
        profile.gradient_bottom = Some(Color::Rgb(4, 5, 6));
        let gradient = app
            .background_gradient(Some(&profile), &scheme)
            .expect("覆盖后应有渐变");
        assert_eq!(gradient.dir, GradientDir::Horizontal);
        assert_eq!(gradient.from, (1, 2, 3));
        assert_eq!(gradient.to, (4, 5, 6));

        profile.gradient = GradientOverride::Off;
        assert!(
            app.background_gradient(Some(&profile), &scheme).is_none(),
            "profile 关闭后不应有渐变"
        );

        profile.gradient = GradientOverride::Inherit;
        profile.gradient_top = None;
        profile.gradient_bottom = None;
        let gradient = app
            .background_gradient(Some(&profile), &scheme)
            .expect("继承全局应有渐变");
        assert_eq!(gradient.dir, app.config.render.gradient.unwrap());
    }

    #[test]
    fn profile_font_falls_back_to_global() {
        let (mut app, _rx) = make_app();
        app.config.render.font_face = Some("Consolas".into());
        app.config.render.font_size = Some(18);
        let name = app.current_profile_name();
        let profile = app
            .config
            .profiles
            .iter_mut()
            .find(|profile| profile.name == name)
            .expect("应有当前 profile");
        profile.font_face = Some("Cascadia Mono".into());
        profile.font_size = None;
        assert_eq!(
            app.effective_font(),
            (Some("Cascadia Mono".to_string()), Some(18)),
            "字体覆盖、字号回退全局"
        );
    }

    #[test]
    fn profile_settings_rows_update_active_profile() {
        let (mut app, _rx) = make_app();
        app.execute(Action::Settings);
        let key = |vk| KeyEvent::simple(vk, None, false, false, false);
        let goto = |app: &mut App, row: Row| {
            let target = settings::ROWS
                .iter()
                .position(|item| *item == row)
                .expect("应有该行");
            if let Some(Overlay::Settings(state)) = app.overlay.as_mut() {
                state.selected = target;
            }
        };
        let name = app.current_profile_name();
        let profile = |app: &App| {
            app.config
                .profiles
                .iter()
                .find(|profile| profile.name == name)
                .cloned()
                .expect("应有当前 profile")
        };

        goto(&mut app, Row::ProfileGradient);
        app.on_key(&key(crate::input::VK_RIGHT));
        assert_eq!(profile(&app).gradient, GradientOverride::Off);

        goto(&mut app, Row::ProfileGradientPalette);
        app.on_key(&key(crate::input::VK_RIGHT));
        assert_eq!(
            profile(&app).gradient_top,
            settings::palette_colors(1).0,
            "应写入第 1 套预设的顶部色"
        );

        goto(&mut app, Row::ProfileTabColor);
        app.on_key(&key(crate::input::VK_RIGHT));
        assert_eq!(profile(&app).tab_color, Some(settings::TAB_COLORS[0].1));

        goto(&mut app, Row::ProfileFont);
        app.on_key(&key(crate::input::VK_RIGHT));
        assert_eq!(
            profile(&app).font_face,
            settings::FONT_FACES[1].1.map(str::to_string),
            "第 1 项应是继承（不覆盖）的下一个字体"
        );

        goto(&mut app, Row::ProfileFontSize);
        app.on_key(&key(crate::input::VK_RIGHT));
        assert_eq!(profile(&app).font_size, Some(settings::FONT_SIZES[0]));
    }

    #[test]
    fn settings_panel_scrolls_to_selected() {
        let (mut app, _rx) = make_app();
        app.execute(Action::Settings);
        let last = settings::ROWS.len() - 1;
        if let Some(Overlay::Settings(state)) = app.overlay.as_mut() {
            state.selected = last;
        }
        let rect = App::settings_panel_rect(app.cols, app.rows);
        let visible = App::settings_visible_rows(rect.h);
        assert!(visible < settings::ROWS.len(), "面板高度应不足以显示全部行");
        let first = App::settings_first_visible(last, rect.h);
        assert!(first > 0, "选中最后一行时应向上滚动");
        assert_eq!(first + visible - 1, last, "最后一行应刚好落在可视区末尾");
    }

    #[test]
    fn contrast_color_picks_readable_foreground() {
        assert_eq!(contrast_color(Color::Rgb(20, 20, 20)), Color::Indexed(15));
        assert_eq!(contrast_color(Color::Rgb(240, 240, 240)), Color::Indexed(0));
        assert_eq!(contrast_color(Color::Indexed(1)), Color::Indexed(15));
        assert_eq!(contrast_color(Color::Indexed(15)), Color::Indexed(0));
    }

    #[test]
    fn tab_bar_wheel_switches_tabs() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        assert_eq!(app.active, 1);
        app.on_mouse(&mouse(1, 0, 0, 1));
        assert_eq!(app.active, 0);
        app.on_mouse(&mouse(1, 0, 0, -1));
        assert_eq!(app.active, 1);
    }

    #[test]
    fn tab_bar_shortcuts_select_tabs() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        app.new_tab();
        assert_eq!(app.active, 2);
        app.execute(Action::SelectTab(0));
        assert_eq!(app.active, 0);
        app.execute(Action::LastTab);
        assert_eq!(app.active, 2);
        app.execute(Action::SelectTab(7));
        assert_eq!(app.active, 2, "越界的目标标签页不应改变焦点");
    }

    #[test]
    fn about_overlay_shows_version_and_homepage() {
        let (mut app, _rx) = make_app();
        app.config.gui.homepage = Some("https://example.com/scterm".to_string());
        app.execute(Action::About);
        let frame = app.compose();
        let text: String = frame
            .cells
            .iter()
            .map(|cell| cell.ch)
            .collect::<String>()
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(text.contains("关于scterm"));
        assert!(text.contains(&format!("sctermv{}", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains("https://example.com/scterm"));
        assert!(!text.contains("QQ"), "关于页不再展示 QQ 群");
        assert!(text.contains("打开官网"), "官网已配置时应显示打开官网按钮");
        app.config.gui.homepage = None;
        let frame = app.compose();
        let text: String = frame
            .cells
            .iter()
            .map(|cell| cell.ch)
            .collect::<String>()
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(!text.contains("打开官网"), "官网未配置时不显示打开官网按钮");
        app.on_key(&KeyEvent::simple(
            crate::input::VK_ESCAPE,
            None,
            false,
            false,
            false,
        ));
        assert!(app.overlay.is_none(), "Esc 应关闭关于页");
    }

    #[test]
    fn default_terminal_overlay_reports_current_terminal() {
        let (mut app, _rx) = make_app();
        app.execute(Action::DefaultTerminal);
        let frame = app.compose();
        let text: String = frame
            .cells
            .iter()
            .map(|cell| cell.ch)
            .collect::<String>()
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(text.contains("当前默认："));
        assert!(text.contains("scterm集成："));
        assert!(text.contains("Enter应用") && text.contains("R移除"));
    }

    #[test]
    fn selection_color_blends_with_background() {
        assert_eq!(
            blend_rgb((0x26, 0x4F, 0x78), (0, 0, 0), 0.5),
            (0x13, 0x28, 0x3C)
        );
        assert_eq!(blend_rgb((0xFF, 0xFF, 0xFF), (0, 0, 0), 0.0), (0, 0, 0));
        assert_eq!(
            blend_rgb((0xFF, 0xFF, 0xFF), (0, 0, 0), 1.0),
            (0xFF, 0xFF, 0xFF)
        );
    }

    #[test]
    fn tab_hover_fades_in() {
        let (mut app, _rx) = make_app();
        app.hover = Some((2, 0));
        app.tick();
        assert_eq!(app.tab_hover_target, Some(0), "悬停应锁定到第一个标签");
        app.tab_hover_since = Instant::now() - std::time::Duration::from_millis(200);
        app.tick();
        let layer = app.compose().tab_bar.expect("应有像素级标签栏");
        assert!(
            (layer.items[0].hover_mix - 1.0).abs() < 0.001,
            "淡入结束后应为 1：{}",
            layer.items[0].hover_mix
        );
        assert!(layer.items.iter().skip(1).all(|item| item.hover_mix == 0.0));
        assert!(!app.tab_hover_animating());
    }

    #[test]
    fn tab_bar_menu_button_opens_main_menu() {
        let (mut app, _rx) = make_app();
        let rect = app.tab_bar_layout(app.cols).menu.expect("应有「⋯」菜单按钮");
        app.on_mouse(&mouse(
            rect.x + 1,
            0,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(matches!(app.overlay, Some(Overlay::MainMenu { .. })));
    }

    #[test]
    fn main_menu_enter_opens_settings() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::MainMenu { selected: 1 });
        app.on_key(&KeyEvent::simple(
            crate::input::VK_RETURN,
            None,
            false,
            false,
            false,
        ));
        assert!(matches!(app.overlay, Some(Overlay::Settings(_))));
    }

    #[test]
    fn status_chip_click_opens_main_menu() {
        let (mut app, _rx) = make_app();
        let y = app.rows.saturating_sub(1);
        app.on_mouse(&mouse(1, y, FROM_LEFT_1ST_BUTTON_PRESSED, 0));
        assert!(matches!(app.overlay, Some(Overlay::MainMenu { .. })));
    }

    #[test]
    fn status_bar_has_no_left_hint() {
        let (mut app, _rx) = make_app();
        app.status = Some((
            "一个很长很长很长很长很长的状态提示".to_string(),
            std::time::Instant::now(),
        ));
        if let Some(pane) = app.focused_pane_mut() {
            pane.screen.cwd = Some("C:\\Windows\\System32\\WindowsPowerShell\\v1.0".to_string());
        }
        assert_eq!(app.status_bar_y(), app.rows - 1, "状态栏应在最下面一行");
        let frame = app.compose();
        let y = app.status_bar_y();
        let row: String = frame.cells[y * frame.cols..(y + 1) * frame.cols]
            .iter()
            .map(|cell| cell.ch)
            .collect();
        let text: String = row.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(!text.contains("help"), "左侧不再显示 help 提示：{row}");
        assert!(text.contains("状态提示"), "右侧临时状态仍应显示：{row}");
    }

    #[test]
    fn right_click_copies_selection_instead_of_pasting() {
        let (mut app, rx) = make_app();
        // 新建标签页本身会产生 CreatePane 帧，先清空。
        let _ = frames(&rx);
        let id = app.focused_pane_id();
        app.selection = Some(Selection {
            pane: id,
            anchor: (0, 0),
            head: (0, 1),
            dragging: false,
            block: false,
        });
        let right = app.content_rect();
        app.on_mouse(&mouse(
            right.x + 2,
            right.y + 1,
            RIGHTMOST_BUTTON_PRESSED,
            0,
        ));
        assert!(app.selection.is_none(), "右键复制后选区应清除");
        assert!(
            rx.try_recv().is_err(),
            "有选区时右键不应把剪贴板内容粘贴进程序"
        );
    }

    #[test]
    fn tab_bar_narrow_hides_plus() {
        let (mut app, _rx) = make_app();
        app.cols = 8;
        assert_eq!(app.tab_bar_plus_x(app.cols), None, "空间不足时不画「+」");
        app.on_mouse(&mouse(0, 0, FROM_LEFT_1ST_BUTTON_PRESSED, 0));
        assert_eq!(app.tabs.len(), 1, "没有「+」时点击不应新建标签");
    }

    #[test]
    fn tab_titles_shorten_paths_and_cap_width() {
        assert_eq!(shorten_pane_title(r"C:\Windows\System32\cmd.exe"), "cmd.exe");
        assert_eq!(
            shorten_pane_title("Administrator: Windows PowerShell"),
            "Windows PowerShell"
        );
        assert_eq!(shorten_pane_title(r"\\server\share\proj"), "proj");
        assert_eq!(shorten_pane_title("Ubuntu"), "Ubuntu");

        let (mut app, _rx) = make_app();
        if let Some(pane) = app.focused_pane_mut() {
            pane.screen.title = r"C:\Windows\System32\WindowsPowerShell\v1.0".to_string();
        }
        assert_eq!(app.tab_display_name(0), "v1.0", "完整路径应只保留末级名称");
        let (_, width) = app.tab_segments()[0];
        let max_width = app.config.gui.tab_max_width;
        assert!(
            width <= max_width + TAB_CLOSE_WIDTH,
            "标签宽度应有上限：{width}"
        );
    }

    #[test]
    fn tab_bar_slider_scrolls_when_tabs_overflow() {
        let (mut app, _rx) = make_app();
        app.cols = 40;
        for _ in 0..10 {
            app.new_tab();
        }
        let layout = app.tab_bar_layout(app.cols);
        let slider = layout.slider.expect("标签溢出时应出现滑块");
        let total: usize = app.tab_segments().iter().map(|(_, width)| *width).sum();
        assert!(total > layout.area.w, "构造的标签应溢出");

        app.on_mouse(&mouse(
            slider.right().saturating_sub(2),
            0,
            FROM_LEFT_1ST_BUTTON_PRESSED,
            0,
        ));
        assert!(app.tab_scroll > 0, "点滑块右侧应向右滚动");
        assert!(
            app.tab_at_point(0, 0).is_some_and(|index| index > 0),
            "滚动后 x=0 应命中后面的标签"
        );
    }

    #[test]
    fn font_zoom_shifts_effective_size() {
        let (mut app, _rx) = make_app();
        let base = app.resolved_font().1;
        app.zoom_font(2);
        assert_eq!(app.resolved_font().1, base + 2);
        app.zoom_font(0);
        assert_eq!(app.resolved_font().1, base, "Ctrl+0 应回到配置字号");
    }

    #[test]
    fn shift_arrow_starts_keyboard_selection() {
        let (mut app, _rx) = make_app();
        if let Some(pane) = app.focused_pane_mut() {
            pane.screen.cursor_x = 3;
            pane.screen.cursor_y = 0;
        }
        app.on_key(&KeyEvent::simple(
            crate::input::VK_LEFT,
            None,
            false,
            false,
            true,
        ));
        let selection = app.selection.expect("Shift+← 应建立选区");
        assert_eq!(selection.anchor, (3, 0));
        assert!(selection.head.0 < selection.anchor.0, "选区头应向左移动");
        app.on_key(&KeyEvent::simple(
            crate::input::VK_ESCAPE,
            None,
            false,
            false,
            false,
        ));
        assert!(app.selection.is_none(), "Esc 应清掉选区");
    }

    #[test]
    fn mark_screen_toggles_for_focused_pane() {
        let (mut app, _rx) = make_app();
        let id = app.tabs[0].focus;
        app.toggle_mark_screen();
        assert_eq!(app.marks.get(&id).map(|list| list.len()), Some(1));
        app.toggle_mark_screen();
        assert_eq!(
            app.marks.get(&id).map(|list| list.len()),
            Some(0),
            "同一位置再次标记应清除"
        );
    }

    #[test]
    fn duplicate_and_move_tabs() {
        let (mut app, _rx) = make_app();
        app.duplicate_tab();
        assert_eq!(app.tabs.len(), 2, "复制标签页应新建一个标签");
        assert_eq!(app.active, 1, "新标签应获得焦点");
        app.shift_tab(-1);
        assert_eq!(app.active, 0, "左移后焦点跟随标签");
        app.shift_tab(1);
        assert_eq!(app.active, 1);
    }

    #[test]
    fn close_other_and_right_tabs() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        app.new_tab();
        app.activate_tab(1);
        app.close_tabs_to_right();
        assert_eq!(app.tabs.len(), 2, "应关闭右侧的 1 个标签");
        assert_eq!(app.active, 1);
        app.close_other_tabs();
        assert_eq!(app.tabs.len(), 1, "应只保留当前标签");
        assert_eq!(app.active, 0);
    }

    #[test]
    fn f11_toggles_fullscreen_flag() {
        let (mut app, _rx) = make_app();
        app.execute(Action::ToggleFullscreen);
        assert!(app.fullscreen, "F11 应进入全屏");
        app.execute(Action::ToggleFullscreen);
        assert!(!app.fullscreen, "再次 F11 应退出全屏");
    }

    #[test]
    fn search_alt_c_toggles_case_sensitivity() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::Search(SearchState::new()));
        app.on_key(&KeyEvent::simple(0x43, Some('c'), false, true, false));
        match &app.overlay {
            Some(Overlay::Search(state)) => assert!(state.case_sensitive, "Alt+C 应切换为区分大小写"),
            _ => panic!("搜索面板应保持打开"),
        }
    }

    #[test]
    fn search_alt_w_and_alt_r_toggle_modes() {
        let (mut app, _rx) = make_app();
        app.overlay = Some(Overlay::Search(SearchState::new()));
        app.on_key(&KeyEvent::simple(0x57, Some('w'), false, true, false));
        app.on_key(&KeyEvent::simple(0x52, Some('r'), false, true, false));
        match &app.overlay {
            Some(Overlay::Search(state)) => {
                assert!(state.whole_word, "Alt+W 应切换为整词匹配");
                assert!(state.regex, "Alt+R 应切换为正则");
                assert!(state.error.is_none(), "空查询不应报正则错误");
            }
            _ => panic!("搜索面板应保持打开"),
        }
    }

    #[test]
    fn command_history_panel_runs_selected_command() {
        let (mut app, rx) = make_app();
        let id = app.tabs[0].focus;
        app.panes
            .get_mut(&id)
            .expect("窗格存在")
            .screen
            .command_history
            .push_back("echo hi".to_string());
        app.execute(Action::CommandHistory);
        match &app.overlay {
            Some(Overlay::CommandHistory { commands, .. }) => {
                assert_eq!(commands.first().map(String::as_str), Some("echo hi"));
            }
            _ => panic!("应打开命令历史面板"),
        }
        app.on_key(&KeyEvent::simple(
            crate::input::VK_RETURN,
            None,
            false,
            false,
            false,
        ));
        assert!(app.overlay.is_none(), "执行后应关闭面板");
        let sent = frames(&rx);
        assert!(
            sent.iter().any(|(ty, payload)| {
                *ty == FrameType::Input && payload.windows(7).any(|w| w == b"echo hi")
            }),
            "历史命令应写回窗格"
        );
    }

    #[test]
    fn trim_paste_removes_trailing_newlines() {
        assert_eq!(trim_trailing_newlines("echo hi\r\n"), "echo hi");
        assert_eq!(trim_trailing_newlines("a\nb\n\n"), "a\nb");
        assert_eq!(trim_trailing_newlines("no-newline"), "no-newline");
    }

    #[test]
    fn plain_url_detection_and_token_cleanup() {
        let cells: Vec<Cell> = "see https://example.com/a?b=1. now"
            .chars()
            .map(|ch| Cell { ch, ..Cell::default() })
            .collect();
        assert_eq!(
            url_at_row(&cells, 6).as_deref(),
            Some("https://example.com/a?b=1"),
            "应去掉结尾句号"
        );
        assert_eq!(url_at_row(&cells, 0), None, "普通单词不算链接");
        assert_eq!(
            url_from_token("(www.rust-lang.org),").as_deref(),
            Some("http://www.rust-lang.org")
        );
    }

    #[test]
    fn word_delimiters_drive_word_navigation() {
        let text: Vec<char> = "a:b".chars().collect();
        assert_eq!(word_right(&text, 0, ":"), 1, "冒号前是词尾");
        assert_eq!(word_right(&text, 0, ""), 3, "空分隔符时整段算一个词");
        assert!(is_word_char(':', ""));
        assert!(!is_word_char(':', ":"));
    }

    #[test]
    fn gradient_fills_default_backgrounds_only() {
        use crate::render::GradientDir;
        let (cols, rows) = (4, 3);
        let mut canvas = vec![Cell::default(); cols * rows];
        canvas[0].attrs.bg = Color::Indexed(8); // 模拟标签栏
        let gradient = Gradient::new((0, 0, 0), (100, 100, 100), GradientDir::Vertical);
        apply_background(
            &mut canvas,
            cols,
            rows,
            Some(&gradient),
            (0x0C, 0x0C, 0x0C),
            None,
        );
        assert_eq!(canvas[0].attrs.bg, Color::Indexed(8), "显式底色不应被覆盖");
        assert_eq!(canvas[cols].attrs.bg, Color::Rgb(50, 50, 50));
        assert_eq!(canvas[2 * cols].attrs.bg, Color::Rgb(100, 100, 100));
        assert_eq!(canvas[2 * cols + 3].attrs.bg, Color::Rgb(100, 100, 100));
    }

    #[test]
    fn background_blends_image_over_gradient() {
        use crate::render::GradientDir;
        let (cols, rows) = (2, 1);
        let mut canvas = vec![Cell::default(); cols * rows];
        canvas[1].attrs.bg = Color::Indexed(8); // 模拟显式底色
        let gradient = Gradient::new((0, 0, 0), (200, 200, 200), GradientDir::Horizontal);
        let pixels = [Some((200, 200, 200)), Some((200, 200, 200))];
        apply_background(
            &mut canvas,
            cols,
            rows,
            Some(&gradient),
            (0, 0, 0),
            Some((&pixels[..], 50, 0)),
        );
        // 渐变 0 打底，图片 200 按 50% 叠加 → 100
        assert_eq!(canvas[0].attrs.bg, Color::Rgb(100, 100, 100));
        assert_eq!(canvas[1].attrs.bg, Color::Indexed(8), "显式底色不应被覆盖");
    }

    #[test]
    fn background_dim_darkens_image_before_blending() {
        let (cols, rows) = (1, 1);
        let mut canvas = vec![Cell::default(); cols * rows];
        let pixels = [Some((200, 200, 200))];
        apply_background(
            &mut canvas,
            cols,
            rows,
            None,
            (0, 0, 0),
            Some((&pixels[..], 100, 50)),
        );
        // 200 先压暗 50% → 100，再不透明叠加
        assert_eq!(canvas[0].attrs.bg, Color::Rgb(100, 100, 100));
    }

    #[test]
    fn background_without_gradient_uses_base_color() {
        let (cols, rows) = (2, 1);
        let mut canvas = vec![Cell::default(); cols * rows];
        let pixels = [Some((30, 60, 90)), Some((30, 60, 90))];
        apply_background(
            &mut canvas,
            cols,
            rows,
            None,
            (10, 20, 30),
            Some((&pixels[..], 100, 0)),
        );
        assert_eq!(canvas[0].attrs.bg, Color::Rgb(30, 60, 90));
        assert_eq!(canvas[1].attrs.bg, Color::Rgb(30, 60, 90));
    }

    #[test]
    fn toml_quote_escapes_windows_paths() {
        assert_eq!(quote_toml("C:\\pics\\sea.jpg"), "\"C:\\\\pics\\\\sea.jpg\"");
        assert_eq!(quote_toml("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn paint_emits_gradient_background() {
        let (mut app, _rx) = make_app();
        let out = String::from_utf8_lossy(&app.paint()).to_string();
        assert!(
            out.matches("48;2;").count() >= 3,
            "空屏也应逐行输出渐变底色：{out}"
        );
    }

    #[test]
    fn settings_adjusts_and_reverts() {
        use crate::render::GradientDir;
        let (mut app, _rx) = make_app();
        let key = |vk| KeyEvent::simple(vk, None, false, false, false);
        app.execute(Action::Settings);
        let panel = String::from_utf8_lossy(&app.paint()).to_string();
        assert!(panel.contains("设置") && panel.contains("配色方案"), "{panel}");
        assert!(panel.contains("回看行数") && panel.contains("‹ ›"), "{panel}");
        assert!(panel.contains("所有 profile 共用的配色"), "{panel}");

        app.on_key(&key(crate::input::VK_DOWN)); // → 默认 profile
        app.on_key(&key(crate::input::VK_DOWN)); // → 背景渐变
        app.on_key(&key(crate::input::VK_RIGHT)); // 竖向 → 横向
        assert_eq!(app.config.render.gradient, Some(GradientDir::Horizontal));
        app.on_key(&key(crate::input::VK_DOWN)); // → 渐变配色
        app.on_key(&key(crate::input::VK_RIGHT)); // 自动 → 深蓝
        assert_eq!(
            app.config.render.gradient_top,
            Some(Color::Rgb(0x1B, 0x2A, 0x45))
        );

        // Esc 取消：按打开时的快照回滚
        app.on_key(&key(crate::input::VK_ESCAPE));
        assert!(app.overlay.is_none());
        assert_eq!(app.config.render.gradient, Some(GradientDir::Vertical));
        assert!(app.config.render.gradient_top.is_none());
    }

    #[test]
    fn settings_scrollback_applies_to_open_panes() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let data: Vec<u8> = (0..40).map(|i| format!("line{i}\r\n")).collect::<String>().into_bytes();
        app.on_pane_output(id, &data);
        let key = |vk| KeyEvent::simple(vk, None, false, false, false);
        app.execute(Action::Settings);
        // 移到「回看行数」行
        let target = settings::ROWS
            .iter()
            .position(|row| *row == Row::Scrollback)
            .expect("应有回看行");
        for _ in 0..target {
            app.on_key(&key(crate::input::VK_DOWN));
        }
        app.on_key(&key(crate::input::VK_RIGHT));
        assert_eq!(app.config.scrollback, 25_000);
        assert!(app.panes[&id].screen.history_len() <= app.config.scrollback);
    }

    #[test]
    fn settings_save_writes_only_related_keys() {
        let (mut app, _rx) = make_app();
        let path = std::env::temp_dir().join("scterm_settings_save_test.toml");
        let _ = std::fs::write(&path, crate::config::DEFAULT_CONFIG);
        app.config_path = path.clone();

        let key = |vk| KeyEvent::simple(vk, None, false, false, false);
        app.execute(Action::Settings);
        app.on_key(&key(crate::input::VK_DOWN)); // → 默认 profile
        app.on_key(&key(crate::input::VK_DOWN)); // → 背景渐变
        app.on_key(&key(crate::input::VK_RIGHT)); // 竖向 → 横向
        app.on_key(&key(crate::input::VK_DOWN)); // → 渐变配色
        app.on_key(&key(crate::input::VK_RIGHT)); // 自动 → 深蓝
        app.on_key(&key(crate::input::VK_RETURN)); // 保存
        assert!(app.overlay.is_none());

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("gradient = \"horizontal\""), "{text}");
        assert!(text.contains("gradient_top = \"#1B2A45\""), "{text}");
        assert!(text.contains("[[color_schemes]]"), "其余内容应保留：{text}");
        assert!(text.contains("copy_on_select = false"), "{text}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_copy_on_select_toggle() {
        let (mut app, _rx) = make_app();
        let key = |vk| KeyEvent::simple(vk, None, false, false, false);
        app.execute(Action::Settings);
        let target = settings::ROWS
            .iter()
            .position(|row| *row == Row::CopyOnSelect)
            .unwrap();
        for _ in 0..target {
            app.on_key(&key(crate::input::VK_DOWN));
        }
        assert!(!app.config.behavior.copy_on_select);
        app.on_key(&key(crate::input::VK_RIGHT));
        assert!(app.config.behavior.copy_on_select, "选中即复制应能切换");
    }

    #[test]
    fn scrollbar_geometry_follows_offset() {
        // 20 行可见、100 行历史：拇指高 400/120 = 3
        assert_eq!(scrollbar_geometry(20, 100, 0), (3, 17));
        assert_eq!(scrollbar_geometry(20, 100, 100), (3, 0));
        assert_eq!(scrollbar_geometry(20, 100, 50), (3, 9));
        // 没有历史时拇指占满
        assert_eq!(scrollbar_geometry(20, 0, 0), (20, 0));
    }

    #[test]
    fn dragging_scrollbar_scrolls_history() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let data: Vec<u8> = (0..200)
            .map(|i| format!("line{i}\r\n"))
            .collect::<String>()
            .into_bytes();
        app.on_pane_output(id, &data);
        let history = app.panes[&id].screen.history_len();
        assert!(history > 50, "应有回看历史：{history}");
        assert_eq!(app.panes[&id].scroll_offset, 0);

        // 悬停到最右列 → 按下并拖到顶部
        let press = |x: usize, y: usize, buttons: u32| MouseEvent {
            x,
            y,
            buttons,
            ..Default::default()
        };
        let right = app.cols - 2;
        app.on_mouse(&press(right, 1, 0));
        app.on_mouse(&press(right, 1, FROM_LEFT_1ST_BUTTON_PRESSED));
        assert_eq!(
            app.panes[&id].scroll_offset, history,
            "拖到顶部应回到最早的历史"
        );

        // 继续拖到底部
        app.on_mouse(&press(right, app.rows - 1, FROM_LEFT_1ST_BUTTON_PRESSED));
        assert_eq!(app.panes[&id].scroll_offset, 0);
        // 松开后结束拖动
        app.on_mouse(&press(right, app.rows - 1, 0));
    }

    #[test]
    fn jump_to_first_and_last_prompt() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let mut data = String::new();
        for i in 0..40 {
            data.push_str(&format!("\x1b]133;A\x07C:\\>cmd{i}\r\nout{i}\r\n"));
        }
        app.on_pane_output(id, data.as_bytes());
        assert!(app.panes[&id].screen.history_len() > 10);

        app.execute(Action::PromptFirst);
        assert_eq!(app.panes[&id].scroll_offset, app.panes[&id].screen.history_len());
        app.execute(Action::PromptLast);
        assert_eq!(app.panes[&id].scroll_offset, 0);
    }

    #[test]
    fn win32_input_mode_forwards_press_and_release() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"\x1b[?9001h");
        assert!(app.panes[&id].screen.win32_input);

        let mut ev = KeyEvent::simple(crate::input::VK_RETURN, Some('\r'), false, false, true);
        ev.scan = 28;
        assert_eq!(app.on_key(&ev), b"\x1b[13;28;13;1;16;1_");
        ev.down = false;
        assert_eq!(app.on_key(&ev), b"\x1b[13;28;13;0;16;1_");

        // 关闭后回到普通 VT 编码
        app.on_pane_output(id, b"\x1b[?9001l");
        assert!(!app.panes[&id].screen.win32_input);
        assert_eq!(app.on_key(&ev), b"", "普通模式下抬起事件应被忽略");
        let mut down = ev;
        down.down = true;
        assert_eq!(app.on_key(&down), b"\r");
    }

    #[test]
    fn palette_opens_and_lists_actions() {
        let (mut app, _rx) = make_app();
        app.execute(Action::CommandPalette);
        assert!(matches!(app.overlay, Some(Overlay::Palette(_))));
        // 输入“分屏”后回车执行第一个结果
        for ch in "分屏".chars() {
            let ev = KeyEvent::simple(0, Some(ch), false, false, false);
            app.on_key(&ev);
        }
        let ev = KeyEvent::simple(crate::input::VK_RETURN, Some('\r'), false, false, false);
        app.on_key(&ev);
        assert!(app.overlay.is_none());
        assert_eq!(app.panes.len(), 2, "命令面板应能执行未绑定动作");
    }

    #[test]
    fn search_finds_history_and_scrolls() {
        let (mut app, _rx) = make_app();
        let pane_id = app.focused_pane_id();
        // 输出足够多行以产生回看缓冲
        let mut data = String::new();
        for i in 0..40 {
            data.push_str(&format!("line {i}\r\n"));
        }
        data.push_str("needle here\r\n");
        app.on_pane_output(pane_id, data.as_bytes());
        app.execute(Action::Search);
        if let Some(Overlay::Search(state)) = &mut app.overlay {
            state.query = "needle".to_string();
        }
        app.refresh_search();
        let state = match &app.overlay {
            Some(Overlay::Search(s)) => s,
            _ => unreachable!(),
        };
        assert!(!state.matches.is_empty(), "应在回看缓冲/屏幕中找到内容");
        assert!(app.focused_pane().unwrap().scroll_offset > 0 || state.current == 0);
    }

    #[test]
    fn custom_binding_from_config_is_used() {
        let mut config = Config::default();
        config.action_bindings.push(crate::config::ActionBinding {
            command: "splitPaneHorizontal".into(),
            keys: "alt+shift+d".into(),
        });
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(config, 80, 24, tx);
        let chord = Chord::parse("alt+shift+d").unwrap();
        assert_eq!(
            app.registry.resolve(&chord),
            Some(Action::SplitPane(SplitAxis::Horizontal))
        );
        let ev = KeyEvent::simple(0x44, Some('d'), false, true, true);
        app.on_key(&ev);
        assert_eq!(app.panes.len(), 2);
    }

    #[test]
    fn wheel_scrolls_history_of_pane_under_cursor() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let data: Vec<u8> = (0..60)
            .map(|i| format!("line{i}\r\n"))
            .collect::<String>()
            .into_bytes();
        app.on_pane_output(id, &data);
        assert!(app.panes[&id].screen.history_len() > 0);

        let mut ev = MouseEvent {
            x: 5,
            y: 5,
            ..Default::default()
        };
        ev.wheel = 120;
        app.on_mouse(&ev);
        assert_eq!(app.panes[&id].scroll_offset, 3);
        ev.wheel = -120;
        app.on_mouse(&ev);
        assert_eq!(app.panes[&id].scroll_offset, 0);
    }

    #[test]
    fn triple_click_selects_whole_line() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"hello world\r\n");
        let rect = app.content_rect();
        let mut ev = MouseEvent {
            x: rect.x + 3,
            y: rect.y,
            ..Default::default()
        };
        ev.buttons = FROM_LEFT_1ST_BUTTON_PRESSED;
        let mut release = ev;
        release.buttons = 0;
        // 真实点击之间一定有松开事件，否则会被当成拖动选区。
        for _ in 0..3 {
            app.on_mouse(&ev);
            app.on_mouse(&release);
        }
        let selection = app.selection.expect("三击应产生选区");
        assert_eq!(selection.anchor.0, 0, "应从行首开始");
        let text = app.selection_text(selection).expect("选区文本");
        assert!(text.contains("hello world"), "应选中整行，实际：{text:?}");
    }

    #[test]
    fn small_wheel_delta_still_scrolls() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let data: Vec<u8> = (0..60)
            .map(|i| format!("line{i}\r\n"))
            .collect::<String>()
            .into_bytes();
        app.on_pane_output(id, &data);
        assert!(app.panes[&id].screen.history_len() > 0);

        // 触控板常见的 40 增量：累计后应滚 1 行，而不是被整除截断
        let mut ev = MouseEvent {
            x: 5,
            y: 5,
            ..Default::default()
        };
        ev.wheel = 40;
        app.on_mouse(&ev);
        assert_eq!(app.panes[&id].scroll_offset, 1);
        app.on_mouse(&ev);
        assert_eq!(app.panes[&id].scroll_offset, 2);
        ev.wheel = -40;
        app.on_mouse(&ev);
        assert_eq!(app.panes[&id].scroll_offset, 1);
    }

    #[test]
    fn jumps_between_prompts() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let mut data = Vec::new();
        for i in 0..60 {
            if i % 12 == 0 {
                data.extend_from_slice(b"\x1b]133;A\x07");
            }
            data.extend_from_slice(format!("line{i}\r\n").as_bytes());
        }
        app.on_pane_output(id, &data);

        let (total, rows, history) = {
            let screen = &app.panes[&id].screen;
            (
                (screen.history_len() + screen.rows) as isize,
                screen.rows as isize,
                screen.history_len(),
            )
        };
        assert!(history > 0, "应有回看缓冲");
        app.panes.get_mut(&id).unwrap().scroll_offset = 0;

        app.jump_prompt(true);
        let offset = app.panes[&id].scroll_offset;
        assert!(offset > 0, "应向上跳到某条命令");
        let top = total - rows - offset as isize;
        let marks: Vec<usize> = app.panes[&id].screen.prompt_marks.iter().copied().collect();
        assert!(
            marks.iter().any(|mark| *mark as isize == top),
            "视口顶部应对齐提示符：{marks:?} / {top}"
        );

        app.jump_prompt(true);
        let offset2 = app.panes[&id].scroll_offset;
        assert!(offset2 >= offset, "应继续向上或停在顶部");
        app.jump_prompt(false);
        assert!(app.panes[&id].scroll_offset <= offset2, "应能向下跳回");
    }

    #[test]
    fn dragging_separator_updates_ratio() {
        let (mut app, _rx) = make_app();
        app.split_focused(SplitAxis::Horizontal);
        let content = app.content_rect();
        let (panes, seps) = compute(&app.active_tab().unwrap().tree, content);
        let sep = seps[0];

        let mut down = MouseEvent {
            x: sep.x,
            y: sep.y + 1,
            ..Default::default()
        };
        down.buttons = FROM_LEFT_1ST_BUTTON_PRESSED;
        assert!(app.on_mouse(&down).is_none());
        assert!(app.drag.is_some(), "按在分隔线上应开始拖拽");

        let mut drag = MouseEvent {
            x: content.x + (content.w - 1) / 4,
            y: sep.y + 1,
            ..Default::default()
        };
        drag.buttons = FROM_LEFT_1ST_BUTTON_PRESSED;
        drag.moved = true;
        app.on_mouse(&drag);

        let (panes_after, _) = compute(&app.active_tab().unwrap().tree, content);
        assert!(
            panes_after[0].1.w < panes[0].1.w,
            "向左拖应缩小第一个窗格"
        );

        let up = MouseEvent {
            x: drag.x,
            y: drag.y,
            ..Default::default()
        };
        app.on_mouse(&up);
        assert!(app.drag.is_none(), "松开左键结束拖拽");
    }

    #[test]
    fn forwards_mouse_when_app_enables_tracking() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(app.panes[&id].screen.mouse_mode, 1000);
        assert!(app.panes[&id].screen.mouse_sgr);

        let mut ev = MouseEvent {
            x: 3,
            y: 4,
            ..Default::default()
        };
        ev.buttons = FROM_LEFT_1ST_BUTTON_PRESSED;
        let (pane_id, bytes) = app.on_mouse(&ev).expect("应转发鼠标事件");
        assert_eq!(pane_id, id);
        let text = String::from_utf8_lossy(&bytes).to_string();
        // 内容区左边距 1 列、上边距 1 行：事件 (3,4) → 窗格内 (2,3) → SGR 1 基 (3,4)。
        assert_eq!(text, "\x1b[<0;3;4M");
    }

    #[test]
    fn selection_text_and_word_selection() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"hello world\r\nsecond line\r\n");
        let history = app.panes[&id].screen.history_len();

        let selection = Selection {
            pane: id,
            anchor: (0, history),
            head: (4, history),
            dragging: false,
            block: false,
        };
        assert_eq!(app.selection_text(selection).as_deref(), Some("hello"));

        let selection = Selection {
            pane: id,
            anchor: (6, history),
            head: (5, history + 1),
            dragging: false,
            block: false,
        };
        assert_eq!(
            app.selection_text(selection).as_deref(),
            Some("world\r\nsecond")
        );

        let word = app.word_selection(id, (6, history)).expect("应选中单词");
        assert_eq!((word.anchor.0, word.head.0), (6, 10), "world 的范围");
        let word = app.word_selection(id, (1, history + 1)).expect("应选中单词");
        assert_eq!((word.anchor.0, word.head.0), (0, 5), "second 的范围");
    }

    #[test]
    fn put_marks_wide_tail() {
        let mut canvas = vec![Cell::default(); 10];
        put(&mut canvas, 10, 0, 0, '窗', Attrs::default());
        assert_eq!(canvas[0].ch, '窗');
        assert_eq!(canvas[1].ch, ' ');
        assert!(
            canvas[1].attrs.flags & ATTR_WIDE_TAIL != 0,
            "宽字符右半格必须标记，否则渲染会错列"
        );
        // 行尾放不下宽字符时退化为空格
        put(&mut canvas, 10, 9, 0, '窗', Attrs::default());
        assert_eq!(canvas[9].ch, ' ');
    }

    #[test]
    fn selection_contains_range() {
        let selection = Selection {
            pane: 1,
            anchor: (2, 5),
            head: (1, 7),
            dragging: false,
            block: false,
        };
        assert!(selection_contains(&selection, 5, 2));
        assert!(!selection_contains(&selection, 5, 1));
        assert!(selection_contains(&selection, 6, 0));
        assert!(selection_contains(&selection, 7, 1));
        assert!(!selection_contains(&selection, 7, 2));
    }

    #[test]
    fn block_selection_copies_rect_and_keeps_spaces() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"abcdef\r\nghijkl\r\n");
        let history = app.panes[&id].screen.history_len();

        let selection = Selection {
            pane: id,
            anchor: (3, history + 1),
            head: (1, history),
            dragging: false,
            block: true,
        };
        assert_eq!(
            app.selection_text(selection).as_deref(),
            Some("bcd\r\nhij"),
            "块选区按列区间复制，方向相反也应正常"
        );

        // 列区间包含空格时保留（普通选区会 trim_end）。
        app.on_pane_output(id, b"\x1b[2J\x1b[H");
        app.on_pane_output(id, b"a b\r\nc d\r\n");
        let history = app.panes[&id].screen.history_len();
        let selection = Selection {
            pane: id,
            anchor: (0, history),
            head: (2, history + 1),
            dragging: false,
            block: true,
        };
        assert_eq!(app.selection_text(selection).as_deref(), Some("a b\r\nc d"));
    }

    #[test]
    fn block_selection_hit_test_is_rectangular() {
        let selection = Selection {
            pane: 1,
            anchor: (2, 5),
            head: (4, 7),
            dragging: false,
            block: true,
        };
        assert!(selection_contains(&selection, 5, 2));
        assert!(selection_contains(&selection, 6, 3));
        assert!(selection_contains(&selection, 7, 4));
        assert!(!selection_contains(&selection, 6, 1), "列外不应命中");
        assert!(!selection_contains(&selection, 6, 5), "列外不应命中");
        assert!(!selection_contains(&selection, 4, 3), "行外不应命中");
    }

    #[test]
    fn alt_drag_starts_block_selection_even_with_mouse_reporting() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"\x1b[?1000h\x1b[?1006h");
        let rect = app.content_rect();

        let mut down = MouseEvent {
            x: rect.x + 2,
            y: rect.y + 1,
            alt: true,
            ..Default::default()
        };
        down.buttons = FROM_LEFT_1ST_BUTTON_PRESSED;
        assert!(
            app.on_mouse(&down).is_none(),
            "Alt+左键不应转发给子进程"
        );
        let selection = app.selection.expect("应创建块选区");
        assert!(selection.block);
        assert_eq!(selection.anchor.0, 2);
    }

    #[test]
    fn mark_mode_moves_selection_and_exits() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"hello world\r\nsecond line\r\n");

        let enter = KeyEvent::simple(0x4D, Some('m'), true, false, true);
        app.on_key(&enter);
        assert!(app.mark_mode, "Ctrl+Shift+M 应进入标记模式");
        let start = app.selection.expect("进入后应有零长度选区");
        assert_eq!(start.anchor, start.head);
        assert!(!start.block);

        let key = |vk| KeyEvent::simple(vk, None, false, false, false);
        app.on_key(&key(crate::input::VK_UP));
        app.on_key(&key(crate::input::VK_HOME));
        assert_eq!(app.selection.unwrap().head.0, 0, "Home 应回到行首");

        app.on_key(&key(crate::input::VK_END));
        assert_eq!(
            app.selection.unwrap().head.0,
            app.panes[&id].screen.cols - 1,
            "End 应到行尾"
        );

        app.on_key(&key(crate::input::VK_ESCAPE));
        assert!(!app.mark_mode);
        assert!(app.selection.is_none());
    }

    #[test]
    fn mark_mode_scrolls_to_keep_head_visible() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        let mut data = String::new();
        for i in 0..60 {
            data.push_str(&format!("line {i}\r\n"));
        }
        app.on_pane_output(id, data.as_bytes());
        assert!(app.panes[&id].screen.history_len() > 0);

        app.on_key(&KeyEvent::simple(0x4D, Some('m'), true, false, true));
        assert!(app.mark_mode);
        app.on_key(&KeyEvent::simple(
            crate::input::VK_HOME,
            None,
            true,
            false,
            false,
        ));
        assert_eq!(app.selection.unwrap().head, (0, 0));
        assert!(
            app.panes[&id].scroll_offset > 0,
            "选区头上移到回看缓冲时应自动滚动"
        );

        app.on_key(&KeyEvent::simple(
            crate::input::VK_END,
            None,
            true,
            false,
            false,
        ));
        assert_eq!(app.panes[&id].scroll_offset, 0, "回到末尾时滚到底部");
    }

    #[test]
    fn mark_mode_enter_on_empty_selection_reports_nothing() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"abc\r\n");
        app.on_key(&KeyEvent::simple(0x4D, Some('m'), true, false, true));
        app.on_key(&KeyEvent::simple(
            crate::input::VK_RETURN,
            Some('\r'),
            false,
            false,
            false,
        ));
        assert!(!app.mark_mode);
        assert!(app.status.as_ref().unwrap().0.contains("没有选中文本"));
    }

    #[test]
    fn mouse_click_exits_mark_mode() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"abc\r\n");
        app.on_key(&KeyEvent::simple(0x4D, Some('m'), true, false, true));
        assert!(app.mark_mode);

        let rect = app.content_rect();
        let mut ev = MouseEvent {
            x: rect.x + 1,
            y: rect.y + 1,
            ..Default::default()
        };
        ev.buttons = FROM_LEFT_1ST_BUTTON_PRESSED;
        app.on_mouse(&ev);
        assert!(!app.mark_mode, "鼠标按下应退出标记模式");
    }

    #[test]
    fn ime_committed_text_is_encoded_as_utf8() {
        // 输入法上屏走 KeyEvent::simple(0, Some(ch), ...)，应与普通按键同样编码。
        let (mut app, _rx) = make_app();
        let event = KeyEvent::simple(0, Some('中'), false, false, false);
        assert_eq!(app.on_key(&event), "中".as_bytes());
        let event = KeyEvent::simple(0, Some('文'), false, false, false);
        assert_eq!(app.on_key(&event), "文".as_bytes());
    }

    #[test]
    fn opens_image_and_esc_closes_it() {
        // 1×2、24 位 BMP：上红下蓝。
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&62u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&54u32.to_le_bytes());
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        bytes.extend_from_slice(&[255, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&[0, 0, 255, 0, 0, 0]);

        let path = std::env::temp_dir().join("scterm-image-view-test.bmp");
        std::fs::write(&path, &bytes).expect("写临时图片");
        let (mut app, _rx) = make_app();
        app.open_image(&path.to_string_lossy());
        assert!(app.view_image.is_some(), "应成功打开图片");
        let frame = app.compose();
        assert!(frame.image.is_some(), "画布应带图片层");

        let esc = KeyEvent::simple(0x1B, None, false, false, false);
        assert!(app.on_image_key(&esc), "Esc 应被图片查看消费");
        assert!(app.view_image.is_none(), "Esc 应关闭图片");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn paint_draws_tab_bar_and_pane_content() {
        let (mut app, _rx) = make_app();
        let pane_id = app.focused_pane_id();
        app.on_pane_output(pane_id, b"hello\r\n");
        let bytes = app.paint();
        let text = String::from_utf8_lossy(&bytes).to_string();
        assert!(text.contains("hello"), "窗格内容应被绘制");
        assert!(
            text.contains(&format!("1:{}", app.config.default_profile)),
            "标签栏应显示编号与名称"
        );
    }

    #[test]
    fn sixel_output_reaches_frame_as_terminal_image() {
        let (mut app, _rx) = make_app();
        let pane_id = app.focused_pane_id();
        // 光标移到第 2 行第 3 列，再输出一张 2×6 的红色 Sixel 图。
        app.on_pane_output(pane_id, b"\x1b[2;3H\x1bP0;0;0q#1;2;100;0;0#1~~\x1b\\");
        let frame = app.compose();
        assert_eq!(frame.terminal_images.len(), 1);
        let layer = &frame.terminal_images[0];
        assert_eq!((layer.image.width, layer.image.height), (2, 6));
        // 内容区从 (1, 1) 开始，光标第 2 行第 3 列 → 全帧 (3, 2)。
        assert_eq!((layer.x_cell, layer.y_cell), (3, 2));
        assert_eq!(layer.clip, (1, 1, 78, 22));
    }

    #[test]
    fn scrolling_animates_toward_target() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        for i in 0..60 {
            app.on_pane_output(id, format!("line {i}\r\n").as_bytes());
        }
        app.scroll_focused(10);
        let pane = &app.panes[&id];
        assert_eq!(pane.scroll_offset, 10);
        assert_eq!(pane.scroll_visible, 0, "目标先改，显示位置等 tick 追上");
        app.tick();
        let first = app.panes[&id].scroll_visible;
        assert!(first > 0 && first < 10, "一帧只走一部分：{first}");
        assert!(app.scroll_animating());
        for _ in 0..20 {
            app.tick();
        }
        assert_eq!(app.panes[&id].scroll_visible, 10);
        assert!(!app.scroll_animating());
    }

    #[test]
    fn tab_label_prefers_pane_title_until_renamed() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"\x1b]2;vim README.md\x07");
        assert!(app.tab_display_name(0).contains("vim README.md"));
        app.tabs[0].custom_title = true;
        app.tabs[0].title = "mine".to_string();
        assert_eq!(app.tab_display_name(0), "mine");
    }

    #[test]
    fn vertical_tab_bar_moves_content_and_hit_tests_by_row() {
        let (mut app, _rx) = make_app();
        app.config.gui.tab_position = crate::config::TabPosition::Left;
        app.new_tab();
        app.new_tab();
        let content = app.content_rect();
        assert_eq!((content.x, content.y), (TAB_COL_W + 1, 0));
        assert_eq!(app.tab_at_point(2, 0), Some(0));
        assert_eq!(app.tab_at_point(2, 1), Some(1));
        assert_eq!(app.tab_at_point(2, 2), Some(2));
        assert_eq!(app.tab_close_at_point(TAB_COL_W - 1, 1), Some(1));
        assert!(app.tab_plus_rect().is_some());
    }

    #[test]
    fn broadcast_input_targets_all_panes_in_tab() {
        let (mut app, _rx) = make_app();
        let first = app.focused_pane_id();
        app.split_focused(SplitAxis::Horizontal);
        let second = app.focused_pane_id();
        assert_ne!(first, second);
        assert_eq!(app.input_panes(), vec![second], "默认只发给聚焦窗格");

        app.execute(Action::ToggleBroadcast);
        let mut targets = app.input_panes();
        targets.sort_unstable();
        let mut expected = vec![first, second];
        expected.sort_unstable();
        assert_eq!(targets, expected, "广播模式应发给标签内所有窗格");

        app.execute(Action::ToggleBroadcast);
        assert_eq!(app.input_panes(), vec![app.focused_pane_id()]);
    }

    #[test]
    fn read_only_mode_blocks_program_input_but_keeps_actions() {
        let (mut app, _rx) = make_app();
        let a = KeyEvent::simple(0x41, Some('a'), false, false, false);
        assert_eq!(app.on_key(&a), b"a".to_vec(), "默认按键送到程序");
        app.execute(Action::ToggleReadOnly);
        assert!(app.read_only);
        assert!(app.on_key(&a).is_empty(), "只读模式不再送回按键");
        // 动作仍然可用（这里用搜索面板验证）。
        app.execute(Action::Search);
        assert!(matches!(app.overlay, Some(Overlay::Search(_))));
        app.overlay = None;
        app.execute(Action::ToggleReadOnly);
        assert_eq!(app.on_key(&a), b"a".to_vec(), "关闭只读后恢复输入");
    }

    #[test]
    fn always_on_top_toggles_flag() {
        let (mut app, _rx) = make_app();
        assert!(!app.always_on_top);
        app.execute(Action::ToggleAlwaysOnTop);
        assert!(app.always_on_top);
        app.execute(Action::ToggleAlwaysOnTop);
        assert!(!app.always_on_top);
    }

    #[test]
    fn startup_mode_and_actions_apply_after_first_tab() {
        let mut config = Config::default();
        config.behavior.startup_mode = StartupMode::Focus;
        config.behavior.startup_actions = vec!["newTab".to_string()];
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(config.clone(), 80, 24, tx);
        app.apply_startup();
        assert!(app.focus_mode, "startup_mode = focus 应进入专注模式");
        assert_eq!(app.tabs.len(), 2, "startup_actions 应依次执行");
        assert!(!app.fullscreen);
        assert!(!app.start_maximized);
    }

    #[test]
    fn select_all_and_block_mode_actions() {
        let (mut app, _rx) = make_app();
        app.execute(Action::SelectAll);
        let selection = app.selection.expect("应选中整个缓冲区");
        assert_eq!(selection.anchor, (0, 0));
        assert_eq!(selection.head.0, app.content_rect().w - 1);
        assert!(!selection.block);
        app.execute(Action::ToggleBlockSelection);
        assert!(app.block_select_mode);
        app.execute(Action::ToggleBlockSelection);
        assert!(!app.block_select_mode);
    }

    #[test]
    fn palette_tab_item_switches_tab() {
        let (mut app, _rx) = make_app();
        app.new_tab();
        app.activate_tab(0);
        assert_eq!(app.active, 0);
        app.execute(Action::CommandPalette);
        if let Some(Overlay::Palette(state)) = &mut app.overlay {
            state.query = "cmd".to_string();
        }
        // 第 2 个标签页标题是默认 profile 名（cmd 的默认 profile 是 scterm，
        // 这里直接构造一个可搜索的标题）。
        app.tabs[1].title = "build-server".to_string();
        if let Some(Overlay::Palette(state)) = &mut app.overlay {
            state.query = "build".to_string();
        }
        let target = match &app.overlay {
            Some(Overlay::Palette(state)) => palette::filter(
                &app.registry,
                &state.query,
                &app.profile_names(),
                &app.tab_titles(),
            )
            .iter()
            .position(|item| item.tab == Some(1))
            .expect("应搜到标签页快捷项"),
            _ => panic!("命令面板应打开"),
        };
        if let Some(Overlay::Palette(state)) = &mut app.overlay {
            state.selected = target;
        }
        app.on_key(&KeyEvent::simple(
            crate::input::VK_RETURN,
            None,
            false,
            false,
            false,
        ));
        assert_eq!(app.active, 1);
    }

    #[test]
    fn rename_window_updates_title_and_cli_target() {
        let (mut app, _rx) = make_app();
        app.execute(Action::RenameWindow);
        match &mut app.overlay {
            Some(Overlay::WindowName { text }) => *text = "dev shell".to_string(),
            _ => panic!("应弹出窗口重命名输入框"),
        }
        app.on_key(&KeyEvent::simple(
            crate::input::VK_RETURN,
            None,
            false,
            false,
            false,
        ));
        assert_eq!(app.window_title().as_deref(), Some("dev shell"));
        // 清空后恢复自动标题。
        app.execute(Action::RenameWindow);
        if let Some(Overlay::WindowName { text }) = &mut app.overlay {
            text.clear();
        }
        app.on_key(&KeyEvent::simple(
            crate::input::VK_RETURN,
            None,
            false,
            false,
            false,
        ));
        assert!(app.window_name.is_none());
        assert_ne!(app.window_title().as_deref(), Some("dev shell"));
    }

    #[test]
    fn closing_tab_asks_for_confirmation() {
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(Config::default(), 80, 24, tx);
        app.new_tab();
        assert!(app.config.behavior.confirm_close);
        app.close_tab();
        assert_eq!(app.tabs.len(), 2, "确认前不应关闭");
        match &app.overlay {
            Some(Overlay::Confirm { action, .. }) => {
                assert!(matches!(action, ConfirmAction::CloseTab(1)))
            }
            _ => panic!("应弹出确认框"),
        }
        let enter = KeyEvent::simple(crate::input::VK_RETURN, None, false, false, false);
        app.on_key(&enter);
        assert_eq!(app.tabs.len(), 1, "确认后关闭");
        assert!(app.overlay.is_none());
    }

    #[test]
    fn closing_tab_confirmation_can_be_cancelled() {
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(Config::default(), 80, 24, tx);
        app.close_tab();
        let esc = KeyEvent::simple(crate::input::VK_ESCAPE, None, false, false, false);
        app.on_key(&esc);
        assert_eq!(app.tabs.len(), 1);
        assert!(app.overlay.is_none());
    }

    #[test]
    fn clipboard_read_request_opens_confirmation_and_deny_replies_empty() {
        let (mut app, rx) = make_app();
        let pane_id = app.focused_pane_id();
        app.apply_screen_diff(msg::ScreenDiff {
            pane_id,
            full: false,
            cols: 80,
            rows: 24,
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            cursor_shape: 0,
            history_pushed: 0,
            scroll_lines: Vec::new(),
            changed: Vec::new(),
            title: String::new(),
            clipboard: String::new(),
            clipboard_read: "c".to_string(),
            bell: false,
            last_exit: None,
            progress: None,
        });
        app.tick();
        match &app.overlay {
            Some(Overlay::ClipboardAsk { selection, .. }) => assert_eq!(selection, "c"),
            _ => panic!("应弹出剪贴板读取确认框"),
        }
        let n = KeyEvent::simple(0x4E, Some('n'), false, false, false);
        app.on_key(&n);
        assert!(app.overlay.is_none());
        let sent = frames(&rx);
        let data = sent
            .iter()
            .find(|(ty, _)| *ty == FrameType::Input)
            .map(|(_, data)| msg::PaneData::decode(data).unwrap().data)
            .expect("拒绝也应回写 OSC 52");
        assert_eq!(data, b"\x1b]52;c;\x1b\\".to_vec());
    }

    #[test]
    fn multiline_paste_confirmation_sends_on_confirm() {
        let (mut app, rx) = make_app();
        app.overlay = Some(Overlay::Confirm {
            prompt: "粘贴 2 行？".into(),
            action: ConfirmAction::Paste {
                text: "a\r\nb".into(),
                bracketed: false,
            },
        });
        let enter = KeyEvent::simple(crate::input::VK_RETURN, None, false, false, false);
        app.on_key(&enter);
        let sent = frames(&rx);
        let data = sent
            .iter()
            .find(|(ty, _)| *ty == FrameType::Input)
            .map(|(_, data)| msg::PaneData::decode(data).unwrap().data);
        assert_eq!(data.as_deref(), Some(&b"a\r\nb"[..]));
        assert!(app.overlay.is_none());
    }

    #[test]
    fn osc_notification_marks_tab_and_status() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(id, b"\x1b]9;build finished\x07");
        assert!(app.tabs[0].bell, "通知应给标签打标记");
        let (status, _) = app.status.as_ref().expect("应显示状态栏提示");
        assert!(status.contains("build finished"), "{status}");

        app.on_pane_output(id, b"\x1b]777;notify;title;body\x07");
        assert!(app
            .panes
            .get(&id)
            .map(|p| p.screen.notifications.is_empty())
            .unwrap_or(false));
    }

    #[test]
    fn ctrl_click_link_hits_osc8_cell() {
        let (mut app, _rx) = make_app();
        let id = app.focused_pane_id();
        app.on_pane_output(
            id,
            b"\x1b]8;;https://example.com\x1b\\LINK\x1b]8;;\x1b\\",
        );
        let (panes, _) = app.pane_layout().unwrap();
        let rect = panes[0].1;
        assert_eq!(
            app.link_at_mouse(id, rect, rect.x, rect.y),
            Some("https://example.com".to_string())
        );
        assert_eq!(
            app.link_at_mouse(id, rect, rect.x + 4, rect.y),
            None,
            "链接结束后的字符不应命中"
        );
    }

    #[test]
    fn profile_picker_creates_tab_with_chosen_profile() {
        let (mut app, rx) = make_app();
        app.execute(Action::NewTabWithProfile);
        assert!(matches!(
            app.overlay,
            Some(Overlay::ProfilePicker { .. })
        ));
        let index = app
            .config
            .profiles
            .iter()
            .position(|p| p.name == "powershell")
            .expect("默认配置应含 powershell");
        let down = KeyEvent::simple(crate::input::VK_DOWN, None, false, false, false);
        for _ in 0..index {
            app.on_key(&down);
        }
        let enter = KeyEvent::simple(crate::input::VK_RETURN, None, false, false, false);
        app.on_key(&enter);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[1].title, "powershell");
        assert_eq!(app.active, 1);
        let sent = frames(&rx);
        let created = sent
            .iter()
            .filter(|(ty, _)| *ty == FrameType::CreatePane)
            .filter_map(|(_, data)| msg::CreatePane::decode(data).ok())
            .any(|create| create.profile == "powershell");
        assert!(created, "应按所选 profile 启动新窗格");
    }

    #[test]
    fn palette_profile_item_creates_tab() {
        let (mut app, _rx) = make_app();
        app.execute(Action::CommandPalette);
        for ch in "powershell".chars() {
            let key = KeyEvent::simple(0, Some(ch), false, false, false);
            app.on_key(&key);
        }
        let items = match &app.overlay {
            Some(Overlay::Palette(state)) => {
                palette::filter(
                    &app.registry,
                    &state.query,
                    &app.profile_names(),
                    &app.tab_titles(),
                )
            }
            _ => panic!("命令面板应打开"),
        };
        let target = items
            .iter()
            .position(|item| item.profile.as_deref() == Some("powershell"))
            .expect("应搜到 powershell 快捷项");
        if let Some(Overlay::Palette(state)) = &mut app.overlay {
            state.selected = target;
        }
        let enter = KeyEvent::simple(crate::input::VK_RETURN, None, false, false, false);
        app.on_key(&enter);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[1].title, "powershell");
    }
}
