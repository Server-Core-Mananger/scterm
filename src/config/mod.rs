//! 配置体系：TOML 加载、默认值、profile / 配色 / 动作绑定。

pub mod toml;

mod schemes;
mod themes;

pub use themes::export as export_theme;

use std::path::PathBuf;

use crate::emulation::screen::Color;
use crate::render::GradientDir;

pub const CONFIG_ENV: &str = "SCTERM_CONFIG";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrueColorMode {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone)]
pub struct RenderConfig {
    pub mouse: bool,
    pub truecolor: TrueColorMode,
    /// 控制台字体名（可选；由 conhost 决定是否可用）。
    pub font_face: Option<String>,
    /// 字号（像素高度）。
    pub font_size: Option<u16>,
    /// 背景渐变方向；`None` 表示纯色背景。
    pub gradient: Option<GradientDir>,
    /// 自定义渐变起始色（六进制）；不写则按配色方案背景自动推导。
    pub gradient_top: Option<Color>,
    /// 自定义渐变结束色。
    pub gradient_bottom: Option<Color>,
    /// 背景图片路径（相对路径按 `backgrounds` 目录解析）；`None` 表示不用图片。
    pub background_image: Option<String>,
    /// 背景图片不透明度（0–100），与渐变/配色背景混合。
    pub background_image_opacity: u8,
    /// 背景图片适配方式：cover / contain / stretch / tile。
    pub background_fit: crate::image::Fit,
    /// 背景图片压暗程度（0–100），越大越暗，用来保证文字对比度。
    pub background_dim: u8,
    /// 背景图片模糊半径（0 关闭，1–20；像 ELYTerminal 那样的柔化背景）。
    pub background_blur: u8,
    /// GUI 光标是否闪烁（conhost 由系统控制）。
    pub cursor_blink: bool,
    /// 覆盖层（命令面板/设置/对话框）打开时，背景压暗强度（0–80，0 关闭）。
    pub overlay_dim: u8,
    /// 行高百分比（100–180，默认 120）：单元格高度 = 字体行高 × 该比例。
    pub line_height: u16,
    /// 光标闪烁间隔（毫秒，200–2000，默认 530）。
    pub cursor_blink_ms: u16,
}

impl Default for RenderConfig {
    fn default() -> Self {
        RenderConfig {
            mouse: true,
            truecolor: TrueColorMode::Auto,
            font_face: None,
            font_size: None,
            gradient: Some(GradientDir::Vertical),
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: 35,
            background_fit: crate::image::Fit::Cover,
            background_dim: 25,
            background_blur: 0,
            cursor_blink: true,
            overlay_dim: 55,
            line_height: 120,
            cursor_blink_ms: 530,
        }
    }
}

/// 默认词分隔符（双击选词 / Ctrl+左右跳词）。
pub const DEFAULT_WORD_DELIMITERS: &str = r#""'()[]{}<>.,;:!?/\|=+-*&^%$#@~`"#;

/// 交互行为（`[behavior]`）。
#[derive(Debug, Clone)]
pub struct BehaviorConfig {
    /// 选中文本松开鼠标后自动复制。
    pub copy_on_select: bool,
    /// 关闭标签页（含中键、Ctrl+Shift+W）前弹确认。
    pub confirm_close: bool,
    /// 粘贴内容含换行时弹确认（避免误按回车执行命令）。
    pub confirm_multiline_paste: bool,
    /// 粘贴前去掉结尾换行（Windows Terminal 的 `trimPaste`，默认开）。
    pub trim_paste: bool,
    /// 双击选词与 Ctrl+左右跳词使用的分隔符集合（`wordDelimiters`）。
    pub word_delimiters: String,
    /// 正常退出时保存标签页/窗格布局，下次启动恢复。
    pub restore_session: bool,
    /// 服务端差分推屏（`ScreenDiff`）：服务端解析并只发变动行，客户端不再解析字节。
    pub screen_diff: bool,
    /// 启动模式：默认 / 最大化 / 全屏 / 专注。
    pub startup_mode: StartupMode,
    /// 启动后依次执行的动作（配置里的动作 id，`;` 分隔）。
    pub startup_actions: Vec<String>,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        BehaviorConfig {
            copy_on_select: false,
            confirm_close: true,
            confirm_multiline_paste: true,
            trim_paste: true,
            word_delimiters: DEFAULT_WORD_DELIMITERS.to_string(),
            restore_session: true,
            screen_diff: false,
            startup_mode: StartupMode::Default,
            startup_actions: Vec::new(),
        }
    }
}

/// Quake 下拉热键（`[quake]`）。
#[derive(Debug, Clone)]
pub struct QuakeConfig {
    /// 是否注册全局呼出热键。
    pub enabled: bool,
    /// 热键写法，例如 `win+\``、`ctrl+alt+space`。
    pub hotkey: String,
    /// 呼出时是否把窗口置顶。
    pub topmost: bool,
}

impl Default for QuakeConfig {
    fn default() -> Self {
        QuakeConfig {
            enabled: false,
            hotkey: "win+`".to_string(),
            topmost: true,
        }
    }
}

/// 渲染后端选择（`[gui] enabled`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuiMode {
    /// 有桌面控制台时用 GUI，否则回退 conhost。
    #[default]
    Auto,
    /// 强制 GUI（失败再回退 conhost）。
    On,
    /// 始终使用 conhost。
    Off,
}

/// 标签栏位置（`[gui] tab_position`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabPosition {
    /// 顶部横排（默认）。
    #[default]
    Top,
    /// 左侧竖排（标签逐行排列，适合标签很多的情况）。
    Left,
}

/// 启动模式（`[behavior] startup_mode`，对齐 Windows Terminal 的 `launchMode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartupMode {
    /// 普通窗口（默认）。
    #[default]
    Default,
    /// 最大化启动。
    Maximized,
    /// 全屏启动（GUI 按 F11 退出）。
    Fullscreen,
    /// 专注模式启动（隐藏标签栏与状态栏）。
    Focus,
}

impl TabPosition {
    pub fn parse(text: &str) -> Option<TabPosition> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "top" | "horizontal" => Some(TabPosition::Top),
            "left" | "vertical" => Some(TabPosition::Left),
            _ => None,
        }
    }

}

/// 标签宽度模式（`[gui] tab_width_mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabWidthMode {
    /// 按标题长度收缩（默认）。
    #[default]
    Compact,
    /// 所有标签等宽（取最宽者）。
    Equal,
    /// 固定窄宽，标题超出用「…」截断。
    Title,
}

impl TabWidthMode {
    pub fn parse(text: &str) -> Option<TabWidthMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "compact" => Some(TabWidthMode::Compact),
            "equal" => Some(TabWidthMode::Equal),
            "title" | "fixed" => Some(TabWidthMode::Title),
            _ => None,
        }
    }
}

/// 界面语言（`[gui] language`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    /// 简体中文（默认）。
    #[default]
    Zh,
    /// English.
    En,
}

impl Language {
    pub fn parse(text: &str) -> Option<Language> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "zh" | "zh-cn" | "zh_cn" | "chinese" => Some(Language::Zh),
            "en" | "en-us" | "en_us" | "english" => Some(Language::En),
            _ => None,
        }
    }
}

/// 窗口背景板（`[gui] backdrop`）：有 DWM 就启用，没有则无害退出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backdrop {
    /// 不启用（默认，整窗不透明）。
    #[default]
    None,
    /// Windows 11 的 Mica（桌面壁纸模糊）。
    Mica,
    /// 亚克力模糊（Win10 1803+ 的 ACCENT_ENABLE_ACRYLICBLURBEHIND）。
    Acrylic,
}

impl Backdrop {
    pub fn parse(text: &str) -> Option<Backdrop> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "off" => Some(Backdrop::None),
            "mica" => Some(Backdrop::Mica),
            "acrylic" | "blur" => Some(Backdrop::Acrylic),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Backdrop::None => "none",
            Backdrop::Mica => "mica",
            Backdrop::Acrylic => "acrylic",
        }
    }
}

/// GUI 渲染器（`[gui] renderer`）：Direct2D 硬件合成或传统 GDI。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RendererMode {
    /// 优先 D2D 硬件合成，创建失败自动退回 GDI（默认）。
    #[default]
    Auto,
    /// 强制 D2D；失败仍退回 GDI，保证窗口可用。
    D2d,
    /// 始终使用 GDI + DIB。
    Gdi,
}

impl RendererMode {
    pub fn parse(text: &str) -> Option<RendererMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(RendererMode::Auto),
            "d2d" | "direct2d" | "gpu" => Some(RendererMode::D2d),
            "gdi" | "software" | "cpu" => Some(RendererMode::Gdi),
            _ => None,
        }
    }
}

/// GUI 后端配置（`[gui]`）。
#[derive(Debug, Clone)]
pub struct GuiConfig {
    pub enabled: GuiMode,
    /// GUI 字体名；不写则回退 `[render] font_face`，再回退 Consolas。
    pub font_face: Option<String>,
    /// GUI 字号（像素高度）；不写则回退 `[render] font_size`，再回退 12。
    pub font_size: Option<u16>,
    /// 标签栏位置：顶部横排或左侧竖排。
    pub tab_position: TabPosition,
    /// 标签宽度模式：compact / equal / title。
    pub tab_width_mode: TabWidthMode,
    /// 标签文字区最大列数（6–60），避免单个标签占满整条标签栏。
    pub tab_max_width: usize,
    /// 整窗不透明度（30–100）；100 表示完全不透明。需要 DWM，Server Core 上自动无效。
    pub opacity: u8,
    /// 背景板：Mica / 亚克力。启用时终端底色按 `backdrop_alpha` 半透明。
    pub backdrop: Backdrop,
    /// 背景板模式下终端底色的不透明度（0–100）。
    pub backdrop_alpha: u8,
    /// 界面语言：zh（默认）/ en。
    pub language: Language,
    /// 官网地址（关于页展示，Enter 用浏览器打开）；不写表示未配置。
    pub homepage: Option<String>,
    /// 渲染器：auto（优先 D2D）/ d2d / gdi。
    pub renderer: RendererMode,
}

impl Default for GuiConfig {
    fn default() -> Self {
        GuiConfig {
            enabled: GuiMode::Auto,
            font_face: None,
            font_size: None,
            tab_position: TabPosition::Top,
            tab_width_mode: TabWidthMode::Compact,
            tab_max_width: 26,
            opacity: 100,
            backdrop: Backdrop::None,
            backdrop_alpha: 82,
            language: Language::Zh,
            homepage: Some(HOMEPAGE.to_string()),
            renderer: RendererMode::Auto,
        }
    }
}

/// 关于页展示的官网地址（可被 `[gui] homepage` 覆盖）。
pub const HOMEPAGE: &str = "https://server-core-mananger.github.io/projects/scterm/";

/// profile 对背景渐变的覆盖：未写 = 继承全局，`off` = 关闭，其余 = 指定方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GradientOverride {
    #[default]
    Inherit,
    Off,
    Dir(GradientDir),
}

/// 窗格输出通道（`[[profiles]] output`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputMode {
    /// 默认：伪控制台，完整控制台语义（交互式 shell 必须）。
    #[default]
    Conpty,
    /// 原始管道：子进程 stdio 直连客户端，VT 原样透传。
    ///
    /// 没有真实控制台（`cmd`/PowerShell 变成重定向输入输出），
    /// 但能收到 ConPTY 会吞掉的内容——Sixel 等图形协议就依赖它。
    Pipe,
}

impl OutputMode {
    pub fn parse(text: &str) -> Option<OutputMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "conpty" | "console" => Some(OutputMode::Conpty),
            "pipe" | "raw" => Some(OutputMode::Pipe),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            OutputMode::Conpty => "conpty",
            OutputMode::Pipe => "pipe",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub color_scheme: Option<String>,
    /// 标签栏配色（可选）。为空时用默认灰底。
    pub tab_color: Option<Color>,
    /// 控制台字体覆盖（可选）；为空时沿用 `[render] font_face`。
    pub font_face: Option<String>,
    /// 字号覆盖（可选）；为空时沿用 `[render] font_size`。
    pub font_size: Option<u16>,
    /// 背景渐变覆盖；默认继承 `[render] gradient`。
    pub gradient: GradientOverride,
    /// 渐变起始色覆盖；为空时沿用 `[render] gradient_top`。
    pub gradient_top: Option<Color>,
    /// 渐变结束色覆盖；为空时沿用 `[render] gradient_bottom`。
    pub gradient_bottom: Option<Color>,
    /// 背景图覆盖；为空时沿用 `[render] background_image`。
    pub background_image: Option<String>,
    /// 背景图不透明度覆盖（0–100）。
    pub background_image_opacity: Option<u8>,
    /// 背景图压暗覆盖（0–100）。
    pub background_dim: Option<u8>,
    /// 背景图适配方式覆盖。
    pub background_fit: Option<crate::image::Fit>,
    /// 背景图模糊半径覆盖（0–20）。
    pub background_blur: Option<u8>,
    /// 窗口失去焦点时使用的配色方案名（未聚焦外观）。
    pub unfocused_scheme: Option<String>,
    /// 是否给外部 shell（pwsh/powershell/cmd）注入提示符集成脚本；默认开启。
    pub shell_integration: bool,
    /// 输出通道；默认 ConPTY，`pipe` 用于图形协议/非交互工具。
    pub output: OutputMode,
}

impl Profile {
    /// 拼成 CreateProcessW 需要的命令行。
    pub fn command_line(&self) -> String {
        let mut line = String::new();
        if self.command.contains(' ') && !self.command.starts_with('"') {
            line.push('"');
            line.push_str(&self.command);
            line.push('"');
        } else {
            line.push_str(&self.command);
        }
        for arg in &self.args {
            line.push(' ');
            if arg.contains(' ') && !arg.starts_with('"') {
                line.push('"');
                line.push_str(arg);
                line.push('"');
            } else {
                line.push_str(arg);
            }
        }
        line
    }

    /// 展开 `%VAR%`；失败回退到用户目录。
    pub fn expanded_cwd(&self) -> Option<String> {
        let raw = self.cwd.as_ref()?;
        let expanded = expand_env(raw);
        if expanded.is_empty() {
            None
        } else {
            Some(expanded)
        }
    }

    /// 背景相关设置：profile 写了就用 profile 的，否则继承 `[render]`。
    ///
    /// 返回 `(路径, 适配方式, 不透明度, 压暗, 模糊半径)`。
    pub fn effective_background(
        &self,
        render: &RenderConfig,
    ) -> (Option<String>, crate::image::Fit, u8, u8, u8) {
        (
            self.background_image
                .clone()
                .or_else(|| render.background_image.clone()),
            self.background_fit.unwrap_or(render.background_fit),
            self.background_image_opacity
                .unwrap_or(render.background_image_opacity),
            self.background_dim.unwrap_or(render.background_dim),
            self.background_blur.unwrap_or(render.background_blur),
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct ColorScheme {
    pub name: String,
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    /// 阶段 3：鼠标选区与光标颜色（Server Core 下光标色不可设，仅选区会用）。
    #[allow(dead_code)]
    pub cursor: Option<Color>,
    pub selection: Option<Color>,
    /// 16 色 ANSI 调色板（`ansi_0`..`ansi_15`）。`None` 表示沿用宿主终端自带配色。
    pub ansi: Option<[Color; 16]>,
}

#[derive(Debug, Clone)]
pub struct ActionBinding {
    pub command: String,
    pub keys: String,
}

/// 设置页对配置文件的最小改动（写回时保留其余内容与注释）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEdit {
    /// 根级键（`default_profile`、`scrollback`）。
    Root(&'static str, String),
    /// `[render]` 下的键。
    Render(&'static str, String),
    /// 删除 `[render]` 下的键（恢复自动推导）。
    RemoveRender(&'static str),
    /// `[behavior]` 下的键。
    Behavior(&'static str, String),
    /// `[gui]` 下的键。
    Gui(&'static str, String),
    /// 某个 profile 的 `color_scheme`。
    ProfileScheme(String, String),
    /// 某个 profile 下的键。
    ProfileRender(String, &'static str, String),
    /// 删除某个 profile 下的键（恢复继承全局）。
    RemoveProfileRender(String, &'static str),
}

/// 外部进程插件（`[[plugins]]`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginConfig {
    /// 插件名（日志/状态栏显示用）。
    pub name: String,
    /// 启动命令（经 `cmd /c` 执行，支持带参数）。
    pub command: String,
    /// 订阅的事件：`bell` / `exit` / `tab-new` / `title`；空表示全部。
    pub events: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub default_profile: String,
    pub scrollback: usize,
    pub render: RenderConfig,
    pub behavior: BehaviorConfig,
    pub quake: QuakeConfig,
    pub gui: GuiConfig,
    pub profiles: Vec<Profile>,
    pub color_schemes: Vec<ColorScheme>,
    /// `[layouts]` 里的命名布局：名称 → 布局表达式。
    pub layouts: Vec<(String, String)>,
    pub action_bindings: Vec<ActionBinding>,
    /// 外部进程插件（`[[plugins]]`）。
    pub plugins: Vec<PluginConfig>,
    /// 加载过程中发现的问题（不阻断启动）。
    pub warnings: Vec<String>,
    /// 提示信息（例如配置迁移），不算错误。
    pub notes: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            default_profile: "powershell".to_string(),
            scrollback: 10_000,
            render: RenderConfig::default(),
            behavior: BehaviorConfig::default(),
            quake: QuakeConfig::default(),
            gui: GuiConfig::default(),
            profiles: default_profiles(),
            color_schemes: schemes::default_schemes(),
            layouts: Vec::new(),
            action_bindings: Vec::new(),
            plugins: Vec::new(),
            warnings: Vec::new(),
            notes: Vec::new(),
        }
    }
}

fn default_profiles() -> Vec<Profile> {
    let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
    let mut profiles = vec![
        Profile {
            name: "scterm".to_string(),
            // 由 normalize() 替换成本进程的真实路径。
            command: "@self".to_string(),
            args: vec!["shell".to_string()],
            cwd: Some("%USERPROFILE%".to_string()),
            color_scheme: Some("Campbell".to_string()),
            tab_color: None,
            font_face: None,
            font_size: None,
            gradient: GradientOverride::Inherit,
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: None,
            background_dim: None,
            background_fit: None,
            background_blur: None,
            unfocused_scheme: None,
            shell_integration: true,
            output: OutputMode::Conpty,
        },
        Profile {
            name: "cmd".to_string(),
            command: comspec,
            args: Vec::new(),
            cwd: None,
            color_scheme: Some("Campbell".to_string()),
            tab_color: None,
            font_face: None,
            font_size: None,
            gradient: GradientOverride::Inherit,
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: None,
            background_dim: None,
            background_fit: None,
            background_blur: None,
            unfocused_scheme: None,
            shell_integration: true,
            output: OutputMode::Conpty,
        },
        Profile {
            name: "powershell".to_string(),
            // 优先 PowerShell 7，其次 Windows PowerShell 5.1；normalize 时会再兜底。
            command: detect_powershell()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "powershell.exe".to_string()),
            args: vec!["-NoLogo".to_string()],
            cwd: None,
            color_scheme: Some("Campbell".to_string()),
            tab_color: None,
            font_face: None,
            font_size: None,
            gradient: GradientOverride::Inherit,
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: None,
            background_dim: None,
            background_fit: None,
            background_blur: None,
            unfocused_scheme: None,
            shell_integration: true,
            output: OutputMode::Conpty,
        },
    ];
    // 系统装了 WSL 时补一个 Linux profile（可与 PowerShell / cmd 并列选择）。
    if let Some(path) = find_wsl() {
        profiles.push(Profile {
            name: "wsl".to_string(),
            command: path.display().to_string(),
            args: Vec::new(),
            cwd: None,
            color_scheme: Some("Campbell".to_string()),
            tab_color: None,
            font_face: None,
            font_size: None,
            gradient: GradientOverride::Inherit,
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: None,
            background_dim: None,
            background_fit: None,
            background_blur: None,
            unfocused_scheme: None,
            // WSL 通过 `bash --rcfile` 加载集成脚本（见 integration::decorate）。
            shell_integration: true,
            output: OutputMode::Conpty,
        });
    }
    profiles
}

/// 探测 WSL（`%SystemRoot%\System32\wsl.exe`，其次 PATH）。
fn find_wsl() -> Option<PathBuf> {
    if let Some(windir) = std::env::var_os("SystemRoot") {
        let candidate = PathBuf::from(windir).join("System32").join("wsl.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("wsl.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 探测 PowerShell 7（pwsh.exe）：先扫 PATH，再看默认安装目录。
fn find_pwsh() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("pwsh.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        let candidate = PathBuf::from(program_files)
            .join("PowerShell")
            .join("7")
            .join("pwsh.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 当前系统可用的 PowerShell：优先 pwsh 7，否则 Windows PowerShell 5.1。
pub fn detect_powershell() -> Option<PathBuf> {
    if let Some(path) = find_pwsh() {
        return Some(path);
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        let candidate = PathBuf::from(root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("powershell.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 命令是否指向 pwsh.exe（裸名或绝对路径）。
fn is_pwsh_command(command: &str) -> bool {
    command
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(command)
        .eq_ignore_ascii_case("pwsh.exe")
}

/// 命令能否解析成可执行文件（裸名扫 PATH，带路径看文件是否存在）。
fn command_exists(command: &str) -> bool {
    let trimmed = command.trim_matches('"');
    if trimmed.contains('\\') || trimmed.contains('/') {
        return PathBuf::from(trimmed).is_file();
    }
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(trimmed).is_file()))
        .unwrap_or(false)
}

impl Config {
    pub fn path() -> PathBuf {
        if let Ok(custom) = std::env::var(CONFIG_ENV) {
            if !custom.is_empty() {
                return PathBuf::from(custom);
            }
        }
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("scterm").join("config.toml")
    }

    /// 背景图片目录：配置同级的 `backgrounds` 文件夹。
    pub fn backgrounds_dir() -> PathBuf {
        Config::path()
            .parent()
            .map(|dir| dir.join("backgrounds"))
            .unwrap_or_else(|| PathBuf::from("backgrounds"))
    }

    /// 主题目录：配置同级的 `themes` 文件夹（WT 风格 JSON 配色）。
    pub fn themes_dir() -> PathBuf {
        Config::path()
            .parent()
            .map(|dir| dir.join("themes"))
            .unwrap_or_else(|| PathBuf::from("themes"))
    }

    /// 会话文件：与配置文件同目录（`SCTERM_CONFIG` 会一起改变位置）。
    pub fn session_path() -> PathBuf {
        Config::path()
            .parent()
            .map(|dir| dir.join("session.toml"))
            .unwrap_or_else(|| PathBuf::from("session.toml"))
    }

    /// 把 `render.background_image` 解析成实际文件路径：
    /// 绝对路径原样返回，相对路径先找 `backgrounds` 目录，找不到再按当前目录。
    pub fn resolve_background(name: &str) -> PathBuf {
        let path = PathBuf::from(name);
        if path.is_absolute() {
            return path;
        }
        let in_dir = Config::backgrounds_dir().join(name);
        if in_dir.exists() {
            return in_dir;
        }
        path
    }

    /// `backgrounds` 目录里可用的图片（按文件名排序）。
    pub fn background_files() -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(Config::backgrounds_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif") {
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        names
    }

    /// 把设置页的改动写回配置文件（先写临时文件再替换，避免写坏原文件）。
    pub fn save_edits(&self, path: &PathBuf, edits: &[ConfigEdit]) -> Result<(), String> {
        let text = std::fs::read_to_string(path).unwrap_or_else(|_| DEFAULT_CONFIG.to_string());
        let updated = patch_config(&text, edits);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, &updated)
            .map_err(|e| format!("写入 {} 失败：{e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("替换 {} 失败：{e}", path.display()))?;
        Ok(())
    }

    /// 加载配置；文件不存在时写出默认配置。
    pub fn load() -> Config {
        Config::load_from(&Config::path(), true)
    }

    pub fn load_from(path: &PathBuf, write_default: bool) -> Config {
        let mut config = Config::default();
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::parse(&text) {
                Ok(doc) => config.apply_document(&doc),
                Err(e) => {
                    config.warnings.push(format!(
                        "配置文件 {} 解析失败：{e}；已回退到内置默认值",
                        path.display()
                    ));
                }
            },
            Err(_) => {
                if write_default {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if std::fs::write(path, DEFAULT_CONFIG).is_err() {
                        config
                            .warnings
                            .push(format!("无法写入默认配置：{}", path.display()));
                    }
                }
            }
        }
        // 用户主题（themes 目录里的 WT 风格 JSON）覆盖同名内置配色；
        // 必须在 normalize 之前合并，profile 才能引用自定义主题名。
        let theme_dir = path
            .parent()
            .map(|dir| dir.join("themes"))
            .unwrap_or_else(|| PathBuf::from("themes"));
        themes::load_from_dir(&theme_dir, &mut config);
        config.normalize();
        config
    }

    fn apply_document(&mut self, doc: &toml::Document) {
        if let Some(v) = doc.root.get_str("default_profile") {
            self.default_profile = v.to_string();
        }
        if let Some(v) = doc.root.get_int("scrollback") {
            if v > 0 {
                self.scrollback = v as usize;
            }
        }

        if let Some(render) = doc.table("render") {
            if let Some(v) = render.get_bool("mouse") {
                self.render.mouse = v;
            }
            if let Some(v) = render.get_str("truecolor") {
                self.render.truecolor = match v {
                    "always" => TrueColorMode::Always,
                    "never" => TrueColorMode::Never,
                    _ => TrueColorMode::Auto,
                };
            }
            if let Some(v) = render.get_str("font_face") {
                if !v.trim().is_empty() {
                    self.render.font_face = Some(v.trim().to_string());
                }
            }
            if let Some(v) = render.get_int("font_size") {
                if v >= 6 && v <= 72 {
                    self.render.font_size = Some(v as u16);
                } else {
                    self.warnings
                        .push(format!("render.font_size={v} 超出 6–72，已忽略"));
                }
            }
            if let Some(v) = render.get_str("gradient") {
                self.render.gradient = match v.trim().to_ascii_lowercase().as_str() {
                    "off" | "none" | "false" => None,
                    "horizontal" => Some(GradientDir::Horizontal),
                    "diagonal" => Some(GradientDir::Diagonal),
                    "" | "on" | "true" | "vertical" => Some(GradientDir::Vertical),
                    other => {
                        self.warnings.push(format!(
                            "render.gradient=\"{other}\" 无法识别，已改用 vertical"
                        ));
                        Some(GradientDir::Vertical)
                    }
                };
            }
            if let Some(v) = render.get_str("gradient_top") {
                match parse_color(v) {
                    Some(color) => self.render.gradient_top = Some(color),
                    None => self
                        .warnings
                        .push(format!("render.gradient_top={v} 不是合法颜色，已忽略")),
                }
            }
            if let Some(v) = render.get_str("gradient_bottom") {
                match parse_color(v) {
                    Some(color) => self.render.gradient_bottom = Some(color),
                    None => self
                        .warnings
                        .push(format!("render.gradient_bottom={v} 不是合法颜色，已忽略")),
                }
            }
            if let Some(v) = render.get_str("background_image") {
                let v = v.trim();
                self.render.background_image = if v.is_empty() {
                    None
                } else {
                    Some(v.to_string())
                };
            }
            if let Some(v) = render.get_int("background_image_opacity") {
                if (0..=100).contains(&v) {
                    self.render.background_image_opacity = v as u8;
                } else {
                    self.warnings.push(format!(
                        "render.background_image_opacity={v} 超出 0–100，已忽略"
                    ));
                }
            }
            if let Some(v) = render.get_str("background_fit") {
                match crate::image::Fit::parse(v) {
                    Some(fit) => self.render.background_fit = fit,
                    None => self.warnings.push(format!(
                        "render.background_fit={v} 不是 cover/contain/stretch/tile，已忽略"
                    )),
                }
            }
            if let Some(v) = render.get_int("background_dim") {
                if (0..=100).contains(&v) {
                    self.render.background_dim = v as u8;
                } else {
                    self.warnings
                        .push(format!("render.background_dim={v} 超出 0–100，已忽略"));
                }
            }
            if let Some(v) = render.get_int("background_blur") {
                if (0..=20).contains(&v) {
                    self.render.background_blur = v as u8;
                } else {
                    self.warnings
                        .push(format!("render.background_blur={v} 超出 0–20，已忽略"));
                }
            }
            if let Some(v) = render.get_bool("cursor_blink") {
                self.render.cursor_blink = v;
            }
            if let Some(v) = render.get_int("overlay_dim") {
                if (0..=80).contains(&v) {
                    self.render.overlay_dim = v as u8;
                } else {
                    self.warnings
                        .push(format!("render.overlay_dim={v} 超出 0–80，已忽略"));
                }
            }
            if let Some(v) = render.get_int("line_height") {
                if (100..=180).contains(&v) {
                    self.render.line_height = v as u16;
                } else {
                    self.warnings
                        .push(format!("render.line_height={v} 超出 100–180，已忽略"));
                }
            }
            if let Some(v) = render.get_int("cursor_blink_ms") {
                if (200..=2000).contains(&v) {
                    self.render.cursor_blink_ms = v as u16;
                } else {
                    self.warnings
                        .push(format!("render.cursor_blink_ms={v} 超出 200–2000，已忽略"));
                }
            }
        }

        if let Some(behavior) = doc.table("behavior") {
            if let Some(v) = behavior.get_bool("copy_on_select") {
                self.behavior.copy_on_select = v;
            }
            if let Some(v) = behavior.get_bool("confirm_close") {
                self.behavior.confirm_close = v;
            }
            if let Some(v) = behavior.get_bool("confirm_multiline_paste") {
                self.behavior.confirm_multiline_paste = v;
            }
            if let Some(v) = behavior.get_bool("trim_paste") {
                self.behavior.trim_paste = v;
            }
            if let Some(v) = behavior.get_str("word_delimiters") {
                self.behavior.word_delimiters = v.to_string();
            }
            if let Some(v) = behavior.get_bool("restore_session") {
                self.behavior.restore_session = v;
            }
            if let Some(v) = behavior.get_bool("screen_diff") {
                self.behavior.screen_diff = v;
            }
            if let Some(v) = behavior.get_str("startup_mode") {
                let lower = v.trim().to_ascii_lowercase();
                self.behavior.startup_mode = match lower.as_str() {
                    "default" => StartupMode::Default,
                    "maximized" => StartupMode::Maximized,
                    "fullscreen" => StartupMode::Fullscreen,
                    "focus" => StartupMode::Focus,
                    other => {
                        self.warnings.push(format!(
                            "behavior.startup_mode 取值为「{other}」无效，已按 default 处理"
                        ));
                        StartupMode::Default
                    }
                };
            }
            if let Some(v) = behavior.get_str("startup_actions") {
                self.behavior.startup_actions = v
                    .split(';')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(str::to_string)
                    .collect();
            }
        }

        if let Some(quake) = doc.table("quake") {
            if let Some(v) = quake.get_bool("enabled") {
                self.quake.enabled = v;
            }
            if let Some(v) = quake.get_str("hotkey") {
                if !v.trim().is_empty() {
                    self.quake.hotkey = v.trim().to_string();
                }
            }
            if let Some(v) = quake.get_bool("topmost") {
                self.quake.topmost = v;
            }
        }

        if let Some(gui) = doc.table("gui") {
            if let Some(v) = gui.get_str("enabled") {
                self.gui.enabled = match v.trim().to_ascii_lowercase().as_str() {
                    "on" | "true" | "yes" | "1" => GuiMode::On,
                    "off" | "false" | "no" | "0" => GuiMode::Off,
                    "auto" | "" => GuiMode::Auto,
                    other => {
                        self.warnings.push(format!(
                            "gui.enabled=\"{other}\" 无法识别，已改用 auto"
                        ));
                        GuiMode::Auto
                    }
                };
            }
            if let Some(v) = gui.get_str("font_face") {
                if !v.trim().is_empty() {
                    self.gui.font_face = Some(v.trim().to_string());
                }
            }
            if let Some(v) = gui.get_int("font_size") {
                if (6..=72).contains(&v) {
                    self.gui.font_size = Some(v as u16);
                } else {
                    self.warnings
                        .push(format!("gui.font_size={v} 超出 6–72，已忽略"));
                }
            }
            if let Some(v) = gui.get_int("opacity") {
                if (30..=100).contains(&v) {
                    self.gui.opacity = v as u8;
                } else {
                    self.warnings
                        .push(format!("gui.opacity={v} 超出 30–100，已忽略"));
                }
            }
            if let Some(v) = gui.get_str("tab_position") {
                match TabPosition::parse(v) {
                    Some(position) => self.gui.tab_position = position,
                    None => self.warnings.push(format!(
                        "gui.tab_position=\"{}\" 无法识别（可用 top / left），已用 top",
                        v.trim()
                    )),
                }
            }
            if let Some(v) = gui.get_str("tab_width_mode") {
                match TabWidthMode::parse(v) {
                    Some(mode) => self.gui.tab_width_mode = mode,
                    None => self.warnings.push(format!(
                        "gui.tab_width_mode=\"{}\" 无法识别（可用 compact / equal / title），已用 compact",
                        v.trim()
                    )),
                }
            }
            if let Some(v) = gui.get_int("tab_max_width") {
                if (6..=60).contains(&v) {
                    self.gui.tab_max_width = v as usize;
                } else {
                    self.warnings
                        .push(format!("gui.tab_max_width={v} 超出 6–60，已忽略"));
                }
            }
            if let Some(v) = gui.get_str("backdrop") {
                match Backdrop::parse(v) {
                    Some(backdrop) => self.gui.backdrop = backdrop,
                    None => self.warnings.push(format!(
                        "gui.backdrop=\"{}\" 无法识别（可用 none / mica / acrylic），已用 none",
                        v.trim()
                    )),
                }
            }
            if let Some(v) = gui.get_int("backdrop_alpha") {
                if (0..=100).contains(&v) {
                    self.gui.backdrop_alpha = v as u8;
                } else {
                    self.warnings
                        .push(format!("gui.backdrop_alpha={v} 超出 0–100，已忽略"));
                }
            }
            if let Some(v) = gui.get_str("language") {
                match Language::parse(v) {
                    Some(language) => self.gui.language = language,
                    None => self.warnings.push(format!(
                        "gui.language=\"{}\" 无法识别（可用 zh / en），已用 zh",
                        v.trim()
                    )),
                }
            }
            if let Some(v) = gui.get_str("homepage") {
                let value = v.trim();
                self.gui.homepage = (!value.is_empty()).then(|| value.to_string());
            }
            if let Some(v) = gui.get_str("renderer") {
                match RendererMode::parse(v) {
                    Some(mode) => self.gui.renderer = mode,
                    None => self.warnings.push(format!(
                        "gui.renderer=\"{}\" 无法识别（可用 auto / d2d / gdi），已用 auto",
                        v.trim()
                    )),
                }
            }
        }

        if let Some(layouts) = doc.table("layouts") {
            for (name, value) in &layouts.entries {
                let spec = match value {
                    toml::Value::Str(spec) => spec,
                    _ => {
                        self.warnings
                            .push(format!("layouts 中的「{name}」不是字符串，已忽略"));
                        continue;
                    }
                };
                if name.is_empty() || spec.trim().is_empty() {
                    continue;
                }
                if self.layouts.iter().any(|(existing, _)| existing == name) {
                    self.warnings
                        .push(format!("layouts 中的布局名「{name}」重复，保留第一个"));
                    continue;
                }
                self.layouts.push((name.clone(), spec.trim().to_string()));
            }
        }

        let profiles = doc.array("profiles");
        if !profiles.is_empty() {
            self.profiles.clear();
            for p in profiles {
                let name = p.get_str("name").unwrap_or("").to_string();
                let command = p.get_str("command").unwrap_or("").to_string();
                if name.is_empty() || command.is_empty() {
                    self.warnings
                        .push("profile 缺少 name 或 command，已跳过".to_string());
                    continue;
                }
                let tab_color = match p.get_str("tab_color") {
                    Some(value) => match parse_color(value) {
                        Some(color) => Some(color),
                        None => {
                            self.warnings.push(format!(
                                "profile「{name}」的 tab_color=\"{value}\" 不是合法颜色，已忽略"
                            ));
                            None
                        }
                    },
                    None => None,
                };
                let font_face = p
                    .get_str("font_face")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let font_size = match p.get_int("font_size") {
                    Some(v) if (6..=72).contains(&v) => Some(v as u16),
                    Some(v) => {
                        self.warnings.push(format!(
                            "profile「{name}」的 font_size={v} 超出 6–72，已忽略"
                        ));
                        None
                    }
                    None => None,
                };
                let gradient = match p.get_str("gradient") {
                    None => GradientOverride::Inherit,
                    Some(v) => match v.trim().to_ascii_lowercase().as_str() {
                        "" | "on" | "true" | "inherit" => GradientOverride::Inherit,
                        "off" | "none" | "false" => GradientOverride::Off,
                        "vertical" => GradientOverride::Dir(GradientDir::Vertical),
                        "horizontal" => GradientOverride::Dir(GradientDir::Horizontal),
                        "diagonal" => GradientOverride::Dir(GradientDir::Diagonal),
                        other => {
                            self.warnings.push(format!(
                                "profile「{name}」的 gradient=\"{other}\" 无法识别，改为继承全局"
                            ));
                            GradientOverride::Inherit
                        }
                    },
                };
                let gradient_top = match p.get_str("gradient_top") {
                    Some(v) => match parse_color(v) {
                        Some(color) => Some(color),
                        None => {
                            self.warnings.push(format!(
                                "profile「{name}」的 gradient_top=\"{v}\" 不是合法颜色，已忽略"
                            ));
                            None
                        }
                    },
                    None => None,
                };
                let background_image_opacity = match p.get_int("background_image_opacity") {
                    Some(v) if (0..=100).contains(&v) => Some(v as u8),
                    Some(v) => {
                        self.warnings.push(format!(
                            "profile「{name}」的 background_image_opacity={v} 超出 0–100，已忽略"
                        ));
                        None
                    }
                    None => None,
                };
                let background_dim = match p.get_int("background_dim") {
                    Some(v) if (0..=100).contains(&v) => Some(v as u8),
                    Some(v) => {
                        self.warnings.push(format!(
                            "profile「{name}」的 background_dim={v} 超出 0–100，已忽略"
                        ));
                        None
                    }
                    None => None,
                };
                let background_blur = match p.get_int("background_blur") {
                    Some(v) if (0..=20).contains(&v) => Some(v as u8),
                    Some(v) => {
                        self.warnings.push(format!(
                            "profile「{name}」的 background_blur={v} 超出 0–20，已忽略"
                        ));
                        None
                    }
                    None => None,
                };
                let background_fit = match p.get_str("background_fit") {
                    Some(v) => match crate::image::Fit::parse(v) {
                        Some(fit) => Some(fit),
                        None => {
                            self.warnings.push(format!(
                                "profile「{name}」的 background_fit=\"{v}\" 无法识别，改为继承全局"
                            ));
                            None
                        }
                    },
                    None => None,
                };
                let output = match p.get_str("output") {
                    Some(value) => match OutputMode::parse(value) {
                        Some(mode) => mode,
                        None => {
                            self.warnings.push(format!(
                                "profile「{name}」的 output=\"{value}\" 无法识别（可用 conpty / pipe），已用 conpty"
                            ));
                            OutputMode::Conpty
                        }
                    },
                    None => OutputMode::Conpty,
                };
                let gradient_bottom = match p.get_str("gradient_bottom") {
                    Some(v) => match parse_color(v) {
                        Some(color) => Some(color),
                        None => {
                            self.warnings.push(format!(
                                "profile「{name}」的 gradient_bottom=\"{v}\" 不是合法颜色，已忽略"
                            ));
                            None
                        }
                    },
                    None => None,
                };
                self.profiles.push(Profile {
                    name,
                    command,
                    args: p.get_str_array("args"),
                    cwd: p.get_str("cwd").map(|s| s.to_string()),
                    color_scheme: p.get_str("color_scheme").map(|s| s.to_string()),
                    tab_color,
                    font_face,
                    font_size,
                    gradient,
                    gradient_top,
                    gradient_bottom,
                    background_image: p.get_str("background_image").map(str::to_string),
                    background_image_opacity,
                    background_dim,
                    background_fit,
                    background_blur,
                    unfocused_scheme: p.get_str("unfocused_scheme").map(str::to_string),
                    shell_integration: p.get_bool("shell_integration").unwrap_or(true),
                    output,
                });
            }
        }

        let schemes = doc.array("color_schemes");
        if !schemes.is_empty() {
            self.color_schemes.clear();
            for s in schemes {
                let name = s.get_str("name").unwrap_or("").to_string();
                if name.is_empty() {
                    continue;
                }
                let ansi = parse_ansi_palette(s, &name, &mut self.warnings);
                self.color_schemes.push(ColorScheme {
                    name,
                    foreground: s.get_str("foreground").and_then(parse_color),
                    background: s.get_str("background").and_then(parse_color),
                    cursor: s.get_str("cursor").and_then(parse_color),
                    selection: s.get_str("selection").and_then(parse_color),
                    ansi,
                });
            }
        }

        let actions = doc.array("actions");
        for a in actions {
            let command = a.get_str("command").unwrap_or("").to_string();
            let keys = a.get_str("keys").unwrap_or("").to_string();
            if command.is_empty() {
                self.warnings
                    .push("actions 项缺少 command，已跳过".to_string());
                continue;
            }
            self.action_bindings.push(ActionBinding { command, keys });
        }

        // 外部进程插件：命令 + 订阅事件（逗号分隔；空表示全部）。
        for table in doc.array("plugins") {
            let command = table.get_str("command").unwrap_or("").trim().to_string();
            if command.is_empty() {
                self.warnings
                    .push("plugins 项缺少 command，已跳过".to_string());
                continue;
            }
            let name = table
                .get_str("name")
                .map(str::to_string)
                .unwrap_or_else(|| command.clone());
            let events = table
                .get_str("events")
                .map(|text| {
                    text.split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            self.plugins.push(PluginConfig {
                name,
                command,
                events,
            });
        }
    }

    fn normalize(&mut self) {
        if self.profiles.is_empty() {
            self.profiles = default_profiles();
        }
        // 内置配色始终可用；配置里同名时以用户配置为准，只补齐旧配置缺失的 ANSI 调色板。
        for scheme in schemes::default_schemes() {
            if let Some(index) = self
                .color_schemes
                .iter()
                .position(|s| s.name == scheme.name)
            {
                if self.color_schemes[index].ansi.is_none() {
                    self.color_schemes[index].ansi = scheme.ansi;
                }
            } else {
                self.color_schemes.push(scheme);
            }
        }
        // 迁移：旧版默认配置只有 cmd / pwsh。补上自研 shell（仍可在设置里切过去），
        // 并把仍指向 cmd 的旧默认切到新的出厂默认（powershell）。
        if !self.profiles.iter().any(|p| p.name == "scterm") {
            self.profiles.push(Profile {
                name: "scterm".to_string(),
                command: "@self".to_string(),
                args: vec!["shell".to_string()],
                cwd: Some("%USERPROFILE%".to_string()),
                color_scheme: Some("Campbell".to_string()),
                tab_color: None,
                font_face: None,
                font_size: None,
                gradient: GradientOverride::Inherit,
                gradient_top: None,
                gradient_bottom: None,
                background_image: None,
                background_image_opacity: None,
                background_dim: None,
                background_fit: None,
                background_blur: None,
                unfocused_scheme: None,
                shell_integration: true,
                output: OutputMode::Conpty,
            });
            if self.default_profile.eq_ignore_ascii_case("cmd") {
                self.default_profile = "powershell".to_string();
                self.notes.push(
                    "已把默认 profile 迁移为 powershell；如需自研 shell，请修改 default_profile"
                        .to_string(),
                );
            }
        }
        // `@self` 表示「本可执行文件」：自研 shell 用它把窗格启动为 `scterm shell`。
        let self_exe = std::env::current_exe()
            .ok()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "scterm.exe".to_string());
        for profile in &mut self.profiles {
            if profile.command == "@self" {
                profile.command = self_exe.clone();
            }
        }
        // PowerShell：旧配置里的 pwsh profile 在 pwsh.exe 不存在时回退到
        // Windows PowerShell 5.1，否则用户切过去只会得到一个启动失败的窗格。
        let powershell = detect_powershell();
        let mut ps_notes = Vec::new();
        if let Some(path) = &powershell {
            let display = path.display().to_string();
            for profile in &mut self.profiles {
                if is_pwsh_command(&profile.command) && !command_exists(&profile.command) {
                    profile.command = display.clone();
                    ps_notes.push(format!(
                        "未找到 pwsh.exe，profile「{}」已回退到 {}",
                        profile.name, display
                    ));
                }
            }
        }
        // 既没有 powershell 也没有 pwsh 时补一个，保证设置面板里始终能切到 PowerShell。
        let has_powershell = self.profiles.iter().any(|profile| {
            profile.name.eq_ignore_ascii_case("powershell")
                || profile.name.eq_ignore_ascii_case("pwsh")
        });
        if !has_powershell {
            if let Some(path) = &powershell {
                self.profiles.push(Profile {
                    name: "powershell".to_string(),
                    command: path.display().to_string(),
                    args: vec!["-NoLogo".to_string()],
                    cwd: None,
                    color_scheme: Some("Campbell".to_string()),
                    tab_color: None,
                    font_face: None,
                    font_size: None,
                    gradient: GradientOverride::Inherit,
                    gradient_top: None,
                    gradient_bottom: None,
                    background_image: None,
                    background_image_opacity: None,
                    background_dim: None,
                    background_fit: None,
                    background_blur: None,
                    unfocused_scheme: None,
                    shell_integration: true,
                    output: OutputMode::Conpty,
                });
                ps_notes.push(format!(
                    "已自动添加 PowerShell profile（{}）",
                    path.display()
                ));
            }
        }
        self.notes.extend(ps_notes);
        // WSL：旧配置没有 wsl profile 时自动补一个（检测到 wsl.exe 才加）。
        if let Some(path) = find_wsl() {
            let has_wsl = self
                .profiles
                .iter()
                .any(|profile| profile.name.eq_ignore_ascii_case("wsl"));
            if !has_wsl {
                self.profiles.push(Profile {
                    name: "wsl".to_string(),
                    command: path.display().to_string(),
                    args: Vec::new(),
                    cwd: None,
                    color_scheme: Some("Campbell".to_string()),
                    tab_color: None,
                    font_face: None,
                    font_size: None,
                    gradient: GradientOverride::Inherit,
                    gradient_top: None,
                    gradient_bottom: None,
                    background_image: None,
                    background_image_opacity: None,
                    background_dim: None,
                    background_fit: None,
                    background_blur: None,
                    unfocused_scheme: None,
                    shell_integration: true,
                    output: OutputMode::Conpty,
                });
                self.notes
                    .push(format!("已自动添加 WSL profile（{}）", path.display()));
            }
        }
        if !self.profiles.iter().any(|p| p.name == self.default_profile) {
            let first = self.profiles[0].name.clone();
            self.warnings.push(format!(
                "default_profile「{}」不存在，已改用「{first}」",
                self.default_profile
            ));
            self.default_profile = first;
        }
        for profile in &self.profiles {
            if let Some(scheme) = &profile.color_scheme {
                if !self.color_schemes.iter().any(|s| &s.name == scheme) {
                    self.warnings.push(format!(
                        "profile「{}」引用了不存在的配色「{scheme}」，已回退 Campbell",
                        profile.name
                    ));
                }
            }
        }
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    pub fn default_profile_ref(&self) -> &Profile {
        self.profile(&self.default_profile)
            .unwrap_or_else(|| &self.profiles[0])
    }

    pub fn scheme(&self, name: &str) -> Option<&ColorScheme> {
        self.color_schemes.iter().find(|s| s.name == name)
    }

    pub fn scheme_for_profile(&self, profile: &Profile) -> ColorScheme {
        profile
            .color_scheme
            .as_ref()
            .and_then(|name| self.scheme(name))
            .or_else(|| self.scheme("Campbell"))
            .cloned()
            .unwrap_or_default()
    }
}

/// 解析 `ansi_0`..`ansi_15`。一个都没写时返回 `None`（沿用宿主终端的 ANSI 配色）；
/// 写了任意一项时，缺失或非法的项回退到 Campbell 的对应颜色。
fn parse_ansi_palette(
    table: &toml::Table,
    name: &str,
    warnings: &mut Vec<String>,
) -> Option<[Color; 16]> {
    let mut slots: [Option<Color>; 16] = [None; 16];
    let mut any = false;
    for (index, slot) in slots.iter_mut().enumerate() {
        let key = format!("ansi_{index}");
        let Some(text) = table.get_str(&key) else {
            continue;
        };
        match parse_color(text) {
            Some(color) => {
                *slot = Some(color);
                any = true;
            }
            None => warnings.push(format!(
                "配色「{name}」的 {key}=\"{text}\" 不是合法颜色，已回退 Campbell 对应色"
            )),
        }
    }
    if !any {
        return None;
    }
    let fallback = schemes::fallback_ansi();
    Some(std::array::from_fn(|i| slots[i].unwrap_or(fallback[i])))
}

pub fn parse_color(text: &str) -> Option<Color> {
    let hex = text.trim().trim_start_matches('#');
    // 必须按 ASCII 判断：非 ASCII 文本（如「红色」正好 6 字节）按字节切片会 panic。
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

fn expand_env(input: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '%') {
                let name: String = chars[i + 1..i + 1 + end].iter().collect();
                if let Ok(value) = std::env::var(&name) {
                    out.push_str(&value);
                    i = i + end + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub const DEFAULT_CONFIG: &str = r##"# scterm 配置文件
# 修改后会自动重载（客户端每秒检查一次文件时间）

default_profile = "powershell"
scrollback = 10000

[render]
# 鼠标上报；系统 build 低于 18362 时会自动关闭
mouse = true
# auto | always | never
truecolor = "auto"
# 控制台字体（可选）。字体必须已安装在系统里，Server Core 下可用字体较少；
# 不写则沿用 conhost 当前字体。
# font_face = "Consolas"
# font_size = 16
# 背景渐变：off | vertical | horizontal | diagonal
# 控制台只能按单元格着色，所以是「逐行/逐列」的平滑渐变。
gradient = "vertical"
# 自定义渐变两端颜色；不写则按配色方案的 background 自动推导（顶部微亮、底部更深）
# gradient_top = "#2b3440"
# gradient_bottom = "#05070a"
# 背景图片：相对路径先在配置同级的 backgrounds 文件夹里找，也可以写完整路径。
# background_image = "sea.jpg"
# 适配方式：cover 等比铺满裁切 | contain 等比完整留边 | stretch 拉伸 | tile 1 像素=1 格平铺
# background_fit = "cover"
# 不透明度（0–100）：越高图片越明显
# background_image_opacity = 35
# 压暗程度（0–100）：越高越暗，用来保证文字对比度
# background_dim = 25
# 背景图片模糊半径（0 关闭，1–20；柔和背景，类似 ELYTerminal）
# background_blur = 0
# GUI 光标是否闪烁（conhost 模式由系统控制）
# cursor_blink = true
# 覆盖层（命令面板/设置/对话框）打开时背景压暗强度（0–80，默认 55；0 关闭）
# overlay_dim = 55
# 行高百分比（100–180，默认 120）：调大更透气，调小更紧凑
# line_height = 120
# 光标闪烁间隔（毫秒，200–2000，默认 530）
# cursor_blink_ms = 530

[gui]
# 渲染后端：auto 有桌面控制台时开自绘窗口，SSH/重定向/无桌面自动回退 conhost；
# on 强制 GUI（失败仍回退）；off 始终用 conhost。
# 命令行 --gui / --console 可临时覆盖。
enabled = "auto"
# GUI 字体；不写则沿用 [render] font_face / font_size，再回退 Consolas 12px。
# font_face = "Cascadia Mono"
# font_size = 16
# 标签栏位置：top 顶部横排（默认）| left 左侧竖排（标签多时更省横向空间）
# tab_position = "top"
# 标签宽度：compact 按标题收缩（默认）| equal 等宽 | title 固定窄宽并截断
# tab_width_mode = "compact"
# 标签文字区最大列数（6–60，默认 26）：标题再长也按此截断
# tab_max_width = 26
# 渲染器：auto 优先 Direct2D 硬件合成、失败退回 GDI（默认）| d2d | gdi
# renderer = "auto"
# 整窗不透明度（30–100，默认 100）；<100 时窗口半透明，需要桌面合成（DWM）
# opacity = 100
# 背景板：none（默认）| mica（Win11 壁纸模糊）| acrylic（亚克力模糊）
# 有 DWM 才生效；终端底色会按 backdrop_alpha 半透明，露出后面的模糊背景
# backdrop = "none"
# backdrop_alpha = 82
# 界面语言：zh 简体中文（默认）| en English
# language = "zh"
# 官网地址（关于页展示，Enter 打开）；留空则清空内置默认地址
# homepage = "https://server-core-mananger.github.io/projects/scterm/"

[behavior]
# 选中文本松开鼠标后自动复制到剪贴板
copy_on_select = false
# 关闭标签页前确认（Ctrl+Shift+W、中键、点 × 都会问一次）
confirm_close = true
# 粘贴内容含换行时确认（避免误把多行命令直接回车执行）
confirm_multiline_paste = true
# 粘贴前去掉结尾换行（同 Windows Terminal 的 trimPaste）
trim_paste = true
# 双击选词 / Ctrl+左右跳词的分隔符集合（同 Windows Terminal 的 wordDelimiters）
word_delimiters = " \"'()[]{}<>.,;:!?/\\|=+-*&^%$#@~`"
# 正常退出时保存标签页与窗格布局，下次启动恢复
restore_session = true
# 服务端差分推屏：服务端解析输出、只发变动行（省带宽，客户端少解析一遍）
screen_diff = false
# 启动模式：default（普通窗口）| maximized | fullscreen | focus（专注模式）
startup_mode = "default"
# 启动后依次执行的动作（动作 id 用 ; 分隔），例如 "newTab; splitPaneVertical"
# startup_actions = "newTab"

# 命名布局：scterm --layout <名称>
# h = 左右分，v = 上下分；数字是第一个子节点的百分比（省略为 50）
[layouts]
# dev = "h(powershell,v(cmd,powershell))"
# even = "v50(powershell,cmd)"

# Quake 下拉热键：隐藏/显示当前控制台窗口
[quake]
# 是否注册全局呼出热键（不影响正常启动）
enabled = false
# 修饰键 win/ctrl/alt/shift + 键名；默认 Win+反引号
hotkey = "win+`"
# 呼出时把窗口置顶
topmost = true

# 自研 shell：command = "@self" 表示 scterm 自身，args 为子命令
[[profiles]]
name = "scterm"
command = "@self"
args = ["shell"]
cwd = "%USERPROFILE%"
color_scheme = "Campbell"

[[profiles]]
name = "cmd"
command = "cmd.exe"
cwd = "%USERPROFILE%"
color_scheme = "Campbell"
# 标签栏配色（可选），例如 "#3B78FF"；不写则用默认灰色标签
# tab_color = "#3B78FF"
# 外部 shell 集成：启动时注入提示符脚本（OSC 7 当前目录 / OSC 133 提示符标记）
# shell_integration = true
# 输出通道：conpty（默认，完整控制台）或 pipe（stdio 直连，VT 原样透传）。
# 只有 pipe 能收到 Sixel 等图形协议；这类窗格没有真实控制台，适合看图/非交互工具，
# 例如： name = "sixel"  command = "viewer.exe"  output = "pipe"
# output = "conpty"

# PowerShell：默认用 Windows PowerShell 5.1；装了 PowerShell 7 可改成 pwsh.exe
# 设置面板的「默认 profile」可直接切换（也可切回自研 shell / cmd）
[[profiles]]
name = "powershell"
command = "powershell.exe"
args = ["-NoLogo"]
cwd = "%USERPROFILE%"
color_scheme = "Campbell"
# 每个 profile 可单独覆盖外观；不写的键沿用上面 [render] 的全局值。
# font_face = "Cascadia Mono"
# font_size = 18
# gradient = "horizontal"
# gradient_top = "#1B2A45"
# gradient_bottom = "#05070D"
# 每个 profile 的背景图与不透明度/压暗/模糊（未写沿用 [render]）
# background_image = "work.jpg"
# background_image_opacity = 25
# background_dim = 45
# background_fit = "cover"
# background_blur = 6
# 未聚焦外观：窗口失去焦点时切换到该配色（未写则保持当前配色）
# unfocused_scheme = "Campbell"
# tab_color = "#3B78FF"
# 外部 shell 集成：启动时注入提示符脚本（OSC 7 当前目录 / OSC 133 提示符标记）
# shell_integration = true

# 16 色 ANSI 调色板：ansi_0..ansi_15，顺序为 黑/红/绿/黄/蓝/紫/青/白，
# 再重复一遍亮色 8 项。写全后 ls / git 等命令的 16 色输出会跟随主题变化；
# 只写一部分时，未写的项回退到 Campbell 的对应颜色；一项都不写则沿用宿主终端配色。
[[color_schemes]]
name = "Campbell"
foreground = "#CCCCCC"
background = "#0C0C0C"
cursor = "#FFFFFF"
selection = "#264F78"
ansi_0 = "#0C0C0C"
ansi_1 = "#C50F1F"
ansi_2 = "#13A10E"
ansi_3 = "#C19C00"
ansi_4 = "#0037DA"
ansi_5 = "#881798"
ansi_6 = "#3A96DD"
ansi_7 = "#CCCCCC"
ansi_8 = "#767676"
ansi_9 = "#E74856"
ansi_10 = "#16C60C"
ansi_11 = "#F9F1A5"
ansi_12 = "#3B78FF"
ansi_13 = "#B4009E"
ansi_14 = "#61D6D6"
ansi_15 = "#F2F2F2"

# 内置另有 60+ 套配色（Windows Terminal 官方与常用社区主题），无需写进配置：
# 在设置面板里切换，或把 profile 的 color_scheme 直接改成方案名。
# 运行 `scterm reload` 可列出全部方案名。

# 自定义快捷键：command 取值见 `scterm actions`
# keys 留空表示只出现在命令面板中
[[actions]]
command = "splitPaneHorizontal"
keys = "alt+shift+-"

[[actions]]
command = "splitPaneVertical"
keys = "alt+shift+plus"

# 外部进程插件：stdin 收事件行 JSON，stdout 回动作行 JSON
# 事件：{"event":"bell|exit|tab-new|title",...}
# 动作：{"action":"send|newTab|closeTab|run|notify",...}
# events 留空表示订阅全部
# [[plugins]]
# name = "my-plugin"
# command = "C:\\tools\\my-plugin.cmd"
# events = "bell,exit"
"##;

/// 配置文件的段落。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Section {
    Root,
    Render,
    Behavior,
    Gui,
    Profile(String),
    Other,
}

/// 按最小改动把设置页的值写回配置文本：已有键原位替换，缺失的键插到所属段落末尾，
/// 其余行（包括注释、自定义 profile、配色方案）原样保留。
fn patch_config(text: &str, edits: &[ConfigEdit]) -> String {
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect();

    // 1) 逐行标注所属段落
    let mut sections: Vec<Section> = Vec::with_capacity(lines.len());
    let mut current = Section::Root;
    let mut profile_name = String::new();
    for line in &lines {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("[[") {
            current = if rest.starts_with("profiles") {
                Section::Profile(String::new())
            } else {
                Section::Other
            };
            profile_name.clear();
        } else if let Some(rest) = trimmed.strip_prefix('[') {
            current = if rest.starts_with("render") {
                Section::Render
            } else if rest.starts_with("behavior") {
                Section::Behavior
            } else if rest.starts_with("gui") {
                Section::Gui
            } else {
                Section::Other
            };
        } else if matches!(current, Section::Profile(_)) && profile_name.is_empty() {
            if let Some(name) = quoted_value(trimmed, "name") {
                profile_name = name;
            }
        }
        sections.push(match &current {
            Section::Profile(_) => Section::Profile(profile_name.clone()),
            other => other.clone(),
        });
    }

    // 2) 已有键原位替换/删除，缺失的键记下插入位置
    let mut removed = vec![false; lines.len()];
    let mut inserts: Vec<(usize, String)> = Vec::new();
    let mut added_sections: Vec<&'static str> = Vec::new();
    for edit in edits {
        let (key, value, target) = match edit {
            ConfigEdit::Root(k, v) => (*k, Some(v.clone()), Section::Root),
            ConfigEdit::Render(k, v) => (*k, Some(v.clone()), Section::Render),
            ConfigEdit::RemoveRender(k) => (*k, None, Section::Render),
            ConfigEdit::Behavior(k, v) => (*k, Some(v.clone()), Section::Behavior),
            ConfigEdit::Gui(k, v) => (*k, Some(v.clone()), Section::Gui),
            ConfigEdit::ProfileScheme(name, v) => (
                "color_scheme",
                Some(format!("\"{v}\"")),
                Section::Profile(name.clone()),
            ),
            ConfigEdit::ProfileRender(name, k, v) => (
                *k,
                Some(v.clone()),
                Section::Profile(name.clone()),
            ),
            ConfigEdit::RemoveProfileRender(name, k) => {
                (*k, None, Section::Profile(name.clone()))
            }
        };
        let found = lines.iter().enumerate().position(|(i, line)| {
            sections.get(i) == Some(&target) && !removed[i] && key_matches(line, key)
        });
        match (found, value) {
            (Some(i), Some(v)) => lines[i] = format!("{key} = {v}"),
            (Some(i), None) => removed[i] = true,
            (None, Some(v)) => match section_end(&lines, &sections, &target) {
                Some(position) => inserts.push((position, format!("{key} = {v}"))),
                None => {
                    // 段落不存在（例如旧配置没有 [behavior]）：在文件末尾补段落头。
                    let header = match target {
                        Section::Behavior => "[behavior]",
                        Section::Render => "[render]",
                        Section::Gui => "[gui]",
                        _ => continue,
                    };
                    if !added_sections.contains(&header) {
                        added_sections.push(header);
                        inserts.push((lines.len(), String::new()));
                        inserts.push((lines.len(), header.to_string()));
                    }
                    inserts.push((lines.len(), format!("{key} = {v}")));
                }
            },
            (None, None) => {}
        }
    }

    // 3) 合并插入
    inserts.sort_by_key(|(position, _)| *position);
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + inserts.len());
    let mut pending = inserts.into_iter().peekable();
    for (i, line) in lines.iter().enumerate() {
        while let Some((position, text)) = pending.peek() {
            if *position <= i {
                out.push(text.clone());
                pending.next();
            } else {
                break;
            }
        }
        if !removed[i] {
            out.push(line.clone());
        }
    }
    while let Some((_, text)) = pending.next() {
        out.push(text);
    }
    out.join("\n")
}

/// 该段落最后一个非空行的下一行；段落不存在时返回 `None`（不硬塞进别的段落）。
fn section_end(lines: &[String], sections: &[Section], target: &Section) -> Option<usize> {
    let last = lines
        .iter()
        .enumerate()
        .filter(|(i, line)| sections.get(*i) == Some(target) && !line.trim().is_empty())
        .map(|(i, _)| i + 1)
        .last();
    if last.is_some() {
        return last;
    }
    if *target == Section::Root {
        // 根级键必须写在任何表格之前
        return Some(
            lines
                .iter()
                .position(|line| line.trim_start().starts_with('['))
                .unwrap_or(lines.len()),
        );
    }
    None
}

fn key_matches(line: &str, key: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return false;
    }
    match trimmed.strip_prefix(key) {
        Some(rest) => rest.trim_start().starts_with('='),
        None => false,
    }
}

fn quoted_value(line: &str, key: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return None;
    }
    let rest = trimmed.strip_prefix(key)?.trim_start().strip_prefix('=')?.trim();
    let rest = rest.strip_prefix('"').or_else(|| rest.strip_prefix('\''))?;
    let end = rest.find(['"', '\''])?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_document() {
        let doc = toml::parse(DEFAULT_CONFIG).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        config.normalize();
        assert_eq!(config.default_profile, "powershell");
        assert_eq!(config.scrollback, 10000);
        assert!(config.profiles.len() >= 3, "默认至少含 scterm / cmd / powershell");
        assert_eq!(config.profiles[0].name, "scterm");
        assert_eq!(config.profiles[0].args, vec!["shell".to_string()]);
        assert_eq!(config.profiles[2].name, "powershell");
        assert_eq!(config.profiles[2].command, "powershell.exe");
        assert_eq!(config.profiles[2].args, vec!["-NoLogo".to_string()]);
        let scheme = config.scheme("Campbell").unwrap();
        assert_eq!(scheme.foreground, Some(Color::Rgb(0xcc, 0xcc, 0xcc)));
        assert_eq!(scheme.background, Some(Color::Rgb(0x0c, 0x0c, 0x0c)));
        assert!(config.behavior.restore_session);
        assert!(!config.quake.enabled);
        assert_eq!(config.quake.hotkey, "win+`");
        assert!(config.quake.topmost);
        assert!(config.layouts.is_empty());
        assert!(config.render.cursor_blink);
        assert_eq!(config.render.background_fit, crate::image::Fit::Cover);
    }

    #[test]
    fn parses_gui_renderer() {
        let doc = toml::parse("[gui]\nrenderer = \"gdi\"\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.renderer, RendererMode::Gdi);

        let doc = toml::parse("[gui]\nrenderer = \"d2d\"\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.renderer, RendererMode::D2d);

        assert_eq!(RendererMode::parse("auto"), Some(RendererMode::Auto));
        assert_eq!(RendererMode::parse("gpu"), Some(RendererMode::D2d));
    }

    #[test]
    fn loads_sibling_theme_directory() {
        let dir = std::env::temp_dir().join(format!(
            "scterm-config-theme-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes").join("sibling.json"),
            r##"{"name":"Sibling","red":"#010203"}"##,
        )
        .unwrap();
        let config = Config::load_from(&dir.join("config.toml"), false);
        let red = config
            .scheme("Sibling")
            .and_then(|scheme| scheme.ansi)
            .map(|ansi| ansi[1]);
        assert_eq!(red, Some(Color::Rgb(0x01, 0x02, 0x03)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_background_fit_and_dim() {
        let doc = toml::parse(
            r#"
[render]
background_image = "sea.jpg"
background_fit = "contain"
background_image_opacity = 60
background_dim = 40
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.background_image.as_deref(), Some("sea.jpg"));
        assert_eq!(config.render.background_fit, crate::image::Fit::Contain);
        assert_eq!(config.render.background_image_opacity, 60);
        assert_eq!(config.render.background_dim, 40);

        // 非法值只告警，保留默认。
        let doc =
            toml::parse("[render]\nbackground_fit = \"zoom\"\nbackground_dim = 120\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.background_fit, crate::image::Fit::Cover);
        assert_eq!(config.render.background_dim, 25);
        assert_eq!(config.warnings.len(), 2);
    }

    #[test]
    fn parses_layouts_and_quake() {
        let doc = toml::parse(
            r#"
[behavior]
restore_session = false

[layouts]
dev = "h(pwsh,cmd)"
bad = 42
empty = ""

[quake]
enabled = true
hotkey = "ctrl+alt+space"
topmost = false
"#,
        )
        .unwrap();
        let mut config = Config::default();
        // 应用两次以模拟重复的布局名（同一 TOML 表内不允许重复键）。
        config.apply_document(&doc);
        config.apply_document(&doc);
        assert!(!config.behavior.restore_session);
        assert_eq!(
            config.layouts,
            vec![("dev".to_string(), "h(pwsh,cmd)".to_string())]
        );
        assert!(
            config
                .warnings
                .iter()
                .any(|w| w.contains("dev") && w.contains("重复")),
            "重复布局名应告警：{:?}",
            config.warnings
        );
        assert!(
            config
                .warnings
                .iter()
                .any(|w| w.contains("bad") && w.contains("不是字符串")),
            "非字符串布局应告警：{:?}",
            config.warnings
        );
        assert!(config.quake.enabled);
        assert_eq!(config.quake.hotkey, "ctrl+alt+space");
        assert!(!config.quake.topmost);
    }

    #[test]
    fn parses_startup_mode_and_actions() {
        let doc = toml::parse(
            r#"
[behavior]
startup_mode = "Focus"
startup_actions = "newTab; splitPaneVertical ; "
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.behavior.startup_mode, StartupMode::Focus);
        assert_eq!(
            config.behavior.startup_actions,
            vec!["newTab".to_string(), "splitPaneVertical".to_string()]
        );
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);

        // 非法取值告警并回退默认。
        let doc = toml::parse("[behavior]\nstartup_mode = \"kiosk\"\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.behavior.startup_mode, StartupMode::Default);
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn profile_background_overrides_global_render() {
        let doc = toml::parse(
            r##"
[render]
background_image = "global.jpg"
background_dim = 30
background_blur = 2

[[profiles]]
name = "p"
command = "cmd.exe"
background_image = "work.jpg"
background_image_opacity = 40
background_dim = 60
unfocused_scheme = "Campbell"

[[profiles]]
name = "q"
command = "cmd.exe"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        let profile = config.profile("p").expect("profile 应存在");
        assert_eq!(profile.background_image.as_deref(), Some("work.jpg"));
        assert_eq!(profile.background_image_opacity, Some(40));
        assert_eq!(profile.background_dim, Some(60));
        assert_eq!(profile.unfocused_scheme.as_deref(), Some("Campbell"));
        let (name, fit, opacity, dim, blur) = profile.effective_background(&config.render);
        assert_eq!(name.as_deref(), Some("work.jpg"), "profile 覆盖全局背景图");
        assert_eq!(fit, config.render.background_fit, "未写的项继承全局");
        assert_eq!((opacity, dim, blur), (40, 60, 2));
        // 没有覆盖的 profile 完全继承全局值。
        let plain = config.profile("q").expect("profile q 应存在");
        let (name, _, opacity, dim, blur) = plain.effective_background(&config.render);
        assert_eq!(name.as_deref(), Some("global.jpg"));
        assert_eq!((opacity, dim, blur), (config.render.background_image_opacity, 30, 2));
    }

    #[test]
    fn parses_gui_config() {
        let doc = toml::parse(
            r#"
[gui]
enabled = "on"
font_face = "Cascadia Mono"
font_size = 16
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.enabled, GuiMode::On);
        assert_eq!(config.gui.font_face.as_deref(), Some("Cascadia Mono"));
        assert_eq!(config.gui.font_size, Some(16));

        let doc = toml::parse(
            r#"
[gui]
enabled = "off"
font_size = 99
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.enabled, GuiMode::Off);
        assert_eq!(config.gui.font_size, None);
        assert!(
            config.warnings.iter().any(|w| w.contains("gui.font_size")),
            "越界字号应告警：{:?}",
            config.warnings
        );
        // 默认配置显式写 auto。
        let doc = toml::parse(DEFAULT_CONFIG).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.enabled, GuiMode::Auto);
        assert_eq!(config.gui.font_face, None);
    }

    #[test]
    fn session_path_follows_config_path() {
        let path = Config::session_path();
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "session.toml");
        assert_eq!(path.parent(), Config::path().parent());
    }

    #[test]
    fn old_config_migrates_to_powershell() {
        let doc = toml::parse(
            r#"
default_profile = "cmd"

[[profiles]]
name = "cmd"
command = "cmd.exe"
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        config.normalize();
        assert_eq!(config.default_profile, "powershell");
        assert!(config.profile("scterm").is_some(), "自研 shell 仍应保留");
        assert!(config.profile("powershell").is_some(), "应补上 PowerShell profile");
        assert!(config.notes.iter().any(|w| w.contains("迁移")));
    }

    #[test]
    fn self_command_is_expanded() {
        let doc = toml::parse(DEFAULT_CONFIG).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        config.normalize();
        let scterm = config.profile("scterm").unwrap();
        assert_ne!(scterm.command, "@self");
        assert!(scterm.command_line().ends_with(" shell"));
    }

    #[test]
    fn parses_font_options_and_themes() {
        let doc = toml::parse(DEFAULT_CONFIG).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        // 默认配置只保留 Campbell 作为 ansi_* 写法的模板，其余内置配色由代码提供
        assert_eq!(config.color_schemes.len(), 1);
        let campbell = config.scheme("Campbell").unwrap();
        assert!(campbell.ansi.is_some(), "默认配置应示范 ansi_0..ansi_15");
        config.normalize();
        assert!(config.scheme("Dracula").is_some());
        assert!(config.scheme("Solarized Dark").is_some());
        assert!(config.scheme("Catppuccin Mocha").is_some());
        assert!(config.scheme("Kanagawa Wave").is_some());
        assert!(config.color_schemes.len() >= 60, "内置配色应足够多");
        // 默认配置里字体是注释掉的，不应生效
        assert!(config.render.font_face.is_none());
        assert!(config.render.font_size.is_none());
    }

    #[test]
    fn builtin_schemes_have_full_ansi_palettes() {
        let config = Config::default();
        assert!(config.color_schemes.len() >= 60);
        assert_eq!(config.color_schemes[0].name, "Campbell");
        let mut names: Vec<&str> = config
            .color_schemes
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        names.sort_unstable();
        assert!(
            names.windows(2).all(|w| w[0] != w[1]),
            "内置配色名不能重复"
        );
        for scheme in &config.color_schemes {
            assert!(scheme.ansi.is_some(), "{} 缺少 ANSI 调色板", scheme.name);
            assert!(scheme.foreground.is_some(), "{} 缺少前景色", scheme.name);
            assert!(scheme.background.is_some(), "{} 缺少背景色", scheme.name);
        }
    }

    #[test]
    fn parses_ansi_palette_and_falls_back_to_campbell() {
        let doc = toml::parse(
            r##"
[[color_schemes]]
name = "Mine"
foreground = "#112233"
ansi_0 = "#000000"
ansi_1 = "#FF0000"
ansi_2 = "oops"
ansi_15 = "#FFFFFF"

[[color_schemes]]
name = "Plain"
foreground = "#445566"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        let mine = config.scheme("Mine").unwrap();
        let ansi = mine.ansi.expect("写了部分 ansi_* 就应生成调色板");
        assert_eq!(ansi[0], Color::Rgb(0, 0, 0));
        assert_eq!(ansi[1], Color::Rgb(255, 0, 0));
        assert_eq!(ansi[15], Color::Rgb(255, 255, 255));
        // 非法项回退到 Campbell 的绿色（索引 2）
        assert_eq!(ansi[2], Color::Rgb(0x13, 0xA1, 0x0E));
        assert!(
            config.warnings.iter().any(|w| w.contains("ansi_2")),
            "非法 ansi_2 应产生警告：{:?}",
            config.warnings
        );
        // 一项都没写：沿用宿主终端配色
        assert!(config.scheme("Plain").unwrap().ansi.is_none());
    }

    #[test]
    fn normalize_fills_missing_ansi_for_known_schemes() {
        let doc = toml::parse(
            r##"
[[color_schemes]]
name = "Dracula"
foreground = "#010203"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.color_schemes.clear(); // 模拟旧版配置：只有用户写的 4 色方案块
        config.apply_document(&doc);
        config.normalize();
        let dracula = config.scheme("Dracula").unwrap();
        assert_eq!(dracula.foreground, Some(Color::Rgb(1, 2, 3)));
        let ansi = dracula.ansi.expect("同名内置方案应补齐 ANSI 调色板");
        assert_eq!(ansi[1], Color::Rgb(0xFF, 0x55, 0x55));
        assert_eq!(ansi[2], Color::Rgb(0x50, 0xFA, 0x7B));
    }

    #[test]
    fn builtin_schemes_are_always_available() {
        let doc = toml::parse(
            r##"
[[color_schemes]]
name = "Mine"
foreground = "#112233"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        config.normalize();
        assert!(config.scheme("Mine").is_some());
        assert!(config.scheme("Dracula").is_some(), "内置配色应始终可用");
        assert!(config.scheme("Campbell").is_some());
    }

    #[test]
    fn parses_gradient_options() {
        let doc = toml::parse(
            r##"
[render]
gradient = "diagonal"
gradient_top = "#112233"
gradient_bottom = "#445566"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.gradient, Some(GradientDir::Diagonal));
        assert_eq!(config.render.gradient_top, Some(Color::Rgb(0x11, 0x22, 0x33)));
        assert_eq!(config.render.gradient_bottom, Some(Color::Rgb(0x44, 0x55, 0x66)));

        // 关闭渐变
        let doc = toml::parse("[render]\ngradient = \"off\"\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.gradient, None);

        // 未配置时默认竖直渐变
        assert_eq!(
            Config::default().render.gradient,
            Some(GradientDir::Vertical)
        );
    }

    #[test]
    fn patch_config_replaces_inserts_and_removes() {
        let text = "# 顶部注释
scrollback = 1000

[render]
mouse = true
truecolor = \"auto\"

[[profiles]]
name = \"a\"
command = \"cmd.exe\"
color_scheme = \"Campbell\"

[[profiles]]
name = \"b\"
command = \"pwsh.exe\"
";
        let out = patch_config(
            text,
            &[
                ConfigEdit::Root("scrollback", "5000".into()),
                ConfigEdit::Render("gradient", "\"vertical\"".into()),
                ConfigEdit::Render("truecolor", "\"never\"".into()),
                ConfigEdit::RemoveRender("mouse"),
                ConfigEdit::ProfileScheme("b".into(), "Dracula".into()),
            ],
        );
        assert!(out.contains("# 顶部注释"), "注释应保留");
        assert!(out.contains("scrollback = 5000"));
        assert!(out.contains("truecolor = \"never\""));
        assert!(!out.contains("mouse = true"));
        // 新键必须落在 [render] 段内，而不是跑到 profiles 下面
        let render = out.find("[render]").unwrap();
        let gradient = out.find("gradient = ").unwrap();
        let profiles = out.find("[[profiles]]").unwrap();
        assert!(render < gradient && gradient < profiles, "{out}");
        // 只改 b 的配色
        let split = out.rfind("name = \"b\"").unwrap();
        assert!(out[..split].contains("color_scheme = \"Campbell\""));
        assert!(out[split..].contains("color_scheme = \"Dracula\""));

        // 写回去的文本仍能被解析，并反映改动
        let doc = toml::parse(&out).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.scrollback, 5000);
        assert_eq!(config.render.truecolor, TrueColorMode::Never);
        assert!(config.render.mouse, "删掉 mouse 后应回到默认 true");
        assert_eq!(config.render.gradient, Some(GradientDir::Vertical));
    }

    #[test]
    fn patch_config_adds_missing_behavior_section() {
        // 旧配置没有 [behavior]：写回时应自动补上段落
        let old = "default_profile = \"scterm\"\n\n[render]\nmouse = true\n";
        let out = patch_config(
            old,
            &[ConfigEdit::Behavior("copy_on_select", "true".into())],
        );
        assert!(out.contains("[behavior]"), "{out}");
        let doc = toml::parse(&out).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert!(config.behavior.copy_on_select, "{out}");
        assert!(config.render.mouse);
    }

    #[test]
    fn patch_config_writes_gui_section() {
        let old = "[gui]\nopacity = 100\nbackdrop = \"none\"\n";
        let out = patch_config(
            old,
            &[
                ConfigEdit::Gui("opacity", "85".into()),
                ConfigEdit::Gui("backdrop", "\"mica\"".into()),
            ],
        );
        assert!(out.contains("opacity = 85"), "{out}");
        assert!(out.contains("backdrop = \"mica\""), "{out}");
        let doc = toml::parse(&out).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.opacity, 85);
        assert_eq!(config.gui.backdrop, Backdrop::Mica);
        // 旧配置没有 [gui] 时自动补段落。
        let out = patch_config(
            "[render]\nmouse = true\n",
            &[ConfigEdit::Gui("opacity", "70".into())],
        );
        assert!(out.contains("[gui]"), "{out}");
        assert!(out.contains("opacity = 70"), "{out}");
    }

    #[test]
    fn patch_config_inserts_root_key_before_tables() {
        let out = patch_config(
            "[render]\nmouse = false\n",
            &[ConfigEdit::Root("scrollback", "2000".into())],
        );
        assert!(out.starts_with("scrollback = 2000\n[render]"), "{out}");
    }

    #[test]
    fn save_edits_roundtrip_to_disk() {
        let dir = std::env::temp_dir().join("scterm_cfg_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("config.toml");
        let _ = std::fs::write(&path, DEFAULT_CONFIG);
        let config = Config::default();
        config
            .save_edits(&path, &[ConfigEdit::Root("scrollback", "25000".into())])
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("scrollback = 25000"));
        assert!(text.contains("[[color_schemes]]"), "其余内容应保留");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parses_hex_color() {
        assert_eq!(
            parse_color("#0C0C0C"),
            Some(Color::Rgb(0x0c, 0x0c, 0x0c))
        );
        assert_eq!(parse_color("zzz"), None);
    }

    #[test]
    fn unknown_profile_falls_back() {
        let doc = toml::parse(
            r#"
default_profile = "nope"
[[profiles]]
name = "only"
command = "cmd.exe"
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        config.normalize();
        assert_eq!(config.default_profile, "only");
        assert!(!config.warnings.is_empty());
    }

    #[test]
    fn default_profiles_include_wsl_when_available() {
        let config = Config::default();
        if find_wsl().is_some() {
            assert!(
                config.profiles.iter().any(|profile| profile.name == "wsl"),
                "检测到 wsl.exe 时应自动添加 wsl profile"
            );
        }
    }

    #[test]
    fn parses_gui_tab_position() {
        let doc = toml::parse(
            r#"
[gui]
tab_position = "left"
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.gui.tab_position, TabPosition::Left);
        assert_eq!(TabPosition::parse("VERTICAL"), Some(TabPosition::Left));
        assert_eq!(TabPosition::parse("top"), Some(TabPosition::Top));
    }

    #[test]
    fn parses_overlay_dim_and_tab_max_width() {
        let doc = toml::parse(
            r#"
[render]
overlay_dim = 70

[gui]
tab_max_width = 12
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.overlay_dim, 70);
        assert_eq!(config.gui.tab_max_width, 12);

        // 越界值忽略并给出警告，保留默认。
        let doc = toml::parse("[render]\noverlay_dim = 200\n\n[gui]\ntab_max_width = 200\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.overlay_dim, 55);
        assert_eq!(config.gui.tab_max_width, 26);
        assert!(config.warnings.iter().any(|w| w.contains("overlay_dim")));
        assert!(config.warnings.iter().any(|w| w.contains("tab_max_width")));
    }

    #[test]
    fn parses_line_height_and_blink_interval() {
        let doc = toml::parse("[render]\nline_height = 140\ncursor_blink_ms = 800\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.line_height, 140);
        assert_eq!(config.render.cursor_blink_ms, 800);

        let doc = toml::parse("[render]\nline_height = 300\ncursor_blink_ms = 10\n").unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.render.line_height, 120);
        assert_eq!(config.render.cursor_blink_ms, 530);
        assert!(config.warnings.iter().any(|w| w.contains("line_height")));
        assert!(config.warnings.iter().any(|w| w.contains("cursor_blink_ms")));
    }

    #[test]
    fn parses_gui_homepage() {
        let mut config = Config::default();
        assert_eq!(
            config.gui.homepage.as_deref(),
            Some(HOMEPAGE),
            "默认应内置官网地址"
        );

        let doc = toml::parse("[gui]\nhomepage = \" https://example.com/scterm \"\n").unwrap();
        config.apply_document(&doc);
        assert_eq!(
            config.gui.homepage.as_deref(),
            Some("https://example.com/scterm")
        );

        let doc = toml::parse("[gui]\nhomepage = \"\"\n").unwrap();
        config.apply_document(&doc);
        assert!(config.gui.homepage.is_none(), "留空应清空官网地址");
    }

    #[test]
    fn parses_profile_output_mode() {
        let doc = toml::parse(
            r#"
[[profiles]]
name = "viewer"
command = "viewer.exe"
output = "pipe"

[[profiles]]
name = "shell"
command = "cmd.exe"
"#,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        assert_eq!(config.profile("viewer").unwrap().output, OutputMode::Pipe);
        assert_eq!(config.profile("shell").unwrap().output, OutputMode::Conpty);
        assert_eq!(OutputMode::parse("RAW"), Some(OutputMode::Pipe));
        assert_eq!(OutputMode::name(OutputMode::Pipe), "pipe");
    }

    #[test]
    fn parses_profile_tab_color_and_warns_on_invalid() {
        let doc = toml::parse(
            r##"
[[profiles]]
name = "blue"
command = "cmd.exe"
tab_color = "#204080"

[[profiles]]
name = "bad"
command = "cmd.exe"
tab_color = "not-a-color"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        let blue = config.profile("blue").unwrap();
        assert_eq!(blue.tab_color, Some(Color::Rgb(0x20, 0x40, 0x80)));
        assert_eq!(config.profile("bad").unwrap().tab_color, None);
        assert!(config.warnings.iter().any(|w| w.contains("tab_color")));
    }

    #[test]
    fn parses_profile_render_overrides() {
        let doc = toml::parse(
            r##"
[[profiles]]
name = "a"
command = "cmd.exe"
font_face = "Cascadia Mono"
font_size = 18
gradient = "off"
gradient_top = "#1B2A45"
gradient_bottom = "#05070D"
tab_color = "#3B78FF"

[[profiles]]
name = "b"
command = "pwsh.exe"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        let a = config.profile("a").unwrap();
        assert_eq!(a.font_face.as_deref(), Some("Cascadia Mono"));
        assert_eq!(a.font_size, Some(18));
        assert_eq!(a.gradient, GradientOverride::Off);
        assert_eq!(a.gradient_top, Some(Color::Rgb(0x1B, 0x2A, 0x45)));
        assert_eq!(a.gradient_bottom, Some(Color::Rgb(0x05, 0x07, 0x0D)));
        assert_eq!(a.tab_color, Some(Color::Rgb(0x3B, 0x78, 0xFF)));
        let b = config.profile("b").unwrap();
        assert!(b.font_face.is_none());
        assert_eq!(b.font_size, None);
        assert_eq!(b.gradient, GradientOverride::Inherit, "未写的键应继承全局");
        assert_eq!(b.gradient_top, None);
    }

    #[test]
    fn profile_render_override_warnings() {
        let doc = toml::parse(
            r##"
[[profiles]]
name = "bad"
command = "cmd.exe"
font_size = 100
gradient = "weird"
gradient_top = "red"
"##,
        )
        .unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        let bad = config.profile("bad").unwrap();
        assert_eq!(bad.font_size, None);
        assert_eq!(bad.gradient, GradientOverride::Inherit);
        assert_eq!(bad.gradient_top, None);
        assert!(config.warnings.iter().any(|w| w.contains("font_size=100")));
        assert!(config.warnings.iter().any(|w| w.contains("gradient=\"weird\"")));
        assert!(config.warnings.iter().any(|w| w.contains("gradient_top")));
    }

    #[test]
    fn profile_render_overrides_roundtrip() {
        let dir = std::env::temp_dir().join("scterm_profile_override_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("config.toml");
        let original = r##"# 保留注释

[[profiles]]
name = "a"
command = "cmd.exe"
tab_color = "#204080"

[[profiles]]
name = "b"
command = "pwsh.exe"
tab_color = "#C50F1F"

[[color_schemes]]
name = "Campbell"
background = "#0C0C0C"
"##;
        let _ = std::fs::write(&path, original);
        Config::default()
            .save_edits(
                &path,
                &[
                    ConfigEdit::ProfileRender("a".into(), "font_face", "\"Consolas\"".into()),
                    ConfigEdit::ProfileRender("a".into(), "font_size", "18".into()),
                    ConfigEdit::ProfileRender("a".into(), "gradient", "\"off\"".into()),
                    ConfigEdit::RemoveProfileRender("b".into(), "tab_color"),
                ],
            )
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# 保留注释"), "{text}");
        assert!(text.contains("[[color_schemes]]"), "{text}");
        let doc = toml::parse(&text).unwrap();
        let mut config = Config::default();
        config.apply_document(&doc);
        let a = config.profile("a").unwrap();
        assert_eq!(a.font_face.as_deref(), Some("Consolas"));
        assert_eq!(a.font_size, Some(18));
        assert_eq!(a.gradient, GradientOverride::Off);
        assert_eq!(a.tab_color, Some(Color::Rgb(0x20, 0x40, 0x80)));
        assert_eq!(config.profile("b").unwrap().tab_color, None);
        let _ = std::fs::remove_file(&path);
    }

    fn test_profile(name: &str, command: &str) -> Profile {
        Profile {
            name: name.to_string(),
            command: command.to_string(),
            args: vec!["-NoLogo".to_string()],
            cwd: None,
            color_scheme: None,
            tab_color: None,
            font_face: None,
            font_size: None,
            gradient: GradientOverride::Inherit,
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: None,
            background_dim: None,
            background_fit: None,
            background_blur: None,
            unfocused_scheme: None,
            shell_integration: true,
            output: OutputMode::Conpty,
        }
    }

    #[test]
    fn normalize_adds_powershell_profile_when_missing() {
        let Some(path) = detect_powershell() else {
            return;
        };
        let mut config = Config::default();
        config.profiles = vec![test_profile("cmd", "cmd.exe")];
        config.default_profile = "cmd".to_string();
        config.normalize();

        let powershell = config.profile("powershell").expect("应补上 powershell profile");
        assert_eq!(powershell.command, path.display().to_string());
        assert_eq!(powershell.args, vec!["-NoLogo".to_string()]);
        assert!(config.profile("scterm").is_some(), "旧配置仍应补自研 shell");
        assert_eq!(config.default_profile, "powershell", "旧默认应迁到新的出厂默认");
    }

    #[test]
    fn missing_pwsh_falls_back_to_windows_powershell() {
        if find_pwsh().is_some() {
            return;
        }
        let Some(expected) = detect_powershell() else {
            return;
        };
        let mut config = Config::default();
        config.profiles = vec![test_profile("pwsh", "pwsh.exe")];
        config.default_profile = "pwsh".to_string();
        config.normalize();

        let profile = config.profile("pwsh").expect("原有 profile 名保持不变");
        assert_eq!(profile.command, expected.display().to_string());
        assert!(
            config.notes.iter().any(|note| note.contains("回退")),
            "应提示已回退：{:?}",
            config.notes
        );
        assert!(
            config.profile("powershell").is_none(),
            "已有 pwsh 时不应再补一个 powershell"
        );
    }

    #[test]
    fn existing_pwsh_command_is_kept_when_resolvable() {
        let Some(path) = detect_powershell() else {
            return;
        };
        let mut config = Config::default();
        config.profiles = vec![test_profile("pwsh", &path.display().to_string())];
        config.normalize();
        assert_eq!(
            config.profile("pwsh").unwrap().command,
            path.display().to_string(),
            "可执行的 PowerShell 命令不应被改写"
        );
    }

    #[test]
    fn command_line_quotes_spaces() {
        let p = Profile {
            name: "x".into(),
            command: "C:\\Program Files\\PowerShell\\pwsh.exe".into(),
            args: vec!["-NoLogo".into()],
            cwd: None,
            color_scheme: None,
            tab_color: None,
            font_face: None,
            font_size: None,
            gradient: GradientOverride::Inherit,
            gradient_top: None,
            gradient_bottom: None,
            background_image: None,
            background_image_opacity: None,
            background_dim: None,
            background_fit: None,
            background_blur: None,
            unfocused_scheme: None,
            shell_integration: true,
            output: OutputMode::Conpty,
        };
        assert_eq!(
            p.command_line(),
            "\"C:\\Program Files\\PowerShell\\pwsh.exe\" -NoLogo"
        );
    }
}
