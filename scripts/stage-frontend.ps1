<#
.SYNOPSIS
  Generate production staging dir studio/dist-prod (P1-5 / Architecture 3.3.5).
.DESCRIPTION
  Copy studio/static to studio/dist-prod, then remove dist-prod/locales/ so the
  production exe (tauri.conf.json frontendDist -> dist-prod) does not embed a
  plaintext dictionary copy. Backend dictionaries are served compressed via
  build.rs brotli + include_bytes! (GET /api/i18n/{locale}). Non-Tauri offline
  preview still uses studio/static/locales (this script does not touch the source).
  NOTE: Intentionally ASCII-only so PowerShell 5.1 parses it without a BOM
  (Chinese Write-Host previously broke the parser).
  Usage:
    powershell -File scripts/stage-frontend.ps1
#>
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Src = Join-Path $Root 'studio\static'
$Dst = Join-Path $Root 'studio\dist-prod'

Write-Host '==> [stage-frontend] sync studio/static -> studio/dist-prod' -ForegroundColor Cyan
if (Test-Path $Dst) { Remove-Item -Path $Dst -Recurse -Force }
New-Item -ItemType Directory -Path $Dst -Force | Out-Null
Copy-Item -Path (Join-Path $Src '*') -Destination $Dst -Recurse -Force

$localesDir = Join-Path $Dst 'locales'
if (Test-Path $localesDir) {
  Remove-Item -Path $localesDir -Recurse -Force
  Write-Host '  excluded dist-prod/locales/ (no plaintext dictionary in production exe)' -ForegroundColor Green
}
# v0.5.2 optimization: backend embeds video_done.wav via include_bytes!; do not ship a duplicate copy in frontend assets.
$wavFile = Join-Path $Dst 'video_done.wav'
if (Test-Path $wavFile) {
  Remove-Item -Path $wavFile -Force
  Write-Host '  excluded dist-prod/video_done.wav (embedded in Rust backend instead)' -ForegroundColor Green
}
$index = Join-Path $Dst 'index.html'
if (-not (Test-Path $index)) { throw 'staging failed: dist-prod/index.html not found' }

# O1: minify staged JS/CSS/HTML/SVG (source studio/static stays readable). Requires Node.js;
# set TELA_SKIP_MINIFY=1 to stage without minification (e.g. debugging a staging-only issue).
$MinifyScript = Join-Path $PSScriptRoot 'minify-frontend.cjs'
if ($env:TELA_SKIP_MINIFY -eq '1') {
  Write-Host '  minify skipped (TELA_SKIP_MINIFY=1)' -ForegroundColor Yellow
} else {
  if (-not (Test-Path $MinifyScript)) { throw 'staging failed: scripts/minify-frontend.cjs not found' }
  $nodeCmd = Get-Command node -ErrorAction SilentlyContinue
  if (-not $nodeCmd) {
    Write-Warning 'node not found on PATH: staged frontend left unminified (install Node.js to enable O1 minification)'
  } else {
    & $nodeCmd.Source $MinifyScript $Dst
    if ($LASTEXITCODE -ne 0) { throw "staging failed: minify-frontend.cjs exited with $LASTEXITCODE" }
  }
}
$size = (Get-Item $index).Length
Write-Host ("  staged: index.html {0} B; dist-prod top-level entries {1}" -f $size, @(Get-ChildItem $Dst).Count) -ForegroundColor Green
