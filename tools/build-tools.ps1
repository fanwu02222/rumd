# 构建 rustc 在 x86_64-pc-windows-gnu 上需要的两个小工具，并安装到 %LOCALAPPDATA%\rumd\bin：
#   dlltool.exe   rustc 为 raw-dylib 生成导入库时调用（替代缺失的 GNU dlltool）
#   ld.lld.exe    链接器包装：改用工具链自带的 rust-lld，并按链接类型补齐 CRT 启动对象
# 用法：pwsh -NoProfile -ExecutionPolicy Bypass -File tools\build-tools.ps1 [-Sysroot <sysroot>] [-Base <目录>]
param(
  [string]$Sysroot = '',
  [string]$Base = ''
)
$ErrorActionPreference = 'Stop'
if (-not $Base) { $Base = Join-Path $env:LOCALAPPDATA 'rumd' }
if (-not $Sysroot) { $Sysroot = ((& rustc --print sysroot) | Select-Object -First 1).Trim() }
$bin = Join-Path $Base 'bin'
$triple = 'x86_64-pc-windows-gnu'
$gcc = Join-Path $Sysroot "lib\rustlib\$triple\bin\self-contained\x86_64-w64-mingw32-gcc.exe"
$target = Join-Path $Base 'shim-target'
# 这两个小工具自己还没装好，所以构建它们时改用工具链自带的 gcc 链接（环境变量优先于 .cargo\config.toml）。
$hadLinker = Test-Path Env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER
$oldLinker = $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $gcc
$env:Path = "$bin;$env:Path"
New-Item -ItemType Directory -Force -Path $bin | Out-Null
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
Push-Location (Join-Path $here 'dlltool-shim')
try {
  & cargo build --release --target-dir $target
  $code = $LastExitCode
} finally { Pop-Location }
if ($code -ne 0) { throw "building the tools failed (exit code $code)" }
# 恢复调用者原来的链接器设置（被 build.cmd / 其它脚本 dot-source 或 & 调用时不能把 gcc 泄漏出去）
if ($hadLinker) { $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $oldLinker } else { Remove-Item Env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER -ErrorAction SilentlyContinue }
$out = Join-Path $target 'release'
Copy-Item (Join-Path $out 'dlltool-shim.exe') (Join-Path $bin 'dlltool.exe') -Force
Copy-Item (Join-Path $out 'ld-wrapper.exe') (Join-Path $bin 'ld.lld.exe') -Force
Get-ChildItem $bin -Filter *.exe | ForEach-Object { '{0,-14} {1,9} bytes' -f $_.Name, $_.Length }