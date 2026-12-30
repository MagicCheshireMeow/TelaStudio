<#
.SYNOPSIS
  同步外挂语言文件到交付目录（需求 A · brotli 压缩版）。
.DESCRIPTION
  将 studio/static/locales/{en,zh-TW}.json 以 brotli(q5, lgwin22) 压缩为
  deliverables/locales/{en,zh-TW}.json.br，并清理旧明文 .json 副本。
  zh-CN 继续内嵌进 exe，不外挂。运行期 i18n.rs 优先读取 .json.br，回退 .json。
  用法：powershell -File scripts/sync-deliverable-locales.ps1
#>
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Src = Join-Path $Root 'studio\static\locales'
$Dst = Join-Path $Root 'deliverables\locales'
$Compressor = Join-Path $PSScriptRoot 'brotli-locales.cjs'

New-Item -ItemType Directory -Path $Dst -Force | Out-Null
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue
if (-not $nodeCmd) {
  throw '外挂语言 brotli 压缩需要 Node.js（未在 PATH 找到 node）。'
}
$nodeExe = if ($nodeCmd.Path) { $nodeCmd.Path } else { $nodeCmd.Source }
& $nodeExe $Compressor
if ($LASTEXITCODE -ne 0) {
  throw "外挂语言 brotli 压缩失败（node 退出码 $LASTEXITCODE）"
}
foreach ($locale in @('en', 'zh-TW')) {
  $brFile = Join-Path $Dst "$locale.json.br"
  if (-not (Test-Path $brFile)) { throw "压缩输出缺失: $brFile" }
  $legacy = Join-Path $Dst "$locale.json"
  if (Test-Path $legacy) { Remove-Item -Path $legacy -Force }
  $bytes = (Get-Item $brFile).Length
  Write-Host "  同步 $locale.json.br ($bytes B)"
}
Write-Host '==> 外挂语言文件已以 brotli 压缩同步到 deliverables/locales/' -ForegroundColor Green