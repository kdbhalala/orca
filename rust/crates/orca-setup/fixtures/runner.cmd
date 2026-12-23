@echo off
setlocal EnableExtensions DisableDelayedExpansion
if not defined ORCA_MSYS_RESTORE goto :orca_msys_restored
set "MSYS_NO_PATHCONV=%ORCA_ORIG_MSYS_NO_PATHCONV%"
set "MSYS2_ARG_CONV_EXCL=%ORCA_ORIG_MSYS2_ARG_CONV_EXCL%"
set "ORCA_MSYS_RESTORE="
set "ORCA_ORIG_MSYS_NO_PATHCONV="
set "ORCA_ORIG_MSYS2_ARG_CONV_EXCL="
:orca_msys_restored
for /f "tokens=2 delims=:." %%c in ('chcp') do set /a orca_code_page=%%c
if defined orca_code_page chcp 65001 >nul
call :orca_setup_script
chcp %orca_code_page% >nul & exit /b %errorlevel%
:orca_setup_script
call echo start
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
call npm install && call pnpm build || call exit 1
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
if exist "a b" (call echo yes) else call echo no
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
if not "%X%"=="1" (
cd sub
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
set A=1
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
call other.cmd
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
)
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
for %%f in (a b
c d) do call echo %%f
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
rem comment ^
call echo after-rem
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
call node x.js ^  --flag ^  end
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
call echo "quoted ^" & @call echo two 2>&1 | findstr x
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
:label
goto label
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
call echo café
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
call echo trailing
if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b
