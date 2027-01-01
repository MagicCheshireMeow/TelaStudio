<#
.SYNOPSIS
  Tela Studio 真·单文件绿色 exe 构建脚本（MSVC target，官方支持路径）。
.DESCRIPTION
  产出单个 tela-studio.exe：前端/skills 全内嵌，WebView2Loader 由 webview2-com-sys
  原生静态链接 WebView2LoaderStatic.lib（MSVC 路径，无需 GNU 汇编桩），无 sidecar DLL。

  相比 build.ps1（GNU + msvc_rt_stub.s 自定义桩），本脚本是 Tauri 官方推荐路径，
  可靠性更高（无架空 MSVC 栈保护/线程静态初始化的 hack，无 .rsrc manifest 合并告警）。

.NOTES
  前置条件（一次性）：
    1) rustup toolchain install stable-x86_64-pc-windows-msvc
    2) rustup target add x86_64-pc-windows-msvc
    3) VS Build Tools：勾选「使用 C++ 的桌面开发」（MSVC v143/v144 + Windows 11 SDK）
  版本号规则：v<tela版本> build <yyMMddHHmm>，构建时动态注入 build_version.rs；
  tela 版本唯一真源 = 仓库根目录 TELA_VERSION.marker（更新 tela 版本时同步修改）。
#>
$ErrorActionPreference = 'Stop'

$Root     = Split-Path -Parent $PSScriptRoot
$SrcTauri = Join-Path $Root 'src-tauri'
$Exe      = Join-Path $SrcTauri 'target\x86_64-pc-windows-msvc\release\tela-studio.exe'

# ===== 版本基线：跟随 sfumato-ai/tela 版本 =====
# 唯一真源 = 仓库根目录 TELA_VERSION.marker（纯语义版本，如 0.5.22）。
# 不依赖上游 Tela-H3-Studio 快照；升级 tela 基准版本时更新该 marker，并同步 tauri.conf.json / Cargo.toml。
$TelaMarker = Join-Path $Root 'TELA_VERSION.marker'
if (-not (Test-Path $TelaMarker)) {
    throw '缺少版本真源 TELA_VERSION.marker（请写入当前基准 tela 版本，例如 0.5.22）。'
}
$TelaVersion = (Get-Content $TelaMarker -Raw).Trim()
if ($TelaVersion -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
    throw "TELA_VERSION.marker 内容不是合法语义版本: '$TelaVersion'（示例 0.5.22）"
}
if ($env:TELA_VERSION -and $env:TELA_VERSION.Trim() -and $env:TELA_VERSION.Trim() -ne $TelaVersion) {
    Write-Warning "环境变量 TELA_VERSION=$($env:TELA_VERSION.Trim()) 与 marker=$TelaVersion 不一致；以 marker 为准。"
}

# 四源断言源 1：tauri.conf.json.version 必须与真源一致（不一致 fail build）。
$TauriConf = Join-Path $SrcTauri 'tauri.conf.json'
$confJson = Get-Content $TauriConf -Raw | ConvertFrom-Json
if ($confJson.version -ne $TelaVersion) {
    throw "版本四源不一致：tauri.conf.json.version=$($confJson.version)，TELA_VERSION.marker=$TelaVersion。请先对齐。"
}
# CSP guard: the frontend relies on inline onclick handlers and inline style attributes via 'unsafe-inline'.
# Tauri hashes every JS asset and appends sha256 sources to script-src (style hashes to style-src),
# which makes browsers ignore 'unsafe-inline'. Those directives must opt out of Tauri CSP modification.
$securityConf = $confJson.app.security
$cspText = [string]$securityConf.csp
$cspDisabled = @($securityConf.dangerousDisableAssetCspModification)
$cspDisabledAll = ($cspDisabled.Count -eq 1 -and $cspDisabled[0] -eq $true)
foreach ($directive in @('script-src', 'style-src')) {
    if (($cspText -match ($directive + "[^;]*'unsafe-inline'")) -and -not ($cspDisabledAll -or ($cspDisabled -contains $directive))) {
        throw "CSP guard failed: $directive uses 'unsafe-inline' but dangerousDisableAssetCspModification does not disable Tauri asset hash injection for it; injected sha256 sources make unsafe-inline ignored and break inline handlers/styles."
    }
}

# 四源断言源 2：src-tauri/Cargo.toml [package].version 必须与真源一致（Q10，README 已声明该校验）。
$CargoToml = Join-Path $SrcTauri 'Cargo.toml'
$cargoRaw = Get-Content $CargoToml -Raw
$cargoPkgMatch = [regex]::Match($cargoRaw, '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"')
if (-not $cargoPkgMatch.Success) {
    throw "无法从 src-tauri/Cargo.toml 解析 [package].version（期望 $TelaVersion）。"
}
$CargoVersion = $cargoPkgMatch.Groups[1].Value
if ($CargoVersion -ne $TelaVersion) {
    throw "版本四源不一致：Cargo.toml.version=$CargoVersion，TELA_VERSION.marker=$TelaVersion。请先对齐。"
}

# build 时间戳年份两位（YYMMDDHHMM，10 位）。
$BuildStamp = Get-Date -Format 'yyMMddHHmm'
$BuildVersion = "v$TelaVersion build $BuildStamp"
$BuildVersionRs = Join-Path $SrcTauri 'src\build_version.rs'
@"
//! 构建期版本号常量（由 scripts/build-msvc.ps1 自动生成，勿手改）。
/// 完整版本标签：$BuildVersion
pub const BUILD_VERSION: &str = "$BuildVersion";
/// 纯语义版本（跟随 tela 基准版本）。
pub const SEMVER_VERSION: &str = "$TelaVersion";
"@ | Set-Content -Path $BuildVersionRs -Encoding utf8
Write-Host "==> [0/5] 注入构建版本号: $BuildVersion（真源=TELA_VERSION.marker $TelaVersion，四源断言通过）" -ForegroundColor Magenta

Write-Host '==> [1/5] 检查 MSVC 工具链' -ForegroundColor Cyan
$hostTriple = (& rustc -vV | Select-String '^host:').ToString().Trim()
Write-Host "host triple: $hostTriple"
rustc --version
cargo --version
if ($hostTriple -notmatch 'windows-msvc') {
    Write-Warning "当前 host 非 windows-msvc。建议: rustup default stable-x86_64-pc-windows-msvc"
}

# 清除 GNU 构建的 [env] LIBRARY_PATH 干扰（MSVC linker 不需要）
$env:LIBRARY_PATH = ''
# O2：默认使用多核并行（保留 1 核给系统/WebView2）；需要低内存时仍可预先设置 $env:CARGO_BUILD_JOBS='1' 覆盖。
if (-not $env:CARGO_BUILD_JOBS -or -not $env:CARGO_BUILD_JOBS.Trim()) {
    $defaultJobs = [Math]::Max(1, [Environment]::ProcessorCount - 1)
    $env:CARGO_BUILD_JOBS = "$defaultJobs"
    Write-Host "CARGO_BUILD_JOBS 未设置，默认并行度 $defaultJobs（可用环境变量覆盖，例如 =1）" -ForegroundColor DarkGray
} else {
    Write-Host "CARGO_BUILD_JOBS=$($env:CARGO_BUILD_JOBS)（沿用调用方设置）" -ForegroundColor DarkGray
}

# P1-5：生成生产 staging（studio/dist-prod，剔除 locales/ 字典副本）。
# 生产 exe 只走后端 /api/i18n/{locale}（build.rs brotli 压缩内嵌），不再内嵌 frontendDist 字典明文。
Write-Host '==> [1.5/5] 生成前端 staging（排除 locales 字典副本）' -ForegroundColor Cyan
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'stage-frontend.ps1')
if (-not (Test-Path (Join-Path $Root 'studio\dist-prod\index.html'))) {
  throw 'staging-frontend 失败且 dist-prod/index.html 不存在。'
}
# 需求 A：同步外挂语言文件（en/zh-TW，brotli 压缩为 .json.br）到 deliverables/locales/，随 exe 一起分发。
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'sync-deliverable-locales.ps1')
if (-not (Test-Path (Join-Path $Root 'deliverables\locales\en.json.br'))) {
  throw '外挂语言文件同步失败：deliverables/locales/en.json.br 不存在。'
}
if (-not (Test-Path (Join-Path $Root 'deliverables\locales\zh-TW.json.br'))) {
  throw '外挂语言文件同步失败：deliverables/locales/zh-TW.json.br 不存在。'
}

Write-Host '==> [2/5] cargo build --release (MSVC target, LTO+strip)' -ForegroundColor Cyan
Push-Location $SrcTauri
try {
    & cargo build --release --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "cargo build (MSVC) 失败，退出码 $LASTEXITCODE" }
} finally { Pop-Location }

Write-Host '==> [3/5] 校验单文件产物（导入表无 WebView2Loader.dll）' -ForegroundColor Cyan
if (-not (Test-Path $Exe)) { throw "未找到产物: $Exe" }
$item = Get-Item $Exe
Write-Host ("产物: {0} ({1} MB)" -f $item.FullName, [math]::Round($item.Length / 1MB, 2)) -ForegroundColor Green

# 用 dumpbin（VS 自带）或 findstr 校验导入表。
$dumpbin = Get-ChildItem 'C:\Program Files (x86)\Microsoft Visual Studio' -Recurse -Filter dumpbin.exe -ErrorAction SilentlyContinue | Select-Object -First 1
if ($dumpbin) {
    $imports = & $dumpbin.FullName /DEPENDENTS $Exe 2>$null
    if ($imports -match 'WebView2Loader\.dll') {
        throw '校验失败：产物仍动态导入 WebView2Loader.dll（未达成单文件）。'
    }
    Write-Host '  校验通过：导入表无 WebView2Loader.dll（MSVC 原生静态链接）。' -ForegroundColor Green
} else {
    Write-Warning '未找到 dumpbin，跳过导入表校验（可用 objdump -p 手动确认）。'
}

Write-Host '==> [4/5] 版本号校验（四源一致 + 产物命名）' -ForegroundColor Cyan
$bytes = [System.IO.File]::ReadAllBytes($Exe)
$text = [System.Text.Encoding]::ASCII.GetString($bytes)
if (-not $text.Contains($BuildVersion)) { throw "版本号 $BuildVersion 未嵌入产物" }
if ($text.Contains('0.4.14')) { throw '产物中发现旧版本 0.4.14 残留' }
# 四源断言：TELA_VERSION.marker / build_version.rs / tauri.conf.json / 产物标签全部 = $TelaVersion。
$semverLine = Select-String -Path $BuildVersionRs -Pattern 'SEMVER_VERSION:\s*&str\s*=\s*"([0-9.]+)"'
if (-not $semverLine -or $semverLine.Matches[0].Groups[1].Value -ne $TelaVersion) {
    throw "build_version.rs::SEMVER_VERSION 与 TELA_VERSION.marker $TelaVersion 不一致"
}
if ($confJson.version -ne $TelaVersion) { throw 'tauri.conf.json.version 与真源不一致' }
# 产物命名：固定为 deliverables/TelaStudio.exe；版本号与 build 写入软件内页面及 exe 文件属性。
$FinalName = 'TelaStudio.exe'
# Ensure the deliverables directory exists before copying the final artifact.
$DeliverablesDir = Join-Path $Root 'deliverables'
if (-not (Test-Path $DeliverablesDir)) { New-Item -ItemType Directory -Path $DeliverablesDir -Force | Out-Null }
$FinalPath = Join-Path $DeliverablesDir $FinalName
Copy-Item -Path $Exe -Destination $FinalPath -Force
Write-Host "  版本号已嵌入且四源一致: $BuildVersion" -ForegroundColor Green
Write-Host "  Delivered artifact: deliverables/$FinalName (固定文件名)" -ForegroundColor Green

# Windows 文件属性必须体现完整版本号与 build 戳（ProductVersion/FileVersion：<semver>+build.<stamp>）。
$vi = (Get-Item $FinalPath).VersionInfo
if (($vi.FileVersion -notmatch [regex]::Escape($TelaVersion)) -or ($vi.FileVersion -notmatch [regex]::Escape($BuildStamp))) {
    throw "PE FileVersion 未包含版本号与 build 戳: '$($vi.FileVersion)'（期望含 $TelaVersion / $BuildStamp）"
}
if (($vi.ProductVersion -notmatch [regex]::Escape($TelaVersion)) -or ($vi.ProductVersion -notmatch [regex]::Escape($BuildStamp))) {
    throw "PE ProductVersion 未包含版本号与 build 戳: '$($vi.ProductVersion)'（期望含 $TelaVersion / $BuildStamp）"
}
Write-Host "  PE 文件属性版本: FileVersion=$($vi.FileVersion) / ProductVersion=$($vi.ProductVersion)" -ForegroundColor Green

# 生成发布用 SHA256SUMS.txt（固定资产名）。
$sumLines = foreach ($name in @('TelaStudio.exe', 'en.json.br', 'zh-TW.json.br')) {
    $p = if ($name -eq 'TelaStudio.exe') { $FinalPath } else { Join-Path $DeliverablesDir "locales\$name" }
    if (-not (Test-Path $p)) { throw "生成 SHA256SUMS 失败：缺少 $p" }
    "$((Get-FileHash $p -Algorithm SHA256).Hash)  $name"
}
$sumLines | Set-Content -Path (Join-Path $DeliverablesDir 'SHA256SUMS.txt') -Encoding ascii

Write-Host '==> [5/5] 交付摘要' -ForegroundColor Cyan
Write-Host '构建完成：MSVC target 单文件绿色 exe，无安装包、无 sidecar、无 GNU 汇编桩。' -ForegroundColor Green
Write-Host '提示：首次运行需系统具备 WebView2 Runtime（Win10/11 基本内置）。' -ForegroundColor Yellow
Write-Host "Deliverable path: deliverables/$FinalName`nSHA256: $((Get-FileHash $FinalPath -Algorithm SHA256).Hash)" -ForegroundColor Green
