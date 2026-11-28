<div align="center">
  <h1>scterm</h1>
  <p><strong>Windows Server Core 上的终端多路复用器：单 exe、零第三方依赖。</strong></p>
  <p>
    <a href="https://github.com/Server-Core-Mananger/scterm/stargazers"><img src="https://img.shields.io/github/stars/Server-Core-Mananger/scterm?style=flat-square&color=e3b341" alt="stars"></a>
    <img src="https://img.shields.io/badge/language-Rust-dea584?style=flat-square" alt="rust">
    <img src="https://img.shields.io/badge/dependencies-0-2ea043?style=flat-square" alt="zero deps">
    <img src="https://img.shields.io/badge/platform-Windows%20Server%202019%2B-0078d4?style=flat-square" alt="platform">
  </p>
</div>

## 是什么

Server Core 没有 Windows Terminal，也没有桌面。`scterm` 是一个自带渲染的终端多路复用器：它直接调用 Win32 / ConPTY，把标签、分屏、会话保活和图片协议做进一个 exe 里，拷过去就能跑。

整个项目 `[dependencies]` 为空，所有系统调用都是手写 FFI，因此不依赖 VC++ 运行库、不需要安装器。

## 特性

- **单文件分发**：`cargo build --release` 产出 `scterm.exe`，复制即用
- **ConPTY 会话**：多标签、分屏、断线后会话保活
- **自绘界面**：GDI / Direct2D + DirectWrite，深色主题，支持高 DPI
- **图片协议**：Sixel 与 Kitty 图形协议解码
- **崩溃隔离**：release 使用 unwind，单个窗格或会话线程出错不影响后台服务
- **桌面集成**：全局唤出（quake 模式）、任务栏状态、剪贴板、搜索
- **可访问性**：UIA 暴露屏幕内容，便于自动化与读屏

## 运行

下载 Release 中的 `scterm.exe` 直接运行；或自行构建：

```powershell
cargo build --release
.\target\release\scterm.exe
```

系统要求：支持 **ConPTY** 的 Windows（Server 2019 / Windows 10 1809 及以上）。2019 以下没有 ConPTY，无法使用。

## 目录结构

```text
src/
  main.rs              入口、模式选择
  term/conpty.rs       ConPTY 会话
  emulation/           VT 解析与屏幕缓冲
  render/              帧缓冲与后端
  gui/                 D2D / GDI / DirectWrite / 输入 / 窗口
  ipc/                 单实例、会话、屏幕同步
  ui/                  布局、搜索、设置、配色
  platform/            剪贴板、任务栏、quake、无障碍、日志
  image/               Sixel / Kitty 图片
```

## 相关项目

- [Server-core-manager](https://github.com/Server-Core-Mananger/Server-core-manager)：Server Core 图形化管理工具（FOD、程序管理、36 页界面）
- [Textm](https://github.com/Server-Core-Mananger/Textm)：文本 / Word / Excel 编辑器
- [TuiMonitor](https://github.com/Server-Core-Mananger/TuiMonitor)：`scm-top` 资源监控
- [craftdock](https://github.com/Server-Core-Mananger/craftdock)：Minecraft 服务器管理器

官网与文档：<https://server-core-mananger.github.io/>
