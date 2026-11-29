//! scterm：Windows Server Core 终端多路复用工具。

mod action;
mod config;
#[cfg(test)]
mod e2e;
mod emulation;
mod gui;
mod image;
mod input;
mod integration;
mod ipc;
mod platform;
mod plugin;
mod proto;
mod render;
mod session;
mod shell;
mod term;
mod ui;
mod window_state;

use std::process::ExitCode;

use action::{Direction, SplitAxis};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    println!("scterm {VERSION} —— Windows Server Core 终端多路复用工具\n");
    println!("用法：");
    println!("  scterm                       启动客户端（必要时自动拉起后台服务）");
    println!("  scterm server                前台运行后台服务");
    println!("  scterm server --detached     由客户端自动调用，后台常驻");
    println!("  scterm reload                校验并打印当前配置");
    println!("  scterm actions               列出全部动作与绑定快捷键");
    println!("  scterm img <文件>            在终端里查看图片（半块字符；--256 / --ascii）");
    println!("  scterm new-tab [-p 名称] [-d 目录]  在已运行的窗口里新建标签页（无窗口时新开窗口）");
    println!("  scterm split-pane [-H|-V] [-d 目录]  在已运行的窗口里分屏（默认左右）");
    println!("  scterm focus-tab -t <序号>   切换到第 N 个标签页（从 1 开始）");
    println!("  scterm move-pane -D <方向>   把聚焦窗格移到相邻位置（left/right/up/down）");
    println!("  scterm swap-pane -D <方向>   与相邻窗格交换位置");
    println!("  scterm --layout <名称/表达式>  按布局模板打开多窗格标签页");
    println!("  scterm --quake               Quake 模式启动（窗口隐藏，热键呼出）");
    println!("  scterm --gui                 强制自绘窗口（GUI 后端）");
    println!("  scterm --console             强制使用控制台（conhost）后端");
    println!("  scterm --pos <x,y> --size <宽,高>  启动时指定窗口位置与尺寸（GUI）");
    println!("  scterm --attach <会话 ID>    接管后台正在跑的会话（窗口被杀后进程仍在）");
    println!("  scterm --run <命令行>        在新标签页里直接执行命令（脚本右键「在 scterm 中运行」）");
    println!("  scterm \"scterm://new?profile=cmd&cwd=D%3A%5Cwork\"  通过协议链接新建标签页");
    println!("  scterm --version             显示版本");
    println!("  scterm --help                显示本帮助\n");
    println!("可选参数：");
    println!("  --verbose                    输出 debug 级日志");
    println!("  --layout <值>                先用 [layouts] 按名称查找，再按表达式解析");
    println!("  --quake                      注册 [quake] 热键并隐藏启动窗口");
    println!("  --gui / --console            强制选择 GUI 或控制台后端（不能同时出现）");
    println!("  --pos <x,y>                  窗口左上角坐标（GUI）");
    println!("  --size <宽,高>               窗口字符尺寸（列,行，GUI，最小 20x5）");
    println!("  --attach <ID>                接入已有会话；配合 --layout / --attach-panes 重建标签");
    println!("  --attach-panes 1,2           接入时布局叶子对应的窗格 ID（按顺序）");
    println!("  --run <命令行>               首个窗格直接执行该命令行（不做 shell 集成注入）");
    println!("  -w, --window <目标>          窗口命令的目标：0 当前窗口、new 强制新窗口、其它按标题匹配（启动时 new = 不复用已有窗口）");
    println!("  -d, --starting-directory <目录>  新窗格的启动目录（启动 / new-tab / split-pane）");
    println!("  -p, --profile <名称>         启动 / new-tab / split-pane 使用的 profile");
    println!("  -H / --horizontal            左右分屏（split-pane，默认）");
    println!("  -V / --vertical              上下分屏（split-pane）");
    println!("  -D, --direction <方向>       move-pane / swap-pane 的方向（left/right/up/down）");
    println!("  -t, --target <序号>          focus-tab 的目标标签页（从 1 开始）");
    println!("\n配置文件：{}", config::Config::path().display());
    println!("日志目录：{}", platform::logging::log_dir().display());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Server,
    Shell,
    Reload,
    Actions,
    Img,
    NewTab,
    SplitPane,
    FocusTab,
    MovePane,
    SwapPane,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Cli {
    verbose: bool,
    detached: bool,
    command: Option<Command>,
    layout: Option<String>,
    quake: bool,
    /// `Some(true)` = `--gui`，`Some(false)` = `--console`，`None` = 按配置自动选择。
    gui: Option<bool>,
    /// `--attach <会话 ID>`：接入后台正在跑的会话（窗口断开后重连）。
    attach: Option<u64>,
    /// `--attach-panes 1,2`：接入时布局里对应的窗格 ID（按叶子顺序）。
    attach_panes: Vec<u32>,
    /// `img` 子命令的图片路径与参数。
    img_path: Option<String>,
    img_width: Option<usize>,
    img_height: Option<usize>,
    img_256: bool,
    img_ascii: bool,
    /// `-p/--profile`：启动、new-tab、split-pane 使用的 profile。
    profile: Option<String>,
    /// `split-pane` 的方向。
    split: Option<SplitAxis>,
    /// `focus-tab` 的目标标签页（从 1 开始）。
    target: Option<usize>,
    /// `-w/--window`：窗口命令的目标（0 / new / 标题）。
    window: Option<String>,
    /// `-d/--starting-directory`：新窗格的启动目录。
    cwd: Option<String>,
    /// `--run`：首窗格直接执行的完整命令行（脚本右键 / 集成用）。
    run: Option<String>,
    /// `-D/--direction`：move-pane / swap-pane 的方向。
    direction: Option<Direction>,
    /// `--pos x,y`：GUI 窗口初始位置。
    pos: Option<(i32, i32)>,
    /// `--size w,h`：GUI 窗口初始尺寸。
    size: Option<(i32, i32)>,
}

fn parse_cli(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let command = match arg {
            "server" => Some(Command::Server),
            "shell" => Some(Command::Shell),
            "reload" => Some(Command::Reload),
            "actions" => Some(Command::Actions),
            "img" => Some(Command::Img),
            "new-tab" => Some(Command::NewTab),
            "split-pane" => Some(Command::SplitPane),
            "focus-tab" => Some(Command::FocusTab),
            "move-pane" => Some(Command::MovePane),
            "swap-pane" => Some(Command::SwapPane),
            _ => None,
        };
        if let Some(command) = command {
            if cli.command.is_some() {
                return Err("一次只能指定一个命令".to_string());
            }
            cli.command = Some(command);
            index += 1;
            continue;
        }
        match arg {
            "--verbose" => cli.verbose = true,
            "--detached" => cli.detached = true,
            "--quake" => cli.quake = true,
            "--gui" => {
                if cli.gui == Some(false) {
                    return Err("--gui 与 --console 不能同时使用".to_string());
                }
                cli.gui = Some(true);
            }
            "--console" => {
                if cli.gui == Some(true) {
                    return Err("--gui 与 --console 不能同时使用".to_string());
                }
                cli.gui = Some(false);
            }
            "--256" => cli.img_256 = true,
            "--ascii" => cli.img_ascii = true,
            "--width" | "--height" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(format!("{arg} 需要一个数字"));
                };
                let parsed = parse_dimension(value)?;
                if arg == "--width" {
                    cli.img_width = Some(parsed);
                } else {
                    cli.img_height = Some(parsed);
                }
            }
            other if other.starts_with("--width=") || other.starts_with("--height=") => {
                let (key, value) = other.split_once('=').unwrap_or((other, ""));
                let parsed = parse_dimension(value)?;
                if key == "--width" {
                    cli.img_width = Some(parsed);
                } else {
                    cli.img_height = Some(parsed);
                }
            }
            "--layout" => {
                if cli.layout.is_some() {
                    return Err("--layout 只能指定一次".to_string());
                }
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err("--layout 需要布局名或布局表达式".to_string());
                };
                if value.trim().is_empty() || value.starts_with('-') {
                    return Err("--layout 需要布局名或布局表达式".to_string());
                }
                cli.layout = Some(value.trim().to_string());
            }
            other if other.starts_with("--layout=") => {
                if cli.layout.is_some() {
                    return Err("--layout 只能指定一次".to_string());
                }
                let value = other.trim_start_matches("--layout=").trim();
                if value.is_empty() {
                    return Err("--layout 需要布局名或布局表达式".to_string());
                }
                cli.layout = Some(value.to_string());
            }
            "--profile" | "-p" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(format!("{arg} 需要 profile 名称"));
                };
                if value.trim().is_empty() || value.starts_with('-') {
                    return Err(format!("{arg} 需要 profile 名称"));
                }
                cli.profile = Some(value.trim().to_string());
            }
            other if other.starts_with("--profile=") || other.starts_with("-p=") => {
                let value = other
                    .trim_start_matches("--profile=")
                    .trim_start_matches("-p=")
                    .trim();
                if value.is_empty() {
                    return Err("--profile 需要 profile 名称".to_string());
                }
                cli.profile = Some(value.to_string());
            }
            "-H" | "--horizontal" => cli.split = Some(SplitAxis::Horizontal),
            "-V" | "--vertical" => cli.split = Some(SplitAxis::Vertical),
            "-t" | "--target" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(format!("{arg} 需要标签序号"));
                };
                cli.target = Some(parse_tab_index(value)?);
            }
            other if other.starts_with("--target=") => {
                let value = other.trim_start_matches("--target=");
                cli.target = Some(parse_tab_index(value)?);
            }
            "-w" | "--window" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(format!("{arg} 需要窗口目标（0 / new / 窗口标题）"));
                };
                if value.trim().is_empty() {
                    return Err(format!("{arg} 需要窗口目标（0 / new / 窗口标题）"));
                }
                cli.window = Some(value.trim().to_string());
            }
            other if other.starts_with("--window=") => {
                let value = other.trim_start_matches("--window=").trim();
                if value.is_empty() {
                    return Err("--window 需要窗口目标（0 / new / 窗口标题）".to_string());
                }
                cli.window = Some(value.to_string());
            }
            "-d" | "--starting-directory" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(format!("{arg} 需要目录路径"));
                };
                if value.trim().is_empty() || value.starts_with('-') {
                    return Err(format!("{arg} 需要目录路径"));
                }
                cli.cwd = Some(value.trim().to_string());
            }
            other if other.starts_with("--starting-directory=") => {
                let value = other.trim_start_matches("--starting-directory=").trim();
                if value.is_empty() {
                    return Err("--starting-directory 需要目录路径".to_string());
                }
                cli.cwd = Some(value.to_string());
            }
            "--run" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err("--run 需要要执行的命令行".to_string());
                };
                if value.trim().is_empty() {
                    return Err("--run 需要要执行的命令行".to_string());
                }
                cli.run = Some(value.to_string());
            }
            other if other.starts_with("--run=") => {
                let value = other.trim_start_matches("--run=");
                if value.trim().is_empty() {
                    return Err("--run 需要要执行的命令行".to_string());
                }
                cli.run = Some(value.to_string());
            }
            "-D" | "--direction" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(format!("{arg} 需要方向（left/right/up/down）"));
                };
                cli.direction = Some(parse_direction_arg(value)?);
            }
            other if other.starts_with("--direction=") => {
                let value = other.trim_start_matches("--direction=");
                cli.direction = Some(parse_direction_arg(value)?);
            }
            "--pos" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err("--pos 需要 x,y 坐标".to_string());
                };
                cli.pos = Some(parse_point(value)?);
            }
            other if other.starts_with("--pos=") => {
                cli.pos = Some(parse_point(other.trim_start_matches("--pos="))?);
            }
            "--size" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err("--size 需要 列,行".to_string());
                };
                cli.size = Some(parse_window_size(value)?);
            }
            other if other.starts_with("--size=") => {
                cli.size = Some(parse_window_size(other.trim_start_matches("--size="))?);
            }
            "--attach" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err("--attach 需要会话 ID".to_string());
                };
                cli.attach = Some(
                    value
                        .trim()
                        .parse()
                        .map_err(|_| format!("会话 ID「{value}」不是有效数字"))?,
                );
            }
            other if other.starts_with("--attach=") => {
                let value = other.trim_start_matches("--attach=").trim();
                cli.attach = Some(
                    value
                        .parse()
                        .map_err(|_| format!("会话 ID「{value}」不是有效数字"))?,
                );
            }
            "--attach-panes" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err("--attach-panes 需要窗格 ID 列表，例如 1,2".to_string());
                };
                cli.attach_panes = parse_pane_ids(value)?;
            }
            other if other.starts_with("--attach-panes=") => {
                let value = other.trim_start_matches("--attach-panes=");
                cli.attach_panes = parse_pane_ids(value)?;
            }
            other if other.starts_with('-') => {
                return Err(format!("未知选项 {other}"));
            }
            other => {
                // `img` 之后的第一个位置参数是图片路径。
                if cli.command == Some(Command::Img) && cli.img_path.is_none() {
                    cli.img_path = Some(other.to_string());
                } else {
                    return Err(format!("未知命令 {other}"));
                }
            }
        }
        index += 1;
    }

    let img_flags = cli.img_width.is_some()
        || cli.img_height.is_some()
        || cli.img_256
        || cli.img_ascii;
    if cli.command == Some(Command::Img) {
        if cli.img_path.is_none() {
            return Err("img 需要图片路径，例如 scterm img logo.png".to_string());
        }
    } else if img_flags || cli.img_path.is_some() {
        return Err("--width / --height / --256 / --ascii 只能与 img 命令一起使用".to_string());
    }
    if cli.command.is_some()
        && (cli.layout.is_some()
            || cli.quake
            || cli.gui.is_some()
            || cli.attach.is_some()
            || !cli.attach_panes.is_empty())
    {
        return Err(
            "--layout / --quake / --gui / --console / --attach 只能用于启动客户端".to_string(),
        );
    }
    if !cli.attach_panes.is_empty() && cli.attach.is_none() {
        return Err("--attach-panes 需要与 --attach 一起使用".to_string());
    }
    let profile_allowed = matches!(
        cli.command,
        None | Some(Command::NewTab) | Some(Command::SplitPane)
    );
    if cli.profile.is_some() && !profile_allowed {
        return Err("-p/--profile 只能用于启动 / new-tab / split-pane".to_string());
    }
    if cli.split.is_some() && cli.command != Some(Command::SplitPane) {
        return Err("-H / -V 只能与 split-pane 一起使用".to_string());
    }
    if cli.command == Some(Command::FocusTab) {
        if cli.target.is_none() {
            return Err("focus-tab 需要 -t <序号>（从 1 开始）".to_string());
        }
    } else if cli.target.is_some() {
        return Err("-t / --target 只能与 focus-tab 一起使用".to_string());
    }
    if cli.command == Some(Command::SplitPane) && cli.split.is_none() {
        // 与 Windows Terminal 一致：不指定方向时左右分屏。
        cli.split = Some(SplitAxis::Horizontal);
    }
    let window_command = matches!(
        cli.command,
        Some(Command::NewTab)
            | Some(Command::SplitPane)
            | Some(Command::FocusTab)
            | Some(Command::MovePane)
            | Some(Command::SwapPane)
    );
    let window_allowed = cli.command.is_none() || window_command;
    if cli.window.is_some() && !window_allowed {
        return Err(
            "-w/--window 只能用于启动 / new-tab / split-pane / focus-tab / move-pane / swap-pane"
                .to_string(),
        );
    }
    let cwd_allowed = cli.command.is_none()
        || matches!(cli.command, Some(Command::NewTab) | Some(Command::SplitPane));
    if cli.cwd.is_some() && !cwd_allowed {
        return Err("-d/--starting-directory 只能用于启动 / new-tab / split-pane".to_string());
    }
    if cli.run.is_some() && cli.command.is_some() {
        return Err("--run 只能用于启动客户端".to_string());
    }
    if cli.run.is_some() && cli.attach.is_some() {
        return Err("--run 不能与 --attach 一起使用".to_string());
    }
    if (cli.pos.is_some() || cli.size.is_some()) && cli.command.is_some() {
        return Err("--pos / --size 只能用于启动客户端".to_string());
    }
    let directional = matches!(
        cli.command,
        Some(Command::MovePane) | Some(Command::SwapPane)
    );
    if directional && cli.direction.is_none() {
        return Err("move-pane / swap-pane 需要 -D/--direction left|right|up|down".to_string());
    }
    if cli.direction.is_some() && !directional {
        return Err("-D/--direction 只能与 move-pane / swap-pane 一起使用".to_string());
    }
    if cli.detached && cli.command != Some(Command::Server) {
        return Err("--detached 只能与 server 命令一起使用".to_string());
    }
    Ok(cli)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // 资源管理器 / 浏览器通过注册的 scterm:// 协议唤起时，首个参数就是链接。
    if let Some(url) = args.first() {
        if url
            .get(..9)
            .map_or(false, |prefix| prefix.eq_ignore_ascii_case("scterm://"))
        {
            return open_url(url);
        }
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("scterm {VERSION}");
        return ExitCode::SUCCESS;
    }

    let cli = match parse_cli(&args) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("scterm: {e}，使用 --help 查看用法");
            return ExitCode::FAILURE;
        }
    };
    platform::logging::init(cli.verbose);
    // 崩溃可诊断：GUI 模式控制台已释放，panic 信息只能写进日志文件。
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        platform::logging::error(&format!("panic: {info}"));
        default_hook(info);
    }));

    match cli.command {
        Some(Command::Reload) => return report_config(),
        Some(Command::Actions) => return report_actions(),
        Some(Command::Img) => {
            let options = image::Options {
                color256: cli.img_256,
                ascii: cli.img_ascii,
            };
            let path = cli.img_path.clone().unwrap_or_default();
            return finish(print_image(&path, cli.img_width, cli.img_height, options));
        }
        Some(Command::Shell) => {
            let result = shell::run();
            platform::logging::info("shell 进程即将退出");
            return match result {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => {
                    platform::logging::error(&e);
                    eprintln!("scterm: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some(Command::Server) => {
            let result = ipc::server::run();
            return finish(result);
        }
        Some(Command::NewTab) => {
            return dispatch_window_command(
                ipc::control::WindowCommand::NewTab {
                    profile: cli.profile.clone(),
                    cwd: cli.cwd.clone(),
                    run: cli.run.clone(),
                },
                &cli.window,
                cli.pos,
                cli.size,
            )
        }
        Some(Command::SplitPane) => {
            return dispatch_window_command(
                ipc::control::WindowCommand::SplitPane {
                    axis: cli.split.unwrap_or(SplitAxis::Horizontal),
                    profile: cli.profile.clone(),
                    cwd: cli.cwd.clone(),
                },
                &cli.window,
                cli.pos,
                cli.size,
            )
        }
        Some(Command::FocusTab) => {
            return dispatch_window_command(
                ipc::control::WindowCommand::FocusTab {
                    index: cli.target.unwrap_or(1),
                },
                &cli.window,
                cli.pos,
                cli.size,
            )
        }
        Some(Command::MovePane) | Some(Command::SwapPane) => {
            return dispatch_window_command(
                ipc::control::WindowCommand::SwapPane {
                    direction: cli.direction.unwrap_or(Direction::Left),
                },
                &cli.window,
                cli.pos,
                cli.size,
            )
        }
        None => {
            // `--run`（脚本右键 / 集成）先交给已运行的窗口新开标签页。
            // `-w new` 是内部兜底标志：子进程跳过派发，直接作为客户端窗口启动。
            if cli.run.is_some() && cli.window.as_deref() != Some("new") {
                return dispatch_window_command(
                    ipc::control::WindowCommand::NewTab {
                        profile: cli.profile.clone(),
                        cwd: cli.cwd.clone(),
                        run: cli.run.clone(),
                    },
                    &cli.window,
                    cli.pos,
                    cli.size,
                );
            }
        }
    }

    finish(ipc::client::run(ipc::client::Options {
        layout: cli.layout,
        quake: cli.quake,
        gui: cli.gui,
        attach: cli.attach,
        attach_panes: cli.attach_panes,
        profile: cli.profile,
        cwd: cli.cwd,
        run: cli.run,
        pos: cli.pos,
        size: cli.size,
    }))
}

/// 把窗口命令发给已运行的窗口；没有窗口时按命令新开一个窗口。
fn dispatch_window_command(
    command: ipc::control::WindowCommand,
    window: &Option<String>,
    pos: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
) -> ExitCode {
    let target = window.clone().unwrap_or_default();
    match ipc::control::send_to(&target, &command) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => match launch_window(&command, pos, size) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                platform::logging::warn(&e);
                eprintln!("scterm: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            platform::logging::warn(&e);
            eprintln!("scterm: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 没有已运行窗口时的兜底：用同样的参数启动一个新窗口。
fn launch_window(
    command: &ipc::control::WindowCommand,
    pos: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("定位自身可执行文件失败：{e}"))?;
    let mut args: Vec<String> = vec!["--gui".to_string()];
    match command {
        ipc::control::WindowCommand::NewTab { profile, cwd, run } => {
            if let Some(profile) = profile {
                args.push("--profile".to_string());
                args.push(profile.clone());
            }
            if let Some(cwd) = cwd {
                args.push("--starting-directory".to_string());
                args.push(cwd.clone());
            }
            if let Some(run) = run {
                args.push("--run".to_string());
                args.push(run.clone());
                // 子进程必须跳过「派发给已运行窗口」，否则会无限拉起新进程。
                args.push("-w".to_string());
                args.push("new".to_string());
            }
        }
        ipc::control::WindowCommand::SplitPane { axis, profile, cwd } => {
            let profile = profile
                .clone()
                .unwrap_or_else(|| config::Config::load().default_profile);
            let layout = match axis {
                SplitAxis::Horizontal => format!("h50({profile},{profile})"),
                SplitAxis::Vertical => format!("v50({profile},{profile})"),
            };
            args.push("--profile".to_string());
            args.push(profile);
            args.push("--layout".to_string());
            args.push(layout);
            if let Some(cwd) = cwd {
                args.push("--starting-directory".to_string());
                args.push(cwd.clone());
            }
        }
        ipc::control::WindowCommand::FocusTab { .. }
        | ipc::control::WindowCommand::SwapPane { .. } => {
            return Err("没有正在运行的 scterm 窗口".to_string());
        }
    }
    if let Some((x, y)) = pos {
        args.push("--pos".to_string());
        args.push(format!("{x},{y}"));
    }
    if let Some((w, h)) = size {
        args.push("--size".to_string());
        args.push(format!("{w},{h}"));
    }
    std::process::Command::new(&exe)
        .args(&args)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动新窗口失败：{e}"))
}

/// 处理 `scterm://new?profile=...&cwd=...`：有窗口就新开标签页，否则新开窗口。
fn open_url(url: &str) -> ExitCode {
    match parse_scterm_url(url) {
        Ok((profile, cwd)) => dispatch_window_command(
            ipc::control::WindowCommand::NewTab {
                profile,
                cwd,
                run: None,
            },
            &None,
            None,
            None,
        ),
        Err(e) => {
            eprintln!("scterm: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 解析 `scterm://new?profile=<名称>&cwd=<目录>`。
///
/// 动作省略时按 `new` 处理；未知查询参数忽略，方便以后扩展。
fn parse_scterm_url(url: &str) -> Result<(Option<String>, Option<String>), String> {
    let rest = url
        .get("scterm://".len()..)
        .ok_or_else(|| format!("无法解析链接「{url}」"))?;
    let (action, query) = match rest.split_once('?') {
        Some((action, query)) => (action, query),
        None => (rest, ""),
    };
    let action = action.trim_matches('/').trim();
    if !action.is_empty() && !action.eq_ignore_ascii_case("new") {
        return Err(format!("不支持的 scterm 链接动作「{action}」"));
    }
    let mut profile = None;
    let mut cwd = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value);
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "profile" | "p" => profile = Some(value.to_string()),
            "cwd" | "d" | "directory" => cwd = Some(value.to_string()),
            _ => {}
        }
    }
    Ok((profile, cwd))
}

/// 百分号解码（`%20`、`%E4%B8%AD`），`+` 按空格处理。
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 解析 `-D/--direction` 的方向名。
fn parse_direction_arg(text: &str) -> Result<Direction, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "left" | "l" => Ok(Direction::Left),
        "right" | "r" => Ok(Direction::Right),
        "up" | "u" => Ok(Direction::Up),
        "down" | "d" => Ok(Direction::Down),
        other => Err(format!("未知方向「{other}」（left/right/up/down）")),
    }
}

/// 解析 `--pos` 的 `x,y`（允许负坐标，多显示器）。
fn parse_point(text: &str) -> Result<(i32, i32), String> {
    let (x, y) = text
        .split_once(',')
        .ok_or_else(|| format!("--pos 需要 x,y 形式，收到「{text}」"))?;
    let x = x
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("--pos 的 x 坐标「{}」无效", x.trim()))?;
    let y = y
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("--pos 的 y 坐标「{}」无效", y.trim()))?;
    Ok((x, y))
}

/// 解析 `--size` 的 `列,行`（字符尺寸，最小 20×5）。
fn parse_window_size(text: &str) -> Result<(i32, i32), String> {
    let (w, h) = text
        .split_once(',')
        .ok_or_else(|| format!("--size 需要 列,行 形式，收到「{text}」"))?;
    let w = w
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("--size 的列数「{}」无效", w.trim()))?;
    let h = h
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("--size 的行数「{}」无效", h.trim()))?;
    if w < 20 || h < 5 {
        return Err(format!("窗口字符尺寸 {w}x{h} 太小（最小 20x5）"));
    }
    if w > 500 || h > 300 {
        return Err(format!("窗口字符尺寸 {w}x{h} 太大（最大 500x300）"));
    }
    Ok((w, h))
}

/// 解析 `--target` 的标签序号（从 1 开始）。
fn parse_tab_index(text: &str) -> Result<usize, String> {
    let value: usize = text
        .trim()
        .parse()
        .map_err(|_| format!("标签序号「{text}」不是有效数字"))?;
    if value == 0 {
        return Err("标签序号从 1 开始".to_string());
    }
    Ok(value)
}

/// 解析 `--attach-panes` 的逗号分隔窗格 ID。
fn parse_pane_ids(text: &str) -> Result<Vec<u32>, String> {
    let mut ids = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let id: u32 = part
            .parse()
            .map_err(|_| format!("窗格 ID「{part}」不是有效数字"))?;
        if id == 0 {
            return Err("窗格 ID 不能为 0".to_string());
        }
        ids.push(id);
    }
    if ids.is_empty() {
        return Err("--attach-panes 需要至少一个窗格 ID".to_string());
    }
    Ok(ids)
}

/// 解析 `--width` / `--height` 的取值。
fn parse_dimension(text: &str) -> Result<usize, String> {
    let value: usize = text
        .trim()
        .parse()
        .map_err(|_| format!("{text} 不是有效的数字"))?;
    if value == 0 || value > 2000 {
        return Err(format!("尺寸 {text} 超出范围（1–2000）"));
    }
    Ok(value)
}

/// `scterm img`：解码后按半块字符输出到标准输出。
fn print_image(
    path: &str,
    width: Option<usize>,
    height: Option<usize>,
    options: image::Options,
) -> Result<(), String> {
    use std::io::Write;

    let img = image::load(std::path::Path::new(path))?;
    let (term_cols, term_rows) = terminal_size();
    let cols = width.unwrap_or(term_cols).clamp(1, 2000);
    let rows = match height {
        Some(rows) => rows.clamp(1, 2000),
        // 默认按终端宽度等比缩放，并留一行给命令提示符。
        None => image::rows_for_columns(&img, cols).min(term_rows.saturating_sub(1).max(1)),
    };
    let text = image::to_ansi(&img, cols, rows, &options);
    let mut stdout = std::io::stdout();
    stdout
        .write_all(text.as_bytes())
        .and_then(|_| stdout.flush())
        .map_err(|e| format!("写入标准输出失败：{e}"))
}

fn terminal_size() -> (usize, usize) {
    let handle = unsafe { platform::win32::GetStdHandle(platform::win32::STD_OUTPUT_HANDLE) };
    let (cols, rows) = platform::console::console_size(handle);
    (cols.max(1) as usize, rows.max(1) as usize)
}

fn finish(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            platform::logging::error(&e);
            eprintln!("scterm: {e}");
            ExitCode::FAILURE
        }
    }
}

fn report_config() -> ExitCode {
    let path = config::Config::path();
    let config = config::Config::load();
    println!("配置文件：{}", path.display());
    println!("默认 profile：{}", config.default_profile);
    println!("回看行数：{}", config.scrollback);
    println!(
        "渲染：鼠标={}，真彩色={:?}",
        config.render.mouse, config.render.truecolor
    );
    match &config.render.background_image {
        Some(name) => println!(
            "背景图片：{}（适配 {}，不透明度 {}%，压暗 {}%）",
            name,
            config.render.background_fit.name(),
            config.render.background_image_opacity,
            config.render.background_dim
        ),
        None => println!("背景图片：未设置"),
    }
    println!(
        "GUI：enabled={}，字体={}，字号={}",
        match config.gui.enabled {
            config::GuiMode::Auto => "auto",
            config::GuiMode::On => "on",
            config::GuiMode::Off => "off",
        },
        config.gui.font_face.as_deref().unwrap_or("（沿用 render/Consolas）"),
        config
            .gui
            .font_size
            .map(|size| size.to_string())
            .unwrap_or_else(|| "（沿用 render/12）".to_string())
    );
    println!(
        "会话恢复：{}",
        if config.behavior.restore_session {
            "开启"
        } else {
            "关闭"
        }
    );
    println!(
        "Quake：{}，热键 {}，呼出置顶={}",
        if config.quake.enabled { "开启" } else { "关闭" },
        config.quake.hotkey,
        config.quake.topmost
    );
    println!("布局：{} 个", config.layouts.len());
    let mut problems = config.warnings.len();
    for (name, spec) in &config.layouts {
        match ui::layout::LayoutNode::parse(spec) {
            Ok(node) => {
                println!("  - {name} → {spec}（{} 个窗格）", node.profiles().len());
                for profile in node.profiles() {
                    if config.profile(profile).is_none() {
                        println!("    ! 布局引用了不存在的 profile「{profile}」");
                        problems += 1;
                    }
                }
            }
            Err(e) => {
                println!("  ! {name} → {e}");
                problems += 1;
            }
        }
    }
    println!("profiles：{} 个", config.profiles.len());
    for profile in &config.profiles {
        println!("  - {} → {}", profile.name, profile.command_line());
    }
    println!("配色方案：{} 个", config.color_schemes.len());
    for scheme in &config.color_schemes {
        println!("  - {}", scheme.name);
    }
    for note in &config.notes {
        println!("提示：{note}");
    }

    if problems == 0 {
        println!("校验结果：通过（客户端会自动检测文件变化并重载）");
        ExitCode::SUCCESS
    } else {
        println!("校验结果：{problems} 个问题");
        for warning in &config.warnings {
            println!("  ! {warning}");
        }
        ExitCode::FAILURE
    }
}

fn report_actions() -> ExitCode {
    let config = config::Config::load();
    let (registry, warnings) = action::Registry::from_config(&config.action_bindings);
    println!("{:<30} {:<20} {}", "command", "快捷键", "说明");
    for action in action::Action::all() {
        let keys = registry.keys_for(action).unwrap_or_default();
        println!("{:<30} {:<20} {}", action.id(), keys, action.name());
    }
    for warning in warnings {
        println!("! {warning}");
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parses_client_options_and_legacy_commands() {
        let cli = parse_cli(&args(&["--layout", "dev", "--quake"])).unwrap();
        assert_eq!(cli.command, None);
        assert_eq!(cli.layout.as_deref(), Some("dev"));
        assert!(cli.quake);

        let cli = parse_cli(&args(&["--layout=h30(pwsh,cmd)"])).unwrap();
        assert_eq!(cli.layout.as_deref(), Some("h30(pwsh,cmd)"));

        let cli = parse_cli(&args(&["server", "--detached", "--verbose"])).unwrap();
        assert_eq!(cli.command, Some(Command::Server));
        assert!(cli.detached);
        assert!(cli.verbose);

        assert_eq!(
            parse_cli(&args(&["reload"])).unwrap().command,
            Some(Command::Reload)
        );
        assert_eq!(
            parse_cli(&args(&["actions"])).unwrap().command,
            Some(Command::Actions)
        );
    }

    #[test]
    fn parses_img_command() {
        let cli = parse_cli(&args(&["img", "logo.png", "--width", "60", "--256"])).unwrap();
        assert_eq!(cli.command, Some(Command::Img));
        assert_eq!(cli.img_path.as_deref(), Some("logo.png"));
        assert_eq!(cli.img_width, Some(60));
        assert!(cli.img_256);

        let cli = parse_cli(&args(&["img", "a.bmp", "--height=20", "--ascii"])).unwrap();
        assert_eq!(cli.img_height, Some(20));
        assert!(cli.img_ascii);

        assert!(parse_cli(&args(&["img"])).is_err(), "缺少图片路径");
        assert!(
            parse_cli(&args(&["--256"])).is_err(),
            "img 参数不能单独使用"
        );
        assert!(parse_cli(&args(&["img", "a.png", "--width", "0"])).is_err());
        assert!(parse_cli(&args(&["img", "a.png", "--width"])).is_err());
    }

    #[test]
    fn parses_window_commands() {
        let cli = parse_cli(&args(&["new-tab", "-p", "cmd"])).unwrap();
        assert_eq!(cli.command, Some(Command::NewTab));
        assert_eq!(cli.profile.as_deref(), Some("cmd"));

        let cli = parse_cli(&args(&["split-pane"])).unwrap();
        assert_eq!(cli.split, Some(SplitAxis::Horizontal), "默认左右分屏");
        let cli = parse_cli(&args(&["split-pane", "-V", "--profile=cmd"])).unwrap();
        assert_eq!(cli.split, Some(SplitAxis::Vertical));
        assert_eq!(cli.profile.as_deref(), Some("cmd"));

        let cli = parse_cli(&args(&["focus-tab", "-t", "3"])).unwrap();
        assert_eq!(cli.command, Some(Command::FocusTab));
        assert_eq!(cli.target, Some(3));

        assert!(parse_cli(&args(&["focus-tab"])).is_err(), "缺少 -t");
        assert!(parse_cli(&args(&["focus-tab", "-t", "0"])).is_err());
        assert!(parse_cli(&args(&["new-tab", "-H"])).is_err());
        assert!(parse_cli(&args(&["reload", "-p", "cmd"])).is_err());
        assert!(parse_cli(&args(&["focus-tab", "-t", "1", "--profile", "cmd"])).is_err());
    }

    #[test]
    fn parses_extended_window_commands_and_placement() {
        let cli = parse_cli(&args(&[
            "new-tab",
            "-w",
            "dev",
            "-d",
            "C:\\work",
            "-p",
            "cmd",
        ]))
        .unwrap();
        assert_eq!(cli.window.as_deref(), Some("dev"));
        assert_eq!(cli.cwd.as_deref(), Some("C:\\work"));

        let cli = parse_cli(&args(&["swap-pane", "-D", "right", "-w", "new"])).unwrap();
        assert_eq!(cli.command, Some(Command::SwapPane));
        assert_eq!(cli.direction, Some(Direction::Right));
        assert_eq!(cli.window.as_deref(), Some("new"));

        let cli = parse_cli(&args(&["move-pane", "--direction=up"])).unwrap();
        assert_eq!(cli.command, Some(Command::MovePane));
        assert_eq!(cli.direction, Some(Direction::Up));

        let cli = parse_cli(&args(&["--pos", "100,-20", "--size=120,40"])).unwrap();
        assert_eq!(cli.pos, Some((100, -20)));
        assert_eq!(cli.size, Some((120, 40)));

        let cli = parse_cli(&args(&["--starting-directory=D:\\repo"])).unwrap();
        assert_eq!(cli.cwd.as_deref(), Some("D:\\repo"));

        assert!(parse_cli(&args(&["move-pane"])).is_err(), "缺少方向");
        assert!(parse_cli(&args(&["swap-pane", "-D", "sideways"])).is_err());
        assert!(parse_cli(&args(&["new-tab", "-D", "left"])).is_err());
        assert!(parse_cli(&args(&["focus-tab", "-t", "1", "-d", "C:\\"])).is_err());
        assert!(parse_cli(&args(&["--size", "10,10"])).is_err(), "尺寸过小");
        assert!(parse_cli(&args(&["--pos", "abc"])).is_err());
        assert!(parse_cli(&args(&["reload", "--pos", "1,2"])).is_err());
        assert!(parse_cli(&args(&["new-tab", "-w"])).is_err());
    }

    #[test]
    fn parses_gui_backend_flags() {
        let cli = parse_cli(&args(&["--gui"])).unwrap();
        assert_eq!(cli.gui, Some(true));
        let cli = parse_cli(&args(&["--console", "--quake"])).unwrap();
        assert_eq!(cli.gui, Some(false));
        assert!(cli.quake);
        assert!(parse_cli(&args(&["--gui", "--console"])).is_err());
        assert!(parse_cli(&args(&["server", "--gui"])).is_err());
    }

    #[test]
    fn rejects_invalid_cli_combinations() {
        assert!(parse_cli(&args(&["--layout"])).is_err(), "缺少布局值");
        assert!(
            parse_cli(&args(&["--layout", "--quake"])).is_err(),
            "布局值不能是另一个选项"
        );
        assert!(
            parse_cli(&args(&["server", "--layout", "dev"])).is_err(),
            "布局只能启动客户端"
        );
        assert!(
            parse_cli(&args(&["reload", "--quake"])).is_err(),
            "Quake 只能启动客户端"
        );
        assert!(
            parse_cli(&args(&["--detached"])).is_err(),
            "--detached 只能配合 server"
        );
        assert!(parse_cli(&args(&["server", "reload"])).is_err());
        assert!(parse_cli(&args(&["unknown"])).is_err());
        assert!(parse_cli(&args(&["--nope"])).is_err());
    }

    #[test]
    fn parses_run_option_for_script_launch() {
        let cli = parse_cli(&args(&[
            "--run",
            "powershell -NoExit -ExecutionPolicy Bypass -File \"D:\\a b\\x.ps1\"",
            "-d",
            "D:\\a b",
        ]))
        .unwrap();
        assert_eq!(cli.run.as_deref(), Some("powershell -NoExit -ExecutionPolicy Bypass -File \"D:\\a b\\x.ps1\""));
        assert_eq!(cli.cwd.as_deref(), Some("D:\\a b"));

        let cli = parse_cli(&args(&["--run=cmd /k \"x.cmd\""])).unwrap();
        assert_eq!(cli.run.as_deref(), Some("cmd /k \"x.cmd\""));

        // 内部兜底标志：子进程用 `-w new` 跳过派发。
        let cli = parse_cli(&args(&["--run", "cmd", "-w", "new"])).unwrap();
        assert_eq!(cli.window.as_deref(), Some("new"));

        assert!(parse_cli(&args(&["--run"])).is_err(), "缺少命令行");
        assert!(parse_cli(&args(&["new-tab", "--run", "x"])).is_err());
        assert!(parse_cli(&args(&["--run", "x", "--attach", "3"])).is_err());
    }

    #[test]
    fn parses_scterm_protocol_urls() {
        assert_eq!(
            parse_scterm_url("scterm://new?profile=cmd&cwd=D%3A%5Cwork").unwrap(),
            (Some("cmd".to_string()), Some("D:\\work".to_string()))
        );
        assert_eq!(parse_scterm_url("scterm://").unwrap(), (None, None));
        assert_eq!(
            parse_scterm_url("scterm://new?cwd=C%3A%5C%E4%B8%AD%E6%96%87")
                .unwrap()
                .1
                .as_deref(),
            Some("C:\\中文")
        );
        assert!(parse_scterm_url("scterm://close").is_err());
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("%E4%B8%AD"), "中");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a+b"), "a b");
    }
}
