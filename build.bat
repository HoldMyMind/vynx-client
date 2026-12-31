@echo off
setlocal
cd /d "%~dp0"
for /f "delims=" %%i in ('powershell -NoProfile -Command "(Get-ChildItem \"$env:LOCALAPPDATA\Microsoft\WinGet\Packages\" -Recurse -Filter 'dlltool.exe' -ErrorAction SilentlyContinue | Select-Object -First 1).DirectoryName"') do set "LLVMBIN=%%i"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
set "CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=%LLVMBIN%\x86_64-w64-mingw32-gcc.exe"
cargo build --release --target x86_64-pc-windows-gnullvm
if %errorlevel% equ 0 (
  copy /y "target\x86_64-pc-windows-gnullvm\release\mc-launcher.exe" ".\VynxClient.exe" >nul
  echo Built successfully: .\VynxClient.exe
)
endlocal
