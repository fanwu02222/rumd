@echo off
rem Build helper for rumd on the rustup GNU toolchain (x86_64-pc-windows-gnu).
rem Usage: build.cmd [cargo arguments]
rem        build.cmd build --release      release build  (^)
rem        build.cmd run                  debug run      (^) outputs go to %LOCALAPPDATA%\rumd\target
setlocal
set "RUMD_BASE=%LOCALAPPDATA%\rumd"
set "RUMD_BIN=%RUMD_BASE%\bin"
set "RUMD_SYSROOT="
for /f "usebackq delims=" %%i in (`rustc --print sysroot 2^>nul`) do if not defined RUMD_SYSROOT set "RUMD_SYSROOT=%%i"
if not defined RUMD_SYSROOT (
  echo [rumd] rustc not found, or "rustc --print sysroot" failed
  exit /b 1
)
if not exist "%RUMD_BIN%\dlltool.exe" goto tools
if not exist "%RUMD_BIN%\ld.lld.exe" goto tools
goto cargo
:tools
echo [rumd] building build tools (dlltool shim + lld linker wrapper) ...
pwsh -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\build-tools.ps1" -Sysroot "%RUMD_SYSROOT%" -Base "%RUMD_BASE%"
if errorlevel 1 exit /b 1
:cargo
set "PATH=%RUMD_BIN%;%PATH%"
set "CARGO_TARGET_DIR=%RUMD_BASE%\target"
set "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=%RUMD_BIN%\ld.lld.exe"
cargo %*
exit /b %ERRORLEVEL%