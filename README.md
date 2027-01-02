# Tela Studio

<p align="center">
  <img src="studio/static/assets/logo.png" width="112" alt="Tela Studio logo" />
</p>

[![Release](https://img.shields.io/badge/Release-v0.6.4-2563EB)](https://github.com/MagicCheshireMeow/TelaStudio/releases)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-10B981)](#下载与运行)
[![Engine](https://img.shields.io/badge/Engine-sfumato--ai%2Ftela-111827)](https://github.com/sfumato-ai/tela)

**Tela Studio** 是一个面向 [sfumato-ai/tela](https://github.com/sfumato-ai/tela) 的 Windows 桌面工作台，使用 **Tauri 2 + Rust** 构建为单文件绿色程序，前端为纯静态 HTML / CSS / JavaScript。它把 MiniMax-H3 视频生成、视频换人、图片生成、高清超分、模型与引擎管理、任务队列、素材与提示词管理整合到一套可离线使用的桌面界面中。

项目源代码托管在 <https://github.com/MagicCheshireMeow/TelaStudio>，并同步镜像到 <https://cnb.cool/MagicCheshireMeow/TelaStudio>；发布版与多语言资源托管在 [GitHub Releases](https://github.com/MagicCheshireMeow/TelaStudio/releases) 与 [CNB Releases](https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases)。

> Tela Studio 是独立项目，与 Sfumato AI 无隶属关系。`tela` 引擎、CUDA 运行库、FFmpeg 与模型权重不随本项目分发，需由用户自行安装或通过应用内下载功能按需获取，并遵守各自许可证。

## 功能特性

- **双界面模式**：极简模式与工作台模式，支持「极简 / 工作台」双皮肤即时切换，状态、表单与运行中任务保持不丢失。
- **多任务工作流**：视频生成、视频换人 / 编辑、超清生图、高清超分，覆盖新手与专业两套参数面板。
- **引擎与运行环境管理**：检测本机 `tela` 引擎版本与硬件匹配度，支持从 `sfumato-ai/tela` Releases 自动下载 / 更新引擎、补齐 FFmpeg、配置 `PATH`。
- **模型库**：硬件自检、多源模型下载、显存预算与量化方案选择、参考模型 / LoRA / 配方支持；启动时在线拉取可用模型清单（GitHub 优先、CNB 托底，离线或失败时回退内置目录）。
- **任务队列与历史**：队列排队 / 取消 / 重试、实时日志流、HUD 进度、Windows 任务栏原生进度条、历史记录与画廊分页。
- **资产中心与提示词库**：作品、参考素材、提示词、模型与配方集中管理，支持批量删除、一键清空、搜索与筛选。
- **AI 辅助（可选）**：兼容 OpenAI 接口的提示词扩写、看片写词、视觉识别；未配置 API 时可纯离线使用。
- **MCP 服务**：内置本地 MCP HTTP 服务，便于外部工具调用 Tela Studio 能力。
- **多语言**：简体中文内置；英文与繁体中文以外部 brotli 语言包提供，可在运行时切换。

## 下载与运行

前往 [GitHub Releases](https://github.com/MagicCheshireMeow/TelaStudio/releases) 或 [CNB Releases（备用下载源）](https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases) 下载最新版本。每个 Release 中主程序资产的文件名恒定为 **`TelaStudio.exe`**，不随版本号变化；完整版本号与 build 戳在应用内相关页面及 exe 文件属性中查看：

| 资产 | 说明 |
| --- | --- |
| `TelaStudio.exe` | Windows x64 单文件主程序（绿色免安装） |
| `en.json.br` | 英文外部语言包 |
| `zh-TW.json.br` | 繁体中文外部语言包 |
| `SHA256SUMS.txt` | 发布资产 SHA-256 校验清单 |

使用步骤：

1. 将 `TelaStudio.exe` 放到一个可写的独立目录（不要放在只读目录或受保护的系统目录）。
2. 如需英文或繁体中文界面，在同级创建 `locales/` 目录，把 `en.json.br`、`zh-TW.json.br` 放进去。简体中文已内嵌在程序中，只拷贝 `TelaStudio.exe` 也能正常显示。
3. 可对照 `SHA256SUMS.txt` 校验文件完整性。
4. 运行 `TelaStudio.exe`。应用会在需要时引导下载或更新 `tela` 引擎、FFmpeg 与模型。

运行要求：

- Windows 10 / 11 x64，系统需具备 WebView2 Runtime（主流 Windows 版本通常已内置）。
- 使用 `tela` 推理需要匹配的 NVIDIA CUDA 显卡或受支持的 Intel XPU 环境；具体以引擎发布说明为准。

## 从源码构建

### 环境要求

- Rust stable 工具链（MSVC 目标：`x86_64-pc-windows-msvc`）
- Visual Studio Build Tools（勾选「使用 C++ 的桌面开发」与 Windows SDK）
- Node.js（用于将 `en` / `zh-TW` 字典压缩为 brotli `.json.br` 语言包，并对 `studio/dist-prod` 暂存前端做构建期压缩；缺失 Node 时会警告并跳过前端压缩，可用 `TELA_SKIP_MINIFY=1` 显式跳过）
- Windows PowerShell 或 PowerShell 7

项目不依赖 npm 构建链，也无需 Python 运行时。

### 构建命令

在仓库根目录执行：

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-msvc.ps1
```

构建脚本会依次完成：

1. 校验版本真源 `TELA_VERSION.marker`、`src-tauri/tauri.conf.json` 与 `src-tauri/Cargo.toml`；
2. 用当前时间生成 `src-tauri/src/build_version.rs` 中的完整版本号 `v<版本> build <YYMMDDHHMM>`；
3. 将 `studio/static` 暂存为 `studio/dist-prod`（默认调用 `scripts/minify-frontend.cjs` 压缩 JS/CSS/HTML/SVG，源码目录保持可读），并把 `en` / `zh-TW` 字典压缩同步到 `deliverables/locales/`；
4. 执行 `cargo build --release --target x86_64-pc-windows-msvc`；
5. 校验单文件产物（不动态依赖 `WebView2Loader.dll`）并复制为固定文件名 `deliverables/TelaStudio.exe`，同时把版本号与 build 戳写入 exe 文件属性并生成 `deliverables/SHA256SUMS.txt`。

### 发布新版本

1. 更新 `TELA_VERSION.marker`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml` 中的语义版本并提交。
2. 运行上面的构建命令，得到新的发布 exe `deliverables/TelaStudio.exe`、外挂语言包与 `deliverables/SHA256SUMS.txt`。
3. 在 GitHub 与 CNB 分别创建 Release，tag 为 `v<版本>-build-<时间戳>`，上传固定命名的 `TelaStudio.exe`、`en.json.br`、`zh-TW.json.br`、`SHA256SUMS.txt`。发布说明中附上打赏支持段与二维码。

## 目录结构

```text
.
├─ src-tauri/                 # Rust / Tauri 后端与桌面外壳
│  ├─ src/                    # Rust 源码（路由、任务、引擎、模型等）
│  ├─ capabilities/           # Tauri 权限能力配置
│  ├─ icons/                  # 应用图标
│  ├─ build.rs                # 构建期压缩内嵌 zh-CN 字典并注入文件属性版本
│  ├─ tauri.conf.json         # Tauri 配置
│  └─ Cargo.toml / Cargo.lock
├─ studio/
│  ├─ static/                 # 静态前端（core / shells / locales / assets）
│  └─ skills/                 # 内嵌的提示词撰写规范资源
├─ scripts/                   # 构建、语言包压缩与模型清单校验脚本
├─ models.json                # 在线可用模型清单（启动时 GitHub 优先 / CNB 托底拉取）
├─ TELA_VERSION.marker        # 语义版本真源
├─ LICENSE                    # 许可证
└─ README.md
```

## 模型清单维护

在线可用模型清单保存在仓库根目录 `models.json`。应用每次启动都会从 [GitHub Raw](https://raw.githubusercontent.com/MagicCheshireMeow/TelaStudio/main/models.json) 在线拉取，遇到不可用、慢速超时、非 2xx 或清单校验失败时自动改用 [CNB Raw](https://cnb.cool/MagicCheshireMeow/TelaStudio/-/git/raw/main/models.json) 托底；两者均不可用时回退到程序内置的离线模型目录。

清单使用 `schema: 1`，包含 `version`、`updated_at` 与 `models` 数组，模型条目字段与 `src-tauri/src/catalog.json` 保持一致。修改清单后请运行校验脚本再提交：

```powershell
node scripts\validate-models-manifest.cjs
```

2027-01-02 起清单已登记上游新增的 MAGI-2 482B 音视频 MoE（`group: magi2`）：4 条 41 分片主检查点仅作目录登记与上游仓库指引，不提供单文件一键下载；Qwen3.5-27B W4A8 编码器、Turbo-VAED、Wan2.2 VAE、EAR-VAE、audio_latent_stats 与 DMD2 LoRA 等单文件配套条目可直接在模型库下载。完整工作流参数以上游 [MAGI-2 文档](https://github.com/sfumato-ai/tela#magi-2-482b-audio-video-moe) 为准。

## 多语言

- 简体中文（`zh-CN`）：构建期内嵌为 brotli 压缩资源，始终可用。
- 英文（`en`）与繁体中文（`zh-TW`）：以 `.json.br` 文件放在 exe 同级 `locales/` 目录，启动时自动扫描并出现在语言下拉菜单中。
- 字典真源位于 `studio/static/locales/`；重新运行构建脚本会同步生成 `deliverables/locales/*.json.br`。

## English Overview

Tela Studio is a portable Windows desktop workbench for [sfumato-ai/tela](https://github.com/sfumato-ai/tela), built with Tauri 2 + Rust and a static HTML/CSS/JavaScript frontend. It provides dedicated workspaces for MiniMax-H3 video generation, video character swap/editing, image generation, and upscaling, together with engine/FFmpeg/model management, a task queue, gallery/history, an asset library, prompt management, optional OpenAI-compatible AI helpers, and an MCP HTTP server.

Download the latest release from [GitHub Releases](https://github.com/MagicCheshireMeow/TelaStudio/releases) or [CNB Releases](https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases) (backup mirror). The main executable asset is always named `TelaStudio.exe`; the full version and build stamp are shown in the app and in the executable's Windows file properties. Simplified Chinese is embedded; place `en.json.br` and `zh-TW.json.br` in a sibling `locales/` directory for English and Traditional Chinese.

## 打赏支持

如果这个项目对你有帮助，欢迎使用支付宝或微信扫码打赏，支持项目持续迭代改进~

<p align="center">
  <img src="studio/static/assets/pay-qr.svg" alt="打赏二维码" width="220" height="220">
</p>

## 许可证与致谢

- 本仓库保留上游项目 **Tela Studio / Tela-H3-Studio**（作者：Shawll / panxxpan，<https://github.com/panxxpan/Tela-H3-Studio>）的许可证与署名说明，详见 [`LICENSE`](LICENSE) 与 [`studio/STUDIO_LICENSE.txt`](studio/STUDIO_LICENSE.txt)。
- 推理引擎来自 [sfumato-ai/tela](https://github.com/sfumato-ai/tela)，其代码、二进制与模型权重受各自许可证约束。
- 本仓库为独立维护的桌面版，与原上游仓库及 Sfumato AI 无隶属关系。