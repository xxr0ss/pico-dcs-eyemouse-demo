@echo off
setlocal enabledelayedexpansion

where cl.exe >nul 2>&1
if errorlevel 1 (
    set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
    if not exist "!VSWHERE!" (
        echo [ERROR] cl.exe not found and vswhere.exe not found.
        echo         Install Visual Studio Build Tools ^(Desktop development with C++^) or run from a Developer Command Prompt.
        exit /b 1
    )
    for /f "usebackq tokens=*" %%i in (`"!VSWHERE!" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do (
        set "VSDIR=%%i"
    )
    if "!VSDIR!"=="" (
        echo [ERROR] No Visual Studio installation with C++ x64 build tools found.
        exit /b 1
    )
    call "!VSDIR!\VC\Auxiliary\Build\vcvars64.bat" >nul
    if errorlevel 1 exit /b 1
)

cl.exe /nologo /O2 /MD /EHsc /LD /std:c++17 /W3 "%~dp0layer.cpp" /Fe:"%~dp0XR_APILAYER_PICO_dcs_eye_mouse.dll" /Fo:"%~dp0layer.obj" /link ws2_32.lib
if errorlevel 1 exit /b %errorlevel%

del /q "%~dp0layer.obj" "%~dp0XR_APILAYER_PICO_dcs_eye_mouse.exp" "%~dp0XR_APILAYER_PICO_dcs_eye_mouse.lib" 2>nul
echo [OK] Built %~dp0XR_APILAYER_PICO_dcs_eye_mouse.dll
